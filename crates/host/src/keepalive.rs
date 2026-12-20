//! Peticiones con `keepalive` de los documentos que se van (`sendBeacon`, `fetch`): salen sin
//! nadie que espere la respuesta (ver `Processes::retired_keepalive`).
//!
//! Comparten el ejecutor de red del perfil con la navegacion, asi que se acotan las que hay en
//! vuelo, no las que pide cada documento: por renderer y por perfil, en numero y en bytes de
//! cuerpo. Las del perfil no pasan de una fraccion fija de los hilos del ejecutor, cada una
//! tiene un plazo corto y se cortan si su renderer cae o se le expulsa, o al cerrarse su perfil
//! (no si el renderer se cierra en orden, sin paginas). Lo que no cabe se descarta (como en
//! Chrome, que tambien las limita en vuelo).

use rsm_net::Canceller;
use std::collections::HashMap;
use std::time::Duration;

/// En vuelo por renderer, y sus cuerpos en total.
pub(crate) const PER_HOST: usize = 4;
pub(crate) const BYTES_PER_HOST: usize = 64 << 10;
/// En vuelo por perfil, y sus cuerpos: una cuarta parte de los 32 hilos del ejecutor de red como
/// mucho, para que la navegacion nunca se quede sin ellos.
pub(crate) const PER_PROFILE: usize = 8;
pub(crate) const BYTES_PER_PROFILE: usize = 256 << 10;
/// Plazo de cada una, de principio a fin.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

struct Flight {
    host: u32,
    incognito: bool,
    size: usize,
    cancel: Canceller,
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

    /// Anota una en vuelo; el numero es para [`Keepalive::done`].
    pub(crate) fn start(&mut self, host: u32, incognito: bool, size: usize, cancel: Canceller) -> u64 {
        self.next += 1;
        self.live.insert(self.next, Flight { host, incognito, size, cancel });
        self.next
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
}
