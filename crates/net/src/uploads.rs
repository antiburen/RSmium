//! Cuerpos de peticion que llegan en trozos de otro proceso: se admiten a medida que hay sitio y no
//! se entregan hasta estar enteros. Asi la peticion sale con su `Content-Length` exacto, quien muere
//! a medias no envia nada, y las redirecciones y los reintentos tienen el cuerpo.
//!
//! Lo guardado esta acotado en total y, por sitio, a la mitad. Lo que no cabe espera, en su orden; a
//! quien tiene sitio apartado y deja de mandar mientras otro espera, se le corta.
//!
//! La memoria se pide segun llegan los trozos y pudiendo fallar: un cuerpo sin sitio en el sistema
//! se retira, en vez de acabar con el proceso.

use crate::request::{Body, BodyStore};
use rsm_url::Site;
use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Lo apartado, en total y por sitio.
#[derive(Debug, Default)]
struct Held {
    total: u64,
    sites: HashMap<Site, u64>,
}

fn lock(held: &Mutex<Held>) -> MutexGuard<'_, Held> {
    held.lock().unwrap_or_else(|p| p.into_inner())
}

type Wake = Arc<dyn Fn() + Send + Sync>;

/// Pide sitio en el vector para `n` bytes mas; falso si no lo hay.
type Reserve = fn(&mut Vec<u8>, usize) -> bool;

/// El primer tramo que se pide para un cuerpo; los siguientes doblan.
const FIRST_STEP: usize = 4 << 20;

/// El sitio apartado para un cuerpo: se devuelve al soltarlo, desde el hilo que sea.
struct Room {
    held: Arc<Mutex<Held>>,
    site: Site,
    bytes: u64,
    wake: Wake,
}

impl Drop for Room {
    fn drop(&mut self) {
        let mut held = lock(&self.held);
        held.total = held.total.saturating_sub(self.bytes);
        if let Some(n) = held.sites.get_mut(&self.site) {
            *n = n.saturating_sub(self.bytes);
            if *n == 0 {
                held.sites.remove(&self.site);
            }
        }
        drop(held);
        // Alguien puede estar esperando ese sitio.
        (self.wake)();
    }
}

/// Donde se guarda un cuerpo que llega en trozos (en memoria).
struct Store {
    data: Vec<u8>,
    _room: Room,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Store({} bytes)", self.data.len())
    }
}

impl BodyStore for Store {
    fn bytes(&self) -> &[u8] {
        &self.data
    }
}

impl Store {
    fn len(&self) -> u64 {
        self.data.len() as u64
    }

    /// Guarda `chunk`, parte de un cuerpo de `length` bytes; falso si no hay memoria.
    fn push(&mut self, chunk: &[u8], length: u64, reserve: Reserve) -> bool {
        let need = self.data.len() + chunk.len();
        if need > self.data.capacity() {
            let whole = usize::try_from(length).unwrap_or(usize::MAX);
            let target = self.data.capacity().saturating_mul(2).max(FIRST_STEP).max(need).min(whole);
            let more = target - self.data.len();
            if !reserve(&mut self.data, more) {
                return false;
            }
        }
        self.data.extend_from_slice(chunk);
        true
    }

    fn into_body(self) -> Body {
        Body::Stored(Arc::new(self))
    }
}

struct Upload<T> {
    peer: u32,
    /// Lo de quien la pide: se le devuelve con el cuerpo.
    tag: T,
    length: u64,
    site: Site,
    /// `None` mientras espera sitio.
    store: Option<Store>,
    /// Bytes admitidos hasta ahora, contando los recibidos.
    granted: u64,
    last: Instant,
}

impl<T> Upload<T> {
    /// Lo admitido que aun no ha llegado.
    fn owed(&self) -> u64 {
        self.granted - self.store.as_ref().map_or(0, Store::len)
    }
}

/// Permiso para mandar `bytes` mas de la subida `key`.
#[derive(Debug, PartialEq, Eq)]
pub struct Grant<K> {
    pub key: K,
    pub peer: u32,
    pub bytes: u64,
}

/// Una subida que se retira.
#[derive(Debug, PartialEq, Eq)]
pub struct Dropped<K, T> {
    pub key: K,
    pub peer: u32,
    pub tag: T,
}

/// Lo que paso con un trozo.
#[derive(Debug, PartialEq)]
pub enum Chunk<T> {
    /// Guardado; se admiten `grant` bytes mas (puede ser 0).
    More { grant: u64 },
    /// El cuerpo esta entero.
    Done(T, Body),
    /// No hay memoria para lo que va del cuerpo: la subida queda retirada.
    NoMemory(T),
    /// De una subida retirada con trozos aun de camino.
    Late,
    /// De una subida que nadie pidio, fuera de orden o de mas: quien lo manda miente.
    Refused,
}

/// Las subidas en curso de varios procesos (`peer`), cada una con su clave.
pub struct Uploads<K, T> {
    budget: u64,
    window: u64,
    wake: Wake,
    pending: HashMap<K, Upload<T>>,
    /// Las que esperan sitio, en orden de llegada.
    waiting: VecDeque<K>,
    /// Trozos admitidos de subidas retiradas, que aun pueden llegar: proceso y bytes.
    late: HashMap<K, (u32, u64)>,
    held: Arc<Mutex<Held>>,
    reserve: Reserve,
}

impl<K: Copy + Eq + Hash, T> Uploads<K, T> {
    /// `budget`: bytes guardados a la vez; `window`: lo admitido por delante de lo recibido; `wake`:
    /// se llama al soltarse un cuerpo, desde cualquier hilo.
    pub fn new(budget: u64, window: u64, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let reserve: Reserve = |data, n| data.try_reserve_exact(n).is_ok();
        Uploads { budget, window, wake, pending: HashMap::new(), waiting: VecDeque::new(), late: HashMap::new(), held: Arc::default(), reserve }
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    pub fn contains(&self, key: K) -> bool {
        self.pending.contains_key(&key)
    }

    /// Cuantas hay en curso cuya clave cumple `which`.
    pub fn count(&self, which: impl Fn(&K) -> bool) -> usize {
        self.pending.keys().filter(|k| which(k)).count()
    }

    /// Si un cuerpo de `length` bytes puede llegar a admitirse.
    pub fn fits(&self, length: u64) -> bool {
        length <= self.budget / 2
    }

    /// Pone a la cola una subida (que [`fits`](Self::fits) y cuya clave no esta en curso).
    pub fn push(&mut self, key: K, peer: u32, site: Site, length: u64, tag: T) {
        self.pending.insert(key, Upload { peer, tag, length, site, store: None, granted: 0, last: Instant::now() });
        self.waiting.push_back(key);
    }

    /// Da sitio a las que caben, en su orden: la de un sitio lleno no deja pasar a las suyas de
    /// detras; la que no cabe en el total no deja pasar a ninguna.
    pub fn admit(&mut self) -> Vec<Grant<K>> {
        let mut grants = Vec::new();
        let mut full = HashSet::new();
        let mut at = 0;
        while let Some(&key) = self.waiting.get(at) {
            let Some(u) = self.pending.get_mut(&key) else { break };
            let mut held = lock(&self.held);
            if full.contains(&u.site) || held.sites.get(&u.site).copied().unwrap_or(0) + u.length > self.budget / 2 {
                full.insert(u.site.clone());
                at += 1;
                continue;
            }
            if held.total + u.length > self.budget {
                break;
            }
            held.total += u.length;
            *held.sites.entry(u.site.clone()).or_default() += u.length;
            drop(held);
            let room = Room { held: self.held.clone(), site: u.site.clone(), bytes: u.length, wake: self.wake.clone() };
            u.store = Some(Store { data: Vec::new(), _room: room });
            u.granted = u.length.min(self.window);
            u.last = Instant::now();
            grants.push(Grant { key, peer: u.peer, bytes: u.granted });
            self.waiting.remove(at);
        }
        grants
    }

    pub fn chunk(&mut self, key: K, peer: u32, offset: u64, data: &[u8]) -> Chunk<T> {
        let (len, reserve) = (data.len() as u64, self.reserve);
        let Some(u) = self.pending.get_mut(&key).filter(|u| u.peer == peer) else {
            return match self.late.get_mut(&key) {
                Some((p, left)) if *p == peer && len <= *left => {
                    *left -= len;
                    if *left == 0 {
                        self.late.remove(&key);
                    }
                    Chunk::Late
                }
                _ => Chunk::Refused,
            };
        };
        let Some(store) = u.store.as_mut().filter(|s| offset == s.len() && offset + len <= u.granted) else { return Chunk::Refused };
        if !store.push(data, u.length, reserve) {
            let Some(Upload { tag, granted, .. }) = self.pending.remove(&key) else { return Chunk::Refused };
            if granted > offset + len {
                self.late.insert(key, (peer, granted - offset - len));
            }
            return Chunk::NoMemory(tag);
        }
        u.last = Instant::now();
        if store.len() < u.length {
            let target = (store.len() + self.window).min(u.length);
            let grant = target.saturating_sub(u.granted);
            u.granted = u.granted.max(target);
            return Chunk::More { grant };
        }
        match self.pending.remove(&key) {
            Some(Upload { tag, store: Some(store), .. }) => Chunk::Done(tag, store.into_body()),
            _ => Chunk::Refused,
        }
    }

    /// Quien la mandaba la abandona; como sus mensajes van en orden, ya no llegan mas trozos.
    pub fn cancel(&mut self, key: K) -> bool {
        self.late.remove(&key);
        let was = self.pending.remove(&key).is_some();
        self.waiting.retain(|k| *k != key);
        was
    }

    /// Retira las que cumplen `which`, sin que quien las manda lo sepa todavia.
    pub fn remove(&mut self, which: impl Fn(&K, &T) -> bool) -> Vec<Dropped<K, T>> {
        let keys: Vec<K> = self.pending.iter().filter(|(k, u)| which(k, &u.tag)).map(|(k, _)| *k).collect();
        keys.into_iter().filter_map(|key| self.retire(key)).collect()
    }

    fn retire(&mut self, key: K) -> Option<Dropped<K, T>> {
        let u = self.pending.remove(&key)?;
        if u.owed() > 0 {
            self.late.insert(key, (u.peer, u.owed()));
        }
        self.waiting.retain(|k| *k != key);
        Some(Dropped { key, peer: u.peer, tag: u.tag })
    }

    /// Olvida lo de los procesos que ya no estan (`alive` falso).
    pub fn forget_peers(&mut self, alive: impl Fn(u32) -> bool) {
        self.pending.retain(|_, u| alive(u.peer));
        self.late.retain(|_, (p, _)| alive(*p));
        let pending = &self.pending;
        self.waiting.retain(|k| pending.contains_key(k));
    }

    /// Con alguien esperando sitio, retira a quien lo tiene y lleva `stall` sin mandar nada.
    pub fn stalled(&mut self, stall: Duration) -> Vec<Dropped<K, T>> {
        if self.waiting.is_empty() {
            return Vec::new();
        }
        let keys: Vec<K> = self.pending.iter().filter(|(_, u)| u.store.is_some() && u.last.elapsed() >= stall).map(|(k, _)| *k).collect();
        keys.into_iter().filter_map(|key| self.retire(key)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::{Chunk, Grant, Uploads};
    use rsm_url::{Origin, Site, Url};
    use std::sync::Arc;
    use std::time::Duration;

    fn site(host: &str) -> Site {
        let origin: Origin = Url::parse(&format!("https://{host}.example")).unwrap().origin();
        Site::from_origin(&origin)
    }

    fn grants(g: Vec<Grant<u32>>) -> Vec<(u32, u64)> {
        g.into_iter().map(|g| (g.key, g.bytes)).collect()
    }

    /// Total 100 y por sitio 50; ventana 10.
    fn new() -> Uploads<u32, &'static str> {
        Uploads::new(100, 10, Arc::new(|| {}))
    }

    #[test]
    fn room_is_shared_in_order_and_one_site_gets_at_most_half() {
        let mut u = new();
        assert!(u.fits(50) && !u.fits(51));
        u.push(1, 7, site("a"), 40, "1");
        u.push(2, 7, site("a"), 20, "2");
        u.push(3, 7, site("b"), 50, "3");
        u.push(4, 7, site("c"), 30, "4");
        u.push(5, 7, site("d"), 5, "5");
        // El 2 espera a su sitio sin parar a los demas; el 4 no cabe en el total y nadie le adelanta.
        assert_eq!(grants(u.admit()), [(1, 10), (3, 10)]);
        assert_eq!(u.chunk(1, 7, 0, &[1; 10]), Chunk::More { grant: 10 });
        assert_eq!(u.chunk(1, 7, 10, &[2; 10]), Chunk::More { grant: 10 });
        assert_eq!(u.chunk(1, 7, 20, &[3; 10]), Chunk::More { grant: 10 });
        assert_eq!(u.chunk(1, 7, 30, &[4; 10]), Chunk::Done("1", [[1u8; 10], [2; 10], [3; 10], [4; 10]].concat().into()));
        // El cuerpo entregado se solto al comparar: ya hay sitio.
        assert_eq!(grants(u.admit()), [(2, 10), (4, 10)]);
    }

    #[test]
    fn an_upload_that_gets_no_memory_is_dropped_and_the_others_go_on() {
        let mut u = new();
        // No hay sitio para mas de 8 bytes juntos.
        u.reserve = |data, n| data.len() + n <= 8 && data.try_reserve_exact(n).is_ok();
        u.push(1, 7, site("a"), 50, "1");
        u.push(2, 7, site("b"), 8, "2");
        u.admit();
        assert_eq!(u.chunk(1, 7, 0, &[1; 5]), Chunk::NoMemory("1"));
        assert!(!u.contains(1));
        assert_eq!(u.chunk(1, 7, 5, &[1; 5]), Chunk::Late, "lo que ya estaba admitido");
        assert_eq!(u.chunk(1, 7, 10, &[1]), Chunk::Refused);
        assert_eq!(u.chunk(2, 7, 0, &[2; 8]), Chunk::Done("2", vec![2u8; 8].into()));
        u.push(3, 7, site("a"), 50, "3");
        assert_eq!(grants(u.admit()), [(3, 10)]);
    }

    #[test]
    fn what_was_not_asked_for_is_refused_and_what_was_on_its_way_is_not() {
        let mut u = new();
        u.push(1, 7, site("a"), 30, "1");
        assert_eq!(u.chunk(1, 7, 0, &[0]), Chunk::Refused, "sin sitio todavia");
        u.admit();
        assert_eq!(u.chunk(2, 7, 0, &[0]), Chunk::Refused, "nadie la pidio");
        assert_eq!(u.chunk(1, 8, 0, &[0]), Chunk::Refused, "de otro proceso");
        assert_eq!(u.chunk(1, 7, 1, &[0]), Chunk::Refused, "fuera de orden");
        assert_eq!(u.chunk(1, 7, 0, &[0; 11]), Chunk::Refused, "de mas");
        assert_eq!(u.remove(|_, tag| *tag == "1").len(), 1);
        assert_eq!(u.chunk(1, 7, 0, &[0; 4]), Chunk::Late);
        assert_eq!(u.chunk(1, 7, 4, &[0; 6]), Chunk::Late);
        assert_eq!(u.chunk(1, 7, 10, &[0]), Chunk::Refused, "ya llego todo lo admitido");
    }

    #[test]
    fn only_a_stalled_upload_that_others_wait_for_is_cut() {
        let mut u = new();
        u.push(1, 7, site("a"), 50, "1");
        u.admit();
        assert!(u.stalled(Duration::ZERO).is_empty(), "nadie espera");
        u.push(2, 7, site("b"), 50, "2");
        u.push(3, 7, site("c"), 50, "3");
        u.admit();
        let mut cut: Vec<u32> = u.stalled(Duration::ZERO).into_iter().map(|d| d.key).collect();
        cut.sort_unstable();
        assert_eq!(cut, [1, 2]);
        assert_eq!(grants(u.admit()), [(3, 10)]);
    }
}
