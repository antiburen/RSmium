//! Service workers: el registro de `rsm-sw` de cada perfil unido a los renderers. Cada version en
//! marcha tiene una pagina oculta del sitio de su script, que no es una pestana: no se pinta, no
//! abre nada, no sale en ningun aviso a la interfaz y solo puede mandar lo que un service worker
//! necesita. Todo lo que decide quien es quien (origen, particion, contexto seguro, URL del
//! cliente) lo pone el navegador.
//!
//! Son clientes los documentos HTTP(S) de contexto seguro, con un identificador al azar que
//! nunca se repite; el controlador lo decide el registro al crearse el documento.
//!
//! Los registros del perfil normal se guardan en disco (`store`) y cada particion y origen se lee
//! la primera vez que hace falta; los de incognito solo estan en memoria.

mod disk;
mod fetch;
pub(crate) mod navigate;
pub(crate) mod ports;
mod store;

pub use fetch::Asker;
pub(crate) use fetch::media_source;

use crate::cache::{INCOGNITO_QUOTA, SharedUsage};
use crate::frames::storage_access::storage_partition;
use crate::host::{DocContext, HostMsg, NetContext, PageEvent, PageOptions, PageState, Processes, SiteKey};
use crate::network::broker;
use rsm_idb::Client;
use rsm_idb::disk::Cipher;
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_net::cookies::SiteRule;
use rsm_protocol::{
    Bytes, CacheMode, Credentials, Destination, DocumentId, FrameId, NetErrorCode, PageId, RedirectMode, ReferrerPolicy, RequestId, RequestMode, ResponseKind,
    ToBrowser, ToRenderer, limits,
};
use rsm_sw::credits::Credits;
use rsm_sw::registry::{ClientInfo, ClientKind, FrameKind, Timeouts};
use rsm_sw::{Action, Caller, Fetched, Key, Registry, Script, ScriptAnswer, VerId, op, rules};
use rsm_url::{Origin, Site, Url};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Hilos de service worker en marcha a la vez (normal e incognito).
const MAX_RUNNING: usize = 32;
/// Scripts descargandose a la vez; los demas esperan en cola.
const MAX_FETCHING: usize = 16;
/// Grupo de red de sus descargas: no quita sitio a ninguna pestana.
const NET_GROUP: u64 = u64::MAX;
/// El hilo de un service worker es siempre el primer worker de su pagina oculta.
const THREAD: u32 = 1;
/// Cada cuanto se escribe en disco lo que cambio (como IndexedDB).
const FLUSH_EVERY: Duration = Duration::from_secs(1);

const DENIED: &str = "The user denied permission to use Service Worker.";

/// Lo que el navegador sabe de un documento que uso service workers, para correr los de su
/// particion.
#[derive(Clone)]
struct SiteInfo {
    top_site: Site,
    top_origin: Origin,
    address_space: rsm_net::AddressSpace,
}

struct Profile {
    reg: Registry,
    net: NetContext,
    sites: HashMap<Key, SiteInfo>,
    streams: HashMap<Client, Stream>,
    /// Claves ya leidas del disco.
    loaded: HashSet<Key>,
}

struct Hidden {
    incognito: bool,
    version: VerId,
    key: Key,
    script: Url,
}

/// A quien va una descarga.
enum Pending {
    /// Un trabajo del registro (registrar o actualizar).
    Job { incognito: bool, id: u64 },
    /// Un script que pide el hilo mientras se instala.
    Import { incognito: bool, version: VerId, url: String, page: PageId, request: RequestId },
}

/// El resultado de una descarga.
pub(crate) enum SwResponse {
    /// Cabecera y cuerpo entero.
    Whole(Box<(rsm_net::ResponseHead, Vec<u8>)>),
    /// Redirigida cuando no se puede (el script principal).
    Redirected,
    Failed,
}

#[derive(Default)]
pub(crate) struct ServiceWorkers {
    /// El cliente que tendra el documento de cada navegacion en curso.
    reserved: HashMap<navigate::Slot, navigate::Reserved>,
    /// Las peticiones del navegador (navegaciones y medios) con su evento vivo, por perfil
    /// (`true`, incognito) y numero de evento, con la version que las atiende.
    saved: BTreeMap<(bool, u64), (VerId, rsm_net::Request)>,
    /// Las precargas de navegacion en camino, hasta que el hilo pide la suya.
    preloads: BTreeMap<(bool, u64), (VerId, Url, rsm_net::Fetch)>,
    /// La navegacion de cada uno cuyo registro se comprueba al acabar de cargar: perfil, clave y URL.
    after_load: HashMap<navigate::Slot, Vec<(bool, Key, Url)>>,
    /// `[normal, incognito]`.
    profiles: [Option<Box<Profile>>; 2],
    hidden: HashMap<PageId, Hidden>,
    fetches: HashMap<u64, Pending>,
    queued: VecDeque<(u64, rsm_net::Client, rsm_net::Request)>,
    fetching: usize,
    next_fetch: u64,
    /// El disco del perfil normal; el de incognito no tiene.
    store: Option<disk::Disk>,
    last_flush: Option<Instant>,
    /// Peticiones de documentos en manos de un hilo, y el cuerpo que aun puede mandar cada una.
    intercepts: HashMap<u64, fetch::Intercept>,
    credits: Credits,
    /// Las opacas que pidieron los hilos, por si las dan de respuesta.
    pub(crate) parked: rsm_parked::Parked,
    /// Puertos de mensajes que esperan.
    pub(crate) parked_ports: ports::ParkedPorts,
}

impl ServiceWorkers {
    /// `page` es la pagina oculta de un service worker.
    pub(crate) fn is_hidden(&self, page: PageId) -> bool {
        self.hidden.contains_key(&page)
    }

    pub(crate) fn registry(&mut self, incognito: bool) -> Option<&mut Registry> {
        self.profiles[usize::from(incognito)].as_mut().map(|p| &mut p.reg)
    }

    /// El perfil de `net`, con lo guardado de `key` ya leido.
    fn profile(&mut self, net: &NetContext, timeouts: Timeouts, key: &Key, usage: SharedUsage) -> &mut Profile {
        let p = self.profiles[usize::from(net.incognito)].get_or_insert_with(|| {
            let mut reg = Registry::new();
            reg.set_timeouts(timeouts);
            let quota = if net.incognito { INCOGNITO_QUOTA.per_site } else { rsm_idb::Quota::default().per_origin };
            reg.set_room(Box::new(move |k, total| usage.sw_fits(k, total as u64, quota)));
            Box::new(Profile { reg, net: net.clone(), sites: HashMap::new(), streams: HashMap::new(), loaded: HashSet::new() })
        });
        if !net.incognito
            && let Some(store) = &self.store
            && p.loaded.insert(key.clone())
        {
            let asked = key.clone();
            let items = store.ask(move |s| s.load(&asked));
            p.reg.load(key, &items);
        }
        p
    }
}

/// Lo que se guarda del sitio de un documento.
fn site_of(c: &DocContext) -> SiteInfo {
    SiteInfo { top_site: c.top_site.clone(), top_origin: c.top_origin.clone(), address_space: c.address_space }
}

/// Las cookies y datos del sitio estan bloqueados, desde que se cargo o despues: ni registros ni
/// controlador.
pub(crate) fn blocked(p: &PageState, c: &DocContext) -> bool {
    let ruled = c.network_url().is_some_and(|u| u.host_str().is_some_and(|h| p.net.client.cookies().site_rule(h) == Some(SiteRule::Block)));
    p.data_blocked || ruled
}

impl Processes {
    /// Un mensaje de service workers de un documento (`ctx` 0) o del hilo de uno.
    pub(crate) fn on_service_worker(&mut self, host: u32, page: PageId, doc: DocumentId, ctx: u32, data: &[u8], out: &mut Vec<PageEvent>) {
        let Some(timeouts) = self.cfg.service_workers.clone() else {
            return self.violation(host, "service workers sin activar".into(), out);
        };
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        let hidden = self.sw.hidden.get(&page);
        if ctx != if hidden.is_some() { THREAD } else { 0 } {
            return self.violation(host, "service workers desde un hilo que no puede usarlos".into(), out);
        }
        if c.origin.is_opaque() || !c.origin.is_potentially_trustworthy() || !c.top_origin.is_potentially_trustworthy() {
            return self.violation(host, "service workers desde un origen opaco o un contexto no seguro".into(), out);
        }
        // La misma particion que IndexedDB, con la misma funcion.
        let (key, url, worker) = match hidden {
            Some(h) => (h.key.clone(), h.script.clone(), Some(h.version)),
            None => ((storage_partition(c, &p.net), c.origin.serialize()), c.network_url().unwrap_or_else(|| c.url.clone()), None),
        };
        let info = site_of(c);
        let (blocked, incognito, net) = (blocked(p, c), p.net.incognito, p.net.clone());
        let (csp, own) = (p.tree.csp.clone(), url.clone());
        let client = Client { host, page, doc, ctx };
        let usage = self.cache.usage(incognito);
        let profile = self.sw.profile(&net, timeouts, &key, usage);
        let Ok(items) = profile.streams.entry(client).or_default().push(data) else {
            return self.violation(host, "service workers: corriente mal formada".into(), out);
        };
        for it in items {
            let code = op::code(&it).unwrap_or(0);
            if op::is_answer(code) {
                let answered = if worker.is_some() { self.sw_answer(incognito, page, client, &it) } else { Err("respuesta a fetch sin ser un service worker") };
                match answered {
                    Ok(()) => continue,
                    Err(e) => return self.violation(host, e.into(), out),
                }
            }
            let req = it.list().and_then(|l| l.get(1)).and_then(Item::u32).unwrap_or(0);
            let promise = matches!(code, op::REGISTER | op::GET_REGISTRATION | op::GET_REGISTRATIONS | op::UNREGISTER | op::UPDATE | op::PRELOAD);
            // Sitio con los datos bloqueados: ni registra ni ve registros (`ready` no llega nunca).
            if blocked && (promise || code == op::READY) {
                if promise && op::check(&it).is_ok() {
                    self.sw_deliver(client, &op::error(req, "SecurityError", DENIED));
                }
                continue;
            }
            // La CSP de las cabeceras tambien aqui (`worker-src`).
            if code == op::REGISTER && op::check(&it).is_ok() {
                let script = it.list().and_then(|l| l.get(2)).and_then(op::text).and_then(|s| Url::parse(&s).ok());
                let lists = crate::csp::lists(&csp, Destination::Worker, Vec::new());
                if script.is_some_and(|s| !crate::csp::allowed(&lists, &s, &own)) {
                    let m = "Failed to register a ServiceWorker: the script violates the document's Content Security Policy.";
                    self.sw_deliver(client, &op::error(req, "SecurityError", m));
                    continue;
                }
            }
            let it = match self.sw_park_ports(page, doc, incognito, &key, it) {
                ports::Parking::Send(it) => it,
                ports::Parking::Full => continue,
                ports::Parking::Malformed => return self.violation(host, "service workers: puertos mal formados".into(), out),
            };
            let Some(profile) = self.sw.profiles[usize::from(incognito)].as_mut() else { return };
            if worker.is_none() {
                profile.sites.insert(key.clone(), info.clone());
            }
            let caller = Caller { client, key: &key, url: &url, secure: true, worker };
            if let Err(e) = profile.reg.handle(caller, &it) {
                return self.violation(host, e, out);
            }
        }
        self.sw_run(incognito);
    }

    /// Un mensaje del registro a un cliente.
    fn sw_deliver(&mut self, to: Client, it: &Item) {
        if self.pages.get(&to.page).is_none_or(|p| p.doc != to.doc || p.host != to.host) {
            return;
        }
        let mut bytes = Vec::new();
        frame(it, &mut bytes);
        for c in bytes.chunks(limits::MAX_SW_CHUNK) {
            self.send_page(to.page, ToRenderer::ServiceWorker { page: to.page, doc: to.doc, ctx: to.ctx, data: Bytes(c.to_vec()) });
        }
    }

    /// Hace lo que el registro pide.
    fn sw_run(&mut self, incognito: bool) {
        // Acotado: un arranque que falla puede pedir otro; lo que quede sale en la vuelta siguiente.
        for _ in 0..64 {
            let Some(reg) = self.sw.registry(incognito) else { return };
            let actions = reg.take_actions();
            if actions.is_empty() {
                return;
            }
            for a in actions {
                match a {
                    Action::Send(to, it) => self.sw_send_action(to, it),
                    Action::Start { version, key, script, module } => {
                        if self.sw_start(incognito, version, key, script, module).is_none()
                            && let Some(reg) = self.sw.registry(incognito)
                        {
                            reg.start_refused(version);
                        }
                    }
                    Action::Stop { version, .. } => {
                        let pages: Vec<PageId> =
                            self.sw.hidden.iter().filter(|(_, h)| h.incognito == incognito && h.version == version).map(|(&p, _)| p).collect();
                        for page in pages {
                            self.close_page(page);
                        }
                    }
                    Action::Fetch { id, key, url, referrer, main, no_cache } => {
                        self.sw_fetch_job(incognito, id, &key, (&url, &referrer), (main, no_cache));
                    }
                    Action::Unanswered { event, sent } => self.sw_unanswered(incognito, event, sent),
                    Action::Evict(c) => {
                        if self.pages.get(&c.page).is_some_and(|p| p.doc == c.doc) {
                            // La aplicacion la saca de la cache como si no se hubiera congelado.
                            self.deferred.push(PageEvent::Frozen { page: c.page, ok: false });
                        }
                    }
                }
            }
        }
    }

    /// Un documento nuevo, antes de que ejecute nada: si puede, es cliente y recibe su
    /// controlador. `pdf`: el visor, que no lo es. Despues se va el anterior de la pagina.
    pub(crate) fn sw_document(&mut self, page: PageId, pdf: bool) {
        if let Some(timeouts) = self.cfg.service_workers.clone().filter(|_| !pdf) {
            self.sw_add_client(page, timeouts);
        }
        let doc = self.pages.get(&page).map_or(0, |p| p.doc);
        self.sw_gone(|c| c.page == page && c.doc != doc);
        for incognito in [false, true] {
            self.sw_run(incognito);
        }
        self.sw_focus(page);
    }

    /// El worker `worker` del documento de `page`, con el script `url`, es cliente desde que pide
    /// su script: su controlador es el del registro de esa URL, como manda el estandar.
    fn sw_add_worker(&mut self, page: PageId, worker: u32, url: &Url) -> Option<Client> {
        let timeouts = self.cfg.service_workers.clone()?;
        let p = self.pages.get(&page)?;
        let c = p.ctx.as_ref()?;
        let secure = !c.origin.is_opaque() && c.origin.is_potentially_trustworthy() && c.top_origin.is_potentially_trustworthy();
        if !secure || !matches!(url.scheme(), "http" | "https") || blocked(p, c) {
            return None;
        }
        let key: Key = (storage_partition(c, &p.net), c.origin.serialize());
        let kind = if self.shared.is_hidden(page) { ClientKind::SharedWorker } else { ClientKind::Worker };
        let info = ClientInfo { id: crate::coord::client_id()?, url: url.clone(), kind, frame: FrameKind::None, secure, bypass: false };
        let client = Client { host: p.host, page, doc: p.doc, ctx: worker };
        let (site, net) = (site_of(c), p.net.clone());
        let usage = self.cache.usage(net.incognito);
        let profile = self.sw.profile(&net, timeouts, &key, usage);
        profile.sites.insert(key.clone(), site);
        let added = profile.reg.client_added(client, &key, info);
        self.sw_run(net.incognito);
        added.then_some(client)
    }

    fn sw_add_client(&mut self, page: PageId, timeouts: Timeouts) {
        let nested = self.is_frame_page(page);
        let opener = !nested && self.page_has_opener(page);
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        let secure = !c.origin.is_opaque() && c.origin.is_potentially_trustworthy() && c.top_origin.is_potentially_trustworthy();
        if !secure || !matches!(c.url.scheme(), "http" | "https") || blocked(p, c) {
            return;
        }
        let (url, client_host, client_doc) = (c.url.clone(), p.host, p.doc);
        // El que se reservo para su navegacion; sin generador del sistema no hay identificador que
        // valga: no es cliente.
        let reserved = self.sw_reserved(page, &url);
        let bypass = reserved.as_ref().is_some_and(|r| r.1);
        let Some(id) = reserved.map(|r| r.0).or_else(crate::coord::client_id) else { return };
        let Some(p) = self.pages.get(&page) else { return };
        let Some(c) = p.ctx.as_ref() else { return };
        let key: Key = (storage_partition(c, &p.net), c.origin.serialize());
        let frame = match (nested, opener) {
            (true, _) => FrameKind::Nested,
            (false, true) => FrameKind::Auxiliary,
            (false, false) => FrameKind::TopLevel,
        };
        let info = ClientInfo { id, url, kind: ClientKind::Window, frame, secure, bypass };
        let client = Client { host: client_host, page, doc: client_doc, ctx: 0 };
        let (site, net) = (site_of(c), p.net.clone());
        let usage = self.cache.usage(net.incognito);
        let profile = self.sw.profile(&net, timeouts, &key, usage);
        profile.sites.insert(key.clone(), site);
        profile.reg.client_added(client, &key, info);
        self.sw_run(net.incognito);
    }

    /// El foco y la visibilidad de los documentos de la pestana de `page`, para `WindowClient`.
    pub(crate) fn sw_focus(&mut self, page: PageId) {
        if self.cfg.service_workers.is_none() {
            return;
        }
        let top = self.top_of(page);
        let Some(t) = self.pages.get(&top) else { return };
        let (incognito, visible, front, focus) = (t.net.incognito, t.visible, !t.background_window, self.focus_page(top));
        let clients: Vec<(Client, bool)> = self
            .tab_pages(top)
            .iter()
            .filter_map(|&page| self.pages.get(&page).map(|p| (Client { host: p.host, page, doc: p.doc, ctx: 0 }, visible && front && page == focus)))
            .collect();
        if let Some(reg) = self.sw.registry(incognito) {
            for (c, focused) in clients {
                reg.client_focus(c, focused, visible);
            }
        }
    }

    /// El documento de `page` entra en la cache de atras/adelante o sale de ella.
    pub(crate) fn sw_cached(&mut self, page: PageId, cached: bool) {
        let Some(p) = self.pages.get(&page) else { return };
        let (client, incognito) = (Client { host: p.host, page, doc: p.doc, ctx: 0 }, p.net.incognito);
        if let Some(reg) = self.sw.registry(incognito) {
            reg.client_cached(client, cached);
            self.sw_run(incognito);
        }
    }

    /// El documento con el que el navegador trata al hilo (y sus descargas) de la particion `key`,
    /// con URL `url`.
    fn sw_context(&self, incognito: bool, key: &Key, url: &Url) -> Option<DocContext> {
        let info = self.sw.profiles[usize::from(incognito)].as_ref()?.sites.get(key)?;
        let origin = url.origin();
        // Sin particion (la suya es la de su propio sitio) es de primera parte, registrara quien
        // registrara.
        let own = Site::from_origin(&origin);
        let (top_site, top_origin) = if own.serialize() == key.0 { (own, origin.clone()) } else { (info.top_site.clone(), info.top_origin.clone()) };
        let policy = rsm_net::permissions_policy::Policy::top(&rsm_net::Headers::new(), &origin);
        Some(DocContext {
            url: url.clone(),
            origin,
            top_site,
            top_origin,
            address_space: info.address_space,
            isolation: Default::default(),
            policy,
            sandbox: 0,
        })
    }

    /// Arranca el hilo de una version en una pagina oculta. `None`: no se puede.
    fn sw_start(&mut self, incognito: bool, version: VerId, key: Key, script: Url, module: bool) -> Option<()> {
        if self.sw.hidden.len() >= MAX_RUNNING || !self.scripts.allows_in(&script, incognito) {
            return None;
        }
        let ctx = self.sw_context(incognito, &key, &script)?;
        let net = self.sw.profiles[usize::from(incognito)].as_ref()?.net.clone();
        if script.host_str().is_some_and(|h| net.client.cookies().site_rule(h) == Some(SiteRule::Block)) {
            return None;
        }
        let site = SiteKey::for_frame(&script, &ctx.top_site, incognito);
        let options = PageOptions { key: site, net: net.clone(), width: 1, height: 1, scale: 1.0, zoom: 1.0, visible: false };
        let page = self.create_page(options).ok()?;
        self.sw.hidden.insert(page, Hidden { incognito, version, key, script: script.clone() });
        let csp = self.sw.registry(incognito).map(|r| r.csp(version).to_vec()).unwrap_or_default();
        let doc = self.hidden_document(page, ctx, &net, crate::csp::document_headers(csp.iter().map(String::as_str)), Vec::new())?;
        let host = self.pages.get(&page)?.host;
        let start = self.sw.registry(incognito).and_then(|r| r.attached(version, Client { host, page, doc, ctx: THREAD }));
        let Some(start) = start else {
            self.close_page(page);
            return Some(());
        };
        let mut bytes = Vec::new();
        frame(&start, &mut bytes);
        self.send_page(page, ToRenderer::StartServiceWorker { page, doc, url: script.as_str().to_string(), module, start: Bytes(bytes) });
        Some(())
    }

    /// El documento vacio de una pagina oculta (la de un service worker o un `SharedWorker`), con la
    /// URL del script y la CSP `csp`. La pagina ya esta apuntada como oculta. Devuelve su numero.
    pub(crate) fn hidden_document(
        &mut self,
        page: PageId,
        ctx: DocContext,
        net: &NetContext,
        csp: Vec<String>,
        headers: Vec<(String, String)>,
    ) -> Option<DocumentId> {
        let doc = self.next_doc;
        self.next_doc += 1;
        self.set_csp(page, csp);
        let mut context = self.scripts.context(page, doc, &ctx, net, String::new(), 1);
        let url = ctx.url.as_str().to_string();
        if let ToRenderer::ScriptContext { agent, .. } = &mut context {
            *agent = doc;
        }
        let p = self.pages.get_mut(&page)?;
        (p.doc, p.ctx) = (doc, Some(ctx));
        let host = p.host;
        self.update_priority(host);
        self.send_page(page, context);
        let response = rsm_protocol::ResponseHead {
            url,
            status: 200,
            status_text: "OK".into(),
            content_type: "text/html; charset=utf-8".into(),
            headers,
            kind: ResponseKind::Basic,
            redirected: false,
        };
        self.send_page(page, ToRenderer::LoadDocument { page, doc, response, secure_context: true });
        self.send_page(page, ToRenderer::DocumentEnd { page, doc, error: None });
        Some(doc)
    }

    /// Descarga un script para un trabajo del registro: el principal (`main`) o uno importado.
    fn sw_fetch_job(&mut self, incognito: bool, id: u64, key: &Key, (url, referrer): (&Url, &Url), (main, no_cache): (bool, bool)) {
        let (mode, credentials, redirect, destination) = if main {
            (RequestMode::SameOrigin, Credentials::SameOrigin, RedirectMode::Error, Destination::Worker)
        } else {
            (RequestMode::NoCors, Credentials::Include, RedirectMode::Follow, Destination::Script)
        };
        let request = self.sw_context(incognito, key, referrer).and_then(|ctx| {
            let cache = if no_cache { CacheMode::NoCache } else { CacheMode::Default };
            let url = url.as_str();
            broker::build_request(&ctx, url, "GET", &[], None, destination, mode, credentials, cache, redirect, ReferrerPolicy::Default).ok()
        });
        match request {
            Some(mut r) => {
                if main {
                    r.headers.append("service-worker", "script");
                }
                self.sw_fetch(incognito, Pending::Job { incognito, id }, r);
            }
            None => {
                if let Some(reg) = self.sw.registry(incognito) {
                    reg.fetched(id, None);
                }
            }
        }
    }

    fn sw_fetch(&mut self, incognito: bool, pending: Pending, mut request: rsm_net::Request) {
        let Some(client) = self.sw.profiles[usize::from(incognito)].as_ref().map(|p| p.net.client.clone()) else { return };
        request.timeout = Some(Duration::from_secs(300));
        self.sw.next_fetch += 1;
        let token = self.sw.next_fetch;
        self.sw.fetches.insert(token, pending);
        self.sw.queued.push_back((token, client, request));
        self.sw_fetch_queued();
    }

    fn sw_fetch_queued(&mut self) {
        while self.sw.fetching < MAX_FETCHING {
            let Some((token, client, request)) = self.sw.queued.pop_front() else { return };
            let fetch = client.fetch_for(NET_GROUP, request);
            let inbox = self.inbox.clone();
            self.sw.fetching += 1;
            let spawned = std::thread::Builder::new().name("rsm-sw-fetch".into()).stack_size(256 << 10).spawn(move || {
                let (mut head, mut body, mut done, mut redirected) = (None, Vec::new(), false, false);
                for ev in fetch {
                    match ev {
                        rsm_net::Event::Head(h) => head = Some(*h),
                        rsm_net::Event::Data(d) if body.len() + d.len() <= rsm_sw::registry::MAX_SCRIPT_BYTES => body.extend_from_slice(&d),
                        rsm_net::Event::Progress { .. } => {}
                        rsm_net::Event::Done { .. } => {
                            done = true;
                            break;
                        }
                        rsm_net::Event::Error(rsm_net::NetError::RedirectNotAllowed) => {
                            redirected = true;
                            break;
                        }
                        // Error, o mas grande de lo que se admite.
                        _ => break,
                    }
                }
                let result = match head.filter(|_| done) {
                    Some(h) => SwResponse::Whole(Box::new((h, body))),
                    None if redirected => SwResponse::Redirected,
                    None => SwResponse::Failed,
                };
                inbox.push(HostMsg::SwFetched { token, result });
            });
            if spawned.is_err() {
                self.sw_fetched(token, SwResponse::Failed);
            }
        }
    }

    /// Termino una descarga de [`Self::sw_fetch`].
    pub(crate) fn sw_fetched(&mut self, token: u64, result: SwResponse) {
        self.sw.fetching = self.sw.fetching.saturating_sub(1);
        let fetched = match result {
            SwResponse::Whole(r) => {
                let (h, body) = *r;
                Some(Fetched {
                    status: h.status,
                    content_type: h.headers.get("content-type").unwrap_or("").to_string(),
                    allowed: h.headers.get("service-worker-allowed").map(str::to_string),
                    csp: h.headers.get_all("content-security-policy").map(str::to_string).collect(),
                    body,
                    from_cache: h.from_cache,
                    info: Some(navigate::connection_item(h.address_space, h.security.tls.as_ref())),
                })
            }
            // El registro lo distingue por el estado.
            SwResponse::Redirected => {
                let (content_type, csp, body) = (String::new(), Vec::new(), Vec::new());
                Some(Fetched { status: 302, content_type, allowed: None, csp, body, from_cache: false, info: None })
            }
            SwResponse::Failed => None,
        };
        match self.sw.fetches.remove(&token) {
            Some(Pending::Job { incognito, id }) => {
                if let Some(reg) = self.sw.registry(incognito) {
                    reg.fetched(id, fetched);
                    self.sw_run(incognito);
                }
            }
            Some(Pending::Import { incognito, version, url, page, request }) => {
                let script = fetched.filter(|f| (200..300).contains(&f.status) && rules::is_js_mime(&f.content_type)).map(|f| Script {
                    info: None,
                    url,
                    content_type: f.content_type,
                    body: Arc::new(f.body),
                    csp: Vec::new(),
                });
                let script = script.filter(|s| self.sw.registry(incognito).is_some_and(|r| r.store_script(version, s.clone())));
                self.sw_script_reply(page, request, script);
            }
            None => {}
        }
        self.sw_fetch_queued();
    }

    /// La respuesta a una peticion de script del hilo (`None`: error de red).
    fn sw_script_reply(&mut self, page: PageId, request: RequestId, script: Option<Script>) {
        let Some(s) = script else {
            self.send_page(page, ToRenderer::NetEnd { page, request, error: Some(NetErrorCode::Failed), body: None });
            return;
        };
        let head = rsm_protocol::ResponseHead {
            url: s.url,
            status: 200,
            status_text: "OK".into(),
            content_type: s.content_type.chars().take(1024).collect(),
            headers: crate::csp::renderer_headers(s.csp.iter().map(|v| ("content-security-policy", v.as_str()))),
            kind: ResponseKind::Basic,
            redirected: false,
        };
        self.send_page(page, ToRenderer::NetResponse { page, request, head, timing: Box::new(crate::timing::no_timing()) });
        for c in s.body.chunks(limits::MAX_DATA_CHUNK) {
            self.send_page(page, ToRenderer::NetData { page, request, data: Bytes(c.to_vec()) });
        }
        let len = s.body.len() as u64;
        let body = rsm_protocol::BodyTiming { response_end: 0, transfer_size: 0, encoded_body_size: len, decoded_body_size: len };
        self.send_page(page, ToRenderer::NetEnd { page, request, error: None, body: Some(body) });
    }

    /// Lo que manda una pagina oculta: solo lo que un service worker necesita, y sus scripts se
    /// los da el registro. `None`: atendido (o descartado).
    pub(crate) fn sw_hidden_message(&mut self, page: PageId, m: ToBrowser) -> Option<ToBrowser> {
        use ToBrowser as B;
        let Some(h) = self.sw.hidden.get(&page) else { return Some(m) };
        let (incognito, version) = (h.incognito, h.version);
        match &m {
            B::Fetch { request, url, method, destination, mode, credentials, csp_src, worker: THREAD, .. } => {
                if method != "GET" || !matches!(destination, Destination::Script | Destination::Worker) {
                    return Some(m);
                }
                let request = *request;
                let url = Url::parse(url).map(|u| u.without_fragment()).ok();
                let answer = url.as_ref().and_then(|u| Some(self.sw.registry(incognito)?.script(version, u.as_str())));
                match (answer, url) {
                    (Some(ScriptAnswer::Stored(s)), _) => self.sw_script_reply(page, request, Some(s)),
                    (Some(ScriptAnswer::Fetch { no_cache }), Some(url)) => {
                        let (mode, credentials, destination, csp_src) = (*mode, *credentials, *destination, csp_src.clone());
                        // Lo que se descarga aun no cuenta en el registro: se acota aqui.
                        let waiting = self.sw.fetches.values().filter(|p| matches!(p, Pending::Import { page: q, .. } if *q == page)).count();
                        let outgoing = (waiting < rsm_sw::registry::MAX_SCRIPTS)
                            .then(|| self.sw_import_request(page, &url, (mode, credentials, destination), no_cache, csp_src));
                        match outgoing.flatten() {
                            Some(r) => {
                                let pending = Pending::Import { incognito, version, url: url.as_str().to_string(), page, request };
                                self.sw_fetch(incognito, pending, r);
                            }
                            None => self.sw_script_reply(page, request, None),
                        }
                    }
                    _ => self.sw_script_reply(page, request, None),
                }
                None
            }
            B::CancelFetch { .. }
            | B::UploadChunk { .. }
            | B::NetRead { .. }
            | B::Idb { .. }
            | B::Cache { .. }
            | B::Broadcast { .. }
            | B::Locks { .. }
            | B::CoordGone { .. }
            | B::ServiceWorker { .. }
            // Los puertos que se le dieron (ver `ports`).
            | B::PortMessage { .. }
            | B::PortClose { .. }
            | B::WsOpen { .. }
            | B::WsSend { .. }
            | B::WsClose { .. }
            | B::WsAbort { .. }
            | B::Console { .. } => Some(m),
            _ => None,
        }
    }

    /// La peticion de un script importado, con la CSP del script principal.
    fn sw_import_request(
        &self,
        page: PageId,
        url: &Url,
        (mode, credentials, destination): (RequestMode, Credentials, Destination),
        no_cache: bool,
        csp_src: Vec<Vec<String>>,
    ) -> Option<rsm_net::Request> {
        let p = self.pages.get(&page)?;
        let ctx = p.ctx.as_ref()?;
        let lists = crate::csp::lists(&p.tree.csp, destination, csp_src);
        if !crate::csp::allowed(&lists, url, &ctx.url) {
            return None;
        }
        let cache = if no_cache { CacheMode::NoCache } else { CacheMode::Default };
        let url = url.as_str();
        let redirect = RedirectMode::Follow;
        let mut r = broker::build_request(ctx, url, "GET", &[], None, destination, mode, credentials, cache, redirect, ReferrerPolicy::Default).ok()?;
        if !lists.is_empty() {
            r.redirect_check = Some(crate::csp::redirect_check(lists, ctx.url.clone(), Arc::new(Mutex::new(None))));
        }
        Some(r)
    }

    /// Se van clientes (un documento que cambia, una pagina que se cierra).
    pub(crate) fn sw_gone(&mut self, gone: impl Fn(&Client) -> bool) {
        for p in self.sw.profiles.iter_mut().flatten() {
            p.streams.retain(|c, _| !gone(c));
            p.reg.client_gone(&gone);
        }
    }

    /// Se va un worker.
    pub(crate) fn sw_worker_gone(&mut self, worker: Client) {
        self.sw_gone(|c| *c == worker);
        for incognito in [false, true] {
            self.sw_run(incognito);
        }
    }

    /// Cae un renderer: sus paginas ocultas no son de nadie mas y se van sin aviso.
    pub(crate) fn sw_host_gone(&mut self, host: u32) {
        let pages: Vec<PageId> = self.sw.hidden.keys().copied().filter(|p| self.pages.get(p).is_some_and(|x| x.host == host)).collect();
        for page in pages {
            self.sw_forget_hidden(page);
            self.ports.forget(page);
            self.pages.remove(&page);
        }
        self.sw_gone(|c| c.host == host);
    }

    /// Una pagina se va: si era la de un hilo, deja de estar.
    pub(crate) fn sw_page_gone(&mut self, page: PageId) {
        self.sw_forget_hidden(page);
        self.sw_gone(|c| c.page == page);
    }

    /// La pagina oculta `page` deja de serlo, con lo que tenia guardado.
    fn sw_forget_hidden(&mut self, page: PageId) {
        if self.sw.hidden.remove(&page).is_some() {
            self.sw.parked.drop_page(page);
        }
    }

    /// Plazos (arranque, eventos, inactividad) y lo que haya quedado por hacer.
    pub(crate) fn sw_tick(&mut self) {
        let now = Instant::now();
        for incognito in [false, true] {
            let Some(reg) = self.sw.registry(incognito) else { continue };
            reg.tick(now);
            self.sw_run(incognito);
        }
        // Aqui, que no hay acciones a medio atender.
        self.sw_sweep_ports();
        // Lo que cambio va a disco como mucho cada segundo, como IndexedDB.
        if self.sw.last_flush.is_none_or(|t| now.saturating_duration_since(t) >= FLUSH_EVERY) {
            self.write_service_workers();
        }
    }

    /// El perfil normal guarda sus registros en `dir` (sellados si `encrypt`). La carpeta se crea
    /// con el primero. Sin la opcion y sin nada de antes no hay disco que atender.
    pub fn open_service_workers(&mut self, dir: &Path, encrypt: bool) {
        if self.cfg.service_workers.is_none() && !dir.exists() {
            return;
        }
        let cipher: Option<Arc<dyn Cipher>> = if encrypt { Some(Arc::new(store::Dpapi)) } else { None };
        let usage = self.cache.usage(false);
        self.sw.store = disk::Disk::open(dir, cipher, move |store| {
            for (key, size, _) in store.listing() {
                usage.set_sw(key, size);
            }
        });
    }

    /// Guarda lo que cambio de los registros y apunta lo que ocupan, y espera a que este en disco.
    pub fn flush_service_workers(&mut self) {
        self.write_service_workers();
        self.sync_service_workers();
    }

    fn sync_service_workers(&self) {
        if let Some(store) = &self.sw.store {
            store.sync();
        }
    }

    /// Como [`Self::flush_service_workers`], sin esperar al disco.
    fn write_service_workers(&mut self) {
        if let Some(store) = &self.sw.store {
            // Los borrados que el sistema no dejo hacer.
            store.post(|s| {
                if s.erasing() {
                    s.retry();
                }
            });
        }
        for incognito in [false, true] {
            let Some(p) = self.sw.profiles[usize::from(incognito)].as_mut().filter(|p| p.reg.is_dirty()) else { continue };
            let usage = self.cache.usage(incognito);
            for (key, items) in p.reg.take_dirty() {
                usage.set_sw(&key, items.iter().map(Item::size).sum::<usize>() as u64);
                if let Some(store) = self.sw.store.as_ref().filter(|_| !incognito) {
                    store.post(move |s| s.save(&key, &items));
                }
            }
            self.sw.last_flush = Some(Instant::now());
        }
    }

    /// El navegador termina: se escribe lo pendiente y se olvida todo menos donde esta el disco.
    pub(crate) fn sw_shutdown(&mut self) {
        self.flush_service_workers();
        let store = self.sw.store.take();
        self.sw = ServiceWorkers { store, ..Default::default() };
    }

    /// Se cierra el perfil de incognito: sus registros y sus hilos se olvidan.
    pub(crate) fn sw_close_incognito(&mut self) {
        self.sw.profiles[1] = None;
        // Sin su registro nadie las contestaria: al soltarlas, error de red.
        self.sw.intercepts.retain(|key, _| key & 1 == 0);
        self.sw.saved.retain(|key, _| !key.0);
        self.sw.preloads.retain(|key, _| !key.0);
        self.sw.reserved.retain(|_, r| !r.incognito);
        self.sw.after_load.values_mut().for_each(|v| v.retain(|u| !u.0));
        let pages: Vec<PageId> = self.sw.hidden.iter().filter(|(_, h)| h.incognito).map(|(&p, _)| p).collect();
        for page in pages {
            self.close_page(page);
        }
    }

    /// Olvida los registros de las particiones y origenes que cumplen `pred`, en memoria y en
    /// disco, y para sus hilos: al borrar los datos de un sitio, al bloquearlo y con «borrar al
    /// cerrar», como IndexedDB y la Cache API.
    pub fn clear_service_workers(&mut self, incognito: bool, pred: impl Fn(&str, &str) -> bool) {
        // Los `SharedWorker` de esos sitios se cierran con ellos.
        self.shared_clear(incognito, &pred);
        self.sw_clear(incognito, |key| pred(&key.0, &key.1));
        // Lo que se pide borrar esta borrado al volver.
        self.sync_service_workers();
    }

    /// «Borrar este sitio»: lo guardado de `key` (particion, origen) en IndexedDB, Cache Storage y
    /// service workers, se pueda leer o no: sus archivos se reconocen por el nombre.
    pub fn forget_origin(&mut self, incognito: bool, key: (String, String)) {
        self.clear_service_workers(incognito, |partition, origin| partition == key.0 && origin == key.1);
        if let Some(store) = self.sw.store.as_ref().filter(|_| !incognito) {
            let gone = key.clone();
            store.post(move |s| s.remove(&gone));
            store.sync();
        }
        self.idb.forget(incognito, &key);
        self.cache.forget(incognito, key);
    }

    /// «Borrar datos de navegacion» por periodo: las particiones y origenes escritos desde `since`
    /// (segundos desde 1970). En incognito no hay fechas y se van todos.
    pub fn clear_service_workers_since(&mut self, incognito: bool, since: i64) {
        // Lo pendiente de escribir es de ahora.
        self.write_service_workers();
        let older: HashSet<Key> = match &self.sw.store {
            Some(s) if !incognito => s.ask(move |s| s.older(since)),
            _ => HashSet::new(),
        };
        self.sw_clear(incognito, |key| !older.contains(key));
        self.sync_service_workers();
    }

    fn sw_clear(&mut self, incognito: bool, pred: impl Fn(&Key) -> bool) {
        // Tambien lo que esta en disco y aun no se ha leido.
        if let Some(store) = self.sw.store.as_ref().filter(|_| !incognito) {
            // `pred` se pregunta aqui: en el hilo del disco solo se mira la respuesta.
            let gone: HashSet<Key> = store.ask(|s| s.keys()).into_iter().filter(|k| pred(k)).collect();
            let usage = self.cache.usage(incognito);
            store.post(move |s| {
                s.clear_hidden(|k| gone.contains(k));
                let listed: Vec<Key> = s.listing().map(|x| x.0).filter(|k| gone.contains(k)).cloned().collect();
                for key in listed {
                    s.remove(&key);
                    usage.set_sw(&key, 0);
                }
            });
        }
        if let Some(p) = self.sw.profiles[usize::from(incognito)].as_mut() {
            p.reg.clear(&pred);
            p.sites.retain(|key, _| !pred(key));
            self.sw_run(incognito);
            self.write_service_workers();
        }
    }

    /// Registros que hay en un perfil, de lo leido (diagnostico y pruebas).
    #[doc(hidden)]
    pub fn service_worker_registrations(&self, incognito: bool) -> usize {
        self.sw.profiles[usize::from(incognito)].as_ref().map_or(0, |p| p.reg.len())
    }

    /// Hilos de service worker en marcha (diagnostico y pruebas).
    #[doc(hidden)]
    pub fn service_worker_threads(&self) -> usize {
        self.sw.hidden.len()
    }
}
