//! Peticiones con `keepalive` (`sendBeacon`, `fetch`) que ya no tienen documento que espere la
//! respuesta: las que pide un documento al irse (ver `Processes::retired_keepalive`) y las que
//! pidio mientras vivia y seguian en curso cuando se fue (ver [`Keepalive::release`]).
//!
//! Comparten el ejecutor de red del perfil con la navegacion, asi que se acotan las que hay en
//! vuelo, no las que pide cada documento: por renderer y por perfil, en numero y en bytes de
//! cuerpo. Las del perfil no pasan de una fraccion fija de los hilos del ejecutor, cada una
//! tiene un plazo corto y se cortan si su renderer cae o se le expulsa, o al cerrarse su perfil
//! (no si el renderer se cierra en orden, sin paginas). Lo que no cabe se descarta (como en
//! Chrome, que tambien las limita en vuelo).

use rsm_net::Canceller;
use rsm_protocol::RequestId;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// En vuelo por renderer, y sus cuerpos en total.
pub(crate) const PER_HOST: usize = 4;
pub(crate) const BYTES_PER_HOST: usize = 64 << 10;
/// En vuelo por perfil, y sus cuerpos: una cuarta parte de los 32 hilos del ejecutor de red como
/// mucho, para que la navegacion nunca se quede sin ellos.
pub(crate) const PER_PROFILE: usize = 8;
pub(crate) const BYTES_PER_PROFILE: usize = 256 << 10;
/// Plazo de cada una, de principio a fin (las de un documento vivo, desde que este se va).
pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

struct Flight {
    host: u32,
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
    /// Pedida con `keepalive`: el tamano de su cuerpo.
    pub beacon: Option<usize>,
    /// Puesto cuando su documento se va: desde entonces nada de ella sale hacia el renderer.
    pub gone: Arc<Mutex<bool>>,
}

#[derive(Default)]
pub(crate) struct Keepalive {
    next: u64,
    live: HashMap<u64, Flight>,
}

impl Keepalive {
    /// Cabe una mas de `size` bytes del renderer `host` en el perfil `incognito`.
    pub(crate) fn fits(&self, host: u32, incognito: bool, size: usize) -> bool {
        let (mut n_host, mut b_host, mut n_prof, mut b_prof) = (0, 0, 0, 0);
        for f in self.live.values() {
            if f.host == host {
                n_host += 1;
                b_host += f.size;
            }
            if f.incognito == incognito {
                n_prof += 1;
                b_prof += f.size;
            }
        }
        n_host < PER_HOST && b_host + size <= BYTES_PER_HOST && n_prof < PER_PROFILE && b_prof + size <= BYTES_PER_PROFILE
    }

    /// Un numero de peticion que no se repite.
    pub(crate) fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    /// Anota una en vuelo; el numero es para [`Keepalive::done`].
    pub(crate) fn start(&mut self, host: u32, incognito: bool, size: usize, cancel: Canceller) -> u64 {
        let id = self.number();
        self.live.insert(id, Flight { host, incognito, size, cancel, until: None });
        id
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
        for f in all {
            *f.gone.lock().unwrap_or_else(PoisonError::into_inner) = true;
            match f.beacon {
                Some(size) if self.fits(host, incognito, size) => {
                    self.live.insert(f.id, Flight { host, incognito, size, cancel: f.cancel, until: Some(now + TIMEOUT) });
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

    /// Corta las del renderer `host` (termino o se le expulso).
    pub(crate) fn close_host(&mut self, host: u32) {
        self.live.retain(|_, f| {
            if f.host == host {
                f.cancel.cancel();
            }
            f.host != host
        });
    }

    /// Corta las del perfil (se cerro: la ultima ventana de incognito, o el navegador).
    pub(crate) fn close_profile(&mut self, incognito: bool) {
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

    #[test]
    fn limits_are_per_renderer_and_per_profile() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let cancel = || client.fetch(rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap())).canceller();
        let mut k = Keepalive::default();
        for _ in 0..PER_HOST {
            assert!(k.fits(1, false, 10));
            k.start(1, false, 10, cancel());
        }
        // El mismo renderer, lleno; otro del mismo perfil aun cabe hasta el tope del perfil.
        assert!(!k.fits(1, false, 10));
        for _ in 0..PER_PROFILE - PER_HOST {
            assert!(k.fits(2, false, 10));
            k.start(2, false, 10, cancel());
        }
        assert!(!k.fits(3, false, 10));
        // Otro perfil tiene lo suyo.
        assert!(k.fits(3, true, 10));
        // Bytes: lo que pasa del tope del renderer no cabe.
        assert!(!k.fits(4, true, BYTES_PER_HOST + 1));
        k.close_host(1);
        assert_eq!(k.in_flight(), PER_PROFILE - PER_HOST);
        assert!(k.fits(1, false, 10));
        k.close_profile(false);
        assert_eq!(k.in_flight(), 0);
    }

    #[test]
    fn a_leaving_document_keeps_only_its_keepalive_requests_and_only_for_a_while() {
        let client = rsm_net::Client::new(rsm_net::Config { incognito: true, ..rsm_net::Config::default() }).unwrap();
        let cancel = || client.fetch(rsm_net::Request::get(rsm_url::Url::parse("data:,x").unwrap())).canceller();
        let mut k = Keepalive::default();
        // Una normal (1) y mas de `keepalive` de las que caben por renderer.
        let n = PER_HOST as u32 + 2;
        let mut fetches: HashMap<RequestId, PageFetch> =
            (1..=n + 1).map(|i| (i, PageFetch { id: k.number(), cancel: cancel(), beacon: (i > 1).then_some(10), gone: Arc::default() })).collect();
        let gone: Vec<Arc<Mutex<bool>>> = fetches.values().map(|f| f.gone.clone()).collect();
        let second = fetches[&2].id;
        k.release(1, false, &mut fetches);
        assert!(fetches.is_empty() && gone.iter().all(|g| *g.lock().unwrap()));
        assert_eq!(k.in_flight(), PER_HOST);
        // Al terminar una se libera su sitio.
        k.done(second);
        assert_eq!(k.in_flight(), PER_HOST - 1);
        // Pasado su plazo se cortan; las que ya salieron sin documento llevan el suyo aparte.
        k.start(2, false, 10, cancel());
        k.expire(Instant::now() + TIMEOUT);
        assert_eq!(k.in_flight(), 1);
    }
}
