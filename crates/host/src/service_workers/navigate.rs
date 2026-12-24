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
use rsm_net::{AddressSpace, CacheMode, CertificateInfo, ConnectionInfo, Fetch, Headers, Method, RedirectMode, Request, ResponseHead, TlsVersion};

/// Peticiones de navegacion que se recuerdan para el `fetch(event.request)` de los hilos.
const MAX_NAVIGATIONS: usize = 8;

/// De quien es una navegacion: su documento sera el cliente reservado.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum Slot {
    Tab(u64),
    Frame(FrameId),
}

/// El cliente que tendra el documento de una navegacion.
pub(super) struct Reserved {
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
        // Sin generador del sistema no hay identificador que valga.
        let Some(id) = crate::coord::client_id().filter(|_| bypass || version.is_some()) else { return send(request) };
        self.sw.reserved.insert(slot, Reserved { url: request.url.without_fragment(), id: id.clone(), bypass });
        let Some(version) = version else { return send(request) };
        // Sin memoria para darle el cuerpo, a la red.
        let Some(item) = fetch::request_item(&request) else { return send(request) };
        let Some(profile) = self.sw.profiles[usize::from(net.incognito)].as_mut() else { return send(request) };
        let (address_space, _) = connection_of(profile.reg.script_info(version));
        profile.sites.entry(key).or_insert(SiteInfo { top_site, top_origin, address_space });
        let event = profile.reg.dispatch_navigation(version, &id, item);
        self.sw.navigations.push_back((net.incognito, version, request.clone()));
        // Las recordadas no pasan de un mensaje en cuerpos (un formulario que sube algo).
        let held = |q: &std::collections::VecDeque<(bool, VerId, Request)>| q.iter().map(|x| x.2.body.len()).sum::<usize>();
        while self.sw.navigations.len() > MAX_NAVIGATIONS || held(&self.sw.navigations) > op::MAX_MESSAGE {
            self.sw.navigations.pop_front();
        }
        // El que lee es el navegador, no un renderer.
        self.sw_await((net.incognito, event, version), (0, group, client), request)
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
    /// El evento de la navegacion `request` ya no se espera: lo que sube no se queda aqui (el
    /// presupuesto de subidas es de todos).
    pub(super) fn settled(&mut self, incognito: bool, request: &Request) {
        if request.mode == rsm_net::Mode::Navigate && !request.body.is_empty() {
            self.navigations.retain(|(i, _, r)| *i != incognito || r.body.is_empty() || r.url != request.url);
        }
    }

    /// El `fetch(event.request)` de una navegacion desde el hilo de `page`: sale la peticion que
    /// hizo el navegador, con su iniciador, sus cookies y sus cabeceras, y la redireccion se
    /// entrega sin seguirla.
    pub(crate) fn saved_navigation(&self, page: PageId, url: &Url) -> Option<Request> {
        let h = self.hidden.get(&page)?;
        let url = url.without_fragment();
        let saved = self.navigations.iter().rev().find(|(i, v, r)| *i == h.incognito && *v == h.version && r.url.without_fragment() == url)?;
        let mut r = saved.2.clone();
        (r.redirect, r.stepwise) = (RedirectMode::Manual, false);
        Some(r)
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
    fn what_a_navigation_uploads_is_let_go_when_its_event_ends() {
        let url = |s: &str| Url::parse(s).unwrap();
        let form = |path: &str, body: &str| {
            let mut r = Request::navigate(url(&format!("https://a.example/{path}")));
            (r.method, r.body) = (Method::Post, body.into());
            r
        };
        let mut sw = ServiceWorkers::default();
        let get = Request::navigate(url("https://a.example/uno"));
        for r in [get.clone(), form("uno", "a=1"), form("dos", "b=2")] {
            sw.navigations.push_back((false, 0, r));
        }
        sw.settled(true, &form("uno", "a=1"));
        sw.settled(false, &get);
        assert_eq!(sw.navigations.len(), 3, "de otro perfil o sin cuerpo no suelta nada");
        sw.settled(false, &form("uno", "a=1"));
        let left: Vec<_> = sw.navigations.iter().map(|n| (n.2.url.path(), n.2.body.len())).collect();
        assert_eq!(left, [("/uno", 0), ("/dos", 3)]);
    }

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
