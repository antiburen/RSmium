//! Canales de mensajes (`MessageChannel`) cuyos extremos estan en ventanas distintas.
//!
//! Un renderer solo nombra puertos con identificadores de su propio documento. Aqui se guarda,
//! para cada pagina y cada puerto que tiene al otro lado, a que pagina y a que puerto de ella
//! va lo que le mande. Los identificadores de un puerto que llega a una pagina los inventa el
//! navegador, asi que un renderer no puede escribir a un puerto que nadie le dio: no hay
//! entrada para el.

use rsm_protocol::PageId;
use std::collections::HashMap;

/// Puertos hacia otras ventanas que puede tener una pagina.
const MAX_PER_PAGE: usize = 4096;
/// Los identificadores del navegador no chocan con los que inventa un renderer.
const OWN: u64 = 1 << 63;

type End = (PageId, u64);

#[derive(Clone, Copy)]
struct Route {
    /// Donde esta ahora el puerto al que se escribe.
    to: End,
    /// Entrada del sentido contrario.
    back: End,
}

#[derive(Default)]
pub struct Ports {
    /// (pagina que escribe, puerto al que escribe) -> destino.
    routes: HashMap<End, Route>,
    next: u64,
}

impl Ports {
    fn fresh(&mut self) -> u64 {
        self.next += 1;
        OWN | self.next
    }

    /// La pagina `from` entrega a `to` el puerto `id`, cuyo otro extremo es `peer` (los dos en
    /// los identificadores de `from`). Devuelve los que valen en `to`.
    fn hand_over(&mut self, from: PageId, to: PageId, (id, peer): (u64, u64)) -> Option<(u64, u64)> {
        let held = self.routes.keys().filter(|k| k.0 == to || k.0 == from).count();
        if id == peer || held >= 2 * MAX_PER_PAGE {
            return None;
        }
        let (nid, npeer) = (self.fresh(), self.fresh());
        let key = (to, npeer);
        match self.routes.get(&(from, peer)).copied() {
            // El otro extremo ya estaba en otra ventana: se le dice donde esta ahora este.
            Some(r) => {
                let back = self.routes.get_mut(&r.back).filter(|b| b.to == (from, id))?;
                *back = Route { to: (to, nid), back: key };
                self.routes.remove(&(from, peer));
                self.routes.insert(key, Route { to: r.to, back: r.back });
            }
            // Sigue en `from`: a partir de ahora escribe hacia fuera.
            None => {
                if self.routes.contains_key(&(from, id)) {
                    return None;
                }
                self.routes.insert((from, id), Route { to: (to, nid), back: key });
                self.routes.insert(key, Route { to: (from, peer), back: (from, id) });
            }
        }
        Some((nid, npeer))
    }

    /// Traduce los puertos de un mensaje de `from` a `to`. `None` si alguno no es suyo.
    pub fn translate(&mut self, from: PageId, to: PageId, ports: &[(u64, u64)]) -> Option<Vec<(u64, u64)>> {
        ports.iter().map(|p| self.hand_over(from, to, *p)).collect()
    }

    /// A donde va lo que `page` manda al puerto `port`.
    pub fn target(&self, page: PageId, port: u64) -> Option<(PageId, u64)> {
        self.routes.get(&(page, port)).map(|r| r.to)
    }

    /// Nadie en `page` volvera a escribir a `port` ni a leer de su par.
    pub fn close(&mut self, page: PageId, port: u64) {
        if let Some(r) = self.routes.remove(&(page, port)) {
            self.routes.remove(&r.back);
        }
    }

    /// El documento de `page` se va con sus puertos.
    pub fn forget(&mut self, page: PageId) {
        let gone: Vec<End> = self.routes.iter().filter(|(k, r)| k.0 == page || r.to.0 == page).map(|(k, _)| *k).collect();
        for k in gone {
            self.routes.remove(&k);
        }
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.routes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_keeps_working_as_it_moves() {
        let mut p = Ports::default();
        // La pagina 1 da a la 2 el puerto 10, cuyo par es el 11.
        let (b, b_peer) = p.translate(1, 2, &[(10, 11)]).unwrap()[0];
        assert_eq!(p.target(1, 10), Some((2, b)));
        assert_eq!(p.target(2, b_peer), Some((1, 11)));
        // La 2 se lo pasa a la 3: la 1 no nota nada y la 2 se queda sin el.
        let (c, c_peer) = p.translate(2, 3, &[(b, b_peer)]).unwrap()[0];
        assert_eq!(p.target(1, 10), Some((3, c)));
        assert_eq!(p.target(3, c_peer), Some((1, 11)));
        assert_eq!(p.target(2, b_peer), None);
        // Y vuelve a la 1, que habla consigo misma por el mismo camino.
        let (d, d_peer) = p.translate(3, 1, &[(c, c_peer)]).unwrap()[0];
        assert_eq!((p.target(1, 10), p.target(1, d_peer)), (Some((1, d)), Some((1, 11))));
        p.close(1, d_peer);
        assert_eq!(p.len(), 0);
    }

    #[test]
    fn both_ends_can_travel_together() {
        let mut p = Ports::default();
        let v = p.translate(1, 2, &[(10, 11), (11, 10)]).unwrap();
        assert_eq!(p.target(2, v[0].1), Some((2, v[1].0)));
        assert_eq!(p.target(2, v[1].1), Some((2, v[0].0)));
        assert_eq!(p.len(), 2);
        p.forget(2);
        assert_eq!(p.len(), 0);
    }

    #[test]
    fn a_page_only_reaches_ports_it_was_given() {
        let mut p = Ports::default();
        let (b, b_peer) = p.translate(1, 2, &[(10, 11)]).unwrap()[0];
        // Otra pagina no puede usarlos, ni siquiera sabiendo los identificadores.
        for id in [10, 11, b, b_peer] {
            assert_eq!(p.target(3, id), None);
        }
        // Ni entregar como suyo lo que no lo es: solo consigue un canal consigo misma.
        let stolen = p.translate(3, 4, &[(b, b_peer)]).unwrap()[0];
        assert_eq!(p.target(4, stolen.1), Some((3, b_peer)));
        assert_eq!((p.target(1, 10), p.target(2, b_peer)), (Some((2, b)), Some((1, 11))));
        // Entregar dos veces el mismo, o un par imposible, se rechaza.
        assert!(p.translate(1, 4, &[(10, 12)]).is_none());
        assert!(p.translate(1, 4, &[(7, 7)]).is_none());
        // Al irse la 2 no queda nada suyo.
        p.forget(2);
        assert_eq!(p.target(1, 10), None);
    }

    #[test]
    fn ports_per_page_are_bounded() {
        let mut p = Ports::default();
        let given = (0..20_000u64).take_while(|i| p.translate(1, 2, &[(2 * i + 1, 2 * i + 2)]).is_some()).count();
        assert!(given <= 2 * MAX_PER_PAGE, "{given}");
    }
}
