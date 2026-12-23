//! Pool de conexiones keep-alive (HTTP/1.1) y conexiones HTTP/2 compartidas.
//!
//! Las conexiones se separan por sitio de nivel superior para que no sirvan de canal de rastreo
//! entre sitios (como la particion por NetworkIsolationKey de Chromium).

use crate::error::{NetError, TimeoutPhase};
use crate::h1::Conn;
use crate::h2::H2Conn;
use std::collections::HashMap;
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
    /// Conexiones HTTPS en curso cuyo ALPN aun no se conoce.
    connecting: HashMap<PoolKey, usize>,
}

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

    fn lock(&self) -> MutexGuard<'_, State> {
        match self.st.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Obtiene una conexion reutilizable o un permiso para abrir una nueva.
    /// `ip_ok` vuelve a comprobar la IP de una conexion reutilizada (red local).
    pub(crate) fn acquire(
        self: &Arc<Pool>,
        key: &PoolKey,
        fresh_only: bool,
        cancel: &AtomicBool,
        deadline: Instant,
        ip_ok: &dyn Fn(std::net::SocketAddr) -> bool,
    ) -> Result<Acquired, NetError> {
        let mut st = self.lock();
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
                // Si hay una conexion HTTPS en curso, puede acabar en HTTP/2: se espera.
                if key.https && st.connecting.get(key).copied().unwrap_or(0) > 0 {
                    st = self.wait(st);
                    continue;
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
            st = self.wait(st);
        }
    }

    /// Plaza para abrir de antemano una conexion de `key` (`preconnect`): solo si no hay ninguna
    /// abierta, abriendose o en reposo. No espera.
    pub(crate) fn reserve(self: &Arc<Pool>, key: &PoolKey) -> Option<Permit> {
        let mut st = self.lock();
        if st.open.get(key).copied().unwrap_or(0) > 0 || st.h2.get(key).is_some_and(|c| c.is_usable()) {
            return None;
        }
        *st.open.entry(key.clone()).or_insert(0) += 1;
        if key.https {
            *st.connecting.entry(key.clone()).or_insert(0) += 1;
        }
        Some(Permit { pool: self.clone(), key: key.clone(), connecting: key.https, released: false })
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

    fn put_idle(&self, key: PoolKey, mut conn: Conn) {
        let mut st = self.lock();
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
            dec(&mut st.connecting, key);
        }
        drop(st);
        self.cv.notify_all();
    }

    fn done_connecting(&self, key: &PoolKey) {
        let mut st = self.lock();
        dec(&mut st.connecting, key);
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
                self.pool.put_idle(self.key.clone(), c);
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
