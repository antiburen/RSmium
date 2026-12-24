//! Pool de conexiones keep-alive (HTTP/1.1) y conexiones HTTP/2 compartidas.
//!
//! Las conexiones se separan por sitio de nivel superior para que no sirvan de canal de rastreo
//! entre sitios (como la particion por NetworkIsolationKey de Chromium).

use crate::error::{NetError, TimeoutPhase};
use crate::h1::Conn;
use crate::h2::H2Conn;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct PoolKey {
    pub https: bool,
    pub host: String,
    pub port: u16,
    pub partition: String,
    /// Con credenciales. Como en Fetch y en Chrome, las conexiones con y sin ellas no se comparten:
    /// el servidor no puede enlazar por la conexion lo anonimo con lo que lleva cookies.
    pub credentials: bool,
}

#[derive(Default)]
struct State {
    idle: HashMap<PoolKey, Vec<Conn>>,
    idle_total: usize,
    h2: HashMap<PoolKey, Arc<H2Conn>>,
    /// Conexiones HTTP/1.1 abiertas (en uso o en reposo) por clave.
    open: HashMap<PoolKey, usize>,
    /// Conexiones HTTPS en curso cuyo ALPN aun no se conoce; sin TLS, la que prepara un
    /// `preconnect`.
    connecting: HashMap<PoolKey, usize>,
    /// Claves sin TLS cuya conexion preparada ya espera una peticion.
    claimed: HashSet<PoolKey>,
    /// Peticiones que esperan plaza, por turno.
    waiting: HashMap<PoolKey, BTreeSet<Rank>>,
}

/// Turno de una peticion: su urgencia ([`Destination::urgency`]) y el orden en que se pidio.
///
/// [`Destination::urgency`]: crate::Destination
pub(crate) type Rank = (u8, u64);

pub(crate) struct Pool {
    st: Mutex<State>,
    cv: Condvar,
    per_host: usize,
    max_idle: usize,
    idle_timeout: Duration,
}

/// Lo que devuelve `acquire`.
pub(crate) enum Acquired {
    H1(Lease),
    H2(Arc<H2Conn>),
    /// Hay que abrir una conexion nueva; el permiso ya esta reservado.
    Connect(Permit),
}

/// Reserva de una plaza para una conexion HTTP/1.1. Al soltarla sin usar, se libera.
pub(crate) struct Permit {
    pool: Arc<Pool>,
    key: PoolKey,
    connecting: bool,
    released: bool,
}

/// Conexion HTTP/1.1 prestada. Si no se devuelve con `release`, se cierra.
pub(crate) struct Lease {
    pool: Arc<Pool>,
    pub key: PoolKey,
    pub conn: Option<Conn>,
}

impl Pool {
    pub(crate) fn new(per_host: usize, max_idle: usize, idle_timeout: Duration) -> Arc<Pool> {
        Arc::new(Pool { st: Mutex::new(State::default()), cv: Condvar::new(), per_host: per_host.max(1), max_idle, idle_timeout })
    }

    /// Cuantas peticiones esperan plaza.
    #[cfg(test)]
    pub(crate) fn waiting(&self) -> usize {
        self.lock().waiting.values().map(BTreeSet::len).sum()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.st.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Obtiene una conexion reutilizable o un permiso para abrir una nueva. Si hay que esperar
    /// plaza, se reparten por turno (`rank`). `ip_ok` vuelve a comprobar la IP de una conexion
    /// reutilizada (red local).
    pub(crate) fn acquire(
        self: &Arc<Pool>,
        key: &PoolKey,
        fresh_only: bool,
        rank: Rank,
        cancel: &AtomicBool,
        deadline: Instant,
        ip_ok: &dyn Fn(std::net::SocketAddr) -> bool,
    ) -> Result<Acquired, NetError> {
        let mut queued = false;
        let got = self.wait_for(key, fresh_only, rank, &mut queued, cancel, deadline, ip_ok);
        if queued {
            let mut st = self.lock();
            if let Some(w) = st.waiting.get_mut(key) {
                w.remove(&rank);
                if w.is_empty() {
                    st.waiting.remove(key);
                }
            }
            drop(st);
            // Puede que el siguiente tenga ya sitio.
            self.cv.notify_all();
        }
        got
    }

    #[allow(clippy::too_many_arguments)]
    fn wait_for(
        self: &Arc<Pool>,
        key: &PoolKey,
        fresh_only: bool,
        rank: Rank,
        queued: &mut bool,
        cancel: &AtomicBool,
        deadline: Instant,
        ip_ok: &dyn Fn(std::net::SocketAddr) -> bool,
    ) -> Result<Acquired, NetError> {
        let mut st = self.lock();
        let mut claim = false;
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(NetError::Cancelled);
            }
            if Instant::now() >= deadline {
                return Err(NetError::Timeout(TimeoutPhase::Connect));
            }
            if !fresh_only {
                if let Some(h2) = st.h2.get(key) {
                    if h2.is_usable() {
                        if h2.remote.is_none_or(ip_ok) {
                            return Ok(Acquired::H2(h2.clone()));
                        }
                    } else {
                        st.h2.remove(key);
                    }
                }
                // La plaza o la conexion libre es antes de quien tenga mejor turno.
                if st.waiting.get(key).and_then(BTreeSet::first).is_some_and(|first| *first < rank) {
                    st = self.queue(st, key, rank, queued);
                    continue;
                }
                let mut found = None;
                let State { idle, idle_total, open, .. } = &mut *st;
                if let Some(list) = idle.get_mut(key) {
                    let mut i = list.len();
                    while i > 0 {
                        i -= 1;
                        let expired = list[i].idle_since.elapsed() >= self.idle_timeout;
                        let ip_allowed = list[i].stream.tcp().peer_addr().map(ip_ok).unwrap_or(false);
                        if expired || list[i].is_stale() {
                            let mut c = list.remove(i);
                            c.stream.shutdown();
                            *idle_total -= 1;
                            dec(open, key);
                            continue;
                        }
                        if ip_allowed {
                            found = Some(list.remove(i));
                            *idle_total -= 1;
                            break;
                        }
                    }
                }
                if let Some(mut c) = found {
                    c.reused = true;
                    return Ok(Acquired::H1(Lease { pool: self.clone(), key: key.clone(), conn: Some(c) }));
                }
                if st.connecting.get(key).copied().unwrap_or(0) > 0 {
                    // Si hay una conexion HTTPS en curso, puede acabar en HTTP/2: se espera.
                    if key.https {
                        st = self.queue(st, key, rank, queued);
                        continue;
                    }
                    // Sin TLS no puede: una sola peticion se queda con la que prepara un
                    // `preconnect` y las demas abren la suya, como en Chrome.
                    if claim || st.claimed.insert(key.clone()) {
                        claim = true;
                        st = self.wait(st);
                        continue;
                    }
                }
            }
            let open = st.open.get(key).copied().unwrap_or(0);
            if open < self.per_host {
                *st.open.entry(key.clone()).or_insert(0) += 1;
                if key.https {
                    *st.connecting.entry(key.clone()).or_insert(0) += 1;
                }
                return Ok(Acquired::Connect(Permit { pool: self.clone(), key: key.clone(), connecting: key.https, released: false }));
            }
            // Si alguna conexion en reposo no sirve por la IP, se cierra para dejar sitio.
            let State { idle, idle_total, open, .. } = &mut *st;
            if let Some(list) = idle.get_mut(key)
                && let Some(mut c) = list.pop()
            {
                c.stream.shutdown();
                *idle_total -= 1;
                dec(open, key);
                continue;
            }
            st = self.queue(st, key, rank, queued);
        }
    }

    /// Apunta `rank` entre los que esperan (lo quita [`Pool::acquire`]) y espera un aviso.
    fn queue<'a>(&self, mut st: MutexGuard<'a, State>, key: &PoolKey, rank: Rank, queued: &mut bool) -> MutexGuard<'a, State> {
        st.waiting.entry(key.clone()).or_default().insert(rank);
        *queued = true;
        self.wait(st)
    }

    /// Plaza para abrir de antemano una conexion de `key` (`preconnect`): solo si no hay ninguna
    /// abierta, abriendose o en reposo. No espera.
    pub(crate) fn reserve(self: &Arc<Pool>, key: &PoolKey) -> Option<Permit> {
        let mut st = self.lock();
        if st.open.get(key).copied().unwrap_or(0) > 0 || st.h2.get(key).is_some_and(|c| c.is_usable()) {
            return None;
        }
        *st.open.entry(key.clone()).or_insert(0) += 1;
        // Tambien sin TLS: quien la pida mientras se abre la espera en vez de abrir otra.
        *st.connecting.entry(key.clone()).or_insert(0) += 1;
        Some(Permit { pool: self.clone(), key: key.clone(), connecting: true, released: false })
    }

    fn wait<'a>(&self, st: MutexGuard<'a, State>) -> MutexGuard<'a, State> {
        match self.cv.wait_timeout(st, crate::connect::POLL) {
            Ok((g, _)) => g,
            Err(p) => p.into_inner().0,
        }
    }

    /// Registra una conexion HTTP/2 nueva.
    pub(crate) fn add_h2(&self, key: &PoolKey, conn: Arc<H2Conn>) {
        let mut st = self.lock();
        let replace = st.h2.get(key).is_none_or(|c| !c.is_usable());
        if replace {
            st.h2.insert(key.clone(), conn);
        }
        drop(st);
        self.cv.notify_all();
    }

    /// Olvida la conexion HTTP/2 de `key` si es `conn` (tras un error).
    pub(crate) fn remove_h2(&self, key: &PoolKey, conn: &Arc<H2Conn>) {
        let mut st = self.lock();
        if st.h2.get(key).is_some_and(|c| Arc::ptr_eq(c, conn)) {
            st.h2.remove(key);
        }
    }

    /// Deja `conn` en reposo. Con `connecting`, ademas deja de estar abriendose, todo a la vez.
    fn put_idle(&self, key: PoolKey, mut conn: Conn, connecting: bool) {
        let mut st = self.lock();
        if connecting {
            st.end_connecting(&key);
        }
        conn.idle_since = Instant::now();
        conn.reused = false;
        st.idle.entry(key).or_default().push(conn);
        st.idle_total += 1;
        // Tope global: se cierra la que mas tiempo lleva en reposo.
        while st.idle_total > self.max_idle {
            let oldest = st.idle.iter().flat_map(|(k, v)| v.iter().enumerate().map(move |(i, c)| (k.clone(), i, c.idle_since))).min_by_key(|x| x.2);
            let Some((k, i, _)) = oldest else { break };
            if let Some(list) = st.idle.get_mut(&k) {
                let mut c = list.remove(i);
                c.stream.shutdown();
            }
            st.idle_total -= 1;
            dec(&mut st.open, &k);
        }
        st.idle.retain(|_, v| !v.is_empty());
        drop(st);
        self.cv.notify_all();
    }

    fn release_slot(&self, key: &PoolKey, connecting: bool) {
        let mut st = self.lock();
        dec(&mut st.open, key);
        if connecting {
            st.end_connecting(key);
        }
        drop(st);
        self.cv.notify_all();
    }

    fn done_connecting(&self, key: &PoolKey) {
        let mut st = self.lock();
        st.end_connecting(key);
        drop(st);
        self.cv.notify_all();
    }

    /// Cierra todo lo que esta en reposo.
    pub(crate) fn clear_idle(&self) {
        let mut st = self.lock();
        let idle = std::mem::take(&mut st.idle);
        for (k, list) in idle {
            for mut c in list {
                c.stream.shutdown();
                dec(&mut st.open, &k);
            }
        }
        st.idle_total = 0;
        st.h2.clear();
    }
}

impl State {
    fn end_connecting(&mut self, key: &PoolKey) {
        dec(&mut self.connecting, key);
        if !self.connecting.contains_key(key) {
            self.claimed.remove(key);
        }
    }
}

fn dec(map: &mut HashMap<PoolKey, usize>, key: &PoolKey) {
    if let Some(v) = map.get_mut(key) {
        *v = v.saturating_sub(1);
        if *v == 0 {
            map.remove(key);
        }
    }
}

impl Permit {
    /// La conexion quedo abierta como HTTP/1.1: el permiso pasa a la conexion.
    pub(crate) fn into_lease(mut self, conn: Conn) -> Lease {
        if self.connecting {
            self.pool.done_connecting(&self.key);
            self.connecting = false;
        }
        self.released = true;
        Lease { pool: self.pool.clone(), key: self.key.clone(), conn: Some(conn) }
    }

    /// La conexion preparada (`preconnect`) quedo abierta como HTTP/1.1: queda en reposo para
    /// quien la pida. Quien la espera nunca la ve ni en curso ni en reposo.
    pub(crate) fn into_idle(mut self, conn: Conn) {
        self.released = true;
        self.pool.put_idle(self.key.clone(), conn, self.connecting);
    }
}

impl Drop for Permit {
    /// Sin conexion (fallo o HTTP/2): se libera la plaza.
    fn drop(&mut self) {
        if !self.released {
            self.pool.release_slot(&self.key, self.connecting);
        }
    }
}

impl Lease {
    /// Devuelve la conexion al pool si se puede reutilizar; si no, la cierra.
    pub(crate) fn release(mut self, conn: Option<Conn>, reusable: bool) {
        let c = conn.or_else(|| self.conn.take());
        match (c, reusable) {
            (Some(c), true) => {
                self.conn = None;
                self.pool.put_idle(self.key.clone(), c, false);
                // La plaza sigue ocupada por la conexion en reposo.
                std::mem::forget(self);
            }
            (c, _) => {
                if let Some(mut c) = c {
                    c.stream.shutdown();
                }
                // Drop libera la plaza.
            }
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(mut c) = self.conn.take() {
            c.stream.shutdown();
        }
        self.pool.release_slot(&self.key, false);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// La plaza de un host va al de mejor turno de los que esperan, no al que despierte antes.
    #[test]
    fn host_slots_go_by_turn() {
        let pool = Pool::new(1, 4, Duration::from_secs(60));
        let key = PoolKey { https: false, host: "a.test".into(), port: 80, partition: "p".into(), credentials: true };
        let cancel = AtomicBool::new(false);
        // Los plazos solo evitan que la prueba se cuelgue.
        let limit = Instant::now() + Duration::from_secs(60);
        let take = |rank: Rank| match pool.acquire(&key, false, rank, &cancel, limit, &|_| true) {
            Ok(Acquired::Connect(permit)) => permit,
            _ => panic!("sin plaza"),
        };
        let held = take((0, 0));
        let (tx, rx) = mpsc::channel();
        std::thread::scope(|s| {
            for (i, rank) in [(5, 1), (5, 2), (1, 3), (0, 4)].into_iter().enumerate() {
                let (tx, take) = (tx.clone(), &take);
                s.spawn(move || {
                    let permit = take(rank);
                    tx.send(rank).unwrap();
                    drop(permit);
                });
                while pool.lock().waiting.get(&key).map_or(0, BTreeSet::len) <= i && Instant::now() < limit {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            drop(held);
        });
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [(0, 4), (1, 3), (5, 1), (5, 2)]);
        assert!(pool.lock().waiting.is_empty());
    }

    #[test]
    fn one_request_waits_for_a_preconnect_in_progress() {
        let pool = Pool::new(6, 4, Duration::from_secs(60));
        let key = PoolKey { https: false, host: "a.test".into(), port: 80, partition: "p".into(), credentials: true };
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let cancel = AtomicBool::new(false);
        // El plazo solo evita que la prueba se cuelgue.
        let limit = Instant::now() + Duration::from_secs(60);
        let permit = pool.reserve(&key).expect("nada abierto");
        std::thread::scope(|s| {
            let first = s.spawn(|| matches!(pool.acquire(&key, false, (0, 1), &cancel, limit, &|_| true), Ok(Acquired::H1(_))));
            while !first.is_finished() && !pool.lock().claimed.contains(&key) && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(1));
            }
            // La siguiente no espera: abre la suya, aunque la primera tenga mejor turno.
            let second = pool.acquire(&key, false, (0, 2), &cancel, limit, &|_| true);
            assert!(matches!(second, Ok(Acquired::Connect(_))), "la segunda peticion no abrio la suya");
            drop(second);
            let stream = std::net::TcpStream::connect(server.local_addr().unwrap()).unwrap();
            permit.into_idle(Conn::new(crate::connect::Stream::Plain(stream)));
            assert!(first.join().unwrap(), "la primera no uso la conexion preparada");
        });
        assert!(pool.lock().claimed.is_empty());
    }
}
