//! Coordinacion entre pestanas del navegador: `BroadcastChannel` y Web Locks.
//!
//! El ambito de los dos es la clave de almacenamiento del documento: su origen y la particion
//! de `localStorage` (la del sitio de nivel superior, o la suya si tiene excepcion), aparte en
//! incognito. La fija el navegador con lo que sabe del documento; el renderer solo elige sus
//! numeros de canal y de peticion, y nunca nombra a otro cliente. Asi un renderer comprometido
//! no puede escuchar ni bloquear claves de otro origen.
//!
//! Un cliente es un documento (`ctx` 0) o uno de sus workers dedicados. Cuando se va (navega,
//! se cierra, muere su renderer o termina el worker), [`CoordHub::gone`] le quita los canales,
//! los locks y las peticiones, y concede lo que esperaba detras.
//!
//! Limites: canales y locks por proceso, y bytes de mensajes entregados al renderer que la
//! pagina aun no ha procesado (por cliente y por proceso). Pasado ese tope, los mensajes para
//! ese cliente se descartan: ni el navegador ni el renderer acumulan memoria sin fin.

use rsm_protocol::{BroadcastOp, DocumentId, LockEvent, LockInfo, LockOp, PageId, limits};
use rsm_url::Origin;
use std::collections::{HashMap, VecDeque};
use std::sync::Arc;

/// Canales abiertos por proceso, sumando sus documentos y workers.
const MAX_HOST_CHANNELS: usize = 4096;
/// Locks concedidos y peticiones pendientes por proceso.
const MAX_HOST_LOCKS: usize = 4096;
/// Clientes (documentos y workers) por proceso que usan alguna de las dos interfaces.
const MAX_HOST_CLIENTS: usize = 4096;
/// Bytes de mensajes enviados a un cliente que aun no dijo haber entregado.
const MAX_CLIENT_PENDING: u64 = 16 << 20;
/// Lo mismo, sumando todos los clientes de un proceso.
const MAX_HOST_PENDING: u64 = 64 << 20;

/// Documento (`ctx` 0) o worker de un renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Client {
    pub host: u32,
    pub page: PageId,
    pub doc: DocumentId,
    pub ctx: u32,
}

/// Ambito: origen y particion, aparte en incognito. Un origen opaco solo es igual a si mismo.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub incognito: bool,
    pub partition: String,
    pub origin: Origin,
}

/// Lo que hay que enviar a un cliente.
#[derive(Debug, PartialEq)]
pub enum Out {
    /// Mensaje para los canales `channels` del cliente.
    Message {
        to: Client,
        channels: Vec<u32>,
        data: Arc<Vec<u8>>,
    },
    Lock {
        to: Client,
        event: LockEvent,
    },
}

struct ClientState {
    key: Key,
    /// `clientId` de Web Locks.
    id: String,
    channels: HashMap<u32, String>,
    /// Bytes enviados que el cliente aun no entrego.
    pending: u64,
    /// Locks concedidos mas peticiones pendientes.
    locks: usize,
}

#[derive(Default)]
struct HostUse {
    clients: usize,
    channels: usize,
    locks: usize,
    pending: u64,
}

struct Lock {
    client: Client,
    id: u32,
    exclusive: bool,
    /// Orden de peticion; al conceder, orden de concesion.
    seq: u64,
}

/// Locks de una clave.
#[derive(Default)]
struct Space {
    held: HashMap<String, Vec<Lock>>,
    queue: HashMap<String, VecDeque<Lock>>,
    seq: u64,
}

impl Space {
    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    /// Concede, por orden, lo que se pueda de la cola de `name`.
    fn process(&mut self, name: &str, out: &mut Vec<Out>) {
        while let Some(q) = self.queue.get_mut(name) {
            let Some(front) = q.front() else {
                self.queue.remove(name);
                break;
            };
            let held = self.held.get(name).map_or(&[][..], Vec::as_slice);
            let free = if front.exclusive { held.is_empty() } else { held.iter().all(|l| !l.exclusive) };
            if !free {
                break;
            }
            let Some(mut l) = q.pop_front() else { break };
            l.seq = self.next();
            out.push(Out::Lock { to: l.client, event: LockEvent::Granted { id: l.id } });
            self.held.entry(name.to_string()).or_default().push(l);
        }
    }

    fn is_empty(&self) -> bool {
        self.held.is_empty() && self.queue.is_empty()
    }
}

#[derive(Default)]
pub struct CoordHub {
    clients: HashMap<Client, ClientState>,
    /// Canales abiertos por ambito y nombre, en orden de apertura.
    subs: HashMap<(Key, String), Vec<(Client, u32)>>,
    spaces: HashMap<Key, Space>,
    hosts: HashMap<u32, HostUse>,
    out: Vec<Out>,
}

/// `clientId` nuevo: 128 bits al azar (no deja ver cuantos clientes hay de otros origenes).
fn client_id() -> String {
    let mut b = [0u8; 16];
    if rsm_sys::crypto::random_bytes(&mut b).is_err() {
        // Sin generador del sistema no hay sesion que valga; un valor fijo no filtra nada.
        b = [0; 16];
    }
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

impl CoordHub {
    pub fn new() -> CoordHub {
        CoordHub::default()
    }

    /// Estado del cliente; el ambito se fija la primera vez (si despues cambia una excepcion del
    /// usuario, el documento sigue con el suyo hasta que se va).
    /// `None`: el proceso ya tiene demasiados clientes (los numeros de worker los elige el
    /// renderer; sin tope, el navegador guardaria estado sin fin).
    fn client(&mut self, c: Client, key: &Key) -> Option<&mut ClientState> {
        if !self.clients.contains_key(&c) {
            let h = self.hosts.entry(c.host).or_default();
            if h.clients >= MAX_HOST_CLIENTS {
                return None;
            }
            h.clients += 1;
        }
        Some(self.clients.entry(c).or_insert_with(|| ClientState { key: key.clone(), id: client_id(), channels: HashMap::new(), pending: 0, locks: 0 }))
    }

    /// Orden de un `BroadcastChannel`. `Err`: el renderer mintio (violacion del protocolo).
    pub fn broadcast(&mut self, c: Client, key: &Key, op: BroadcastOp) -> Result<(), String> {
        match op {
            BroadcastOp::Open { channel, name } => {
                let used = self.hosts.get(&c.host).map_or(0, |h| h.channels);
                // Lleno el proceso: el canal no oye nada (un renderer honrado con muchos marcos).
                let Some(st) = self.client(c, key) else { return Ok(()) };
                if st.channels.contains_key(&channel) {
                    return Err("BroadcastChannel: canal repetido".into());
                }
                if st.channels.len() >= limits::MAX_CLIENT_CHANNELS {
                    return Err("BroadcastChannel: demasiados canales".into());
                }
                if used >= MAX_HOST_CHANNELS {
                    return Ok(());
                }
                st.channels.insert(channel, name.clone());
                let key = st.key.clone();
                self.hosts.entry(c.host).or_default().channels += 1;
                self.subs.entry((key, name)).or_default().push((c, channel));
            }
            BroadcastOp::Close { channel } => {
                let Some(st) = self.clients.get_mut(&c) else { return Ok(()) };
                let Some(name) = st.channels.remove(&channel) else { return Ok(()) };
                let k = (st.key.clone(), name);
                if let Some(v) = self.subs.get_mut(&k) {
                    v.retain(|s| *s != (c, channel));
                    if v.is_empty() {
                        self.subs.remove(&k);
                    }
                }
                if let Some(h) = self.hosts.get_mut(&c.host) {
                    h.channels -= 1;
                }
            }
            BroadcastOp::Post { channel, data } => {
                // Un canal que no se pudo abrir (proceso lleno) no envia nada.
                let Some(st) = self.clients.get(&c) else { return Ok(()) };
                let Some(name) = st.channels.get(&channel) else { return Ok(()) };
                let Some(subs) = self.subs.get(&(st.key.clone(), name.clone())) else { return Ok(()) };
                // Un mensaje por cliente con todos sus canales, menos el que lo envia.
                let mut targets: Vec<(Client, Vec<u32>)> = Vec::new();
                for &(to, ch) in subs {
                    if (to, ch) == (c, channel) {
                        continue;
                    }
                    match targets.iter_mut().find(|t| t.0 == to) {
                        Some(t) => t.1.push(ch),
                        None => targets.push((to, vec![ch])),
                    }
                }
                let data = Arc::new(data.0);
                let len = data.len() as u64;
                for (to, channels) in targets {
                    let Some(st) = self.clients.get_mut(&to) else { continue };
                    let h = self.hosts.entry(to.host).or_default();
                    if st.pending + len > MAX_CLIENT_PENDING || h.pending + len > MAX_HOST_PENDING {
                        continue;
                    }
                    st.pending += len;
                    h.pending += len;
                    self.out.push(Out::Message { to, channels, data: data.clone() });
                }
            }
            BroadcastOp::Delivered { bytes } => {
                let Some(st) = self.clients.get_mut(&c) else { return Ok(()) };
                let n = bytes.min(st.pending);
                st.pending -= n;
                if let Some(h) = self.hosts.get_mut(&c.host) {
                    h.pending = h.pending.saturating_sub(n);
                }
            }
        }
        Ok(())
    }

    /// Orden de Web Locks. `Err`: el renderer mintio (violacion del protocolo).
    pub fn locks(&mut self, c: Client, key: &Key, op: LockOp) -> Result<(), String> {
        if key.origin.is_opaque() {
            return Err("Web Locks desde un origen opaco".into());
        }
        let Some(st) = self.client(c, key) else {
            if let LockOp::Request { id, .. } | LockOp::Query { id } = op {
                self.out.push(Out::Lock { to: c, event: LockEvent::Failed { id } });
            }
            return Ok(());
        };
        let key = st.key.clone();
        match op {
            LockOp::Request { id, name, exclusive, if_available, steal } => {
                let space = self.spaces.entry(key).or_default();
                let mine = |l: &Lock| l.client == c && l.id == id;
                if space.held.values().flatten().chain(space.queue.values().flatten()).any(mine) {
                    return Err("Web Locks: peticion repetida".into());
                }
                let h = self.hosts.entry(c.host).or_default();
                if h.locks >= MAX_HOST_LOCKS {
                    self.out.push(Out::Lock { to: c, event: LockEvent::Failed { id } });
                    return Ok(());
                }
                let seq = space.next();
                let lock = Lock { client: c, id, exclusive, seq };
                if steal {
                    // Los que lo tenian lo pierden; la peticion pasa delante de todas.
                    for l in space.held.remove(&name).unwrap_or_default() {
                        self.out.push(Out::Lock { to: l.client, event: LockEvent::Stolen { id: l.id } });
                        uncount(&mut self.clients, &mut self.hosts, l.client);
                    }
                    space.queue.entry(name.clone()).or_default().push_front(lock);
                } else {
                    if if_available {
                        let held = space.held.get(&name).map_or(&[][..], Vec::as_slice);
                        let free = space.queue.get(&name).is_none_or(VecDeque::is_empty)
                            && if exclusive { held.is_empty() } else { held.iter().all(|l| !l.exclusive) };
                        if !free {
                            self.out.push(Out::Lock { to: c, event: LockEvent::NotAvailable { id } });
                            return Ok(());
                        }
                    }
                    space.queue.entry(name.clone()).or_default().push_back(lock);
                }
                if let Some(st) = self.clients.get_mut(&c) {
                    st.locks += 1;
                }
                self.hosts.entry(c.host).or_default().locks += 1;
                space.process(&name, &mut self.out);
            }
            LockOp::Release { id } => {
                let Some(space) = self.spaces.get_mut(&key) else { return Ok(()) };
                let has = |l: &Lock| l.client == c && l.id == id;
                let found = space
                    .held
                    .iter()
                    .find(|(_, v)| v.iter().any(has))
                    .map(|(n, _)| n.clone())
                    .or_else(|| space.queue.iter().find(|(_, q)| q.iter().any(has)).map(|(n, _)| n.clone()));
                let Some(name) = found else { return Ok(()) };
                remove_from(space, &name, |l| l.client == c && l.id == id);
                uncount(&mut self.clients, &mut self.hosts, c);
                space.process(&name, &mut self.out);
                if space.is_empty() {
                    self.spaces.remove(&key);
                }
            }
            LockOp::Query { id } => {
                let ids = |l: &Lock| LockInfo {
                    name: String::new(),
                    exclusive: l.exclusive,
                    client: self.clients.get(&l.client).map_or_else(String::new, |s| s.id.clone()),
                };
                let (mut held, mut pending) = (Vec::new(), Vec::new());
                if let Some(space) = self.spaces.get(&key) {
                    for (n, v) in &space.held {
                        held.extend(v.iter().map(|l| (l.seq, LockInfo { name: n.clone(), ..ids(l) })));
                    }
                    for (n, v) in &space.queue {
                        pending.extend(v.iter().map(|l| (l.seq, LockInfo { name: n.clone(), ..ids(l) })));
                    }
                }
                held.sort_by_key(|x| x.0);
                pending.sort_by_key(|x| x.0);
                let take = |v: Vec<(u64, LockInfo)>| v.into_iter().take(limits::MAX_LOCK_SNAPSHOT).map(|x| x.1).collect();
                self.out.push(Out::Lock { to: c, event: LockEvent::Snapshot { id, held: take(held), pending: take(pending) } });
            }
        }
        Ok(())
    }

    /// Se van los clientes que cumplen `f`: sus canales, locks y peticiones. Lo que esperaba
    /// detras de sus locks se concede.
    pub fn gone(&mut self, f: impl Fn(&Client) -> bool) {
        let gone: Vec<Client> = self.clients.keys().filter(|c| f(c)).copied().collect();
        for c in gone {
            let Some(st) = self.clients.remove(&c) else { continue };
            for (ch, name) in &st.channels {
                let k = (st.key.clone(), name.clone());
                if let Some(v) = self.subs.get_mut(&k) {
                    v.retain(|s| *s != (c, *ch));
                    if v.is_empty() {
                        self.subs.remove(&k);
                    }
                }
            }
            if let Some(h) = self.hosts.get_mut(&c.host) {
                h.channels -= st.channels.len();
                h.locks -= st.locks;
                h.pending = h.pending.saturating_sub(st.pending);
                h.clients -= 1;
                if h.clients == 0 {
                    self.hosts.remove(&c.host);
                }
            }
            if st.locks == 0 {
                continue;
            }
            let Some(space) = self.spaces.get_mut(&st.key) else { continue };
            let mut names: Vec<String> = space.held.keys().chain(space.queue.keys()).cloned().collect();
            names.sort();
            names.dedup();
            for name in names {
                remove_from(space, &name, |l| l.client == c);
                space.process(&name, &mut self.out);
            }
            if space.is_empty() {
                self.spaces.remove(&st.key);
            }
        }
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    pub fn has_out(&self) -> bool {
        !self.out.is_empty()
    }
}

/// Quita de `name` los locks y peticiones que cumplen `f`.
fn remove_from(space: &mut Space, name: &str, f: impl Fn(&Lock) -> bool) {
    if let Some(v) = space.held.get_mut(name) {
        v.retain(|l| !f(l));
        if v.is_empty() {
            space.held.remove(name);
        }
    }
    if let Some(q) = space.queue.get_mut(name) {
        q.retain(|l| !f(l));
        if q.is_empty() {
            space.queue.remove(name);
        }
    }
}

/// Un lock o peticion menos en la cuenta del cliente y de su proceso.
fn uncount(clients: &mut HashMap<Client, ClientState>, hosts: &mut HashMap<u32, HostUse>, c: Client) {
    if let Some(st) = clients.get_mut(&c) {
        st.locks = st.locks.saturating_sub(1);
    }
    if let Some(h) = hosts.get_mut(&c.host) {
        h.locks = h.locks.saturating_sub(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_protocol::Bytes;

    fn key(origin: &str, partition: &str, incognito: bool) -> Key {
        Key { incognito, partition: partition.into(), origin: rsm_url::Url::parse(origin).unwrap().origin() }
    }
    fn a() -> Key {
        key("https://a.example", "https://a.example", false)
    }
    fn cl(host: u32, page: PageId, ctx: u32) -> Client {
        Client { host, page, doc: 1, ctx }
    }
    fn open(h: &mut CoordHub, c: Client, k: &Key, channel: u32, name: &str) {
        h.broadcast(c, k, BroadcastOp::Open { channel, name: name.into() }).unwrap();
    }
    fn post(h: &mut CoordHub, c: Client, k: &Key, channel: u32, data: &[u8]) {
        h.broadcast(c, k, BroadcastOp::Post { channel, data: Bytes(data.to_vec()) }).unwrap();
    }
    fn req(h: &mut CoordHub, c: Client, id: u32, name: &str, exclusive: bool) {
        h.locks(c, &a(), LockOp::Request { id, name: name.into(), exclusive, if_available: false, steal: false }).unwrap();
    }
    fn release(h: &mut CoordHub, c: Client, id: u32) {
        h.locks(c, &a(), LockOp::Release { id }).unwrap();
    }
    /// Concesiones y demas novedades de locks: (cliente, evento).
    fn events(h: &mut CoordHub) -> Vec<(Client, LockEvent)> {
        h.take_out()
            .into_iter()
            .filter_map(|o| match o {
                Out::Lock { to, event } => Some((to, event)),
                Out::Message { .. } => None,
            })
            .collect()
    }
    fn messages(h: &mut CoordHub) -> Vec<(Client, Vec<u32>, Vec<u8>)> {
        h.take_out()
            .into_iter()
            .filter_map(|o| match o {
                Out::Message { to, channels, data } => Some((to, channels, data.as_ref().clone())),
                Out::Lock { .. } => None,
            })
            .collect()
    }

    /// El mensaje llega una vez a cada cliente con todos sus canales del mismo nombre y ambito,
    /// menos el que lo envia; otro nombre, otro origen, otra particion o incognito no lo oyen.
    #[test]
    fn broadcast_reaches_only_the_same_scope_and_name() {
        let mut h = CoordHub::new();
        let (s, t, u) = (cl(1, 1, 0), cl(2, 2, 0), cl(2, 2, 7));
        open(&mut h, s, &a(), 1, "canal");
        open(&mut h, s, &a(), 2, "canal");
        open(&mut h, t, &a(), 1, "canal");
        open(&mut h, t, &a(), 2, "canal");
        open(&mut h, t, &a(), 3, "otro");
        open(&mut h, u, &a(), 1, "canal");
        let others = [
            key("https://b.example", "https://a.example", false),
            key("https://a.example", "https://b.example", false),
            key("https://a.example", "https://a.example", true),
        ];
        for (i, k) in others.iter().enumerate() {
            open(&mut h, cl(3, 10 + i as u32, 0), k, 1, "canal");
        }
        post(&mut h, s, &a(), 1, b"hola");
        let mut m = messages(&mut h);
        m.sort_by_key(|x| (x.0.host, x.0.ctx));
        assert_eq!(m, vec![(s, vec![2], b"hola".to_vec()), (t, vec![1, 2], b"hola".to_vec()), (u, vec![1], b"hola".to_vec())]);
        // Cerrado, no envia ni recibe.
        h.broadcast(t, &a(), BroadcastOp::Close { channel: 1 }).unwrap();
        post(&mut h, s, &a(), 1, b"x");
        post(&mut h, t, &a(), 1, b"y");
        let m = messages(&mut h);
        assert!(m.iter().all(|x| x.0 != t || x.1 == vec![2]) && m.iter().all(|x| x.2 == b"x"), "{m:?}");
        // Repetir un numero de canal abierto es mentir.
        assert!(h.broadcast(s, &a(), BroadcastOp::Open { channel: 1, name: "z".into() }).is_err());
    }

    /// Lo que un cliente no ha entregado tiene tope: pasado, sus mensajes se descartan hasta que
    /// avisa de que los entrego. Al irse, deja de contar.
    #[test]
    fn undelivered_bytes_are_capped() {
        let mut h = CoordHub::new();
        let (s, t) = (cl(1, 1, 0), cl(2, 2, 0));
        open(&mut h, s, &a(), 1, "c");
        open(&mut h, t, &a(), 1, "c");
        let big = vec![0u8; 4 << 20];
        for _ in 0..5 {
            post(&mut h, s, &a(), 1, &big);
        }
        assert_eq!(messages(&mut h).len(), 4);
        h.broadcast(t, &a(), BroadcastOp::Delivered { bytes: 4 << 20 }).unwrap();
        post(&mut h, s, &a(), 1, &big);
        post(&mut h, s, &a(), 1, &big);
        assert_eq!(messages(&mut h).len(), 1);
        // Un acuse de mas no da credito.
        h.broadcast(t, &a(), BroadcastOp::Delivered { bytes: u64::MAX }).unwrap();
        h.broadcast(t, &a(), BroadcastOp::Delivered { bytes: u64::MAX }).unwrap();
        for _ in 0..5 {
            post(&mut h, s, &a(), 1, &big);
        }
        assert_eq!(messages(&mut h).len(), 4);
    }

    /// Exclusivo: uno a la vez y en orden; compartidos juntos; un exclusivo espera a que se
    /// suelten todos los compartidos y los que llegan detras de el esperan.
    #[test]
    fn exclusive_and_shared_queue_in_order() {
        let mut h = CoordHub::new();
        let (x, y, z) = (cl(1, 1, 0), cl(1, 2, 0), cl(2, 3, 0));
        req(&mut h, x, 1, "r", true);
        req(&mut h, y, 1, "r", true);
        assert_eq!(events(&mut h), vec![(x, LockEvent::Granted { id: 1 })]);
        release(&mut h, x, 1);
        assert_eq!(events(&mut h), vec![(y, LockEvent::Granted { id: 1 })]);
        release(&mut h, y, 1);
        req(&mut h, x, 2, "s", false);
        req(&mut h, y, 2, "s", false);
        req(&mut h, z, 1, "s", true);
        req(&mut h, x, 3, "s", false);
        assert_eq!(events(&mut h), vec![(x, LockEvent::Granted { id: 2 }), (y, LockEvent::Granted { id: 2 })]);
        release(&mut h, x, 2);
        assert_eq!(events(&mut h), vec![]);
        release(&mut h, y, 2);
        assert_eq!(events(&mut h), vec![(z, LockEvent::Granted { id: 1 })]);
        // Retirar una peticion que espera no concede nada; soltar el exclusivo da paso al resto.
        req(&mut h, y, 3, "s", true);
        release(&mut h, y, 3);
        release(&mut h, z, 1);
        assert_eq!(events(&mut h), vec![(x, LockEvent::Granted { id: 3 })]);
        // Otro nombre, u otro ambito con el mismo nombre, no espera.
        req(&mut h, y, 4, "otro", true);
        let w = cl(3, 4, 0);
        h.locks(
            w,
            &key("https://b.example", "https://b.example", false),
            LockOp::Request { id: 9, name: "s".into(), exclusive: true, if_available: false, steal: false },
        )
        .unwrap();
        assert_eq!(events(&mut h), vec![(y, LockEvent::Granted { id: 4 }), (w, LockEvent::Granted { id: 9 })]);
    }

    #[test]
    fn if_available_and_steal() {
        let mut h = CoordHub::new();
        let (x, y, z) = (cl(1, 1, 0), cl(1, 2, 0), cl(2, 3, 0));
        req(&mut h, x, 1, "r", true);
        req(&mut h, y, 1, "r", true);
        events(&mut h);
        let try_ = |h: &mut CoordHub, c, id, exclusive| {
            h.locks(c, &a(), LockOp::Request { id, name: "r".into(), exclusive, if_available: true, steal: false }).unwrap();
        };
        try_(&mut h, z, 1, false);
        assert_eq!(events(&mut h), vec![(z, LockEvent::NotAvailable { id: 1 })]);
        try_(&mut h, z, 2, true);
        try_(&mut h, z, 3, true);
        let ev = events(&mut h);
        assert_eq!(ev, vec![(z, LockEvent::NotAvailable { id: 2 }), (z, LockEvent::NotAvailable { id: 3 })]);
        // `steal`: el que lo tenia lo pierde y el ladron pasa delante de la cola.
        h.locks(z, &a(), LockOp::Request { id: 4, name: "r".into(), exclusive: true, if_available: false, steal: true }).unwrap();
        assert_eq!(events(&mut h), vec![(x, LockEvent::Stolen { id: 1 }), (z, LockEvent::Granted { id: 4 })]);
        // Soltar lo robado ya no hace nada; al soltar el ladron, sigue la cola.
        release(&mut h, x, 1);
        assert_eq!(events(&mut h), vec![]);
        release(&mut h, z, 4);
        assert_eq!(events(&mut h), vec![(y, LockEvent::Granted { id: 1 })]);
        // Libre: `ifAvailable` lo concede.
        release(&mut h, y, 1);
        try_(&mut h, z, 5, true);
        assert_eq!(events(&mut h), vec![(z, LockEvent::Granted { id: 5 })]);
    }

    /// `query()`: concedidos por orden de concesion y pendientes por orden de peticion, con el
    /// `clientId` (estable) de cada uno, solo del propio ambito.
    #[test]
    fn query_snapshot() {
        let mut h = CoordHub::new();
        let (x, y) = (cl(1, 1, 0), cl(1, 2, 0));
        req(&mut h, x, 1, "b", true);
        req(&mut h, y, 1, "a", false);
        req(&mut h, y, 2, "b", false);
        req(&mut h, x, 2, "a", true);
        h.locks(
            cl(9, 9, 0),
            &key("https://b.example", "https://b.example", false),
            LockOp::Request { id: 1, name: "z".into(), exclusive: true, if_available: false, steal: false },
        )
        .unwrap();
        events(&mut h);
        h.locks(x, &a(), LockOp::Query { id: 7 }).unwrap();
        let Some((_, LockEvent::Snapshot { id: 7, held, pending })) = events(&mut h).pop() else { panic!() };
        let names = |l: &[LockInfo]| l.iter().map(|i| format!("{}{}", i.name, i.exclusive)).collect::<Vec<_>>();
        assert_eq!(names(&held), ["btrue", "afalse"]);
        assert_eq!(names(&pending), ["bfalse", "atrue"]);
        let (cx, cy) = (&held[0].client, &held[1].client);
        assert!(cx != cy && cx.len() == 36 && *cx == pending[1].client && *cy == pending[0].client);
        h.locks(x, &a(), LockOp::Query { id: 8 }).unwrap();
        let Some((_, LockEvent::Snapshot { held: again, .. })) = events(&mut h).pop() else { panic!() };
        assert_eq!(&again[0].client, cx);
    }

    /// Al irse un cliente (documento o worker) se sueltan sus locks, se retiran sus peticiones
    /// y se cierran sus canales; lo que esperaba detras se concede.
    #[test]
    fn gone_clients_release_everything() {
        let mut h = CoordHub::new();
        let (doc, worker, other) = (cl(1, 1, 0), cl(1, 1, 3), cl(2, 2, 0));
        req(&mut h, worker, 1, "r", true);
        req(&mut h, doc, 1, "r", true);
        req(&mut h, worker, 2, "q", true);
        req(&mut h, other, 1, "q", true);
        req(&mut h, worker, 3, "q", true);
        open(&mut h, worker, &a(), 1, "c");
        open(&mut h, other, &a(), 1, "c");
        events(&mut h);
        h.gone(|c| *c == worker);
        let mut ev = events(&mut h);
        ev.sort_by_key(|e| e.0.host);
        assert_eq!(ev, vec![(doc, LockEvent::Granted { id: 1 }), (other, LockEvent::Granted { id: 1 })]);
        post(&mut h, other, &a(), 1, b"x");
        assert_eq!(messages(&mut h), vec![]);
        // Todo un renderer.
        h.gone(|c| c.host == 1);
        req(&mut h, other, 2, "r", true);
        assert_eq!(events(&mut h), vec![(other, LockEvent::Granted { id: 2 })]);
        h.gone(|_| true);
        assert!(h.clients.is_empty() && h.subs.is_empty() && h.spaces.is_empty() && h.hosts.is_empty());
    }

    /// Lo que un renderer no puede: locks desde un origen opaco, numeros repetidos; y los topes
    /// por proceso (que un renderer honrado con muchos marcos puede alcanzar) no expulsan.
    #[test]
    fn violations_and_process_limits() {
        let mut h = CoordHub::new();
        let x = cl(1, 1, 0);
        let opaque = Key { incognito: false, partition: String::new(), origin: rsm_url::Origin::new_opaque() };
        assert!(h.locks(x, &opaque, LockOp::Query { id: 1 }).is_err());
        req(&mut h, x, 1, "r", true);
        assert!(h.locks(x, &a(), LockOp::Request { id: 1, name: "s".into(), exclusive: true, if_available: false, steal: false }).is_err());
        events(&mut h);
        for id in 2..=MAX_HOST_LOCKS as u32 {
            req(&mut h, x, id, "r", true);
        }
        req(&mut h, cl(1, 2, 0), 1, "s", true);
        assert_eq!(events(&mut h), vec![(cl(1, 2, 0), LockEvent::Failed { id: 1 })]);
        // Otro proceso sigue pudiendo.
        req(&mut h, cl(2, 3, 0), 1, "s", true);
        assert_eq!(events(&mut h), vec![(cl(2, 3, 0), LockEvent::Granted { id: 1 })]);
        // Clientes inventados (numeros de worker): tope por proceso.
        for ctx in 0..MAX_HOST_CLIENTS as u32 {
            h.locks(cl(3, 4, ctx), &a(), LockOp::Query { id: 1 }).unwrap();
        }
        events(&mut h);
        h.locks(cl(3, 4, 99_999), &a(), LockOp::Query { id: 1 }).unwrap();
        assert_eq!(events(&mut h), vec![(cl(3, 4, 99_999), LockEvent::Failed { id: 1 })]);
        // Canales: tope por cliente (mentira) y por proceso (se ignora).
        let w = cl(4, 5, 0);
        for ch in 0..limits::MAX_CLIENT_CHANNELS as u32 {
            open(&mut h, w, &a(), ch, "c");
        }
        assert!(h.broadcast(w, &a(), BroadcastOp::Open { channel: 999_999, name: "c".into() }).is_err());
    }
}
