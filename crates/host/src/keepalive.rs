//! Peticiones con `keepalive` (`sendBeacon`, `fetch`) que ya no tienen documento que espere la
//! respuesta: las que pide un documento al irse (ver `Processes::retired_keepalive`) y las que
//! pidio mientras vivia y seguian en curso cuando se fue (ver [`Keepalive::release`]). Una vez
//! enviadas son del navegador: siguen aunque su renderer caiga o se cierre, con lo que se decidio
//! al pedirlas (CSP, CORS, `Referer`, credenciales).
//!
//! Comparten el ejecutor de red del perfil con la navegacion, asi que se acotan las que hay en
//! vuelo, no las que pide cada documento: por sitio y por perfil, en numero y en bytes de cuerpo
//! (y de cada documento que se va, 64 KiB como en Chrome), cada una con un plazo corto. Las que
//! pide un documento ya retirado y no caben esperan turno en una cola acotada; las que ya estaban
//! en curso al irse el suyo siguen (volver a pedirlas las repetiria) con topes mas holgados. Todas
//! se cortan si a su renderer se le expulsa o al cerrarse su perfil.

use rsm_net::Canceller;
use rsm_protocol::RequestId;
use rsm_url::Site;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Cuerpos de un documento que se va que siguen como mucho (Fetch y Chrome: 64 KiB).
pub(crate) const BYTES_PER_DOCUMENT: usize = 64 << 10;
/// En vuelo por sitio (y perfil), y sus cuerpos en total.
pub(crate) const PER_SITE: usize = 8;
pub(crate) const BYTES_PER_SITE: usize = 128 << 10;
/// En vuelo por perfil, y sus cuerpos: la mitad de los 32 hilos del ejecutor de red como mucho,
/// para que la navegacion nunca se quede sin ellos.
pub(crate) const PER_PROFILE: usize = 16;
pub(crate) const BYTES_PER_PROFILE: usize = 256 << 10;
/// Las ya en curso cuando su documento se va: por sitio y por perfil (quedan 8 hilos libres).
pub(crate) const RUNNING_PER_SITE: usize = 16;
pub(crate) const RUNNING_PER_PROFILE: usize = 24;
/// La cola: peticiones por sitio (sus cuerpos, con los en vuelo, dentro de [`BYTES_PER_SITE`]) y
/// en total, y bytes de URL, cabeceras y cuerpos de todas.
pub(crate) const QUEUED_PER_SITE: usize = 32;
pub(crate) const QUEUED: usize = 128;
pub(crate) const QUEUED_BYTES: usize = 1 << 20;
/// Plazo de cada una, de principio a fin (las de un documento vivo, desde que este se va).
pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

struct Flight {
    host: u32,
    site: Site,
    incognito: bool,
    size: usize,
    cancel: Canceller,
    /// La pidio un documento vivo: su plazo desde que este se fue (las demas lo llevan en la
    /// propia peticion).
    until: Option<Instant>,
}

/// Una peticion en curso de un documento vivo (ver `PageState::fetches`).
pub(crate) struct PageFetch {
    /// Numero que le da el navegador ([`Keepalive::number`]). El del renderer no la identifica:
    /// puede repetirlo en cuanto su documento se va.
    pub id: u64,
    pub cancel: Canceller,
    /// Pedida con `keepalive`: el tamano de su cuerpo y el sitio que la pidio.
    pub beacon: Option<(usize, Site)>,
    /// Puesto cuando su documento se va: desde entonces nada de ella sale hacia el renderer.
    pub gone: Arc<Mutex<bool>>,
    /// Cuenta de lo enviado sin consumir, si el renderer avisa de ello.
    pub pace: Option<Arc<crate::network::broker::Pace>>,
}

/// Una peticion de un documento retirado, ya decidida (URL, cabeceras, credenciales,
/// comprobacion de redirecciones) y aun sin enviar.
pub(crate) struct Queued {
    pub host: u32,
    pub site: Site,
    pub incognito: bool,
    /// Bytes de su cuerpo.
    pub size: usize,
    pub request: rsm_net::Request,
    pub client: rsm_net::Client,
    /// El service worker que controlaba a su documento, con el identificador de este.
    pub sw: Option<(rsm_sw::VerId, String)>,
}

impl Queued {
    /// Lo que ocupa mientras espera.
    fn weight(&self) -> usize {
        let headers: usize = self.request.headers.iter().map(|(k, v)| k.len() + v.len()).sum();
        self.request.url.as_str().len() + headers + self.size
    }
}

#[derive(Default)]
pub(crate) struct Keepalive {
    next: u64,
    live: HashMap<u64, Flight>,
    queue: VecDeque<Queued>,
}

impl Keepalive {
    /// Cabe una mas de `size` bytes del sitio `site` en el perfil `incognito`.
    pub(crate) fn fits(&self, site: &Site, incognito: bool, size: usize) -> bool {
        self.fits_within(site, incognito, size, PER_SITE, PER_PROFILE)
    }

    fn fits_within(&self, site: &Site, incognito: bool, size: usize, per_site: usize, per_profile: usize) -> bool {
        let (mut n_site, mut b_site, mut n_prof, mut b_prof) = (0, 0, 0, 0);
        for f in self.live.values().filter(|f| f.incognito == incognito) {
            if f.site == *site {
                n_site += 1;
                b_site += f.size;
            }
            n_prof += 1;
            b_prof += f.size;
        }
        n_site < per_site && b_site + size <= BYTES_PER_SITE && n_prof < per_profile && b_prof + size <= BYTES_PER_PROFILE
    }

    /// Devuelve `q` si puede salir ya; si no, espera turno detras de las de su sitio, y si
    /// tampoco cabe en la cola se descarta.
    pub(crate) fn admit(&mut self, q: Queued) -> Option<Queued> {
        let same = |w: &Queued| w.incognito == q.incognito && w.site == q.site;
        if !self.queue.iter().any(same) && self.fits(&q.site, q.incognito, q.size) {
            return Some(q);
        }
        let (mut n_site, mut held) = (0, q.weight());
        let mut body: usize = self.live.values().filter(|f| f.incognito == q.incognito && f.site == q.site).map(|f| f.size).sum();
        for w in &self.queue {
            held += w.weight();
            if same(w) {
                n_site += 1;
                body += w.size;
            }
        }
        if n_site < QUEUED_PER_SITE && body + q.size <= BYTES_PER_SITE && self.queue.len() < QUEUED && held <= QUEUED_BYTES {
            self.queue.push_back(q);
        }
        None
    }

    /// La primera de la cola que ya cabe en vuelo, fuera de la cola.
    pub(crate) fn ready(&mut self) -> Option<Queued> {
        let i = self.queue.iter().position(|w| self.fits(&w.site, w.incognito, w.size))?;
        self.queue.remove(i)
    }

    /// Olvida las del perfil que aun no salieron (se borraron sus datos).
    pub(crate) fn forget_queued(&mut self, incognito: bool) {
        self.queue.retain(|w| w.incognito != incognito);
    }

    /// Un numero de peticion que no se repite.
    pub(crate) fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Anota una en vuelo; el numero es para [`Keepalive::done`].
    pub(crate) fn start(&mut self, host: u32, site: Site, incognito: bool, size: usize, cancel: Canceller) -> u64 {
        let id = self.number();
        self.live.insert(id, Flight { host, site, incognito, size, cancel, until: None });
        id
    }

    /// La de `id` tiene desde ya el plazo de las demas: su respuesta no es de la red, que se lo
    /// pondria.
    pub(crate) fn limit(&mut self, id: u64) {
        if let Some(f) = self.live.get_mut(&id) {
            f.until = Some(Instant::now() + TIMEOUT);
        }
    }

    /// El documento que las pidio se va (otro documento, o la pagina se cierra): corta sus
    /// peticiones en curso, salvo las de `keepalive`, que siguen mientras quepan en los topes.
    /// Ninguna envia ya nada al renderer. Vacia `fetches`.
    pub(crate) fn release(&mut self, host: u32, incognito: bool, fetches: &mut HashMap<RequestId, PageFetch>) {
        let now = Instant::now();
        self.expire(now);
        let mut all: Vec<PageFetch> = fetches.drain().map(|(_, f)| f).collect();
        // En el orden en que se pidieron: si no caben todas, siguen las primeras.
        all.sort_unstable_by_key(|f| f.id);
        let mut left = BYTES_PER_DOCUMENT;
        for f in all {
            *f.gone.lock().unwrap_or_else(PoisonError::into_inner) = true;
            match f.beacon {
                Some((size, site)) if size <= left && self.fits_within(&site, incognito, size, RUNNING_PER_SITE, RUNNING_PER_PROFILE) => {
                    left -= size;
                    self.live.insert(f.id, Flight { host, site, incognito, size, cancel: f.cancel, until: Some(now + TIMEOUT) });
                }
                _ => f.cancel.cancel(),
            }
        }
    }

    /// Corta las de documentos que vivian que pasaron su plazo.
    pub(crate) fn expire(&mut self, now: Instant) {
        self.live.retain(|_, f| {
            let late = f.until.is_some_and(|u| now >= u);
            if late {
                f.cancel.cancel();
            }
            !late
        });
    }

    pub(crate) fn done(&mut self, id: u64) {
        self.live.remove(&id);
    }

    /// Corta las del renderer `host` (se le expulso).
    pub(crate) fn close_host(&mut self, host: u32) {
        self.queue.retain(|w| w.host != host);
        self.live.retain(|_, f| {
            if f.host == host {
                f.cancel.cancel();
            }
            f.host != host
        });
    }

    /// Corta las del perfil (se cerro: la ultima ventana de incognito, o el navegador).
    pub(crate) fn close_profile(&mut self, incognito: bool) {
        self.forget_queued(incognito);
        self.live.retain(|_, f| {
            if f.incognito == incognito {
                f.cancel.cancel();
            }
            f.incognito != incognito
        });
    }

    pub(crate) fn in_flight(&self) -> usize {
        self.live.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(host: &str) -> Site {
        Site::from_origin(&rsm_url::Url::parse(&format!("https://{host}/")).unwrap().origin())
    }

    #[test]
    fn limits_are_per_site_and_per_profile() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let cancel = || client.fetch(rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap())).canceller();
        let (a, b, c) = (site("a.test"), site("b.test"), site("c.test"));
        let mut k = Keepalive::default();
        for _ in 0..PER_SITE {
            assert!(k.fits(&a, false, 10));
            k.start(1, a.clone(), false, 10, cancel());
        }
        // El sitio, lleno (tambien desde otro renderer); otro del mismo perfil aun cabe.
        assert!(!k.fits(&a, false, 10) && !k.fits(&site("www.a.test"), false, 10));
        for _ in 0..PER_PROFILE - PER_SITE {
            assert!(k.fits(&b, false, 10));
            k.start(2, b.clone(), false, 10, cancel());
        }
        assert!(!k.fits(&c, false, 10));
        // Otro perfil tiene lo suyo.
        assert!(k.fits(&a, true, 10));
        // Bytes: lo que pasa del tope del sitio no cabe.
        assert!(!k.fits(&c, true, BYTES_PER_SITE + 1));
        k.close_host(1);
        assert_eq!(k.in_flight(), PER_PROFILE - PER_SITE);
        assert!(k.fits(&a, false, 10));
        k.close_profile(false);
        assert_eq!(k.in_flight(), 0);
    }

    #[test]
    fn what_does_not_fit_waits_its_turn_in_a_bounded_queue() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let queued = |host: &str, size: usize| Queued {
            sw: None,
            host: 1,
            site: site(host),
            incognito: false,
            size,
            request: rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap()),
            client: client.clone(),
        };
        let cancel = || client.fetch(rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap())).canceller();
        let mut k = Keepalive::default();
        let mut ids = Vec::new();
        for _ in 0..PER_SITE {
            let q = k.admit(queued("a.test", 10)).expect("caben");
            ids.push(k.start(q.host, q.site, q.incognito, q.size, cancel()));
        }
        for i in 0..QUEUED_PER_SITE + 5 {
            assert!(k.admit(queued("a.test", 10 + i)).is_none());
        }
        assert_eq!(k.queue.len(), QUEUED_PER_SITE);
        // Otro sitio no espera detras de ellas.
        assert!(k.admit(queued("b.test", 10)).is_some());
        assert!(k.ready().is_none());
        // Al quedar un hueco sale la mas antigua.
        k.done(ids[0]);
        assert_eq!(k.ready().map(|q| q.size), Some(10));
        // Los bytes de la cola y los en vuelo comparten el tope del sitio.
        k.forget_queued(false);
        assert!(k.admit(queued("a.test", BYTES_PER_SITE)).is_none());
        assert!(k.queue.is_empty());
        assert!(k.admit(queued("a.test", 10)).is_some(), "hay un hueco y nada delante");
        k.start(1, site("a.test"), false, 10, cancel());
        assert!(k.admit(queued("a.test", 10)).is_none());
        k.close_host(1);
        assert!(k.queue.is_empty());
    }

    #[test]
    fn a_leaving_document_keeps_only_its_keepalive_requests_and_only_for_a_while() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let cancel = || client.fetch(rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap())).canceller();
        let a = site("a.test");
        let mut k = Keepalive::default();
        // Una normal (1) y mas de `keepalive` en curso de las que siguen por sitio.
        let n = RUNNING_PER_SITE as u32 + 2;
        let page = |k: &mut Keepalive, i: u32, size: Option<usize>| {
            (i, PageFetch { id: k.number(), cancel: cancel(), beacon: size.map(|s| (s, a.clone())), gone: Arc::default(), pace: None })
        };
        let mut fetches: HashMap<RequestId, PageFetch> = (1..=n + 1).map(|i| page(&mut k, i, (i > 1).then_some(10))).collect();
        let gone: Vec<Arc<Mutex<bool>>> = fetches.values().map(|f| f.gone.clone()).collect();
        let second = fetches[&2].id;
        k.release(1, false, &mut fetches);
        assert!(fetches.is_empty() && gone.iter().all(|g| *g.lock().unwrap()));
        assert_eq!(k.in_flight(), RUNNING_PER_SITE);
        // Al terminar una se libera su sitio.
        k.done(second);
        assert_eq!(k.in_flight(), RUNNING_PER_SITE - 1);
        // Pasado su plazo se cortan; las que ya salieron sin documento llevan el suyo aparte.
        k.start(2, site("b.test"), false, 10, cancel());
        k.expire(Instant::now() + TIMEOUT);
        assert_eq!(k.in_flight(), 1);
        // De un documento siguen 64 KiB de cuerpos como mucho.
        k.close_profile(false);
        let mut fetches: HashMap<RequestId, PageFetch> = (1..=3).map(|i| page(&mut k, i, Some(BYTES_PER_DOCUMENT / 2))).collect();
        k.release(1, false, &mut fetches);
        assert_eq!(k.in_flight(), 2);
    }
}
