//! Motor de IndexedDB: bases de datos por origen, conexiones, versiones, transacciones y
//! cursores, en memoria y con registro en disco ([`crate::disk`]).
//!
//! Cada documento o worker que habla con el motor es un [`Client`]; el integrador (el
//! navegador) fija su particion y su origen, nunca el renderer. Los mensajes son listas de
//! [`Item`] cuyo primer elemento es la operacion ([`op`]). Los identificadores de conexiones,
//! transacciones y peticiones los elige el renderer, crecientes y por cliente: uno repetido o
//! que salta hacia atras es una violacion; uno ya terminado se ignora.
//!
//! Transacciones: se planifican por base de datos en orden de creacion; una de lectura y
//! escritura no empieza mientras viva otra anterior que comparta almacen, y ninguna convive
//! con una de cambio de version. Las de lectura y escritura guardan como deshacer el estado
//! anterior de cada registro; las de cambio de version, una copia de la base entera. Al
//! confirmar, sus cambios pasan al registro del origen, que se escribe en disco con
//! [`Backend::flush`] (durabilidad relajada, como Chrome por defecto).
//!
//! Los cursores no tienen estado aqui: cada peticion trae la posicion actual y el motor
//! aplica el algoritmo de iteracion del estandar, y devuelve ademas los siguientes registros
//! (lectura anticipada) para que el renderer no pida uno a uno.

use crate::disk::Disk;
use crate::key::{Key, KeyPath, MAX_KEY_BYTES, MAX_NAME, Range};
use crate::tlv::{Item, frame};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::ops::Bound;
use std::sync::Arc;

/// Codigos de operacion y de respuesta.
pub mod op {
    pub const OPEN: u32 = 1;
    pub const DELETE_DB: u32 = 2;
    pub const DATABASES: u32 = 3;
    pub const CLOSE: u32 = 4;
    pub const BEGIN: u32 = 5;
    pub const COMMIT: u32 = 6;
    pub const ABORT: u32 = 7;
    pub const VC_ACK: u32 = 8;
    /// El cliente (un worker) termino.
    pub const GONE: u32 = 9;
    pub const PUT: u32 = 20;
    pub const GET: u32 = 21;
    pub const GET_ALL: u32 = 22;
    pub const COUNT: u32 = 23;
    pub const DELETE: u32 = 24;
    pub const CLEAR: u32 = 25;
    pub const CURSOR: u32 = 26;
    pub const CREATE_STORE: u32 = 30;
    pub const DELETE_STORE: u32 = 31;
    pub const RENAME_STORE: u32 = 32;
    pub const CREATE_INDEX: u32 = 33;
    pub const DELETE_INDEX: u32 = 34;
    pub const RENAME_INDEX: u32 = 35;

    pub const R_OK: u32 = 100;
    pub const R_OPENED: u32 = 101;
    pub const R_UPGRADE: u32 = 102;
    pub const R_BLOCKED: u32 = 103;
    pub const R_VERSIONCHANGE: u32 = 104;
    pub const R_ERROR: u32 = 105;
    pub const R_COMPLETE: u32 = 106;
    pub const R_ABORTED: u32 = 107;
    pub const R_FORCE_CLOSE: u32 = 108;
}

/// Mutaciones del registro (en memoria y en disco).
pub(crate) mod m {
    pub const DB: u32 = 1;
    pub const DB_DEL: u32 = 2;
    pub const STORE: u32 = 3;
    pub const STORE_DEL: u32 = 4;
    pub const STORE_REN: u32 = 5;
    pub const INDEX: u32 = 6;
    pub const INDEX_DEL: u32 = 7;
    pub const INDEX_REN: u32 = 8;
    pub const PUT: u32 = 9;
    pub const DEL: u32 = 10;
    pub const CLEAR: u32 = 11;
    pub const GEN: u32 = 12;
}

/// Limites por cliente, origen y base de datos.
pub const MAX_CONNECTIONS_PER_CLIENT: usize = 1000;
pub const MAX_LIVE_TXNS_PER_CLIENT: usize = 10_000;
pub const MAX_DATABASES_PER_ORIGIN: usize = 10_000;
pub const MAX_STORES: usize = 10_000;
pub const MAX_INDEXES: usize = 1000;
/// Bytes de operaciones en cola de transacciones que aun no empezaron, por cliente.
pub const MAX_QUEUED_BYTES: usize = 512 << 20;
/// Con tantos bytes de operaciones retenidas entre todas las transacciones en marcha de un renderer,
/// sus lecturas dejan de esperar aunque no tenga margen: seguir acumulando lo acercaria a [`MAX_QUEUED_BYTES`] sin que haya dejado de recoger. Lo
/// que ella vuelque cuenta como salida sin recoger.
const HELD_BEHIND: usize = 64 << 20;
/// Valor maximo de un registro.
pub const MAX_VALUE: usize = 128 << 20;
/// Respuesta maxima (`getAll` de mucho): por encima, la peticion falla.
pub const MAX_REPLY: usize = 160 << 20;
/// Registros y bytes de lectura anticipada de un cursor.
pub const MAX_PREFETCH: u32 = 512;
const PREFETCH_BYTES: usize = 1 << 20;
/// Mayor clave que genera un generador (2^53).
const MAX_GENERATED: u64 = 1 << 53;

/// Quien habla con el motor: un documento (o un worker suyo, `ctx`) de un renderer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Client {
    pub host: u32,
    pub page: u32,
    pub doc: u64,
    pub ctx: u32,
}

/// Particion (sitio de nivel superior) y origen.
pub type OriginKey = (String, String);

/// Resultado de evaluar una ruta de claves sobre un valor guardado.
#[derive(Clone, Debug, PartialEq)]
pub enum Extracted {
    /// La ruta no lleva a ningun valor.
    None,
    /// Lleva a algo que no es una clave.
    Invalid,
    /// Una clave; con `multiEntry` y un array, sus elementos validos sin repetir.
    Keys(Vec<Key>),
}

/// Evalua una ruta de claves sobre los bytes de un valor (`multi`: `multiEntry`).
pub type Extractor = Arc<dyn Fn(&[u8], &KeyPath, bool) -> Extracted + Send + Sync>;

/// Pone una clave generada en los bytes de un valor, en la ruta dada (`None` si no cabe).
pub type Injector = Arc<dyn Fn(&[u8], &[u16], &Key) -> Option<Vec<u8>> + Send + Sync>;

/// Cuotas en bytes (claves y valores).
#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub per_origin: u64,
    pub total: u64,
}
impl Default for Quota {
    fn default() -> Quota {
        Quota { per_origin: 512 << 20, total: 4 << 30 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    ReadOnly,
    ReadWrite,
    VersionChange,
}

#[derive(Clone)]
pub(crate) struct Record {
    pub value: Arc<[u8]>,
    /// Claves de cada indice, para quitarlas al borrar.
    ikeys: Vec<(u32, Vec<Key>)>,
}

#[derive(Clone)]
pub(crate) struct Index {
    pub name: Vec<u16>,
    pub path: KeyPath,
    pub unique: bool,
    pub multi: bool,
    map: BTreeMap<Key, BTreeSet<Key>>,
}

#[derive(Clone)]
pub(crate) struct Store {
    pub name: Vec<u16>,
    pub path: Option<KeyPath>,
    pub auto_inc: bool,
    /// Siguiente clave generada (mas de 2^53: agotado).
    pub next_key: u64,
    pub records: BTreeMap<Key, Record>,
    pub indexes: BTreeMap<u32, Index>,
}

fn rec_size(k: &Key, v: &[u8]) -> u64 {
    (k.size() + v.len() + 32) as u64
}

impl Store {
    fn bytes(&self) -> u64 {
        self.records.iter().map(|(k, r)| rec_size(k, &r.value)).sum()
    }

    fn index_keys(&self, value: &[u8], pk: &Key, generated: bool, ex: &Extractor) -> Vec<(u32, Vec<Key>)> {
        let mut out = Vec::new();
        for (&id, ix) in &self.indexes {
            if let Some(keys) = index_keys_for(ix, value, pk, if generated { self.path.as_ref() } else { None }, ex) {
                out.push((id, keys));
            }
        }
        out
    }

    /// Falta a un indice unico: otra clave primaria ya tiene esa clave de indice.
    fn violates_unique(&self, ikeys: &[(u32, Vec<Key>)], pk: &Key) -> bool {
        ikeys.iter().any(|(id, keys)| {
            let Some(ix) = self.indexes.get(id) else { return false };
            ix.unique && keys.iter().any(|k| ix.map.get(k).is_some_and(|s| s.iter().any(|p| p != pk)))
        })
    }

    fn insert(&mut self, key: Key, rec: Record) -> Option<Record> {
        let old = self.remove(&key);
        for (id, keys) in &rec.ikeys {
            if let Some(ix) = self.indexes.get_mut(id) {
                for k in keys {
                    ix.map.entry(k.clone()).or_default().insert(key.clone());
                }
            }
        }
        self.records.insert(key, rec);
        old
    }

    fn remove(&mut self, key: &Key) -> Option<Record> {
        let old = self.records.remove(key)?;
        for (id, keys) in &old.ikeys {
            if let Some(ix) = self.indexes.get_mut(id) {
                for k in keys {
                    if let Some(s) = ix.map.get_mut(k) {
                        s.remove(key);
                        if s.is_empty() {
                            ix.map.remove(k);
                        }
                    }
                }
            }
        }
        Some(old)
    }

    /// Ajusta el generador tras una clave explicita.
    fn bump_next_key(&mut self, k: &Key) {
        if let Key::Number(n) = k
            && *n >= self.next_key as f64
        {
            self.next_key = if *n >= MAX_GENERATED as f64 { MAX_GENERATED + 1 } else { n.floor() as u64 + 1 };
        }
    }
}

/// Claves de un valor en un indice (`None`: no entra en el indice).
fn index_keys_for(ix: &Index, value: &[u8], pk: &Key, injected: Option<&KeyPath>, ex: &Extractor) -> Option<Vec<Key>> {
    // La clave generada no esta en el valor guardado (se inyecta al leer): un indice con la
    // misma ruta que el almacen la ve igual.
    if injected == Some(&ix.path) {
        return Some(vec![pk.clone()]);
    }
    match ex(value, &ix.path, ix.multi) {
        Extracted::Keys(k) if !k.is_empty() => Some(k),
        _ => None,
    }
}

#[derive(Clone)]
pub(crate) struct Db {
    pub version: u64,
    pub stores: BTreeMap<u32, Store>,
    pub next_store: u32,
    pub next_index: u32,
    conns: Vec<u64>,
    txns: Vec<u64>,
}

impl Db {
    fn new() -> Db {
        Db { version: 0, stores: BTreeMap::new(), next_store: 1, next_index: 1, conns: Vec::new(), txns: Vec::new() }
    }

    fn meta(&self, name: &[u16]) -> Item {
        let stores = self
            .stores
            .iter()
            .map(|(id, s)| {
                let ix = s
                    .indexes
                    .iter()
                    .map(|(iid, i)| {
                        Item::List(vec![Item::Num(*iid as f64), Item::Str(i.name.clone()), i.path.to_item(), Item::Bool(i.unique), Item::Bool(i.multi)])
                    })
                    .collect();
                Item::List(vec![
                    Item::Num(*id as f64),
                    Item::Str(s.name.clone()),
                    s.path.as_ref().map_or(Item::Null, KeyPath::to_item),
                    Item::Bool(s.auto_inc),
                    Item::List(ix),
                ])
            })
            .collect();
        Item::List(vec![
            Item::Str(name.to_vec()),
            Item::Num(self.version as f64),
            Item::Num(self.next_store as f64),
            Item::Num(self.next_index as f64),
            Item::List(stores),
        ])
    }
}

#[derive(Default)]
pub(crate) struct Origin {
    pub dbs: BTreeMap<Vec<u16>, Db>,
    pub bytes: u64,
    queues: HashMap<Vec<u16>, VecDeque<Pending>>,
    /// Cambios confirmados que aun no estan en disco.
    pub redo: Vec<Item>,
    pub loaded: bool,
    /// Segundos desde 1970 del ultimo cambio confirmado.
    pub modified: i64,
}

impl Origin {
    fn busy(&self) -> bool {
        !self.redo.is_empty() || !self.queues.is_empty() || self.dbs.values().any(|d| !d.conns.is_empty() || !d.txns.is_empty())
    }
}

enum PKind {
    Open { version: Option<u64>, conn: u32, txn: u32 },
    Delete,
}

enum PState {
    New,
    /// Se aviso a las demas conexiones; faltan sus acuses o que se cierren.
    Waiting {
        acks: HashSet<u64>,
        blocked: bool,
        old: u64,
        new: Option<u64>,
    },
    Upgrading(u64),
}

struct Pending {
    client: Client,
    req: u32,
    kind: PKind,
    state: PState,
}

struct Conn {
    client: Client,
    rid: u32,
    origin: OriginKey,
    db: Vec<u16>,
    close_pending: bool,
    txns: Vec<u64>,
}

enum Undo {
    Record { store: u32, key: Key, old: Option<Record> },
    Gen { store: u32, old: u64 },
}

struct Snapshot {
    db: Option<Db>,
}

struct Txn {
    client: Client,
    rid: u32,
    conn: u64,
    origin: OriginKey,
    db: Vec<u16>,
    mode: Mode,
    scope: Vec<u32>,
    running: bool,
    queue: VecDeque<Item>,
    queued: usize,
    commit: bool,
    /// Confirmacion pedida por `commit()`: la aborta el error de una peticion a partir de
    /// esta (las anteriores ya las atendio el script).
    explicit: Option<u32>,
    /// Errores de peticiones de esta transaccion (las primeras).
    failed: Vec<(u32, OpErr)>,
    undo: Vec<Undo>,
    redo: Vec<Item>,
    snapshot: Option<Snapshot>,
}

impl Txn {
    fn in_scope(&self, store: u32) -> bool {
        self.mode == Mode::VersionChange || self.scope.contains(&store)
    }
}

#[derive(Default)]
struct ClientInfo {
    origin: OriginKey,
    conns: HashMap<u32, u64>,
    txns: HashMap<u32, u64>,
    max_conn: u32,
    max_txn: u32,
    queued: usize,
}

/// Error de una peticion: nombre de `DOMException` y mensaje.
type OpErr = (&'static str, String);

fn err(name: &'static str, msg: &str) -> OpErr {
    (name, msg.to_string())
}

/// Violacion del protocolo por parte del renderer.
pub type Violation = &'static str;

fn now_secs() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// El motor de un perfil (normal o incognito).
pub struct Backend {
    pub(crate) origins: HashMap<OriginKey, Origin>,
    conns: HashMap<u64, Conn>,
    txns: HashMap<u64, Txn>,
    clients: HashMap<Client, ClientInfo>,
    next_id: u64,
    out: HashMap<Client, Vec<u8>>,
    /// Bytes de `out` por renderer.
    pending_out: HashMap<u32, usize>,
    /// Bytes ya recogidos que el navegador aun no ha entregado a cada renderer.
    backlog: HashMap<u32, usize>,
    /// Con esta salida sin entregar no se ejecutan mas lecturas de un renderer.
    output_limit: usize,
    /// Transacciones en marcha con operaciones retenidas en su cola por la salida de su renderer.
    stalled: BTreeSet<u64>,
    /// Bytes en las colas de las transacciones en marcha de cada renderer.
    held: HashMap<u32, usize>,
    pub(crate) extract: Extractor,
    inject: Option<Injector>,
    pub(crate) disk: Option<Disk>,
    quota: Quota,
    other: Option<OtherUsage>,
}

/// Lo que otras APIs (Cache Storage) usan del sitio de un origen: cuenta en la misma cuota.
pub type OtherUsage = Box<dyn Fn(&OriginKey) -> u64 + Send>;

/// La operacion de una transaccion devuelve datos (y su resultado puede ser grande).
fn is_read(l: &[Item]) -> bool {
    matches!(l.first().and_then(Item::u32), Some(op::GET | op::GET_ALL | op::CURSOR))
}

fn str_item(it: Option<&Item>) -> Option<Vec<u16>> {
    let s = it?.as_str()?;
    (s.len() * 2 <= MAX_NAME).then(|| s.to_vec())
}

impl Backend {
    /// Motor sin disco (incognito, pruebas).
    pub fn new(extract: Extractor) -> Backend {
        Backend {
            origins: HashMap::new(),
            conns: HashMap::new(),
            txns: HashMap::new(),
            clients: HashMap::new(),
            next_id: 1,
            out: HashMap::new(),
            pending_out: HashMap::new(),
            backlog: HashMap::new(),
            output_limit: usize::MAX,
            stalled: BTreeSet::new(),
            held: HashMap::new(),
            extract,
            inject: None,
            disk: None,
            quota: Quota::default(),
            other: None,
        }
    }

    /// Con inyector, la clave generada queda guardada dentro del valor (como manda el estandar);
    /// sin el, los indices la ven por la ruta del almacen y el renderer la pone al leer.
    pub fn set_injector(&mut self, f: Injector) {
        self.inject = Some(f);
    }

    /// Motor con registro en disco.
    pub fn with_disk(extract: Extractor, disk: Disk) -> Backend {
        let mut b = Backend::new(extract);
        for (k, bytes) in disk.known() {
            b.origins.insert(k, Origin { bytes, ..Origin::default() });
        }
        b.disk = Some(disk);
        b
    }

    pub fn set_quota(&mut self, q: Quota) {
        self.quota = q;
    }

    /// Uso de otras APIs del sitio de cada origen que cuenta en su cuota.
    pub fn set_other_usage(&mut self, f: OtherUsage) {
        self.other = Some(f);
    }

    /// Bytes de cada origen conocido (cargado o solo en disco).
    pub fn usages(&self) -> Vec<(OriginKey, u64)> {
        self.origins.iter().map(|(k, o)| (k.clone(), o.bytes)).collect()
    }

    /// Bytes de un origen conocido, sin cargarlo (0 si no se conoce).
    pub fn known_usage(&self, ok: &OriginKey) -> u64 {
        self.origins.get(ok).map_or(0, |o| o.bytes)
    }

    fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    fn send(&mut self, c: Client, it: Item) {
        let buf = self.out.entry(c).or_default();
        let before = buf.len();
        frame(&it, buf);
        *self.pending_out.entry(c.host).or_default() += buf.len() - before;
    }

    /// Salida sin entregar de un renderer (lo de `take_out` pendiente y lo que dice
    /// [`Backend::set_backlog`]) a partir de la cual no se ejecutan mas lecturas suyas: esperan en
    /// la cola de su transaccion hasta que [`Backend::resume`] vea que bajo. Sin llamarla, no hay
    /// limite.
    pub fn set_output_limit(&mut self, bytes: usize) {
        self.output_limit = bytes;
    }

    /// Bytes recogidos con [`Backend::take_out`] que aun no se han entregado al renderer `host`.
    pub fn set_backlog(&mut self, host: u32, bytes: usize) {
        if bytes == 0 {
            self.backlog.remove(&host);
        } else {
            self.backlog.insert(host, bytes);
        }
    }

    fn over(&self, host: u32) -> bool {
        let of = |m: &HashMap<u32, usize>| m.get(&host).copied().unwrap_or(0);
        of(&self.pending_out).saturating_add(of(&self.backlog)) >= self.output_limit
    }

    /// Las lecturas de la transaccion ya no esperan.
    fn may_read(&self, t: &Txn) -> bool {
        !self.over(t.client.host) || self.held_of(t.client.host) >= HELD_BEHIND
    }

    fn held_of(&self, host: u32) -> usize {
        self.held.get(&host).copied().unwrap_or(0)
    }

    /// Salen `bytes` de la cola de una transaccion en marcha de `host`.
    fn release_held(&mut self, host: u32, bytes: usize) {
        if let Some(n) = self.held.get_mut(&host) {
            *n = n.saturating_sub(bytes);
            if *n == 0 {
                self.held.remove(&host);
            }
        }
    }

    /// Hay operaciones retenidas que [`Backend::resume`] ya puede ejecutar.
    pub fn resumable(&self) -> bool {
        self.stalled.iter().any(|t| self.txns.get(t).is_some_and(|t| self.may_read(t)))
    }

    /// Sigue con las operaciones retenidas de los renderers que ya tienen margen. Devuelve los
    /// clientes cuyas operaciones resultan ser una violacion.
    pub fn resume(&mut self) -> Vec<(Client, Violation)> {
        let mut bad = Vec::new();
        let ids: Vec<u64> = self.stalled.iter().copied().collect();
        for tid in ids {
            let Some(t) = self.txns.get(&tid) else {
                self.stalled.remove(&tid);
                continue;
            };
            let client = t.client;
            if self.may_read(t)
                && let Err(v) = self.run_queue(tid)
            {
                self.stalled.remove(&tid);
                bad.push((client, v));
            }
        }
        bad
    }

    /// Ejecuta en orden la cola de una transaccion en marcha mientras su renderer tenga margen de
    /// salida y, vaciada, la confirma si ya se pidio.
    fn run_queue(&mut self, tid: u64) -> Result<(), Violation> {
        loop {
            let Some(t) = self.txns.get(&tid) else {
                self.stalled.remove(&tid);
                return Ok(());
            };
            let Some(front) = t.queue.front() else { break };
            if is_read(front.list().unwrap_or_default()) && !self.may_read(t) {
                self.stalled.insert(tid);
                return Ok(());
            }
            let Some(t) = self.txns.get_mut(&tid) else { break };
            let Some(opi) = t.queue.pop_front() else { break };
            let size = opi.size();
            let client = t.client;
            t.queued = t.queued.saturating_sub(size);
            if let Some(i) = self.clients.get_mut(&client) {
                i.queued = i.queued.saturating_sub(size);
            }
            self.release_held(client.host, size);
            if let Some(l) = opi.into_list() {
                self.exec(tid, l)?;
            }
        }
        self.stalled.remove(&tid);
        if self.txns.get(&tid).is_some_and(|t| t.commit) {
            self.commit(tid);
        }
        Ok(())
    }

    fn reply(&mut self, c: Client, code: u32, mut rest: Vec<Item>) {
        rest.insert(0, Item::Num(code as f64));
        self.send(c, Item::List(rest));
    }

    /// Lo que hay que enviar a cada cliente: corrientes de elementos (ver [`crate::tlv::frame`]).
    pub fn take_out(&mut self) -> Vec<(Client, Vec<u8>)> {
        let mut v: Vec<(Client, Vec<u8>)> = self.out.drain().collect();
        self.pending_out.clear();
        v.sort_by_key(|x| x.0);
        v
    }

    pub fn has_out(&self) -> bool {
        !self.out.is_empty()
    }

    /// Carga el origen del disco si hace falta. `None`: lo suyo esta y ahora no se puede leer; la
    /// vez siguiente se intenta otra vez.
    fn origin(&mut self, ok: &OriginKey) -> Option<&mut Origin> {
        let need = self.origins.get(ok).is_none_or(|o| !o.loaded);
        if need {
            let mut o = Origin { loaded: true, ..Origin::default() };
            if let Some(d) = self.disk.as_mut() {
                let ex = self.extract.clone();
                let Ok(found) = d.load(ok) else {
                    // La web lo ha pedido: que «borrar los datos del sitio» lo alcance.
                    self.origins.entry(ok.clone()).or_default();
                    return None;
                };
                if let Some(muts) = found {
                    for it in &muts {
                        apply_mutation(&mut o, it, &ex);
                    }
                    o.bytes = o.dbs.values().flat_map(|d| d.stores.values()).map(Store::bytes).sum();
                }
                o.modified = d.modified(ok);
            }
            self.origins.insert(ok.clone(), o);
        }
        self.origins.get_mut(ok)
    }

    /// El error de quien pide algo de un origen que ahora no se puede leer.
    fn unreadable(&mut self, client: Client, req: u32) {
        let why = Item::str("Internal error opening backing store.");
        self.reply(client, op::R_ERROR, vec![Item::Num(f64::from(req)), Item::str("UnknownError"), why]);
    }

    fn total_bytes(&self) -> u64 {
        self.origins.values().map(|o| o.bytes).sum()
    }

    /// Bytes de un origen (cargandolo si hace falta).
    pub fn usage(&mut self, ok: &OriginKey) -> u64 {
        match self.origin(ok).map(|o| o.bytes) {
            Some(bytes) => bytes,
            None => self.known_usage(ok),
        }
    }

    /// Atiende un mensaje del cliente. `origin` es el que el navegador sabe del documento.
    pub fn handle(&mut self, client: Client, origin: &OriginKey, msg: Item) -> Result<(), Violation> {
        let info = self.clients.entry(client).or_default();
        if info.origin.0.is_empty() && info.origin.1.is_empty() {
            info.origin = origin.clone();
        } else if info.origin != *origin {
            return Err("cliente de IndexedDB con otro origen");
        }
        let Some(l) = msg.into_list() else { return Err("mensaje de IndexedDB sin forma de lista") };
        let code = l.first().and_then(Item::u32).ok_or("operacion de IndexedDB")?;
        match code {
            op::OPEN => {
                let req = l.get(1).and_then(Item::u32).ok_or("peticion")?;
                let name = str_item(l.get(2)).ok_or("nombre")?;
                let version = match l.get(3) {
                    Some(Item::Null | Item::Undef) => None,
                    Some(v) => Some(v.uint().filter(|&v| v >= 1).ok_or("version")?),
                    None => return Err("version"),
                };
                let conn = l.get(4).and_then(Item::u32).ok_or("conexion")?;
                let txn = l.get(5).and_then(Item::u32).ok_or("transaccion")?;
                self.claim_conn(client, conn)?;
                self.claim_txn(client, txn)?;
                if self.origin(origin).is_none() {
                    self.unreadable(client, req);
                    return Ok(());
                }
                let org = self.origins.get_mut(origin).expect("origen");
                if !org.dbs.contains_key(&name) && org.dbs.len() >= MAX_DATABASES_PER_ORIGIN {
                    self.reply(client, op::R_ERROR, vec![Item::Num(req as f64), Item::str("QuotaExceededError"), Item::str("Too many databases.")]);
                    return Ok(());
                }
                org.queues.entry(name.clone()).or_default().push_back(Pending { client, req, kind: PKind::Open { version, conn, txn }, state: PState::New });
                self.pump_queue(origin, &name);
            }
            op::DELETE_DB => {
                let req = l.get(1).and_then(Item::u32).ok_or("peticion")?;
                let name = str_item(l.get(2)).ok_or("nombre")?;
                let Some(org) = self.origin(origin) else {
                    self.unreadable(client, req);
                    return Ok(());
                };
                org.queues.entry(name.clone()).or_default().push_back(Pending { client, req, kind: PKind::Delete, state: PState::New });
                self.pump_queue(origin, &name);
            }
            op::DATABASES => {
                let req = l.get(1).and_then(Item::u32).ok_or("peticion")?;
                if self.origin(origin).is_none() {
                    self.unreadable(client, req);
                    return Ok(());
                }
                let org = self.origins.get(origin).expect("origen");
                // Una base en plena actualizacion cuenta con su version anterior.
                let committed = |d: &Db| -> u64 {
                    d.txns
                        .iter()
                        .filter_map(|t| self.txns.get(t))
                        .find_map(|t| t.snapshot.as_ref().map(|s| s.db.as_ref().map_or(0, |o| o.version)))
                        .unwrap_or(d.version)
                };
                let list = org
                    .dbs
                    .iter()
                    .map(|(n, d)| (n, committed(d)))
                    .filter(|(_, v)| *v > 0)
                    .map(|(n, v)| Item::List(vec![Item::Str(n.clone()), Item::Num(v as f64)]))
                    .collect();
                self.reply(client, op::R_OK, vec![Item::Num(req as f64), Item::List(list)]);
            }
            op::CLOSE => {
                let rid = l.get(1).and_then(Item::u32).ok_or("conexion")?;
                if let Some(cid) = self.known_conn(client, rid)? {
                    self.close_conn(cid);
                }
            }
            op::GONE => self.clients_gone(|c| *c == client),
            op::VC_ACK => {
                let rid = l.get(1).and_then(Item::u32).ok_or("conexion")?;
                if let Some(cid) = self.known_conn(client, rid)? {
                    self.ack(cid);
                }
            }
            op::BEGIN => {
                let rid = l.get(1).and_then(Item::u32).ok_or("conexion")?;
                let trid = l.get(2).and_then(Item::u32).ok_or("transaccion")?;
                let mode = match l.get(3).and_then(Item::u32) {
                    Some(0) => Mode::ReadOnly,
                    Some(1) => Mode::ReadWrite,
                    _ => return Err("modo de transaccion"),
                };
                let scope: Vec<u32> = l.get(4).and_then(Item::list).ok_or("ambito")?.iter().map(Item::u32).collect::<Option<_>>().ok_or("ambito")?;
                self.claim_txn(client, trid)?;
                let Some(cid) = self.known_conn(client, rid)? else { return Ok(()) };
                self.begin(client, cid, trid, mode, scope)?;
            }
            op::COMMIT | op::ABORT => {
                let trid = l.get(1).and_then(Item::u32).ok_or("transaccion")?;
                let Some(tid) = self.known_txn(client, trid)? else { return Ok(()) };
                if code == op::ABORT {
                    self.abort(tid, None);
                } else {
                    let ready = {
                        let t = self.txns.get_mut(&tid).expect("transaccion");
                        t.commit = true;
                        if l.get(2).and_then(Item::bool) == Some(true) {
                            t.explicit = Some(l.get(3).and_then(Item::u32).unwrap_or(0));
                        }
                        t.running && t.queue.is_empty()
                    };
                    if ready {
                        self.commit(tid);
                    }
                }
            }
            _ => {
                let trid = l.get(1).and_then(Item::u32).ok_or("transaccion")?;
                let Some(tid) = self.known_txn(client, trid)? else { return Ok(()) };
                let size = Item::List(Vec::new()).size() + l.iter().map(Item::size).sum::<usize>();
                // Lo que va detras de algo retenido espera su turno, para no cambiar el orden.
                let hold = is_read(&l) && self.over(client.host);
                let t = self.txns.get_mut(&tid).expect("transaccion");
                if t.commit {
                    return Err("operacion tras confirmar la transaccion");
                }
                if t.running && t.queue.is_empty() && !hold {
                    self.exec(tid, l)?;
                } else {
                    if t.running {
                        self.stalled.insert(tid);
                    }
                    t.queue.push_back(Item::List(l));
                    t.queued += size;
                    let running = t.running;
                    self.clients.get_mut(&client).expect("cliente").queued += size;
                    if running {
                        *self.held.entry(client.host).or_default() += size;
                    }
                    let behind = running && self.held_of(client.host) >= HELD_BEHIND;
                    // Sin esperar a `resume`: en una vuelta del navegador caben muchos trozos.
                    if behind {
                        self.run_queue(tid)?;
                    }
                    if self.clients.get(&client).is_some_and(|i| i.queued > MAX_QUEUED_BYTES) {
                        return Err("demasiadas operaciones en cola");
                    }
                }
            }
        }
        Ok(())
    }

    fn claim_conn(&mut self, c: Client, rid: u32) -> Result<(), Violation> {
        let info = self.clients.get_mut(&c).expect("cliente");
        if rid <= info.max_conn {
            return Err("identificador de conexion repetido");
        }
        if info.conns.len() >= MAX_CONNECTIONS_PER_CLIENT {
            return Err("demasiadas conexiones");
        }
        info.max_conn = rid;
        Ok(())
    }

    fn claim_txn(&mut self, c: Client, rid: u32) -> Result<(), Violation> {
        let info = self.clients.get_mut(&c).expect("cliente");
        if rid <= info.max_txn {
            return Err("identificador de transaccion repetido");
        }
        if info.txns.len() >= MAX_LIVE_TXNS_PER_CLIENT {
            return Err("demasiadas transacciones");
        }
        info.max_txn = rid;
        Ok(())
    }

    /// Conexion del cliente: `None` si ya se cerro (se ignora), error si nunca existio.
    fn known_conn(&self, c: Client, rid: u32) -> Result<Option<u64>, Violation> {
        let info = self.clients.get(&c).expect("cliente");
        match info.conns.get(&rid) {
            Some(&id) => Ok(Some(id)),
            None if rid <= info.max_conn && rid > 0 => Ok(None),
            None => Err("conexion desconocida"),
        }
    }

    fn known_txn(&self, c: Client, rid: u32) -> Result<Option<u64>, Violation> {
        let info = self.clients.get(&c).expect("cliente");
        match info.txns.get(&rid) {
            Some(&id) => Ok(Some(id)),
            None if rid <= info.max_txn && rid > 0 => Ok(None),
            None => Err("transaccion desconocida"),
        }
    }

    // ---- peticiones de apertura y borrado ----

    fn pump_queue(&mut self, ok: &OriginKey, name: &[u16]) {
        for _ in 0..100_000 {
            if !self.step_queue(ok, name) {
                return;
            }
        }
    }

    fn live_conns(&self, ok: &OriginKey, name: &[u16]) -> Vec<u64> {
        self.origins.get(ok).and_then(|o| o.dbs.get(name)).map(|d| d.conns.clone()).unwrap_or_default()
    }

    /// Avanza la cola de una base de datos. Devuelve si hay que volver a mirar.
    fn step_queue(&mut self, ok: &OriginKey, name: &[u16]) -> bool {
        let conns = self.live_conns(ok, name);
        let Some(org) = self.origins.get_mut(ok) else { return false };
        let cur = org.dbs.get(name).map_or(0, |d| d.version);
        let exists = org.dbs.contains_key(name);
        let Some(q) = org.queues.get_mut(name) else { return false };
        let Some(head) = q.front_mut() else {
            org.queues.remove(name);
            return false;
        };
        let (client, req) = (head.client, head.req);
        match &mut head.state {
            PState::Upgrading(_) => false,
            PState::Waiting { acks, blocked, old, new } => {
                if conns.is_empty() {
                    head.state = PState::New;
                    // Vuelve a decidir con todo cerrado.
                    return self.run_head(ok, name, true);
                }
                if acks.is_empty() && !*blocked {
                    *blocked = true;
                    let (o, n) = (*old, *new);
                    self.reply(client, op::R_BLOCKED, vec![Item::Num(req as f64), Item::Num(o as f64), n.map_or(Item::Null, |n| Item::Num(n as f64))]);
                }
                false
            }
            PState::New => {
                let new = match &head.kind {
                    PKind::Open { version, .. } => {
                        let v = version.unwrap_or(cur.max(1));
                        if v < cur {
                            q.pop_front();
                            let msg = format!("The requested version ({v}) is less than the existing version ({cur}).");
                            self.reply(client, op::R_ERROR, vec![Item::Num(req as f64), Item::str("VersionError"), Item::str(&msg)]);
                            return true;
                        }
                        if v == cur {
                            return self.run_head(ok, name, false);
                        }
                        Some(v)
                    }
                    PKind::Delete => {
                        if !exists {
                            return self.run_head(ok, name, false);
                        }
                        None
                    }
                };
                if conns.is_empty() {
                    return self.run_head(ok, name, true);
                }
                let mut acks = HashSet::new();
                let mut targets = Vec::new();
                for c in &conns {
                    if let Some(cn) = self.conns.get(c)
                        && !cn.close_pending
                    {
                        acks.insert(*c);
                        targets.push((cn.client, cn.rid));
                    }
                }
                if let Some(h) = self.origins.get_mut(ok).and_then(|o| o.queues.get_mut(name)).and_then(|q| q.front_mut()) {
                    h.state = PState::Waiting { acks, blocked: false, old: cur, new };
                }
                for (c, rid) in targets {
                    self.reply(c, op::R_VERSIONCHANGE, vec![Item::Num(rid as f64), Item::Num(cur as f64), new.map_or(Item::Null, |n| Item::Num(n as f64))]);
                }
                // Si no hubo nadie a quien avisar, se mira ya si hay que bloquear.
                true
            }
        }
    }

    /// Ejecuta la peticion de cabeza: abrir (con o sin actualizacion) o borrar.
    fn run_head(&mut self, ok: &OriginKey, name: &[u16], all_closed: bool) -> bool {
        let Some(org) = self.origins.get_mut(ok) else { return false };
        let Some(q) = org.queues.get_mut(name) else { return false };
        let Some(head) = q.front() else { return false };
        let (client, req) = (head.client, head.req);
        let cur = org.dbs.get(name).map_or(0, |d| d.version);
        match head.kind {
            PKind::Delete => {
                q.pop_front();
                if org.dbs.remove(name).is_some() {
                    org.redo.push(Item::List(vec![Item::Num(m::DB_DEL as f64), Item::Str(name.to_vec())]));
                    org.bytes = org.dbs.values().flat_map(|d| d.stores.values()).map(Store::bytes).sum();
                    org.modified = now_secs();
                }
                self.reply(client, op::R_OK, vec![Item::Num(req as f64), Item::Num(cur as f64)]);
                true
            }
            PKind::Open { version, conn, txn } => {
                let v = version.unwrap_or(cur.max(1));
                let upgrade = v > cur;
                if !upgrade {
                    let _ = all_closed;
                    // Sin actualizacion: conexion nueva y a otra cosa.
                    q.pop_front();
                    let cid = self.id();
                    let org = self.origins.get_mut(ok).expect("origen");
                    let db = org.dbs.get_mut(name).expect("base de datos");
                    db.conns.push(cid);
                    let meta = db.meta(name);
                    self.conns.insert(cid, Conn { client, rid: conn, origin: ok.clone(), db: name.to_vec(), close_pending: false, txns: Vec::new() });
                    if let Some(i) = self.clients.get_mut(&client) {
                        i.conns.insert(conn, cid);
                    }
                    self.reply(client, op::R_OPENED, vec![Item::Num(req as f64), meta]);
                    return true;
                }
                let created = !org.dbs.contains_key(name);
                let db = org.dbs.entry(name.to_vec()).or_insert_with(Db::new);
                let snapshot = if created { None } else { Some(db.clone()) };
                db.version = v;
                let (cid, tid) = (self.id(), self.id());
                let org = self.origins.get_mut(ok).expect("origen");
                let db = org.dbs.get_mut(name).expect("base de datos");
                db.conns.push(cid);
                db.txns.push(tid);
                let scope = db.stores.keys().copied().collect();
                let meta = db.meta(name);
                if let Some(h) = org.queues.get_mut(name).and_then(|q| q.front_mut()) {
                    h.state = PState::Upgrading(tid);
                }
                self.conns.insert(cid, Conn { client, rid: conn, origin: ok.clone(), db: name.to_vec(), close_pending: false, txns: vec![tid] });
                self.txns.insert(
                    tid,
                    Txn {
                        client,
                        rid: txn,
                        conn: cid,
                        origin: ok.clone(),
                        db: name.to_vec(),
                        mode: Mode::VersionChange,
                        scope,
                        running: true,
                        queue: VecDeque::new(),
                        queued: 0,
                        commit: false,
                        explicit: None,
                        failed: Vec::new(),
                        undo: Vec::new(),
                        redo: vec![Item::List(vec![Item::Num(m::DB as f64), Item::Str(name.to_vec()), Item::Num(v as f64)])],
                        snapshot: Some(Snapshot { db: snapshot }),
                    },
                );
                if let Some(i) = self.clients.get_mut(&client) {
                    i.conns.insert(conn, cid);
                    i.txns.insert(txn, tid);
                }
                self.reply(client, op::R_UPGRADE, vec![Item::Num(req as f64), Item::Num(cur as f64), Item::Num(v as f64), meta]);
                false
            }
        }
    }

    fn ack(&mut self, cid: u64) {
        let Some(c) = self.conns.get(&cid) else { return };
        let (ok, name) = (c.origin.clone(), c.db.clone());
        if let Some(PState::Waiting { acks, .. }) =
            self.origins.get_mut(&ok).and_then(|o| o.queues.get_mut(&name)).and_then(|q| q.front_mut()).map(|h| &mut h.state)
        {
            acks.remove(&cid);
        }
        self.pump_queue(&ok, &name);
    }

    fn close_conn(&mut self, cid: u64) {
        let Some(c) = self.conns.get_mut(&cid) else { return };
        c.close_pending = true;
        if c.txns.is_empty() {
            self.drop_conn(cid);
        }
    }

    /// Quita una conexion ya sin transacciones.
    fn drop_conn(&mut self, cid: u64) {
        let Some(c) = self.conns.remove(&cid) else { return };
        if let Some(i) = self.clients.get_mut(&c.client) {
            i.conns.remove(&c.rid);
        }
        if let Some(db) = self.origins.get_mut(&c.origin).and_then(|o| o.dbs.get_mut(&c.db)) {
            db.conns.retain(|&x| x != cid);
        }
        if let Some(PState::Waiting { acks, .. }) =
            self.origins.get_mut(&c.origin).and_then(|o| o.queues.get_mut(&c.db)).and_then(|q| q.front_mut()).map(|h| &mut h.state)
        {
            acks.remove(&cid);
        }
        self.pump_queue(&c.origin, &c.db);
    }

    // ---- transacciones ----

    fn begin(&mut self, client: Client, cid: u64, rid: u32, mode: Mode, scope: Vec<u32>) -> Result<(), Violation> {
        let c = self.conns.get(&cid).expect("conexion");
        if c.close_pending {
            return Err("transaccion en una conexion cerrada");
        }
        let (ok, name) = (c.origin.clone(), c.db.clone());
        let Some(db) = self.origins.get_mut(&ok).and_then(|o| o.dbs.get_mut(&name)) else { return Err("base de datos") };
        if scope.is_empty() || scope.len() > MAX_STORES || scope.iter().any(|s| !db.stores.contains_key(s)) {
            return Err("ambito de transaccion");
        }
        let tid = self.next_id + 1;
        self.next_id = tid;
        db.txns.push(tid);
        self.txns.insert(
            tid,
            Txn {
                client,
                rid,
                conn: cid,
                origin: ok.clone(),
                db: name.clone(),
                mode,
                scope,
                running: false,
                queue: VecDeque::new(),
                queued: 0,
                commit: false,
                explicit: None,
                failed: Vec::new(),
                undo: Vec::new(),
                redo: Vec::new(),
                snapshot: None,
            },
        );
        if let Some(c) = self.conns.get_mut(&cid) {
            c.txns.push(tid);
        }
        if let Some(i) = self.clients.get_mut(&client) {
            i.txns.insert(rid, tid);
        }
        self.pump_txns(&ok, &name)
    }

    /// Arranca las transacciones que ya pueden correr.
    fn pump_txns(&mut self, ok: &OriginKey, name: &[u16]) -> Result<(), Violation> {
        loop {
            let Some(list) = self.origins.get(ok).and_then(|o| o.dbs.get(name)).map(|d| d.txns.clone()) else { return Ok(()) };
            let mut start = None;
            for (i, tid) in list.iter().enumerate() {
                let Some(t) = self.txns.get(tid) else { continue };
                if t.running {
                    continue;
                }
                let blocked = list[..i].iter().filter_map(|e| self.txns.get(e)).any(|e| {
                    e.mode == Mode::VersionChange || ((e.mode == Mode::ReadWrite || t.mode == Mode::ReadWrite) && e.scope.iter().any(|s| t.scope.contains(s)))
                });
                if !blocked {
                    start = Some(*tid);
                    break;
                }
            }
            let Some(tid) = start else { return Ok(()) };
            let t = self.txns.get_mut(&tid).expect("transaccion");
            t.running = true;
            if t.queued > 0 {
                *self.held.entry(t.client.host).or_default() += t.queued;
            }
            self.run_queue(tid)?;
        }
    }

    /// Quita la transaccion de todas partes.
    fn finish(&mut self, tid: u64) -> Option<Txn> {
        let t = self.txns.remove(&tid)?;
        self.stalled.remove(&tid);
        if let Some(i) = self.clients.get_mut(&t.client) {
            i.txns.remove(&t.rid);
            i.queued = i.queued.saturating_sub(t.queued);
        }
        if t.running {
            self.release_held(t.client.host, t.queued);
        }
        if let Some(db) = self.origins.get_mut(&t.origin).and_then(|o| o.dbs.get_mut(&t.db)) {
            db.txns.retain(|&x| x != tid);
        }
        if let Some(c) = self.conns.get_mut(&t.conn) {
            c.txns.retain(|&x| x != tid);
        }
        Some(t)
    }

    /// Despues de terminar una transaccion: lo que esperaba por ella.
    fn after_txn(&mut self, t: &Txn) {
        if t.mode == Mode::VersionChange
            && let Some(q) = self.origins.get_mut(&t.origin).and_then(|o| o.queues.get_mut(&t.db))
            && matches!(q.front().map(|h| &h.state), Some(PState::Upgrading(_)))
        {
            q.pop_front();
        }
        if self.conns.get(&t.conn).is_some_and(|c| c.close_pending && c.txns.is_empty()) {
            self.drop_conn(t.conn);
        }
        let _ = self.pump_txns(&t.origin, &t.db);
        self.pump_queue(&t.origin, &t.db);
    }

    fn commit(&mut self, tid: u64) {
        if let Some(e) = self.txns.get(&tid).and_then(|t| t.explicit.and_then(|from| t.failed.iter().find(|f| f.0 >= from).map(|f| f.1.clone()))) {
            self.abort(tid, Some(e));
            return;
        }
        let Some(t) = self.finish(tid) else { return };
        if !t.redo.is_empty() {
            let persist = self.disk.is_some();
            if let Some(org) = self.origins.get_mut(&t.origin) {
                org.modified = now_secs();
                if persist {
                    org.redo.extend(t.redo.iter().cloned());
                }
            }
        }
        self.reply(t.client, op::R_COMPLETE, vec![Item::Num(t.rid as f64)]);
        self.after_txn(&t);
    }

    /// Aborta. `why`: si la aborta el motor, el error que se cuenta al renderer.
    fn abort(&mut self, tid: u64, why: Option<OpErr>) {
        let Some(mut t) = self.finish(tid) else { return };
        if let Some(org) = self.origins.get_mut(&t.origin) {
            if let Some(snap) = t.snapshot.take() {
                match snap.db {
                    None => {
                        org.dbs.remove(&t.db);
                    }
                    Some(old) => {
                        if let Some(db) = org.dbs.get_mut(&t.db) {
                            let (conns, txns) = (std::mem::take(&mut db.conns), std::mem::take(&mut db.txns));
                            *db = Db { conns, txns, ..old };
                        }
                    }
                }
                org.bytes = org.dbs.values().flat_map(|d| d.stores.values()).map(Store::bytes).sum();
            } else if let Some(db) = org.dbs.get_mut(&t.db) {
                for u in t.undo.drain(..).rev() {
                    match u {
                        Undo::Record { store, key, old } => {
                            if let Some(s) = db.stores.get_mut(&store) {
                                if let Some(r) = s.remove(&key) {
                                    org.bytes = org.bytes.saturating_sub(rec_size(&key, &r.value));
                                }
                                if let Some(o) = old {
                                    org.bytes += rec_size(&key, &o.value);
                                    s.insert(key, o);
                                }
                            }
                        }
                        Undo::Gen { store, old } => {
                            if let Some(s) = db.stores.get_mut(&store) {
                                s.next_key = old;
                            }
                        }
                    }
                }
            }
        }
        if let Some((name, msg)) = why {
            self.reply(t.client, op::R_ABORTED, vec![Item::Num(t.rid as f64), Item::str(name), Item::str(&msg)]);
        }
        if t.mode == Mode::VersionChange {
            // La conexion de la actualizacion se cierra con ella.
            if let Some(c) = self.conns.get_mut(&t.conn) {
                c.close_pending = true;
            }
        }
        self.after_txn(&t);
    }

    /// Ejecuta una operacion de una transaccion que ya corre.
    fn exec(&mut self, tid: u64, l: Vec<Item>) -> Result<(), Violation> {
        let code = l.first().and_then(Item::u32).ok_or("operacion")?;
        let t = self.txns.get(&tid).expect("transaccion");
        let (client, mode) = (t.client, t.mode);
        let schema = (op::CREATE_STORE..=op::RENAME_INDEX).contains(&code);
        if schema && mode != Mode::VersionChange {
            return Err("cambio de esquema fuera de una actualizacion");
        }
        if schema {
            return match self.schema(tid, code, &l) {
                Ok(()) => Ok(()),
                Err(Ok(e)) => {
                    self.abort(tid, Some(e));
                    Ok(())
                }
                Err(Err(v)) => Err(v),
            };
        }
        let req = l.get(2).and_then(Item::u32).ok_or("peticion")?;
        let store = l.get(3).and_then(Item::u32).ok_or("almacen")?;
        if !t.in_scope(store) {
            return Err("almacen fuera del ambito");
        }
        let writes = matches!(code, op::PUT | op::DELETE | op::CLEAR);
        if writes && mode == Mode::ReadOnly {
            return Err("escritura en una transaccion de solo lectura");
        }
        let r = match code {
            op::PUT => self.op_put(tid, store, &l),
            op::DELETE | op::CLEAR => self.op_delete(tid, store, code, &l),
            op::GET | op::GET_ALL | op::COUNT | op::CURSOR => self.op_read(tid, store, code, &l),
            _ => return Err("operacion desconocida"),
        };
        match r {
            Ok(Ok(v)) => {
                let mut out = vec![Item::Num(op::R_OK as f64), Item::Num(req as f64), v];
                if Item::List(Vec::new()).size() + out.iter().map(Item::size).sum::<usize>() > MAX_REPLY {
                    out = vec![Item::Num(op::R_ERROR as f64), Item::Num(req as f64), Item::str("UnknownError"), Item::str("The result is too large.")];
                }
                self.send(client, Item::List(out));
            }
            Ok(Err((name, msg))) => {
                if let Some(t) = self.txns.get_mut(&tid)
                    && t.failed.len() < 64
                {
                    t.failed.push((req, (name, msg.clone())));
                }
                self.reply(client, op::R_ERROR, vec![Item::Num(req as f64), Item::str(name), Item::str(&msg)]);
            }
            Err(v) => return Err(v),
        }
        Ok(())
    }

    fn db_mut(&mut self, tid: u64) -> Option<(&mut Txn, &mut Origin)> {
        let t = self.txns.get_mut(&tid)?;
        let o = self.origins.get_mut(&t.origin)?;
        Some((t, o))
    }

    fn op_put(&mut self, tid: u64, store: u32, l: &[Item]) -> Result<Result<Item, OpErr>, Violation> {
        let key_item = l.get(4).ok_or("clave")?;
        let value: Arc<[u8]> = match l.get(5) {
            Some(Item::Bytes(b)) if b.len() <= MAX_VALUE => Arc::from(b.as_slice()),
            _ => return Err("valor"),
        };
        let overwrite = l.get(6).and_then(Item::bool).ok_or("sobrescribir")?;
        let given = if key_item.is_nullish() { None } else { Some(Key::from_item(key_item).ok_or("clave")?) };
        let ex = self.extract.clone();
        let inject = self.inject.clone();
        let quota = self.quota;
        let total = self.total_bytes();
        let other = match (self.txns.get(&tid), &self.other) {
            (Some(t), Some(f)) => f(&t.origin),
            _ => 0,
        };
        let Some((t, org)) = self.db_mut(tid) else { return Err("transaccion") };
        let Some(db) = org.dbs.get_mut(&t.db) else { return Err("base de datos") };
        let Some(s) = db.stores.get_mut(&store) else { return Ok(Err(err("InvalidStateError", "The object store has been deleted."))) };
        let mut generated = false;
        let key = match (&s.path, given) {
            (Some(_), Some(_)) => return Ok(Err(err("DataError", "The object store uses in-line keys and the key parameter was provided."))),
            (Some(p), None) => match ex(&value, p, false) {
                Extracted::Keys(mut k) if k.len() == 1 => k.pop().expect("clave"),
                Extracted::None if s.auto_inc => {
                    generated = true;
                    if s.next_key > MAX_GENERATED {
                        return Ok(Err(err("ConstraintError", "The key generator has reached its maximum value.")));
                    }
                    Key::Number(s.next_key as f64)
                }
                _ => return Ok(Err(err("DataError", "Evaluating the object store's key path did not yield a value."))),
            },
            (None, Some(k)) => k,
            (None, None) if s.auto_inc => {
                generated = true;
                if s.next_key > MAX_GENERATED {
                    return Ok(Err(err("ConstraintError", "The key generator has reached its maximum value.")));
                }
                Key::Number(s.next_key as f64)
            }
            (None, None) => {
                return Ok(Err(err("DataError", "The object store uses out-of-line keys and has no key generator and the key parameter was not provided.")));
            }
        };
        let key_generated = generated;
        if key.size() > MAX_KEY_BYTES {
            return Ok(Err(err("DataError", "The key is too large.")));
        }
        let old_size = s.records.get(&key).map(|r| rec_size(&key, &r.value));
        if !overwrite && old_size.is_some() {
            return Ok(Err(err("ConstraintError", "Key already exists in the object store.")));
        }
        let mut value = value;
        if generated && let (Some(KeyPath::String(p)), Some(inj)) = (&s.path, &inject) {
            match inj(&value, p, &key) {
                Some(v) => {
                    value = Arc::from(v.as_slice());
                    generated = false;
                }
                None => return Ok(Err(err("DataError", "A generated key could not be inserted into the value."))),
            }
        }
        let ikeys = s.index_keys(&value, &key, generated, &ex);
        if s.violates_unique(&ikeys, &key) {
            return Ok(Err(err("ConstraintError", "Unable to add key to index: at least one key does not satisfy the uniqueness requirements.")));
        }
        let new_size = rec_size(&key, &value);
        let grow = new_size.saturating_sub(old_size.unwrap_or(0));
        if grow > 0 && (org.bytes + grow + other > quota.per_origin || total + grow > quota.total) {
            return Ok(Err(err("QuotaExceededError", "The quota has been exceeded.")));
        }
        // El generador solo avanza si la escritura sale adelante.
        if s.auto_inc {
            let old = s.next_key;
            if key_generated {
                s.next_key += 1;
            } else {
                s.bump_next_key(&key);
            }
            if s.next_key != old {
                t.undo.push(Undo::Gen { store, old });
                t.redo.push(Item::List(vec![Item::Num(m::GEN as f64), Item::Str(t.db.clone()), Item::Num(store as f64), Item::Num(s.next_key as f64)]));
            }
        }
        org.bytes = org.bytes + new_size - old_size.unwrap_or(0);
        let old = s.insert(key.clone(), Record { value, ikeys });
        t.undo.push(Undo::Record { store, key: key.clone(), old });
        t.redo.push(Item::List(vec![Item::Num(m::PUT as f64), Item::Str(t.db.clone()), Item::Num(store as f64), key.to_item()]));
        Ok(Ok(key.to_item()))
    }

    fn op_delete(&mut self, tid: u64, store: u32, code: u32, l: &[Item]) -> Result<Result<Item, OpErr>, Violation> {
        let range = if code == op::CLEAR { Range::default() } else { Range::from_item(l.get(4).ok_or("rango")?).ok_or("rango")? };
        let Some((t, org)) = self.db_mut(tid) else { return Err("transaccion") };
        let Some(db) = org.dbs.get_mut(&t.db) else { return Err("base de datos") };
        let Some(s) = db.stores.get_mut(&store) else { return Ok(Err(err("InvalidStateError", "The object store has been deleted."))) };
        if !range.is_empty() {
            let keys: Vec<Key> = s.records.range::<Key, _>(range.bounds()).map(|(k, _)| k.clone()).collect();
            for k in keys {
                if let Some(r) = s.remove(&k) {
                    org.bytes = org.bytes.saturating_sub(rec_size(&k, &r.value));
                    t.undo.push(Undo::Record { store, key: k, old: Some(r) });
                }
            }
        }
        let mut mu = vec![Item::Num(if code == op::CLEAR { m::CLEAR } else { m::DEL } as f64), Item::Str(t.db.clone()), Item::Num(store as f64)];
        if code != op::CLEAR {
            mu.push(range.to_item());
        }
        t.redo.push(Item::List(mu));
        Ok(Ok(Item::Undef))
    }

    fn op_read(&mut self, tid: u64, store: u32, code: u32, l: &[Item]) -> Result<Result<Item, OpErr>, Violation> {
        let index = match l.get(4) {
            Some(Item::Num(n)) if *n < 0.0 => None,
            Some(x) => Some(x.u32().ok_or("indice")?),
            None => return Err("indice"),
        };
        let range_of = |it: Option<&Item>| -> Result<Range, Violation> {
            match it {
                Some(Item::Null | Item::Undef) => Ok(Range::default()),
                Some(x) => Range::from_item(x).ok_or("rango"),
                None => Err("rango"),
            }
        };
        let range = range_of(l.get(5))?;
        let Some((t, org)) = self.db_mut(tid) else { return Err("transaccion") };
        let Some(db) = org.dbs.get(&t.db) else { return Err("base de datos") };
        let Some(s) = db.stores.get(&store) else { return Ok(Err(err("InvalidStateError", "The object store has been deleted."))) };
        let ix = match index {
            Some(i) => match s.indexes.get(&i) {
                Some(x) => Some(x),
                None => return Ok(Err(err("InvalidStateError", "The index has been deleted."))),
            },
            None => None,
        };
        let src = Source { s, ix };
        Ok(Ok(match code {
            op::GET => {
                let kind = l.get(6).and_then(Item::u32).ok_or("tipo")?;
                match src.first(&range, Dir::Next) {
                    None => Item::Undef,
                    Some((_, pk)) if kind == 1 => pk.to_item(),
                    Some((k, pk)) if kind == 2 => {
                        Item::List(vec![k.to_item(), pk.to_item(), s.records.get(&pk).map_or(Item::Undef, |r| Item::Bytes(r.value.to_vec()))])
                    }
                    Some((_, pk)) => s.records.get(&pk).map_or(Item::Undef, |r| Item::Bytes(r.value.to_vec())),
                }
            }
            op::GET_ALL => {
                let count = l.get(6).and_then(Item::uint).ok_or("cuenta")?;
                let kind = l.get(7).and_then(Item::u32).ok_or("tipo")?;
                let dir = match l.get(8) {
                    None | Some(Item::Undef | Item::Null) => Dir::Next,
                    Some(x) => Dir::from(x.u32().ok_or("direccion")?).ok_or("direccion")?,
                };
                let max = if count == 0 { usize::MAX } else { count as usize };
                let mut out = Vec::new();
                let mut bytes = 0usize;
                let mut pos: Option<(Key, Key)> = None;
                while out.len() < max {
                    let next = match &pos {
                        None => src.first(&range, dir),
                        Some((k, p)) => src.iterate(&range, dir, Some((k, p)), None, None),
                    };
                    let Some((k, pk)) = next else { break };
                    let item = match kind {
                        1 => pk.to_item(),
                        2 => Item::List(vec![k.to_item(), pk.to_item(), s.records.get(&pk).map_or(Item::Undef, |r| Item::Bytes(r.value.to_vec()))]),
                        _ => s.records.get(&pk).map_or(Item::Undef, |r| Item::Bytes(r.value.to_vec())),
                    };
                    bytes += item.size();
                    if bytes > MAX_REPLY {
                        return Ok(Err(err("UnknownError", "The result is too large.")));
                    }
                    out.push(item);
                    pos = Some((k, pk));
                }
                Item::List(out)
            }
            op::COUNT => Item::Num(src.count(&range) as f64),
            _ => {
                // CURSOR: dir, solo claves, posicion, objetivo, avance y lectura anticipada.
                let dir = Dir::from(l.get(6).and_then(Item::u32).ok_or("direccion")?).ok_or("direccion")?;
                let key_only = l.get(7).and_then(Item::bool).ok_or("solo claves")?;
                let opt_key = |i: usize| -> Result<Option<Key>, Violation> {
                    match l.get(i) {
                        Some(Item::Null | Item::Undef) => Ok(None),
                        Some(x) => Key::from_item(x).map(Some).ok_or("clave"),
                        None => Err("clave"),
                    }
                };
                let (pos_k, pos_p, tk, tp) = (opt_key(8)?, opt_key(9)?, opt_key(10)?, opt_key(11)?);
                let count = l.get(12).and_then(Item::uint).filter(|&c| c >= 1).ok_or("avance")?;
                let prefetch = l.get(13).and_then(Item::u32).ok_or("lectura anticipada")?.clamp(1, MAX_PREFETCH);
                let pos = match (&pos_k, &pos_p) {
                    (Some(k), Some(p)) => Some((k.clone(), p.clone())),
                    (Some(k), None) => Some((k.clone(), k.clone())),
                    _ => None,
                };
                let mut cur = pos;
                let mut found = None;
                for i in 0..count {
                    let r = if i == 0 {
                        src.iterate(&range, dir, cur.as_ref().map(|(a, b)| (a, b)), tk.as_ref(), tp.as_ref())
                    } else {
                        src.iterate(&range, dir, cur.as_ref().map(|(a, b)| (a, b)), None, None)
                    };
                    match r {
                        Some(x) => {
                            cur = Some(x.clone());
                            found = Some(x);
                        }
                        None => {
                            found = None;
                            break;
                        }
                    }
                }
                let mut out = Vec::new();
                let mut bytes = 0;
                let rec = |k: &Key, pk: &Key| {
                    let v = if key_only { Item::Undef } else { s.records.get(pk).map_or(Item::Undef, |r| Item::Bytes(r.value.to_vec())) };
                    Item::List(vec![k.to_item(), pk.to_item(), v])
                };
                if let Some((k, pk)) = found {
                    let first = rec(&k, &pk);
                    bytes += first.size();
                    out.push(first);
                    let mut at = (k, pk);
                    while (out.len() as u32) < prefetch && bytes < PREFETCH_BYTES {
                        let Some(n) = src.iterate(&range, dir, Some((&at.0, &at.1)), None, None) else { break };
                        let it = rec(&n.0, &n.1);
                        bytes += it.size();
                        out.push(it);
                        at = n;
                    }
                }
                Item::List(out)
            }
        }))
    }

    /// Cambios de esquema de una actualizacion. `Err(Ok)`: aborta la transaccion.
    fn schema(&mut self, tid: u64, code: u32, l: &[Item]) -> Result<(), Result<OpErr, Violation>> {
        let ex = self.extract.clone();
        let Some((t, org)) = self.db_mut(tid) else { return Err(Err("transaccion")) };
        let Some(db) = org.dbs.get_mut(&t.db) else { return Err(Err("base de datos")) };
        let dbn = Item::Str(t.db.clone());
        let n = |i: usize| -> Result<u32, Result<OpErr, Violation>> { l.get(i).and_then(Item::u32).ok_or(Err("identificador")) };
        let name = |i: usize| -> Result<Vec<u16>, Result<OpErr, Violation>> { str_item(l.get(i)).ok_or(Err("nombre")) };
        let unknown = || Err(Ok(err("UnknownError", "The database schema changed unexpectedly.")));
        match code {
            op::CREATE_STORE => {
                let (id, nm) = (n(2)?, name(3)?);
                let path = KeyPath::from_item(l.get(4).ok_or(Err("ruta"))?).ok_or(Err("ruta"))?;
                let auto = l.get(5).and_then(Item::bool).ok_or(Err("autoincremento"))?;
                if id != db.next_store || db.stores.len() >= MAX_STORES || db.stores.values().any(|s| s.name == nm) {
                    return unknown();
                }
                if auto && (matches!(&path, Some(KeyPath::Array(_))) || path == Some(KeyPath::String(Vec::new()))) {
                    return unknown();
                }
                db.next_store += 1;
                t.scope.push(id);
                t.redo.push(Item::List(vec![
                    Item::Num(m::STORE as f64),
                    dbn,
                    Item::Num(id as f64),
                    Item::Str(nm.clone()),
                    path.as_ref().map_or(Item::Null, KeyPath::to_item),
                    Item::Bool(auto),
                ]));
                db.stores.insert(id, Store { name: nm, path, auto_inc: auto, next_key: 1, records: BTreeMap::new(), indexes: BTreeMap::new() });
            }
            op::DELETE_STORE => {
                let id = n(2)?;
                let Some(s) = db.stores.remove(&id) else { return unknown() };
                org.bytes = org.bytes.saturating_sub(s.bytes());
                t.redo.push(Item::List(vec![Item::Num(m::STORE_DEL as f64), dbn, Item::Num(id as f64)]));
            }
            op::RENAME_STORE => {
                let (id, nm) = (n(2)?, name(3)?);
                if db.stores.iter().any(|(k, s)| s.name == nm && *k != id) {
                    return unknown();
                }
                let Some(s) = db.stores.get_mut(&id) else { return unknown() };
                s.name = nm.clone();
                t.redo.push(Item::List(vec![Item::Num(m::STORE_REN as f64), dbn, Item::Num(id as f64), Item::Str(nm)]));
            }
            op::CREATE_INDEX => {
                let (sid, id, nm) = (n(2)?, n(3)?, name(4)?);
                let path = KeyPath::from_item(l.get(5).ok_or(Err("ruta"))?).ok_or(Err("ruta"))?.ok_or(Err("ruta"))?;
                let unique = l.get(6).and_then(Item::bool).ok_or(Err("unico"))?;
                let multi = l.get(7).and_then(Item::bool).ok_or(Err("multiple"))?;
                if id != db.next_index {
                    return unknown();
                }
                let Some(s) = db.stores.get_mut(&sid) else { return unknown() };
                if s.indexes.len() >= MAX_INDEXES || s.indexes.values().any(|i| i.name == nm) || (multi && matches!(path, KeyPath::Array(_))) {
                    return unknown();
                }
                db.next_index += 1;
                t.redo.push(Item::List(vec![
                    Item::Num(m::INDEX as f64),
                    dbn,
                    Item::Num(sid as f64),
                    Item::Num(id as f64),
                    Item::Str(nm.clone()),
                    path.to_item(),
                    Item::Bool(unique),
                    Item::Bool(multi),
                ]));
                if !create_index(s, id, nm, path, unique, multi, &ex) {
                    return Err(Ok(err("ConstraintError", "Unable to create index: at least one key does not satisfy the uniqueness requirements.")));
                }
            }
            op::DELETE_INDEX => {
                let (sid, id) = (n(2)?, n(3)?);
                let Some(s) = db.stores.get_mut(&sid) else { return unknown() };
                if s.indexes.remove(&id).is_none() {
                    return unknown();
                }
                for r in s.records.values_mut() {
                    r.ikeys.retain(|x| x.0 != id);
                }
                t.redo.push(Item::List(vec![Item::Num(m::INDEX_DEL as f64), dbn, Item::Num(sid as f64), Item::Num(id as f64)]));
            }
            op::RENAME_INDEX => {
                let (sid, id, nm) = (n(2)?, n(3)?, name(4)?);
                let Some(s) = db.stores.get_mut(&sid) else { return unknown() };
                if s.indexes.iter().any(|(k, i)| i.name == nm && *k != id) {
                    return unknown();
                }
                let Some(ix) = s.indexes.get_mut(&id) else { return unknown() };
                ix.name = nm.clone();
                t.redo.push(Item::List(vec![Item::Num(m::INDEX_REN as f64), dbn, Item::Num(sid as f64), Item::Num(id as f64), Item::Str(nm)]));
            }
            _ => return Err(Err("operacion de esquema")),
        }
        Ok(())
    }

    // ---- clientes y borrado ----

    /// Los clientes que cumplen `pred` desaparecieron (documento descargado, pagina cerrada,
    /// renderer caido, worker terminado): sus conexiones se cierran y sus transacciones se
    /// abortan.
    pub fn clients_gone(&mut self, pred: impl Fn(&Client) -> bool) {
        let gone: Vec<Client> = self.clients.keys().filter(|c| pred(c)).copied().collect();
        if gone.is_empty() {
            return;
        }
        for c in &gone {
            self.drop_out(c);
        }
        // Peticiones de apertura en cola.
        let mut touched = Vec::new();
        let mut upgrades = Vec::new();
        for (ok, org) in self.origins.iter_mut() {
            for (name, q) in org.queues.iter_mut() {
                let before = q.len();
                q.retain(|p| {
                    let mine = gone.contains(&p.client);
                    if mine && let PState::Upgrading(t) = p.state {
                        upgrades.push(t);
                        return true;
                    }
                    !mine
                });
                if q.len() != before {
                    touched.push((ok.clone(), name.clone()));
                }
            }
        }
        let tids: Vec<u64> = self.txns.iter().filter(|(_, t)| gone.contains(&t.client)).map(|(k, _)| *k).collect();
        for t in tids {
            self.abort(t, None);
        }
        let cids: Vec<u64> = self.conns.iter().filter(|(_, c)| gone.contains(&c.client)).map(|(k, _)| *k).collect();
        for c in cids {
            self.drop_conn(c);
        }
        for c in &gone {
            self.clients.remove(c);
            self.drop_out(c);
        }
        for (ok, name) in touched {
            self.pump_queue(&ok, &name);
        }
    }

    /// Lo pendiente para un cliente que ya no existe.
    fn drop_out(&mut self, c: &Client) {
        if let Some(b) = self.out.remove(c)
            && let Some(n) = self.pending_out.get_mut(&c.host)
        {
            *n = n.saturating_sub(b.len());
        }
    }

    /// Borra los datos de los origenes que cumplen `pred` (particion, origen, ultimo cambio en
    /// segundos). Las conexiones abiertas se cierran a la fuerza (evento `close`).
    pub fn clear(&mut self, pred: impl Fn(&str, &str, i64) -> bool) {
        let mut keys: Vec<OriginKey> = self.origins.iter().filter(|(k, o)| pred(&k.0, &k.1, o.modified)).map(|(k, _)| k.clone()).collect();
        if let Some(d) = self.disk.as_mut() {
            // Tambien lo que no se esta leyendo: borrarlo se cumple igual.
            d.clear_hidden(&pred);
            for (k, m) in d.listing() {
                if !keys.contains(&k) && pred(&k.0, &k.1, m) {
                    keys.push(k);
                }
            }
        }
        for ok in keys {
            let tids: Vec<u64> = self.txns.iter().filter(|(_, t)| t.origin == ok).map(|(k, _)| *k).collect();
            for t in tids {
                self.abort(t, Some(err("UnknownError", "The database was deleted by the user.")));
            }
            if let Some(org) = self.origins.get_mut(&ok) {
                org.dbs.clear();
                org.redo.clear();
            }
            let cids: Vec<u64> = self.conns.iter().filter(|(_, c)| c.origin == ok).map(|(k, _)| *k).collect();
            for c in cids {
                if let Some(cn) = self.conns.get(&c) {
                    let (cl, rid) = (cn.client, cn.rid);
                    self.reply(cl, op::R_FORCE_CLOSE, vec![Item::Num(rid as f64)]);
                }
                self.drop_conn(c);
            }
            if let Some(org) = self.origins.get_mut(&ok) {
                org.dbs.clear();
                org.redo.clear();
                org.bytes = 0;
                org.modified = now_secs();
            }
            if let Some(d) = self.disk.as_mut() {
                d.remove(&ok);
            }
            if self.origins.get(&ok).is_some_and(|o| !o.busy()) {
                self.origins.remove(&ok);
            }
        }
    }

    /// [`Self::clear`] de un origen, y ademas sus archivos aunque no se puedan leer: se reconocen
    /// por el nombre.
    pub fn forget(&mut self, key: &OriginKey) {
        self.clear(|partition, origin, _| partition == key.0 && origin == key.1);
        if let Some(d) = self.disk.as_mut() {
            d.remove(key);
        }
    }

    /// Escribe en disco lo confirmado y suelta de la memoria los origenes sin uso.
    pub fn flush(&mut self) {
        let Some(disk) = self.disk.as_mut() else { return };
        disk.retry();
        for (ok, org) in self.origins.iter_mut() {
            if org.redo.is_empty() {
                continue;
            }
            let redo = std::mem::take(&mut org.redo);
            let muts = resolve_redo(org, redo);
            disk.append(ok, &muts, org);
        }
        // Lo que nadie usa vuelve al disco.
        for org in self.origins.values_mut() {
            if org.loaded && !org.busy() {
                let bytes = org.bytes;
                *org = Origin { bytes, modified: org.modified, ..Origin::default() };
            }
        }
    }

    pub fn dirty(&self) -> bool {
        self.disk.as_ref().is_some_and(Disk::erasing) || self.origins.values().any(|o| !o.redo.is_empty())
    }

    /// Conexiones y transacciones vivas (diagnostico y pruebas).
    pub fn live(&self) -> (usize, usize) {
        (self.conns.len(), self.txns.len())
    }

    /// Bytes aproximados de memoria de los datos cargados.
    pub fn memory(&self) -> u64 {
        self.origins.values().filter(|o| o.loaded).map(|o| o.bytes).sum()
    }
}

/// Las mutaciones de escritura llevan solo la clave hasta que se escriben: el valor se toma
/// entonces del estado actual (si una posterior lo cambio, tambien esta en el registro).
fn resolve_redo(org: &Origin, redo: Vec<Item>) -> Vec<Item> {
    let mut out = Vec::with_capacity(redo.len());
    for it in redo {
        let Some(l) = it.list() else { continue };
        if l.first().and_then(Item::u32) == Some(m::PUT) && l.len() == 4 {
            let rec = (|| {
                let db = org.dbs.get(l[1].as_str()?)?;
                let s = db.stores.get(&l[2].u32()?)?;
                let k = Key::from_item(&l[3])?;
                s.records.get(&k).map(|r| r.value.clone())
            })();
            if let Some(v) = rec {
                let mut l = l.to_vec();
                l.push(Item::Bytes(v.to_vec()));
                out.push(Item::List(l));
            }
            continue;
        }
        out.push(it);
    }
    out
}

/// Crea y rellena un indice. `false` si falta a la unicidad.
fn create_index(s: &mut Store, id: u32, name: Vec<u16>, path: KeyPath, unique: bool, multi: bool, ex: &Extractor) -> bool {
    let mut ix = Index { name, path, unique, multi, map: BTreeMap::new() };
    let injected = if s.auto_inc { s.path.clone() } else { None };
    let mut per: Vec<(Key, Vec<Key>)> = Vec::new();
    for (pk, r) in &s.records {
        // Sin la clave en el valor, la generada se ve por la ruta del almacen.
        let inj = injected.as_ref().filter(|p| **p == ix.path && !matches!(ex(&r.value, p, false), Extracted::Keys(_)));
        if let Some(keys) = index_keys_for(&ix, &r.value, pk, inj, ex) {
            for k in &keys {
                let set = ix.map.entry(k.clone()).or_default();
                if unique && !set.is_empty() {
                    return false;
                }
                set.insert(pk.clone());
            }
            per.push((pk.clone(), keys));
        }
    }
    for (pk, keys) in per {
        if let Some(r) = s.records.get_mut(&pk) {
            r.ikeys.push((id, keys));
        }
    }
    s.indexes.insert(id, ix);
    true
}

/// Aplica una mutacion del registro al cargar del disco.
pub(crate) fn apply_mutation(o: &mut Origin, it: &Item, ex: &Extractor) {
    let Some(l) = it.list() else { return };
    let Some(code) = l.first().and_then(Item::u32) else { return };
    let name = || l.get(1).and_then(Item::as_str).map(<[u16]>::to_vec);
    let Some(dbn) = name() else { return };
    if code == m::DB {
        if let Some(v) = l.get(2).and_then(Item::uint) {
            o.dbs.entry(dbn).or_insert_with(Db::new).version = v;
        }
        return;
    }
    if code == m::DB_DEL {
        o.dbs.remove(&dbn);
        return;
    }
    let Some(db) = o.dbs.get_mut(&dbn) else { return };
    let n = |i: usize| l.get(i).and_then(Item::u32);
    let s_at = |i: usize| l.get(i).and_then(Item::as_str).map(<[u16]>::to_vec);
    let _ = (|| -> Option<()> {
        match code {
            m::STORE => {
                let id = n(2)?;
                let path = KeyPath::from_item(l.get(4)?)?;
                db.stores
                    .insert(id, Store { name: s_at(3)?, path, auto_inc: l.get(5)?.bool()?, next_key: 1, records: BTreeMap::new(), indexes: BTreeMap::new() });
                db.next_store = db.next_store.max(id + 1);
            }
            m::STORE_DEL => {
                db.stores.remove(&n(2)?);
            }
            m::STORE_REN => db.stores.get_mut(&n(2)?)?.name = s_at(3)?,
            m::INDEX => {
                let (sid, id) = (n(2)?, n(3)?);
                let path = KeyPath::from_item(l.get(5)?)??;
                let s = db.stores.get_mut(&sid)?;
                create_index(s, id, s_at(4)?, path, l.get(6)?.bool()?, l.get(7)?.bool()?, ex);
                db.next_index = db.next_index.max(id + 1);
            }
            m::INDEX_DEL => {
                let (sid, id) = (n(2)?, n(3)?);
                let s = db.stores.get_mut(&sid)?;
                s.indexes.remove(&id);
                for r in s.records.values_mut() {
                    r.ikeys.retain(|x| x.0 != id);
                }
            }
            m::INDEX_REN => db.stores.get_mut(&n(2)?)?.indexes.get_mut(&n(3)?)?.name = s_at(4)?,
            m::PUT => {
                let s = db.stores.get_mut(&n(2)?)?;
                let key = Key::from_item(l.get(3)?)?;
                let Item::Bytes(b) = l.get(4)? else { return None };
                let value: Arc<[u8]> = Arc::from(b.as_slice());
                let generated = s.auto_inc && s.path.as_ref().is_some_and(|p| !matches!(ex(&value, p, false), Extracted::Keys(_)));
                let ikeys = s.index_keys(&value, &key, generated, ex);
                s.insert(key, Record { value, ikeys });
            }
            m::DEL => {
                let s = db.stores.get_mut(&n(2)?)?;
                let r = Range::from_item(l.get(3)?)?;
                if !r.is_empty() {
                    let keys: Vec<Key> = s.records.range::<Key, _>(r.bounds()).map(|(k, _)| k.clone()).collect();
                    for k in keys {
                        s.remove(&k);
                    }
                }
            }
            m::CLEAR => {
                let s = db.stores.get_mut(&n(2)?)?;
                s.records.clear();
                for ix in s.indexes.values_mut() {
                    ix.map.clear();
                }
            }
            m::GEN => db.stores.get_mut(&n(2)?)?.next_key = l.get(3)?.uint()?,
            _ => {}
        }
        Some(())
    })();
}

/// Mutaciones que reconstruyen el estado actual de un origen (para compactar).
pub(crate) fn snapshot(o: &Origin) -> Vec<Item> {
    let mut out = Vec::new();
    for (name, db) in &o.dbs {
        if db.version == 0 {
            continue;
        }
        let dbn = || Item::Str(name.clone());
        out.push(Item::List(vec![Item::Num(m::DB as f64), dbn(), Item::Num(db.version as f64)]));
        for (id, s) in &db.stores {
            out.push(Item::List(vec![
                Item::Num(m::STORE as f64),
                dbn(),
                Item::Num(*id as f64),
                Item::Str(s.name.clone()),
                s.path.as_ref().map_or(Item::Null, KeyPath::to_item),
                Item::Bool(s.auto_inc),
            ]));
            if s.next_key != 1 {
                out.push(Item::List(vec![Item::Num(m::GEN as f64), dbn(), Item::Num(*id as f64), Item::Num(s.next_key as f64)]));
            }
            for (k, r) in &s.records {
                out.push(Item::List(vec![Item::Num(m::PUT as f64), dbn(), Item::Num(*id as f64), k.to_item(), Item::Bytes(r.value.to_vec())]));
            }
            for (iid, ix) in &s.indexes {
                out.push(Item::List(vec![
                    Item::Num(m::INDEX as f64),
                    dbn(),
                    Item::Num(*id as f64),
                    Item::Num(*iid as f64),
                    Item::Str(ix.name.clone()),
                    ix.path.to_item(),
                    Item::Bool(ix.unique),
                    Item::Bool(ix.multi),
                ]));
            }
        }
    }
    out
}

// ---- recorridos ----

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Dir {
    Next,
    NextUnique,
    Prev,
    PrevUnique,
}

impl Dir {
    fn from(n: u32) -> Option<Dir> {
        Some(match n {
            0 => Dir::Next,
            1 => Dir::NextUnique,
            2 => Dir::Prev,
            3 => Dir::PrevUnique,
            _ => return None,
        })
    }
    fn forward(self) -> bool {
        matches!(self, Dir::Next | Dir::NextUnique)
    }
}

/// Almacen o indice que se recorre.
struct Source<'a> {
    s: &'a Store,
    ix: Option<&'a Index>,
}

fn lower_bound<'k>(range: &'k Range, extra: &[(&'k Key, bool)]) -> Bound<&'k Key> {
    // El mayor de los limites inferiores (`true`: excluido).
    let mut b: Bound<&Key> = match &range.lower {
        None => Bound::Unbounded,
        Some(k) if range.lower_open => Bound::Excluded(k),
        Some(k) => Bound::Included(k),
    };
    for &(k, excl) in extra {
        let tighter = match b {
            Bound::Unbounded => true,
            Bound::Included(c) => k > c || (k == c && excl),
            Bound::Excluded(c) => k > c,
        };
        if tighter {
            b = if excl { Bound::Excluded(k) } else { Bound::Included(k) };
        }
    }
    b
}

fn upper_bound<'k>(range: &'k Range, extra: &[(&'k Key, bool)]) -> Bound<&'k Key> {
    let mut b: Bound<&Key> = match &range.upper {
        None => Bound::Unbounded,
        Some(k) if range.upper_open => Bound::Excluded(k),
        Some(k) => Bound::Included(k),
    };
    for &(k, excl) in extra {
        let tighter = match b {
            Bound::Unbounded => true,
            Bound::Included(c) => k < c || (k == c && excl),
            Bound::Excluded(c) => k < c,
        };
        if tighter {
            b = if excl { Bound::Excluded(k) } else { Bound::Included(k) };
        }
    }
    b
}

fn valid_bounds(lo: Bound<&Key>, hi: Bound<&Key>) -> bool {
    match (lo, hi) {
        (Bound::Included(a), Bound::Included(b)) => a <= b,
        (Bound::Included(a) | Bound::Excluded(a), Bound::Excluded(b)) | (Bound::Excluded(a), Bound::Included(b)) => a < b,
        _ => true,
    }
}

impl Source<'_> {
    fn first(&self, range: &Range, dir: Dir) -> Option<(Key, Key)> {
        self.iterate(range, dir, None, None, None)
    }

    fn count(&self, range: &Range) -> usize {
        if range.is_empty() {
            return 0;
        }
        match self.ix {
            None => self.s.records.range::<Key, _>(range.bounds()).count(),
            Some(ix) => ix.map.range::<Key, _>(range.bounds()).map(|(_, s)| s.len()).sum(),
        }
    }

    /// Paso de iteracion del estandar: siguiente (clave, clave primaria) desde `pos`, con
    /// objetivo opcional (`continue(key)`, `continuePrimaryKey`).
    fn iterate(&self, range: &Range, dir: Dir, pos: Option<(&Key, &Key)>, tk: Option<&Key>, tp: Option<&Key>) -> Option<(Key, Key)> {
        match self.ix {
            None => {
                let mut extra = Vec::new();
                if let Some((p, _)) = pos {
                    extra.push((p, true));
                }
                if let Some(k) = tk {
                    extra.push((k, false));
                }
                if dir.forward() {
                    let (lo, hi) = (lower_bound(range, &extra), upper_bound(range, &[]));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    self.s.records.range::<Key, _>((lo, hi)).next().map(|(k, _)| (k.clone(), k.clone()))
                } else {
                    let (lo, hi) = (lower_bound(range, &[]), upper_bound(range, &extra));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    self.s.records.range::<Key, _>((lo, hi)).next_back().map(|(k, _)| (k.clone(), k.clone()))
                }
            }
            Some(ix) => match dir {
                Dir::Next => {
                    let mut extra = Vec::new();
                    if let Some((p, _)) = pos {
                        extra.push((p, false));
                    }
                    if let Some(k) = tk {
                        extra.push((k, false));
                    }
                    let (lo, hi) = (lower_bound(range, &extra), upper_bound(range, &[]));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    for (ik, pks) in ix.map.range::<Key, _>((lo, hi)) {
                        let after_pos = pos.filter(|(p, _)| *p == ik).map(|(_, pp)| pp);
                        let at_target = tk.filter(|k| *k == ik).and(tp);
                        let lo2 = match (after_pos, at_target) {
                            (Some(a), Some(b)) => {
                                if b > a {
                                    Bound::Included(b)
                                } else {
                                    Bound::Excluded(a)
                                }
                            }
                            (Some(a), None) => Bound::Excluded(a),
                            (None, Some(b)) => Bound::Included(b),
                            (None, None) => Bound::Unbounded,
                        };
                        if let Some(pk) = pks.range::<Key, _>((lo2, Bound::Unbounded)).next() {
                            return Some((ik.clone(), pk.clone()));
                        }
                    }
                    None
                }
                Dir::NextUnique => {
                    let mut extra = Vec::new();
                    if let Some((p, _)) = pos {
                        extra.push((p, true));
                    }
                    if let Some(k) = tk {
                        extra.push((k, false));
                    }
                    let (lo, hi) = (lower_bound(range, &extra), upper_bound(range, &[]));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    let (ik, pks) = ix.map.range::<Key, _>((lo, hi)).next()?;
                    Some((ik.clone(), pks.iter().next()?.clone()))
                }
                Dir::Prev => {
                    let mut extra = Vec::new();
                    if let Some((p, _)) = pos {
                        extra.push((p, false));
                    }
                    if let Some(k) = tk {
                        extra.push((k, false));
                    }
                    let (lo, hi) = (lower_bound(range, &[]), upper_bound(range, &extra));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    for (ik, pks) in ix.map.range::<Key, _>((lo, hi)).rev() {
                        let before_pos = pos.filter(|(p, _)| *p == ik).map(|(_, pp)| pp);
                        let at_target = tk.filter(|k| *k == ik).and(tp);
                        let hi2 = match (before_pos, at_target) {
                            (Some(a), Some(b)) => {
                                if b < a {
                                    Bound::Included(b)
                                } else {
                                    Bound::Excluded(a)
                                }
                            }
                            (Some(a), None) => Bound::Excluded(a),
                            (None, Some(b)) => Bound::Included(b),
                            (None, None) => Bound::Unbounded,
                        };
                        if let Some(pk) = pks.range::<Key, _>((Bound::Unbounded, hi2)).next_back() {
                            return Some((ik.clone(), pk.clone()));
                        }
                    }
                    None
                }
                Dir::PrevUnique => {
                    let mut extra = Vec::new();
                    if let Some((p, _)) = pos {
                        extra.push((p, true));
                    }
                    if let Some(k) = tk {
                        extra.push((k, false));
                    }
                    let (lo, hi) = (lower_bound(range, &[]), upper_bound(range, &extra));
                    if !valid_bounds(lo, hi) {
                        return None;
                    }
                    let (ik, pks) = ix.map.range::<Key, _>((lo, hi)).next_back()?;
                    Some((ik.clone(), pks.iter().next()?.clone()))
                }
            },
        }
    }
}
