//! Las navegaciones con service workers: quien responde se decide antes de que haya documento, en
//! cada salto y por el ambito de la URL, y el documento que llegue es el cliente reservado.
//!
//! La red no sigue las redirecciones: cada una llega con la peticion que la seguiria
//! ([`Request::stepwise`]) y la navegacion vuelve a pasar por aqui. El navegador solo sigue una
//! `Location` que haya visto en la red o la de una respuesta que el script construyo.
//!
//! El documento servido por el hilo tiene la URL pedida y el espacio de direcciones y el
//! certificado de la conexion que trajo el script de la version: es de quien salio lo que se ve.

use super::fetch::{self, Intercept};
use super::*;
use crate::frames::storage_access::partition_of;
use rsm_net::{AddressSpace, CacheMode, CertificateInfo, ConnectionInfo, Fetch, Headers, Method, Mode, RedirectMode, Request, ResponseHead, TlsVersion};
use rsm_protocol::LoadState;

/// Registros que una navegacion deja por comprobar como mucho (los saltos de sus redirecciones).
const MAX_CHECKS: usize = 20;

/// De quien es una navegacion: su documento sera el cliente reservado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Slot {
    Tab(u64),
    Frame(FrameId),
}

/// El cliente que tendra el documento de una navegacion.
pub(super) struct Reserved {
    pub(super) incognito: bool,
    url: Url,
    id: String,
    /// Recarga forzada: nace sin controlador.
    bypass: bool,
}

impl Processes {
    /// La respuesta a la navegacion de la pestana `tab`, con perfil `net`.
    pub fn fetch_tab(&mut self, tab: u64, net: &NetContext, request: Request) -> Fetch {
        self.sw_navigate(Slot::Tab(tab), net, None, request)
    }

    /// La respuesta a la navegacion del marco `frame` de la pestana `top`. Un marco aislado sin su
    /// origen no es cliente de ningun service worker.
    pub(super) fn sw_fetch_frame(&mut self, top: PageId, frame: FrameId, client: &rsm_net::Client, request: Request) -> Fetch {
        let found = self.frame_loading(frame).filter(|(_, _, isolated)| !isolated).and_then(|(parent, ..)| {
            let p = self.pages.get(&parent)?;
            let c = p.ctx.as_ref()?;
            Some((p.net.clone(), (c.top_site.clone(), c.top_origin.clone())))
        });
        match found {
            Some((net, above)) => self.sw_navigate(Slot::Frame(frame), &net, Some(above), request),
            None => client.fetch_for(u64::from(top), request),
        }
    }

    /// `above`: el sitio y el origen de nivel superior de un marco; `None` en una pestana.
    fn sw_navigate(&mut self, slot: Slot, net: &NetContext, above: Option<(Site, Origin)>, mut request: Request) -> Fetch {
        // Lo de una pestana no cuenta en el cupo de ninguna.
        let group = match slot {
            Slot::Tab(_) => None,
            Slot::Frame(f) => self.frame_loading(f).map(|(_, top, _)| u64::from(top)),
        };
        let client = net.client.clone();
        let send = |r: Request| match group {
            Some(g) => client.fetch_for(g, r),
            None => client.fetch(r),
        };
        self.sw.reserved.remove(&slot);
        let Some(timeouts) = self.cfg.service_workers.clone() else { return send(request) };
        if !fetch::interceptable(&request) {
            // Tambien lo de fuera de su alcance redirige: cada salto vuelve a pasar por aqui.
            request.stepwise = true;
            return send(request);
        }
        request.stepwise = true;
        let origin = request.url.origin();
        let (top_site, top_origin) = above.unwrap_or_else(|| (Site::from_url(&request.url), origin.clone()));
        let blocked = request.url.host_str().is_some_and(|h| client.cookies().site_rule(h) == Some(SiteRule::Block));
        if blocked || !top_origin.is_potentially_trustworthy() {
            return send(request);
        }
        let key: Key = (partition_of(&origin, &top_site, net), origin.serialize());
        let bypass = request.cache == CacheMode::Reload;
        let usage = self.cache.usage(net.incognito);
        let profile = self.sw.profile(net, timeouts, &key, usage);
        let version = profile.reg.navigation_version(&key, &request.url).filter(|_| !bypass);
        // La atiende la version de ahora; si hay otra nueva se mira cuando su documento haya
        // cargado, para no competir con el (como Chrome, que la retrasa).
        if profile.reg.covers(&key, &request.url) {
            // Cada salto de una redireccion tiene el suyo; las redirecciones estan acotadas.
            let checks = self.sw.after_load.entry(slot).or_default();
            if checks.len() < MAX_CHECKS {
                checks.push((net.incognito, key.clone(), request.url.clone()));
            }
        }
        // Sin generador del sistema no hay identificador que valga.
        let Some(id) = crate::coord::client_id().filter(|_| bypass || version.is_some()) else { return send(request) };
        self.sw.reserved.insert(slot, Reserved { incognito: net.incognito, url: request.url.without_fragment(), id: id.clone(), bypass });
        let Some(version) = version else { return send(request) };
        // Sin memoria para darle el cuerpo, a la red.
        let Some(item) = fetch::request_item(&request, &client) else { return send(request) };
        let Some(profile) = self.sw.profiles[usize::from(net.incognito)].as_mut() else { return send(request) };
        let (address_space, _) = connection_of(profile.reg.script_info(version));
        profile.sites.entry(key).or_insert(SiteInfo { top_site, top_origin, address_space });
        let preload = profile.reg.navigation_preload(version).filter(|_| request.method == Method::Get).map(str::to_string);
        let event = profile.reg.dispatch_navigation(version, &id, item, preload.is_some());
        // Para su `fetch(event.request)`, mientras el evento viva.
        self.sw.saved.insert((net.incognito, event), (version, request.clone()));
        if let Some(value) = preload {
            // La precarga sale ya, sin esperar a que el hilo arranque.
            let mut early = request.clone();
            early.headers.set(op::PRELOAD_HEADER, &value);
            (early.redirect, early.stepwise) = (RedirectMode::Manual, false);
            let fetch = match group {
                Some(group) => client.fetch_for(group, early),
                None => client.fetch(early),
            };
            self.sw.preloads.insert((net.incognito, event), (version, request.url.clone(), fetch));
        }
        // El que lee es el navegador, no un renderer.
        self.sw_await((net.incognito, event, version), (0, group, client), request)
    }

    /// Cuantas navegaciones se recuerdan: clientes reservados sin documento y peticiones que un
    /// hilo aun puede pedir. Para las pruebas y el diagnostico.
    pub fn remembered_navigations(&self) -> (usize, usize) {
        (self.sw.reserved.len(), self.sw.saved.len())
    }

    /// El documento de `page` cambio de estado de carga; lo que se avisa de ello.
    pub(crate) fn sw_load_state(&mut self, page: PageId, state: LoadState, progress: f32) -> PageEvent {
        if matches!(state, LoadState::Complete | LoadState::Failed)
            && let Some(tab) = self.tab_of(page)
        {
            self.sw_loaded(Slot::Tab(tab));
        }
        PageEvent::LoadState { page, state, progress }
    }

    /// El documento de `slot` termino de cargar (o su carga fallo): toca comprobar si hay version
    /// nueva de los service workers de la navegacion que lo trajo.
    pub(crate) fn sw_loaded(&mut self, slot: Slot) {
        for (incognito, key, url) in self.sw.after_load.remove(&slot).unwrap_or_default() {
            let Some(reg) = self.sw.registry(incognito) else { continue };
            reg.soft_update(&key, &url);
            self.sw_run(incognito);
        }
    }

    /// El cliente reservado para el documento de `page`, con URL `url`: su identificador y si nace
    /// sin controlador.
    pub(super) fn sw_reserved(&mut self, page: PageId, url: &Url) -> Option<(String, bool)> {
        let slot = match self.frame_of(page) {
            Some((id, _)) => Slot::Frame(id),
            None => Slot::Tab(self.tab_of(page)?),
        };
        let r = self.sw.reserved.remove(&slot).filter(|r| r.url == url.without_fragment())?;
        Some((r.id, r.bypass))
    }

    /// La respuesta del hilo a una navegacion que no es una redireccion: la cabecera que le falta
    /// a la que sale del script.
    pub(super) fn sw_document_head(&mut self, head: &mut ResponseHead, incognito: bool, version: VerId, request: &Request) {
        let info = self.sw.registry(incognito).and_then(|r| r.script_info(version).cloned());
        let (address_space, tls) = connection_of(info.as_ref());
        head.url_list = request.url_list();
        head.posted = request.method == Method::Post;
        head.address_space = address_space;
        head.security.tls = tls.filter(|_| head.url.scheme() == "https");
    }
}

impl ServiceWorkers {
    /// El `fetch(event.request)` desde el hilo de `page` de una peticion del navegador, que es
    /// `asked` (`navigate`: en ese modo) con la cabecera `Range` `range`: sale la que hizo el navegador, con su iniciador,
    /// sus cookies y sus cabeceras; la redireccion de una navegacion se entrega sin seguirla. Cada
    /// una vale una vez y mientras viva su evento; lo demas que pida el hilo es suyo.
    pub(crate) fn saved_request(&mut self, page: PageId, asked: &Request, navigate: bool, range: Option<&str>) -> Option<Request> {
        // De lo que no es navegacion solo se guardan medios, que piden siempre un rango.
        if !navigate && range.is_none() {
            return None;
        }
        let h = self.hidden.get(&page)?;
        let (incognito, version) = (h.incognito, h.version);
        let registry = &self.profiles[usize::from(incognito)].as_ref()?.reg;
        let url = asked.url.without_fragment();
        // La del evento mas antiguo que el hilo ya tiene: es el orden en que le llegaron.
        let (&key, _) = self.saved.iter().find(|&(&(i, event), (v, r))| {
            let same = r.method == asked.method && r.url.without_fragment() == url && (r.mode == Mode::Navigate) == navigate;
            let same = same && (navigate || (r.mode == asked.mode && r.headers.get("range") == range));
            i == incognito && *v == version && same && registry.fetch_worker(version, event).is_some()
        })?;
        let (_, mut r) = self.saved.remove(&key)?;
        if r.mode == Mode::Navigate {
            (r.redirect, r.stepwise) = (RedirectMode::Manual, false);
        }
        Some(r)
    }

    /// De lo que pide el hilo de `page`, sin las cabeceras que se le ensenaron y que no son
    /// seguras para CORS: las vuelve a poner la red, y dejadas pedirian un preflight (como en
    /// Chrome, un script no cambia su `user-agent`).
    pub(crate) fn unshow(&self, page: PageId, mut headers: Vec<(String, String)>) -> Vec<(String, String)> {
        if self.hidden.contains_key(&page) {
            headers.retain(|h| !h.0.eq_ignore_ascii_case("user-agent") && !h.0.eq_ignore_ascii_case("upgrade-insecure-requests"));
        }
        headers
    }

    /// La precarga de navegacion a `url` que espera al hilo de `page`: es suya una vez.
    pub(crate) fn take_preload(&mut self, page: PageId, url: &Url) -> Option<Fetch> {
        let h = self.hidden.get(&page)?;
        let (incognito, version) = (h.incognito, h.version);
        let url = url.without_fragment();
        let key = *self.preloads.iter().find(|(key, (v, of, _))| key.0 == incognito && *v == version && of.without_fragment() == url)?.0;
        Some(self.preloads.remove(&key)?.2)
    }

    /// La precarga que recoge la peticion marcada del hilo de `page`. No es una peticion del
    /// worker (su `connect-src` no la mira), y solo vale si la precarga existe.
    pub(crate) fn early_preload(&mut self, page: PageId, mode: rsm_protocol::RequestMode, headers: &[(String, String)], url: &str) -> Option<Fetch> {
        if mode != rsm_protocol::RequestMode::Navigate || !headers.iter().any(|h| h.0.eq_ignore_ascii_case(op::PRELOAD_HEADER)) {
            return None;
        }
        self.take_preload(page, &Url::parse(url).ok()?)
    }

    /// El evento `event` acabo o nadie espera ya su respuesta: lo guardado para el se suelta, y
    /// una precarga sin pedir se corta.
    pub(super) fn forget_event(&mut self, incognito: bool, event: u64) {
        self.saved.remove(&(incognito, event));
        self.preloads.remove(&(incognito, event));
    }

    /// La pestana `tab` se cerro o el marco `frame` ya no existe: sin documento que reservar.
    pub(crate) fn forget_reserved(&mut self, slot: Slot) {
        self.reserved.remove(&slot);
        self.after_load.remove(&slot);
    }
}

/// Una redireccion que la navegacion sigue: la red aplica las reglas de la cadena a esta
/// respuesta, sin volver a pedir nada de ella.
pub(super) fn redirect<'a>(i: Intercept, mut request: Request, status: u16, headers: impl Iterator<Item = (&'a str, &'a str)>) {
    let mut only = Headers::new();
    for (n, v) in headers {
        if n.eq_ignore_ascii_case("location") || n.eq_ignore_ascii_case("referrer-policy") {
            only.append(n, v);
        }
    }
    request.answered = Some((status, only));
    i.fall_back(request);
}

/// Lo que se apunta con el script de una version de la conexion que lo trajo.
pub(super) fn connection_item(address_space: AddressSpace, tls: Option<&ConnectionInfo>) -> Item {
    let space = match address_space {
        AddressSpace::Local => 0,
        AddressSpace::Private => 1,
        AddressSpace::Public => 2,
    };
    let tls = tls.map_or(Item::Null, |t| {
        let version = match t.version {
            TlsVersion::Tls12 => 12,
            TlsVersion::Tls13 => 13,
            TlsVersion::Other(v) => v,
        };
        let cert = |c: &CertificateInfo| {
            Item::List(vec![
                Item::str(&c.subject),
                Item::str(&c.issuer),
                Item::Num(c.not_before as f64),
                Item::Num(c.not_after as f64),
                Item::str(&c.serial_hex),
                Item::Bytes(c.sha256.to_vec()),
                Item::List(c.dns_names.iter().map(|n| Item::str(n)).collect()),
                Item::Bytes(c.der.clone()),
            ])
        };
        let alpn = t.alpn.clone().map_or(Item::Null, Item::Bytes);
        let chain = Item::List(t.chain.iter().map(cert).collect());
        Item::List(vec![Item::Num(f64::from(version)), Item::str(&t.cipher_suite), alpn, Item::Bool(t.revocation_checked), chain])
    });
    Item::List(vec![Item::Num(f64::from(space)), tls])
}

/// Lo apuntado. Sin nada que valga: publico y sin certificado.
pub(super) fn connection_of(info: Option<&Item>) -> (AddressSpace, Option<ConnectionInfo>) {
    let l = info.and_then(Item::list).unwrap_or(&[]);
    let space = match l.first().and_then(Item::u32) {
        Some(0) => AddressSpace::Local,
        Some(1) => AddressSpace::Private,
        _ => AddressSpace::Public,
    };
    (space, l.get(1).and_then(tls_of))
}

fn tls_of(it: &Item) -> Option<ConnectionInfo> {
    let bytes = |i: &Item| match i {
        Item::Bytes(b) => Some(b.clone()),
        _ => None,
    };
    let cert = |i: &Item| {
        let c = i.list().filter(|c| c.len() == 8)?;
        Some(CertificateInfo {
            subject: op::text(&c[0])?,
            issuer: op::text(&c[1])?,
            not_before: c[2].num()? as i64,
            not_after: c[3].num()? as i64,
            serial_hex: op::text(&c[4])?,
            sha256: bytes(&c[5])?.try_into().ok()?,
            dns_names: c[6].list()?.iter().map(op::text).collect::<Option<_>>()?,
            der: bytes(&c[7])?,
        })
    };
    let l = it.list().filter(|l| l.len() == 5)?;
    let version = match l[0].u32()? {
        12 => TlsVersion::Tls12,
        13 => TlsVersion::Tls13,
        other => TlsVersion::Other(other),
    };
    Some(ConnectionInfo {
        version,
        cipher_suite: op::text(&l[1])?,
        alpn: bytes(&l[2]),
        revocation_checked: l[3].bool()?,
        chain: l[4].list()?.iter().map(cert).collect::<Option<_>>()?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_script_came_over_is_read_back_as_written() {
        let cert = CertificateInfo {
            subject: "CN=a.example".into(),
            issuer: "CN=raiz".into(),
            not_before: -1,
            not_after: 4_000_000_000,
            serial_hex: "0a".into(),
            sha256: [7; 32],
            dns_names: vec!["a.example".into(), "*.a.example".into()],
            der: vec![1, 2, 3],
        };
        let tls = ConnectionInfo {
            version: TlsVersion::Tls13,
            cipher_suite: "TLS_AES_128_GCM_SHA256".into(),
            alpn: Some(b"h2".to_vec()),
            revocation_checked: true,
            chain: vec![cert],
        };
        for (space, tls) in [(AddressSpace::Local, None), (AddressSpace::Private, Some(&tls)), (AddressSpace::Public, Some(&tls))] {
            let (got_space, got) = connection_of(Some(&connection_item(space, tls)));
            assert_eq!(got_space, space);
            assert_eq!(format!("{got:?}"), format!("{tls:?}"));
        }
        // Nada apuntado, o algo que no se entiende: publico y sin certificado.
        for info in [None, Some(Item::Null), Some(Item::List(vec![Item::Num(9.0), Item::List(vec![Item::Null])]))] {
            let (space, tls) = connection_of(info.as_ref());
            assert!(space == AddressSpace::Public && tls.is_none());
        }
    }
}
