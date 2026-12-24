//! `SharedWorker` del lado del navegador. El hilo vive en una pagina oculta, como los de los
//! service workers; los documentos que lo comparten solo le hablan por puertos (`frames::ports`).
//!
//! La clave la calcula el navegador con lo que sabe del documento: incognito, sitio de nivel
//! superior, si hay un antepasado de otro sitio, origen del creador, URL y nombre. El renderer
//! no puede nombrar otro origen ni otra particion. El tipo, las credenciales y si el contexto es
//! seguro no son parte de ella: el que pide otros recibe `error`. Dura mientras quede algun
//! documento conectado.
//!
//! Uno `blob:` o `data:` no tiene respuesta de red: hereda la CSP de quien lo crea, que el
//! navegador toma de su registro. El de `data:` tiene origen opaco; los bytes del de `blob:` los
//! manda el renderer que lo crea y solo cuentan al crearlo.

use crate::csp::WorkerSlot;
use crate::delivery::Credit;
use crate::host::{DocContext, NetContext, PageOptions, Processes, SiteKey};
use crate::service_workers::blocked;
use rsm_protocol::{Bytes, Credentials, Destination, DocumentId, PageId, RequestMode, ToBrowser, ToRenderer};
use rsm_url::{Origin, Site, Url};

/// Vivos a la vez por particion y origen, y en total: cada uno es un hilo del motor.
const MAX_PER_ORIGIN: usize = 16;
const MAX_TOTAL: usize = 32;
/// Objetos `SharedWorker` conectados a uno.
const MAX_CONNECTIONS: usize = 256;

#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    incognito: bool,
    top_site: Site,
    cross_site_ancestor: bool,
    origin: Origin,
    url: String,
    name: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Options {
    module: bool,
    credentials: Credentials,
    secure: bool,
}

/// Documento conectado (puede tener varios objetos: uno por entrada).
#[derive(Clone, Copy)]
struct Connection {
    host: u32,
    page: PageId,
    doc: DocumentId,
    id: u32,
}

struct Worker {
    key: Key,
    options: Options,
    /// La pagina oculta y su documento.
    page: PageId,
    doc: DocumentId,
    clients: Vec<Connection>,
    /// `worker-src` de quien lo creo: juzga la descarga del script y sus `import` estaticos.
    creator: Vec<Vec<String>>,
    /// La CSP de la respuesta del script, que el navegador lee de ella: rige todo lo demas.
    csp: WorkerSlot,
    /// El script ya se pidio: otra peticion igual no cambia la politica.
    asked: bool,
}

#[derive(Default)]
pub(crate) struct SharedWorkers {
    workers: Vec<Worker>,
}

impl SharedWorkers {
    /// `page` es la pagina oculta de un `SharedWorker`.
    pub(crate) fn is_hidden(&self, page: PageId) -> bool {
        self.workers.iter().any(|w| w.page == page)
    }

    /// El primer documento conectado al de la pagina oculta `page`, que es quien lo pidio.
    pub(crate) fn creator(&self, page: PageId) -> Option<(u32, PageId, DocumentId)> {
        let c = self.workers.iter().find(|w| w.page == page)?.clients.first()?;
        Some((c.host, c.page, c.doc))
    }

    /// Las cabeceras CSP que rigen la pagina oculta `page`: las de la respuesta de su script y,
    /// mientras no llegan, una que lo niega todo. `None`: no es de un `SharedWorker`.
    pub(crate) fn policies(&self, page: PageId) -> Option<Vec<String>> {
        let w = self.workers.iter().find(|w| w.page == page)?;
        Some(w.csp.policies().unwrap_or_else(|| vec![rsm_webapi::CSP_DENY_ALL.to_string()]))
    }

    /// Las listas CSP de una peticion de la pagina oculta `page` y, si es la de su script, donde
    /// dejar la politica de la respuesta. El numero de worker que diga el renderer no cuenta.
    pub(crate) fn lists(
        &mut self,
        page: PageId,
        (url, destination, mode): (&str, Destination, RequestMode),
        from_renderer: Vec<Vec<String>>,
    ) -> Option<(Vec<Vec<String>>, Option<WorkerSlot>)> {
        let w = self.workers.iter_mut().find(|w| w.page == page)?;
        if destination != Destination::Worker {
            let headers = self.policies(page)?;
            return Some((crate::csp::lists(&headers, destination, from_renderer), None));
        }
        // El script o un `import` estatico: los pide quien lo crea, con su `worker-src`.
        let bare = |u: &str| Url::parse(u).map(|u| u.without_fragment().as_str().to_string()).ok();
        let main = !w.asked && mode == RequestMode::SameOrigin && bare(url).is_some() && bare(url) == bare(&w.key.url);
        w.asked |= main;
        let mut lists = w.creator.clone();
        lists.extend(from_renderer);
        Some((lists, main.then(|| w.csp.clone())))
    }
}

/// Lo que hace falta para arrancar uno.
struct Start<'a> {
    ctx: DocContext,
    net: &'a NetContext,
    creator: Vec<Vec<String>>,
    /// La CSP que hereda uno `blob:` o `data:`.
    inherited: Option<Vec<String>>,
    /// El script de un `blob:` y el renderer que lo manda.
    source: Option<(u32, (Vec<u8>, Credit))>,
}

/// `new SharedWorker` tal como llega del renderer.
pub(crate) struct Request {
    pub id: u32,
    pub url: String,
    pub name: String,
    pub module: bool,
    pub credentials: Credentials,
    pub port: (u64, u64),
    pub csp_src: Vec<Vec<String>>,
    /// El script de un `blob:` y el sitio que ocupa en la ventana del que lo manda.
    pub source: Option<(Vec<u8>, Credit)>,
}

impl Processes {
    /// `page` no es de ninguna pestana ni marco: es la de un service worker o un `SharedWorker`.
    pub(crate) fn is_hidden_page(&self, page: PageId) -> bool {
        self.sw.is_hidden(page) || self.shared.is_hidden(page)
    }

    pub(crate) fn on_shared_worker(&mut self, page: PageId, doc: DocumentId, request: Request) {
        let (id, port) = (request.id, request.port);
        let Some(client) = self.pages.get(&page).map(|p| Connection { host: p.host, page, doc, id }) else { return };
        let why = match self.shared_connect(client, port, request) {
            Ok(()) => return,
            Err(why) => why,
        };
        if let Some(p) = self.pages.get_mut(&page) {
            crate::host::push_console(p, format!("SharedWorker: {why}"));
        }
        self.send_page(page, ToRenderer::SharedWorkerError { page, doc, id, message: why.to_string() });
    }

    fn shared_connect(&mut self, client: Connection, port: (u64, u64), request: Request) -> Result<(), &'static str> {
        let cross_site_ancestor = self.cross_site(client.page);
        let p = self.pages.get(&client.page).ok_or("sin pagina")?;
        let ctx = p.ctx.as_ref().ok_or("sin documento")?;
        if ctx.origin.is_opaque() {
            return Err("un origen opaco no comparte workers");
        }
        let url = Url::parse(&request.url).map_err(|_| "URL no valida")?;
        // El origen de un `blob:` va en su URL; uno `data:` vale en cualquier documento.
        let same = url.origin().same_origin(&ctx.origin);
        if !matches!((url.scheme(), same), ("http" | "https" | "blob", true) | ("data", _)) {
            return Err("el script tiene que ser del origen del documento");
        }
        let local = matches!(url.scheme(), "blob" | "data");
        let incognito = p.net.incognito;
        let own = ctx.network_url().unwrap_or_else(|| ctx.url.clone());
        if blocked(p, ctx) || !self.scripts.allows_in(if local { &own } else { &url }, incognito) {
            return Err("bloqueado por los ajustes del sitio");
        }
        // `worker-src` se juzga aqui, en cada conexion. La descarga es en modo `same-origin`: sus
        // redirecciones no salen del origen.
        let lists = crate::csp::lists(&p.tree.csp, Destination::Worker, request.csp_src);
        if !lists.is_empty() && !crate::csp::allowed(&lists, &url, &own) {
            return Err("la politica de seguridad del documento no lo permite");
        }
        let secure = ctx.origin.is_potentially_trustworthy() && ctx.top_origin.is_potentially_trustworthy();
        let options = Options { module: request.module, credentials: request.credentials, secure };
        let key = Key {
            incognito,
            top_site: ctx.top_site.clone(),
            cross_site_ancestor,
            origin: ctx.origin.clone(),
            url: url.as_str().to_string(),
            name: request.name,
        };
        let at = match self.shared.workers.iter().position(|w| w.key == key) {
            Some(at) => {
                let w = &self.shared.workers[at];
                if w.options != options {
                    return Err("ya existe con otro tipo, otras credenciales u otro contexto");
                }
                if w.clients.len() >= MAX_CONNECTIONS {
                    return Err("demasiadas conexiones");
                }
                at
            }
            None => {
                let same = |w: &&Worker| w.key.incognito == incognito && w.key.top_site == key.top_site && w.key.origin == key.origin;
                if self.shared.workers.len() >= MAX_TOTAL || self.shared.workers.iter().filter(same).count() >= MAX_PER_ORIGIN {
                    return Err("demasiados SharedWorker");
                }
                let source = match url.scheme() {
                    "blob" => Some(request.source.ok_or("el blob: ya no existe")?),
                    _ => None,
                };
                let inherited = local.then(|| crate::csp::inheritable(&p.tree.csp, &p.tree.meta_csp));
                // Como el del que lo crea, con la URL del script (la suya si no es de red) y sin lo
                // que es del documento.
                let origin = if url.scheme() == "data" { Origin::new_opaque() } else { ctx.origin.clone() };
                let hidden = DocContext {
                    url: if local { own } else { url },
                    policy: rsm_net::permissions_policy::Policy::top(&rsm_net::Headers::new(), &origin),
                    origin,
                    top_site: ctx.top_site.clone(),
                    top_origin: ctx.top_origin.clone(),
                    address_space: ctx.address_space,
                    isolation: Default::default(),
                    sandbox: 0,
                };
                let net = p.net.clone();
                let start = Start { ctx: hidden, net: &net, creator: lists, inherited, source: source.map(|s| (client.host, s)) };
                self.shared_start(key, options, start).ok_or("no se pudo arrancar")?
            }
        };
        let hidden = self.shared.workers[at].page;
        // Puertos que no son suyos: no se conecta.
        let Some((port, peer)) = self.ports.translate(client.page, hidden, &[port]).and_then(|v| v.first().copied()) else {
            self.shared_close_unused();
            return Err("puerto no valido");
        };
        let w = &mut self.shared.workers[at];
        w.clients.push(client);
        let doc = w.doc;
        self.send_page(hidden, ToRenderer::SharedWorkerConnect { page: hidden, doc, port, peer });
        Ok(())
    }

    /// Crea la pagina oculta y arranca su hilo. Devuelve su posicion.
    fn shared_start(&mut self, key: Key, options: Options, start: Start) -> Option<usize> {
        let Start { ctx, net, creator, inherited, source } = start;
        let site = SiteKey::for_frame(&ctx.url, &ctx.top_site, key.incognito);
        let url = key.url.clone();
        let page_options = PageOptions { key: site, net: net.clone(), width: 1, height: 1, scale: 1.0, zoom: 1.0, visible: false };
        let page = self.create_page(page_options).ok()?;
        let name = key.name.clone();
        // Sin red no hay script que pedir: su politica ya esta, y el renderer la recibe como
        // cabeceras de la pagina, que el hilo hereda.
        let asked = inherited.is_some();
        let policies = inherited.unwrap_or_default();
        let headers = crate::csp::inherited_headers(&policies);
        let csp = match asked {
            true => WorkerSlot::inherited(ctx.origin.clone(), policies.clone()),
            false => WorkerSlot::new(ctx.origin.clone()),
        };
        self.shared.workers.push(Worker { key, options, page, doc: 0, clients: Vec::new(), creator, csp, asked });
        let Some(doc) = self.hidden_document(page, ctx, net, policies, headers) else {
            self.shared.workers.pop();
            self.close_page(page);
            return None;
        };
        let at = self.shared.workers.len() - 1;
        self.shared.workers[at].doc = doc;
        let (module, credentials) = (options.module, options.credentials);
        let message = move |source| ToRenderer::StartSharedWorker { page, doc, url, name, module, credentials, source };
        match source {
            // En trozos si no cabe, y a cuenta de quien lo manda hasta que sale.
            Some((sender, (bytes, held))) => self.send_message_from(sender, page, Bytes(bytes), Some(held), |d| message(Some(d))),
            None => self.send_page(page, message(None)),
        };
        Some(at)
    }

    /// Lo que manda una pagina oculta de `SharedWorker`: solo lo que su hilo necesita. `None`:
    /// atendido (o descartado).
    pub(crate) fn shared_hidden_message(&mut self, page: PageId, m: ToBrowser) -> Option<ToBrowser> {
        use ToBrowser as B;
        let Some(at) = self.shared.workers.iter().position(|w| w.page == page) else { return Some(m) };
        match &m {
            B::SharedWorkerClosed { failed, .. } => {
                let failed = *failed;
                let w = self.shared.workers.remove(at);
                if failed {
                    for c in &w.clients {
                        let message = "no se pudo cargar el script".to_string();
                        self.send_page(c.page, ToRenderer::SharedWorkerError { page: c.page, doc: c.doc, id: c.id, message });
                    }
                }
                self.close_page(page);
                None
            }
            B::Fetch { .. }
            | B::CancelFetch { .. }
            | B::UploadChunk { .. }
            | B::NetRead { .. }
            | B::Idb { .. }
            | B::Cache { .. }
            | B::Broadcast { .. }
            | B::Locks { .. }
            | B::CoordGone { .. }
            | B::PortMessage { .. }
            | B::PortClose { .. }
            | B::MessagePart { .. }
            | B::BodyLater {}
            | B::MessageBody { .. }
            | B::WsOpen { .. }
            | B::WsSend { .. }
            | B::WsClose { .. }
            | B::WsAbort { .. }
            | B::Console { .. } => Some(m),
            _ => None,
        }
    }

    /// Se van documentos (cambian, se cierran o se pierden): el worker sin ninguno se cierra.
    pub(crate) fn shared_gone(&mut self, gone: impl Fn(u32, PageId) -> bool) {
        for w in &mut self.shared.workers {
            w.clients.retain(|c| !gone(c.host, c.page));
        }
        self.shared_close_unused();
    }

    fn shared_close_unused(&mut self) {
        // Fuera de la lista antes de cerrar su pagina: cerrarla vuelve a pasar por aqui.
        while let Some(at) = self.shared.workers.iter().position(|w| w.clients.is_empty()) {
            let w = self.shared.workers.remove(at);
            self.close_page(w.page);
        }
    }

    /// Cae un renderer. Sus paginas ocultas se van sin aviso y los puertos que iban a ellas quedan
    /// mudos; el siguiente `new SharedWorker` crea otro.
    pub(crate) fn shared_host_gone(&mut self, host: u32) {
        let dead: Vec<PageId> = self.shared.workers.iter().map(|w| w.page).filter(|p| self.pages.get(p).is_some_and(|x| x.host == host)).collect();
        for page in dead {
            self.shared.workers.retain(|w| w.page != page);
            self.ports.forget(page);
            self.pages.remove(&page);
        }
        self.shared_gone(|h, _| h == host);
    }

    /// Cierra los que `pred(sitio de nivel superior, origen)` elija, con documentos o sin ellos.
    pub(crate) fn shared_clear(&mut self, incognito: bool, pred: impl Fn(&str, &str) -> bool) {
        let goes = |w: &Worker| w.key.incognito == incognito && pred(&w.key.top_site.serialize(), &w.key.origin.serialize());
        for w in self.shared.workers.iter_mut().filter(|w| goes(w)) {
            w.clients.clear();
        }
        self.shared_close_unused();
    }

    /// Workers compartidos vivos (para las pruebas).
    #[doc(hidden)]
    pub fn shared_worker_count(&self) -> usize {
        self.shared.workers.len()
    }
}
