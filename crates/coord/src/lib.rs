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
//! Limites: clientes por documento y por proceso, canales y locks por proceso, y mensajes
//! entregados al renderer que la pagina aun no ha procesado (en bytes y en numero, por cliente y
//! por proceso). Pasado ese tope, los mensajes para ese cliente esperan aqui, en orden, a que su
//! pagina procese los anteriores: ninguno se descarta. Lo que espera de un proceso remitente por
//! encima de [`FREE_BACKLOG`] ademas retiene su sitio en la ventana de envio (ver
//! [`Held`]), asi que quien manda mas deprisa de lo que se lee espera en su propia memoria y el
//! navegador no acumula sin fin. Las respuestas a `query()` tienen tope de bytes y pocas en vuelo
//! por cliente; las demas esperan a que la pagina lea las anteriores. El trabajo de cada orden es
//! lineal en lo que toca.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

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
/// Clientes de un documento: el y sus workers dedicados vivos (16 por pagina en el renderer),
/// con margen para los que terminan y aun no avisaron. El numero de worker lo elige el
/// renderer: sin tope, un renderer comprometido haria que cada mensaje saliera miles de veces.
const MAX_DOC_CLIENTS: usize = 64;
/// Bytes de mensajes enviados a un cliente que aun no dijo haber entregado.
const MAX_CLIENT_PENDING: u64 = 16 << 20;
/// Lo mismo, sumando todos los clientes de un proceso.
const MAX_HOST_PENDING: u64 = 64 << 20;
// Un mensaje mayor que `MAX_CLIENT_PENDING` va cuando el cliente no tiene nada pendiente, y solo uno
// a la vez por proceso.
/// Bytes de un proceso remitente que pueden esperar (mas [`QUEUED_COST`] por cada cliente que
/// espera cada uno) sin retener su ventana de envio: lo que una pagina manda a quien tarda, o a
/// una pestana congelada, no la para.
const FREE_BACKLOG: u64 = 64 << 20;
/// Lo que cuenta cada entrada que espera, ademas de los bytes del mensaje.
const QUEUED_COST: u64 = 128;
/// Mensajes enviados a un cliente y aun no entregados, cuenten lo que cuenten sus bytes.
const MAX_CLIENT_MESSAGES: usize = 4096;
/// Lo mismo, por proceso.
const MAX_HOST_MESSAGES: usize = 16384;
/// Respuestas a `query()` enviadas a un cliente y aun no leidas.
const MAX_SNAPSHOTS_IN_FLIGHT: usize = 2;
/// Lo mismo, sumando los clientes de un proceso.
const MAX_HOST_SNAPSHOTS: usize = 16;
/// Consultas que esperan turno por cliente; mas alla fallan.
const MAX_QUEUED_QUERIES: usize = 256;
/// Bytes de nombres y `clientId` de una respuesta a `query()` (con el maximo de locks y nombres
/// largos serian varios MiB por consulta). Lo que no cabe no se lista.
const MAX_SNAPSHOT_BYTES: usize = 256 << 10;

/// Documento (`ctx` 0) o worker de un renderer.
#[derive(Clone, Copy, Debug, Eq, Hash)]
#[cfg_attr(not(test), derive(PartialEq))]
#[cfg_attr(test, allow(clippy::derived_hash_with_manual_eq))]
pub struct Client {
    pub host: u32,
    pub page: PageId,
    pub doc: DocumentId,
    pub ctx: u32,
}

#[cfg(test)]
thread_local! {
    /// Comparaciones de clientes hechas en este hilo: una busqueda lineal entre los clientes
    /// (coste cuadratico al repartir) se nota aqui aunque no cuente pasos.
    static COMPARISONS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// En las pruebas, igual que la derivada pero contando cada comparacion.
#[cfg(test)]
impl PartialEq for Client {
    fn eq(&self, o: &Client) -> bool {
        COMPARISONS.with(|c| c.set(c.get() + 1));
        (self.host, self.page, self.doc, self.ctx) == (o.host, o.page, o.doc, o.ctx)
    }
}

/// Ambito: origen y particion, aparte en incognito. Un origen opaco solo es igual a si mismo.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Key {
    pub incognito: bool,
    pub partition: String,
    pub origin: Origin,
}

/// Lo que retiene el sitio del remitente en su ventana de envio hasta que se suelta.
pub type Held = Arc<dyn std::any::Any + Send + Sync>;

/// Un mensaje que espera a que quepa en alguno de sus destinatarios.
struct Posted {
    data: Arc<Vec<u8>>,
    /// Proceso que lo mando.
    from: u32,
    held: Option<Held>,
}

struct Queued {
    channels: Vec<u32>,
    msg: Arc<Posted>,
}

/// Lo que hay que enviar a un cliente.
pub enum Out {
    /// Mensaje para los canales `channels` del cliente.
    Message {
        to: Client,
        channels: Vec<u32>,
        data: Arc<Vec<u8>>,
        /// Proceso que lo mando: paga lo que espere en el navegador para llegar.
        from: u32,
        held: Option<Held>,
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
    /// Mensajes enviados que el cliente aun no entrego.
    messages: usize,
    /// Lo que espera a que quepa, en orden.
    backlog: VecDeque<Queued>,
    /// Esta en la lista de atascados de su proceso.
    blocked: bool,
    /// Locks concedidos y peticiones pendientes: numero -> nombre (para soltarlos sin buscar).
    locks: HashMap<u32, String>,
    /// Respuestas a `query()` enviadas y aun no leidas.
    snapshots: usize,
    /// Consultas que esperan turno.
    queries: VecDeque<u32>,
    /// Esta en la lista de espera de su proceso.
    waiting: bool,
}

#[derive(Default)]
struct HostUse {
    clients: usize,
    channels: usize,
    locks: usize,
    pending: u64,
    messages: usize,
    /// Mensajes mayores que `MAX_CLIENT_PENDING` en vuelo.
    big: usize,
    /// Clientes con mensajes esperando, en orden.
    blocked: VecDeque<Client>,
    /// Respuestas a `query()` en vuelo.
    snapshots: usize,
    /// Clientes con consultas que esperan turno, en orden.
    waiting: VecDeque<Client>,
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
    /// Clientes de cada documento: (proceso, pagina, documento).
    docs: HashMap<(u32, PageId, DocumentId), usize>,
    out: Vec<Out>,
    /// Bytes que esperan de cada proceso remitente (ver [`FREE_BACKLOG`]).
    queued: HashMap<u32, u64>,
    /// Pasos de trabajo hechos (suscriptores recorridos, turnos de consultas y entradas de
    /// respuestas): las pruebas comprueban con el que el coste es lineal, sin medir tiempos.
    steps: u64,
}

/// `clientId` nuevo: 128 bits al azar (no deja ver cuantos clientes hay de otros origenes).
/// `None`: el sistema no los da.
pub fn client_id() -> Option<String> {
    let mut b = [0u8; 16];
    rsm_sys::crypto::random_bytes(&mut b).ok()?;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Some(format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..]))
}

impl CoordHub {
    pub fn new() -> CoordHub {
        CoordHub::default()
    }

    /// Estado del cliente; el ambito se fija la primera vez (si despues cambia una excepcion del
    /// usuario, el documento sigue con el suyo hasta que se va).
    /// `None`: el documento o el proceso ya tienen demasiados clientes (los numeros de worker los
    /// elige el renderer; sin tope, el navegador guardaria estado sin fin).
    fn client(&mut self, c: Client, key: &Key) -> Option<&mut ClientState> {
        if !self.clients.contains_key(&c) {
            let d = self.docs.get(&(c.host, c.page, c.doc)).copied().unwrap_or(0);
            let h = self.hosts.entry(c.host).or_default();
            if h.clients >= MAX_HOST_CLIENTS || d >= MAX_DOC_CLIENTS {
                return None;
            }
            h.clients += 1;
            *self.docs.entry((c.host, c.page, c.doc)).or_default() += 1;
        }
        Some(self.clients.entry(c).or_insert_with(|| ClientState {
            key: key.clone(),
            // Sin generador del sistema no hay sesion que valga; un valor fijo no filtra nada.
            id: client_id().unwrap_or_else(|| "00000000-0000-0000-0000-000000000000".into()),
            channels: HashMap::new(),
            pending: 0,
            messages: 0,
            backlog: VecDeque::new(),
            blocked: false,
            locks: HashMap::new(),
            snapshots: 0,
            queries: VecDeque::new(),
            waiting: false,
        }))
    }

    /// Orden de un `BroadcastChannel`; `held`, con un envio, es lo que retiene al remitente si tiene
    /// que esperar. `Err`: el renderer mintio (violacion del protocolo).
    pub fn broadcast(&mut self, c: Client, key: &Key, op: BroadcastOp, held: Option<Held>) -> Result<(), String> {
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
                let targets = self.targets(c, channel);
                self.post(c.host, targets, data.0, held);
            }
            BroadcastOp::Delivered { bytes } => self.returned(c, bytes),
        }
        Ok(())
    }

    /// Contesta que la peticion o consulta `id` falla, sin atenderla.
    pub fn refuse_lock(&mut self, c: Client, id: u32) {
        self.out.push(Out::Lock { to: c, event: LockEvent::Failed { id } });
    }

    /// Quien oiria ahora un envio del canal `channel` de `c`.
    pub fn targets(&mut self, c: Client, channel: u32) -> Vec<(Client, Vec<u32>)> {
        // Un canal que no se pudo abrir (proceso lleno) no envia nada.
        let Some(st) = self.clients.get(&c) else { return Vec::new() };
        let Some(name) = st.channels.get(&channel) else { return Vec::new() };
        let Some(subs) = self.subs.get(&(st.key.clone(), name.clone())) else { return Vec::new() };
        // Un mensaje por cliente con todos sus canales, menos el que lo envia, en el orden en que
        // se abrieron.
        let mut targets: Vec<(Client, Vec<u32>)> = Vec::new();
        let mut index: HashMap<Client, usize> = HashMap::new();
        for &(to, ch) in subs {
            self.steps += 1;
            if (to, ch) == (c, channel) {
                continue;
            }
            match index.get(&to) {
                Some(&i) => targets[i].1.push(ch),
                None => {
                    index.insert(to, targets.len());
                    targets.push((to, vec![ch]));
                }
            }
        }
        targets
    }

    /// Manda `data`, del proceso `from`, a `targets` (ver [`Self::targets`]); los que ya no esten
    /// se saltan.
    pub fn post(&mut self, from: u32, targets: Vec<(Client, Vec<u32>)>, data: Vec<u8>, held: Option<Held>) {
        let data = Arc::new(data);
        let len = data.len() as u64;
        let mut queued: Option<Arc<Posted>> = None;
        for (to, channels) in targets {
            let Some(st) = self.clients.get_mut(&to) else { continue };
            let h = self.hosts.entry(to.host).or_default();
            // Sin adelantar a lo que ya espera para el.
            if st.backlog.is_empty() && room(st, h, len) {
                send(st, h, len);
                self.out.push(Out::Message { to, channels, data: data.clone(), from, held: held.clone() });
                continue;
            }
            let msg = queued.get_or_insert_with(|| {
                let n = self.queued.entry(from).or_default();
                let over = *n + len > FREE_BACKLOG;
                *n += len;
                Arc::new(Posted { data: data.clone(), from, held: held.clone().filter(|_| over) })
            });
            *self.queued.entry(from).or_default() += QUEUED_COST;
            st.backlog.push_back(Queued { channels, msg: msg.clone() });
            if !std::mem::replace(&mut st.blocked, true) {
                h.blocked.push_back(to);
            }
        }
    }

    /// Un mensaje de `bytes` bytes dejo de estar pendiente de `c`: lo entrego a su pagina, o el
    /// navegador lo descarto antes de enviarlo.
    pub fn returned(&mut self, c: Client, bytes: u64) {
        let Some(st) = self.clients.get_mut(&c) else { return };
        let was_big = st.pending > MAX_CLIENT_PENDING;
        let n = bytes.min(st.pending);
        st.pending -= n;
        let m = usize::from(st.messages > 0);
        st.messages -= m;
        if let Some(h) = self.hosts.get_mut(&c.host) {
            h.pending = h.pending.saturating_sub(n);
            h.messages = h.messages.saturating_sub(m);
            if was_big && st.pending <= MAX_CLIENT_PENDING {
                h.big = h.big.saturating_sub(1);
            }
        }
        self.send_queued(c);
        self.send_blocked(c.host);
    }

    /// Manda, en orden, lo que esperaba para `c` y ya cabe.
    fn send_queued(&mut self, c: Client) {
        let Some(st) = self.clients.get_mut(&c) else { return };
        let h = self.hosts.entry(c.host).or_default();
        while let Some(len) = st.backlog.front().map(|q| q.msg.data.len() as u64) {
            if !room(st, h, len) {
                break;
            }
            let Some(q) = st.backlog.pop_front() else { break };
            self.steps += 1;
            send(st, h, len);
            let (data, from, held) = (q.msg.data.clone(), q.msg.from, q.msg.held.clone());
            self.out.push(Out::Message { to: c, channels: q.channels, data, from, held });
            unqueue(&mut self.queued, q.msg);
        }
        if !st.backlog.is_empty() && !std::mem::replace(&mut st.blocked, true) {
            h.blocked.push_back(c);
        }
    }

    /// Lo mismo para los demas clientes del proceso, por turnos, mientras le quede sitio.
    fn send_blocked(&mut self, host: u32) {
        let turns = self.hosts.get(&host).map_or(0, |h| h.blocked.len());
        for _ in 0..turns {
            let Some(h) = self.hosts.get_mut(&host) else { return };
            if h.messages >= MAX_HOST_MESSAGES || h.pending >= MAX_HOST_PENDING {
                return;
            }
            let Some(c) = h.blocked.pop_front() else { return };
            self.steps += 1;
            if let Some(st) = self.clients.get_mut(&c) {
                st.blocked = false;
                self.send_queued(c);
            }
        }
    }

    /// Lo que espera de `sender` ya no se entrega (se le expulsa).
    pub fn forget_sender(&mut self, sender: u32) {
        if self.queued.remove(&sender).is_some() {
            for st in self.clients.values_mut() {
                st.backlog.retain(|q| q.msg.from != sender);
            }
        }
    }

    /// Bytes de `BroadcastChannel` pendientes de un proceso.
    pub fn pending_of(&self, host: u32) -> u64 {
        self.hosts.get(&host).map_or(0, |h| h.pending)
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
                if st.locks.contains_key(&id) {
                    return Err("Web Locks: peticion repetida".into());
                }
                let space = self.spaces.entry(key).or_default();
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
                        uncount(&mut self.clients, &mut self.hosts, l.client, l.id);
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
                    st.locks.insert(id, name.clone());
                }
                self.hosts.entry(c.host).or_default().locks += 1;
                space.process(&name, &mut self.out);
            }
            LockOp::Release { id } => {
                let Some(name) = st.locks.get(&id).cloned() else { return Ok(()) };
                let Some(space) = self.spaces.get_mut(&key) else { return Ok(()) };
                remove_from(space, &name, |l| l.client == c && l.id == id);
                uncount(&mut self.clients, &mut self.hosts, c, id);
                space.process(&name, &mut self.out);
                if space.is_empty() {
                    self.spaces.remove(&key);
                }
            }
            LockOp::Query { id } => {
                if st.queries.len() >= MAX_QUEUED_QUERIES {
                    self.out.push(Out::Lock { to: c, event: LockEvent::Failed { id } });
                    return Ok(());
                }
                st.queries.push_back(id);
                if !st.waiting {
                    st.waiting = true;
                    self.hosts.entry(c.host).or_default().waiting.push_back(c);
                }
                self.serve_queries(c.host);
            }
            LockOp::SnapshotRead {} => {
                if st.snapshots > 0 {
                    st.snapshots -= 1;
                    if let Some(h) = self.hosts.get_mut(&c.host) {
                        h.snapshots = h.snapshots.saturating_sub(1);
                    }
                }
                self.serve_queries(c.host);
            }
        }
        Ok(())
    }

    /// Contesta, por turno, las consultas que esperan en el proceso `host` mientras quepan en
    /// vuelo (por cliente y por proceso). Una vuelta como mucho por la lista de espera.
    fn serve_queries(&mut self, host: u32) {
        let Some(h) = self.hosts.get_mut(&host) else { return };
        let mut todo = Vec::new();
        for _ in 0..h.waiting.len() {
            self.steps += 1;
            if h.snapshots >= MAX_HOST_SNAPSHOTS {
                break;
            }
            let Some(c) = h.waiting.pop_front() else { break };
            let Some(st) = self.clients.get_mut(&c) else { continue };
            if st.snapshots < MAX_SNAPSHOTS_IN_FLIGHT
                && let Some(id) = st.queries.pop_front()
            {
                st.snapshots += 1;
                h.snapshots += 1;
                todo.push((c, st.key.clone(), id));
            }
            if st.queries.is_empty() {
                st.waiting = false;
            } else {
                h.waiting.push_back(c);
            }
        }
        for (c, key, id) in todo {
            self.answer(c, &key, id);
        }
    }

    /// Responde a la consulta `id` de `c` con lo que hay ahora en su ambito: lo concedido por
    /// orden de concesion y lo pedido por orden de peticion, hasta [`MAX_SNAPSHOT_BYTES`].
    fn answer(&mut self, c: Client, key: &Key, id: u32) {
        let (mut held, mut pending) = (Vec::new(), Vec::new());
        if let Some(space) = self.spaces.get(key) {
            for (n, v) in &space.held {
                held.extend(v.iter().map(|l| (l.seq, n, l)));
            }
            for (n, v) in &space.queue {
                pending.extend(v.iter().map(|l| (l.seq, n, l)));
            }
        }
        held.sort_by_key(|x| x.0);
        pending.sort_by_key(|x| x.0);
        let mut budget = MAX_SNAPSHOT_BYTES;
        let mut steps = 0;
        let mut take = |v: Vec<(u64, &String, &Lock)>| -> Vec<LockInfo> {
            let mut out = Vec::new();
            for (_, name, l) in v.into_iter().take(limits::MAX_LOCK_SNAPSHOT) {
                steps += 1;
                let client = self.clients.get(&l.client).map_or_else(String::new, |s| s.id.clone());
                let cost = name.len() + client.len() + 16;
                if cost > budget {
                    break;
                }
                budget -= cost;
                out.push(LockInfo { name: name.clone(), exclusive: l.exclusive, client });
            }
            out
        };
        let (held, pending) = (take(held), take(pending));
        self.steps += steps;
        self.out.push(Out::Lock { to: c, event: LockEvent::Snapshot { id, held, pending } });
    }

    /// Se van los clientes que cumplen `f`: sus canales, locks y peticiones. Lo que esperaba
    /// detras de sus locks se concede.
    pub fn gone(&mut self, f: impl Fn(&Client) -> bool) {
        let gone: Vec<Client> = self.clients.keys().filter(|c| f(c)).copied().collect();
        let mut hosts: Vec<u32> = gone.iter().map(|c| c.host).collect();
        hosts.sort_unstable();
        hosts.dedup();
        for c in gone {
            let Some(st) = self.clients.remove(&c) else { continue };
            if let Some(d) = self.docs.get_mut(&(c.host, c.page, c.doc)) {
                *d -= 1;
                if *d == 0 {
                    self.docs.remove(&(c.host, c.page, c.doc));
                }
            }
            for (ch, name) in &st.channels {
                let k = (st.key.clone(), name.clone());
                if let Some(v) = self.subs.get_mut(&k) {
                    v.retain(|s| *s != (c, *ch));
                    if v.is_empty() {
                        self.subs.remove(&k);
                    }
                }
            }
            for q in st.backlog {
                unqueue(&mut self.queued, q.msg);
            }
            if let Some(h) = self.hosts.get_mut(&c.host) {
                if st.pending > MAX_CLIENT_PENDING {
                    h.big = h.big.saturating_sub(1);
                }
                h.channels -= st.channels.len();
                h.locks -= st.locks.len();
                h.snapshots = h.snapshots.saturating_sub(st.snapshots);
                h.pending = h.pending.saturating_sub(st.pending);
                h.messages = h.messages.saturating_sub(st.messages);
                h.clients -= 1;
                if h.clients == 0 {
                    self.hosts.remove(&c.host);
                }
            }
            if st.locks.is_empty() {
                continue;
            }
            let Some(space) = self.spaces.get_mut(&st.key) else { continue };
            let mut names: Vec<String> = st.locks.into_values().collect();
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
        // Lo en vuelo de los que se fueron deja sitio a lo que espera.
        for h in hosts {
            self.serve_queries(h);
            self.send_blocked(h);
        }
    }

    pub fn take_out(&mut self) -> Vec<Out> {
        std::mem::take(&mut self.out)
    }

    pub fn has_out(&self) -> bool {
        !self.out.is_empty()
    }
}

/// Si cabe otro mensaje de `len` bytes en vuelo hacia el cliente y su proceso.
fn room(st: &ClientState, h: &HostUse, len: u64) -> bool {
    let bytes =
        if len > MAX_CLIENT_PENDING { st.pending == 0 && h.big == 0 } else { st.pending + len <= MAX_CLIENT_PENDING && h.pending + len <= MAX_HOST_PENDING };
    bytes && st.messages < MAX_CLIENT_MESSAGES && h.messages < MAX_HOST_MESSAGES
}

/// Cuenta un mensaje que sale.
fn send(st: &mut ClientState, h: &mut HostUse, len: u64) {
    st.pending += len;
    h.pending += len;
    st.messages += 1;
    h.messages += 1;
    if len > MAX_CLIENT_PENDING {
        h.big += 1;
    }
}

/// Una entrada deja de esperar; con la ultima de su mensaje, tambien sus bytes.
fn unqueue(queued: &mut HashMap<u32, u64>, msg: Arc<Posted>) {
    let from = msg.from;
    let freed = QUEUED_COST + Arc::into_inner(msg).map_or(0, |m| m.data.len() as u64);
    if let Some(n) = queued.get_mut(&from) {
        *n = n.saturating_sub(freed);
        if *n == 0 {
            queued.remove(&from);
        }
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

/// El lock o peticion `id` de `c` ya no cuenta, ni para el cliente ni para su proceso.
fn uncount(clients: &mut HashMap<Client, ClientState>, hosts: &mut HashMap<u32, HostUse>, c: Client, id: u32) {
    if clients.get_mut(&c).and_then(|st| st.locks.remove(&id)).is_some()
        && let Some(h) = hosts.get_mut(&c.host)
    {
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
        h.broadcast(c, k, BroadcastOp::Open { channel, name: name.into() }, None).unwrap();
    }
    fn post(h: &mut CoordHub, c: Client, k: &Key, channel: u32, data: &[u8]) {
        h.broadcast(c, k, BroadcastOp::Post { channel, data: Bytes(data.to_vec()) }, None).unwrap();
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
                Out::Message { to, channels, data, .. } => Some((to, channels, data.as_ref().clone())),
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
        h.broadcast(t, &a(), BroadcastOp::Close { channel: 1 }, None).unwrap();
        post(&mut h, s, &a(), 1, b"x");
        post(&mut h, t, &a(), 1, b"y");
        let m = messages(&mut h);
        assert!(m.iter().all(|x| x.0 != t || x.1 == vec![2]) && m.iter().all(|x| x.2 == b"x"), "{m:?}");
        // Repetir un numero de canal abierto es mentir.
        assert!(h.broadcast(s, &a(), BroadcastOp::Open { channel: 1, name: "z".into() }, None).is_err());
    }

    /// Los mensajes de `bytes` que salen.
    fn sizes(h: &mut CoordHub) -> Vec<(Client, usize, u8)> {
        messages(h).into_iter().map(|(to, _, data)| (to, data.len(), data.first().copied().unwrap_or(0))).collect()
    }
    fn ack(h: &mut CoordHub, c: Client, bytes: u64) {
        h.broadcast(c, &a(), BroadcastOp::Delivered { bytes }, None).unwrap();
    }

    /// Lo que un cliente no ha entregado tiene tope: pasado, lo demas espera y sale en orden segun
    /// avisa de que lo entrego. Nada se pierde. Al irse, deja de contar.
    #[test]
    fn undelivered_bytes_wait_and_all_arrive_in_order() {
        let mut h = CoordHub::new();
        let (s, t) = (cl(1, 1, 0), cl(2, 2, 0));
        open(&mut h, s, &a(), 1, "c");
        open(&mut h, t, &a(), 1, "c");
        for i in 0..10u8 {
            post(&mut h, s, &a(), 1, &vec![i; 4 << 20]);
        }
        let mut got = sizes(&mut h);
        assert_eq!(got.len(), 4);
        for _ in 0..10 {
            // Un acuse de mas no da credito para mas de lo que cabe.
            ack(&mut h, t, 4 << 20);
            got.extend(sizes(&mut h));
        }
        assert_eq!(got, (0..10).map(|i| (t, 4 << 20, i)).collect::<Vec<_>>());
        ack(&mut h, t, u64::MAX);
        assert!(h.queued.is_empty() && h.clients[&t].backlog.is_empty());
    }

    /// Un mensaje mayor que el tope de un cliente sale cuando este no tiene nada pendiente, y por
    /// proceso solo uno a la vez.
    #[test]
    fn a_message_above_the_cap_goes_alone() {
        let mut h = CoordHub::new();
        let (s, t, u) = (cl(1, 1, 0), cl(2, 2, 0), cl(2, 3, 0));
        for c in [s, t, u] {
            open(&mut h, c, &a(), 1, "c");
        }
        let big = vec![1u8; (MAX_CLIENT_PENDING + 1) as usize];
        post(&mut h, s, &a(), 1, b"x");
        post(&mut h, s, &a(), 1, &big);
        assert_eq!(sizes(&mut h), [(t, 1, b'x'), (u, 1, b'x')]);
        ack(&mut h, t, 1);
        assert_eq!(sizes(&mut h), [(t, big.len(), 1)]);
        ack(&mut h, u, 1);
        assert_eq!(sizes(&mut h), [], "el proceso ya tiene uno grande en vuelo");
        ack(&mut h, t, big.len() as u64);
        assert_eq!(sizes(&mut h), [(u, big.len(), 1)]);
        // El que se va deja sitio a lo que esperaba.
        post(&mut h, s, &a(), 1, &big);
        assert_eq!(sizes(&mut h), []);
        h.gone(|c| *c == u);
        assert_eq!(sizes(&mut h), [(t, big.len(), 1)]);
        h.gone(|_| true);
        assert!(h.queued.is_empty() && h.hosts.is_empty());
    }

    /// Quien manda a alguien que no lee no se para hasta que espera mucho suyo; a partir de ahi, lo
    /// que manda retiene su sitio en la ventana hasta que sale o se descarta.
    #[test]
    fn a_large_backlog_holds_the_sender_back() {
        let mut h = CoordHub::new();
        let (s, t) = (cl(1, 1, 0), cl(2, 2, 0));
        open(&mut h, s, &a(), 1, "c");
        open(&mut h, t, &a(), 1, "c");
        let token: Arc<()> = Arc::new(());
        let one = 4 << 20;
        let free = (FREE_BACKLOG / one) as usize - 1;
        // Cuatro en vuelo y los que caben sin retener nada.
        for _ in 0..4 + free {
            let data = Bytes(vec![0; one as usize]);
            h.broadcast(s, &a(), BroadcastOp::Post { channel: 1, data }, Some(token.clone())).unwrap();
        }
        h.take_out();
        assert_eq!(Arc::strong_count(&token), 1, "nada retenido");
        for _ in 0..3 {
            let data = Bytes(vec![0; one as usize]);
            h.broadcast(s, &a(), BroadcastOp::Post { channel: 1, data }, Some(token.clone())).unwrap();
        }
        assert_eq!(Arc::strong_count(&token), 4, "lo que pasa del margen retiene al remitente");
        h.forget_sender(1);
        assert_eq!(Arc::strong_count(&token), 1);
        ack(&mut h, t, one);
        assert_eq!(sizes(&mut h), [], "lo de un expulsado no se entrega");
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
        // Clientes inventados (numeros de worker): tope por documento y por proceso.
        for ctx in 0..MAX_DOC_CLIENTS as u32 {
            open(&mut h, cl(5, 6, ctx), &a(), 1, "c");
        }
        events(&mut h);
        h.locks(cl(5, 6, 99_999), &a(), LockOp::Query { id: 1 }).unwrap();
        assert_eq!(events(&mut h), vec![(cl(5, 6, 99_999), LockEvent::Failed { id: 1 })]);
        // Al irse uno, cabe otro.
        h.gone(|c| *c == cl(5, 6, 0));
        h.locks(cl(5, 6, 99_999), &a(), LockOp::Query { id: 1 }).unwrap();
        assert!(matches!(events(&mut h)[..], [(_, LockEvent::Snapshot { id: 1, .. })]));
        for i in 0..MAX_HOST_CLIENTS as u32 {
            open(&mut h, cl(3, 100 + i / MAX_DOC_CLIENTS as u32, i % MAX_DOC_CLIENTS as u32), &a(), 1, "c");
        }
        events(&mut h);
        h.locks(cl(3, 9_999, 0), &a(), LockOp::Query { id: 1 }).unwrap();
        assert_eq!(events(&mut h), vec![(cl(3, 9_999, 0), LockEvent::Failed { id: 1 })]);
        // Canales: tope por cliente (mentira) y por proceso (se ignora).
        let w = cl(4, 5, 0);
        for ch in 0..limits::MAX_CLIENT_CHANNELS as u32 {
            open(&mut h, w, &a(), ch, "c");
        }
        assert!(h.broadcast(w, &a(), BroadcastOp::Open { channel: 999_999, name: "c".into() }, None).is_err());
    }

    /// Un renderer comprometido con muchos clientes en un canal y mensajes vacios: cada mensaje
    /// cuesta lo lineal (un paso por suscriptor), y lo que sale tiene tope aunque no pese nada.
    /// Antes, agrupar por cliente era cuadratico y los mensajes vacios no contaban.
    #[test]
    fn empty_messages_to_many_clients_are_bounded() {
        let mut h = CoordHub::new();
        // Tantos clientes como admite el proceso, repartidos en documentos.
        let n = MAX_HOST_CLIENTS as u32;
        let client = |i: u32| cl(1, 10 + i / MAX_DOC_CLIENTS as u32, i % MAX_DOC_CLIENTS as u32);
        for i in 0..n {
            open(&mut h, client(i), &a(), 1, "c");
        }
        assert_eq!(h.clients.len(), n as usize);
        let before = h.steps;
        let compared = COMPARISONS.with(|c| c.get());
        post(&mut h, client(0), &a(), 1, b"");
        assert_eq!(h.steps - before, n as u64, "un paso por suscriptor");
        // Agrupar por cliente compara unas pocas veces por suscriptor, no una por cada cliente
        // ya visto (eso serian n * n / 2).
        let compared = COMPARISONS.with(|c| c.get()) - compared;
        assert!(compared <= 4 * n as u64, "{compared} comparaciones para {n} suscriptores");
        assert_eq!(messages(&mut h).len(), n as usize - 1);
        // Sin acuses: en cuanto se llena la cuenta del proceso, nada mas sale (lo demas espera).
        let mut sent = n as usize - 1;
        for _ in 0..200 {
            post(&mut h, client(0), &a(), 1, b"");
            sent += messages(&mut h).len();
        }
        assert_eq!(sent, MAX_HOST_MESSAGES);
        assert!(h.steps - before <= 201 * n as u64);
        // Un acuse por mensaje devuelve el sitio.
        h.broadcast(client(1), &a(), BroadcastOp::Delivered { bytes: 0 }, None).unwrap();
        post(&mut h, client(0), &a(), 1, b"");
        assert_eq!(messages(&mut h), vec![(client(1), vec![1], vec![])]);
        // Por cliente: otro proceso que no acusa tampoco recibe sin fin.
        let (s, t) = (cl(2, 1, 0), cl(3, 1, 0));
        open(&mut h, s, &a(), 1, "d");
        open(&mut h, t, &a(), 1, "d");
        let mut got = 0;
        for _ in 0..MAX_CLIENT_MESSAGES + 10 {
            post(&mut h, s, &a(), 1, b"");
            got += messages(&mut h).len();
        }
        assert_eq!(got, MAX_CLIENT_MESSAGES);
    }

    /// `query()` con el maximo de locks y nombres largos: la respuesta tiene tope de bytes y
    /// solo hay pocas en vuelo por cliente; las demas esperan a que lea las anteriores.
    #[test]
    fn lock_queries_are_bounded() {
        let mut h = CoordHub::new();
        let name = |i: usize| format!("{i:04}{}", "x".repeat(limits::MAX_COORD_NAME - 4));
        for i in 0..MAX_HOST_LOCKS {
            let c = cl(1, 10 + (i / MAX_DOC_CLIENTS) as u32, (i % MAX_DOC_CLIENTS) as u32);
            h.locks(c, &a(), LockOp::Request { id: 1, name: name(i), exclusive: true, if_available: false, steal: false }).unwrap();
        }
        events(&mut h);
        let q = cl(2, 1, 0);
        for id in 1..=10 {
            h.locks(q, &a(), LockOp::Query { id }).unwrap();
        }
        let snaps = |h: &mut CoordHub| -> Vec<(u32, usize)> {
            events(h)
                .into_iter()
                .map(|(_, e)| match e {
                    LockEvent::Snapshot { id, held, pending } => (id, held.iter().chain(&pending).map(|l| l.name.len() + l.client.len() + 16).sum::<usize>()),
                    e => panic!("{e:?}"),
                })
                .collect()
        };
        let first = snaps(&mut h);
        assert_eq!(first.iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2], "dos en vuelo");
        assert!(first.iter().all(|x| x.1 <= MAX_SNAPSHOT_BYTES && x.1 > MAX_SNAPSHOT_BYTES / 2), "{first:?}");
        h.locks(q, &a(), LockOp::SnapshotRead {}).unwrap();
        assert_eq!(snaps(&mut h).iter().map(|x| x.0).collect::<Vec<_>>(), [3]);
        for _ in 0..5 {
            h.locks(q, &a(), LockOp::SnapshotRead {}).unwrap();
        }
        assert_eq!(snaps(&mut h).iter().map(|x| x.0).collect::<Vec<_>>(), [4, 5, 6, 7, 8]);
        // Esperan 9 y 10: la cola admite hasta su tope y lo demas falla.
        let last = 10 + MAX_QUEUED_QUERIES as u32 - 2 + 1;
        for id in 11..=last {
            h.locks(q, &a(), LockOp::Query { id }).unwrap();
        }
        assert_eq!(events(&mut h), vec![(q, LockEvent::Failed { id: last })]);
        // Se vacia la cola; los acuses de mas no dan credito.
        for _ in 0..MAX_QUEUED_QUERIES + 10 {
            h.locks(q, &a(), LockOp::SnapshotRead {}).unwrap();
        }
        assert_eq!(snaps(&mut h).len(), MAX_QUEUED_QUERIES);
        for id in 1..=3 {
            h.locks(q, &a(), LockOp::Query { id }).unwrap();
        }
        assert_eq!(snaps(&mut h).iter().map(|x| x.0).collect::<Vec<_>>(), [1, 2]);
        // Por proceso: muchos clientes que no leen tienen pocas en vuelo entre todos; las demas
        // salen cuando alguno lee o se va.
        let w = |i: u32| cl(7, 1 + i / MAX_DOC_CLIENTS as u32, i % MAX_DOC_CLIENTS as u32);
        for i in 0..MAX_HOST_SNAPSHOTS as u32 + 4 {
            h.locks(w(i), &a(), LockOp::Query { id: 1 }).unwrap();
        }
        assert_eq!(snaps(&mut h).len(), MAX_HOST_SNAPSHOTS);
        h.locks(w(0), &a(), LockOp::SnapshotRead {}).unwrap();
        assert_eq!(snaps(&mut h).len(), 1);
        h.gone(|c| *c == w(1) || *c == w(2));
        assert_eq!(snaps(&mut h).len(), 2);
        h.locks(w(0), &a(), LockOp::SnapshotRead {}).unwrap();
        assert_eq!(snaps(&mut h).len(), 0, "un acuse de quien no tiene nada en vuelo no deja sitio");
    }
}
