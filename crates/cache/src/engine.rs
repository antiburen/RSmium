//! Motor de Cache Storage del navegador: caches por particion, manejadores de cada cliente,
//! consultas, lotes atomicos, cuotas por sitio y, con un [`Store`], el disco (indices y cuerpos
//! sellados, carga perezosa por particion y un presupuesto de memoria para los indices cargados).
//!
//! Lo usa un solo hilo (el de E/S de la cache en el navegador): nada de esto corre en el hilo de la
//! interfaz.

use crate::bodies::{self, Bodies};
use crate::query::{Query, base_url, stored_vary};
use crate::store::Store;
use rsm_cache_wire::{BatchOp, Call, Failure, MARK_EMBEDDABLE, MARK_NO_CREDENTIALS, Mode, Options, Outcome, Reply, Request, Response, ResponseType, Target};
use rsm_idb::engine::{Client, OriginKey};
use rsm_idb::tlv::Item;
use std::collections::hash_map::RandomState;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::BuildHasher;
use std::sync::Arc;

/// Caches por particion como mucho.
pub const MAX_CACHES: usize = 1000;
/// Entradas por cache como mucho.
pub const MAX_ENTRIES: usize = 100_000;
/// Entradas por particion como mucho (entre todas sus caches): acota el indice que se guarda.
pub const MAX_PART_ENTRIES: usize = 100_000;
/// Bytes del indice de una particion (sin cuerpos) como mucho.
pub const MAX_INDEX_BYTES: u64 = 64 << 20;
/// Memoria de estructura que puede costar leer el indice de una particion (ver [`decode_cost`]):
/// no se acepta una entrada que deje un indice que luego no se pueda leer.
pub const INDEX_DECODE_BUDGET: u64 = 192 << 20;
/// Lo que cuesta leer la parte fija del indice y la de cada cache (sin entradas).
pub const INDEX_DECODE_OVERHEAD: u64 = ((8 + 4 * MAX_CACHES) * std::mem::size_of::<Item>()) as u64;
/// Bytes de cuerpos en memoria de las caches sin nombre (borradas con manejadores abiertos) de un
/// perfil con disco: no se escriben en disco y se sueltan con el ultimo manejador.
pub const MAX_RAM_BODIES: u64 = 256 << 20;
/// Lo mismo, por sitio: un sitio no se queda con todo el de su perfil.
pub const MAX_RAM_BODIES_SITE: u64 = 64 << 20;
/// Manejadores abiertos por cliente como mucho (pasarse expulsa: la pagina no lo intenta).
pub const MAX_HANDLES: usize = rsm_cache_wire::MAX_HANDLES;
/// Bytes de entradas por respuesta de consulta como mucho (el resto, en otra peticion con `skip`).
pub const MAX_REPLY_BYTES: usize = 64 << 20;
/// Bytes que se anaden a cada entrada por su estructura.
const ENTRY_OVERHEAD: u64 = 64;
/// Relleno de las respuestas opacas: `[0, PADDING_RANGE)` bytes (el de Chrome).
pub const PADDING_RANGE: u64 = 14431 * 1024;
/// Indices cargados en memoria (sin cuerpos, que estan en disco): por encima se descargan las
/// particiones menos usadas sin manejadores abiertos ni cambios pendientes.
pub const MEMORY_BUDGET: u64 = 64 << 20;
/// Pasos de una consulta o un lote antes de ceder el hilo (ver [`Engine::start`]). Un paso es mirar
/// una entrada o copiar unos [`STEP_BYTES`].
pub const TURN_STEPS: u64 = 20_000;
/// Pasos que cuesta escribir un cuerpo en disco (se espera a que llegue) y leerlo.
const BODY_WRITE_STEPS: u64 = 1000;
const BODY_READ_STEPS: u64 = 200;
/// Bytes de un paso.
const STEP_BYTES: u64 = 4096;

/// Cuotas: por sitio (dominio registrable del origen, como Chrome, sumando Cache Storage de todas
/// sus particiones y lo que digan otras APIs) y en total.
#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub per_site: u64,
    pub total: u64,
}

impl Default for Quota {
    fn default() -> Quota {
        Quota { per_site: 512 << 20, total: 4 << 30 }
    }
}

/// El renderer mando algo que un renderer correcto no manda: se le expulsa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation(pub &'static str);

/// Entrada guardada. Con disco, el cuerpo esta en su archivo (`body_id`, 0 si esta vacio o si solo
/// vive en memoria) y `resp.body` va vacio; en memoria, esta en `resp.body`.
#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub req: Request,
    pub resp: Response,
    /// Relleno de una respuesta opaca (cuenta en la cuota; nunca se dice cual es).
    pub padding: u64,
    pub body_id: u64,
    pub body_len: u64,
    /// El `Vary` de la respuesta, leido una vez ([`parse_vary`]).
    pub(crate) vary: Option<Box<str>>,
}

impl Entry {
    pub(crate) fn meta_size(&self) -> u64 {
        let h = |h: &rsm_cache_wire::Headers| h.iter().map(|(n, v)| n.len() + v.len()).sum::<usize>() as u64;
        self.req.url.len() as u64
            + self.req.method.len() as u64
            + h(&self.req.headers)
            + self.resp.status_text.len() as u64
            + h(&self.resp.headers)
            + self.resp.url_list.iter().map(|u| u.len() as u64).sum::<u64>()
            + ENTRY_OVERHEAD
    }

    /// Bytes que cuenta en la cuota.
    pub fn size(&self) -> u64 {
        self.meta_size() + self.body_len + self.padding
    }
}

/// Una cache: entradas en orden de insercion e indices por URL base (sin consulta ni fragmento) y
/// por URL sin fragmento (su resumen), para que buscar y reemplazar no recorran todo.
#[derive(Default, Clone)]
pub(crate) struct CacheData {
    pub entries: BTreeMap<u64, Entry>,
    by_url: HashMap<String, BTreeSet<u64>>,
    /// Con clave al azar: el renderer no puede provocar colisiones (y una solo cuesta comparar).
    by_key: HashMap<u64, BTreeSet<u64>>,
    keys: RandomState,
    next_seq: u64,
    /// Manejadores abiertos que la nombran (y los lotes a medias sobre ella).
    refs: u32,
    /// Sigue teniendo nombre (no se borro con `caches.delete` ni con el borrado de datos).
    named: bool,
    /// Bytes de las entradas sin cuerpo (lo que va en el indice).
    meta: u64,
    /// Memoria que cuesta leer sus entradas del indice (ver [`decode_cost`]).
    cost: u64,
    /// Bytes de cuerpos que viven en memoria (sin disco, o de una cache sin nombre).
    ram: u64,
    /// Entradas cuyo cuerpo esta en disco.
    disk: usize,
}

/// Memoria de estructura que cuesta decodificar una entrada del indice: un `Item` por elemento de
/// `tlv` (la lista de la entrada, la peticion, la respuesta, sus cabeceras y sus URL).
pub(crate) fn decode_cost(e: &Entry) -> u64 {
    let items = 15 + 3 * (e.req.headers.len() + e.resp.headers.len()) + e.resp.url_list.len();
    (items * std::mem::size_of::<Item>()) as u64
}

impl CacheData {
    pub(crate) fn named() -> CacheData {
        CacheData { named: true, ..Default::default() }
    }

    pub(crate) fn insert(&mut self, e: Entry) -> u64 {
        let seq = self.next_seq;
        self.next_seq += 1;
        self.put_at(seq, e);
        seq
    }

    /// Clave de `by_key`.
    fn key(&self, url: &str) -> u64 {
        self.keys.hash_one(url.split('#').next().unwrap_or(url))
    }

    fn put_at(&mut self, seq: u64, e: Entry) {
        self.meta += e.meta_size();
        self.cost += decode_cost(&e);
        self.ram += e.resp.body.len() as u64;
        self.disk += usize::from(e.body_id != 0);
        self.by_url.entry(base_url(&e.req.url).to_string()).or_default().insert(seq);
        self.by_key.entry(self.key(&e.req.url)).or_default().insert(seq);
        self.entries.insert(seq, e);
    }

    fn remove(&mut self, seq: u64) -> Option<Entry> {
        let e = self.entries.remove(&seq)?;
        self.meta -= e.meta_size();
        self.cost -= decode_cost(&e);
        self.ram -= e.resp.body.len() as u64;
        self.disk -= usize::from(e.body_id != 0);
        let base = base_url(&e.req.url);
        if let Some(l) = self.by_url.get_mut(base) {
            l.remove(&seq);
            if l.is_empty() {
                self.by_url.remove(base);
            }
        }
        let key = self.key(&e.req.url);
        if let Some(l) = self.by_key.get_mut(&key) {
            l.remove(&seq);
            if l.is_empty() {
                self.by_key.remove(&key);
            }
        }
        Some(e)
    }

    /// Entradas que pueden casar con la consulta (las de su URL, o las de su URL base con
    /// `ignoreSearch`), en orden; todas sin consulta.
    fn candidates(&self, q: Option<&Query>) -> Vec<u64> {
        let list = match q {
            None => return self.entries.keys().copied().collect(),
            Some(q) if !q.can_match() || self.entries.is_empty() => None,
            Some(q) if q.options.ignore_search => self.by_url.get(&q.url),
            Some(q) => self.by_key.get(&self.keys.hash_one(q.url.as_str())),
        };
        list.map_or(Vec::new(), |l| l.iter().copied().collect())
    }

    /// Las que casan y los pasos que ha costado mirarlo.
    fn matching(&self, q: &Query) -> (Vec<u64>, u64) {
        let candidates = self.candidates(Some(q));
        let mut steps = 1 + q.url.len() as u64 / STEP_BYTES;
        let found = candidates
            .into_iter()
            .filter(|s| {
                self.entries.get(s).is_some_and(|e| {
                    steps += match_steps(e);
                    q.matches(&e.req, Some(&e.vary))
                })
            })
            .collect();
        (found, steps)
    }
}

/// Pasos que cuesta comparar una consulta con una entrada: cada nombre de su `Vary` recorre las
/// cabeceras guardadas.
fn match_steps(e: &Entry) -> u64 {
    let names = e.vary.as_deref().map_or(0, |v| v.split(',').count());
    1 + (names * e.req.headers.len()) as u64 / 64 + e.req.url.len() as u64 / STEP_BYTES
}

/// Datos de una particion cargada.
pub(crate) struct Part {
    /// Nombres en orden de creacion y la cache de cada uno.
    pub names: Vec<(Vec<u16>, u64)>,
    pub caches: HashMap<u64, CacheData>,
    pub next: u64,
    pub next_body: u64,
    pub usage: u64,
    /// Clave del relleno de las respuestas opacas (va en el indice sellado).
    pub pad_key: [u8; 32],
    /// Cuerpos que dejaron de usarse: se borran del disco despues de guardar el indice.
    garbage: Vec<u64>,
    /// Ultimo uso (contador del motor), para descargar o desalojar la menos usada.
    last_use: u64,
    /// Ultimo cambio, en segundos desde 1970 (para borrar por intervalo).
    pub modified: i64,
    /// Sumas de `caches`, al dia: preguntarlas no recorre las caches (tambien las borradas que
    /// siguen abiertas, que pueden ser muchas). Solo se cambian por `edit`, `add` y `take`.
    sum: Sum,
}

#[derive(Default, Clone, Copy)]
struct Sum {
    meta: u64,
    cost: u64,
    ram: u64,
    entries: usize,
    disk: usize,
    /// Caches abiertas, y las que ademas no tienen nombre.
    held: usize,
    unnamed_held: usize,
}

impl Sum {
    fn of(c: &CacheData) -> Sum {
        let held = usize::from(c.refs > 0);
        Sum { meta: c.meta, cost: c.cost, ram: c.ram, entries: c.entries.len(), disk: c.disk, held, unnamed_held: held * usize::from(!c.named) }
    }

    fn add(&mut self, o: Sum) {
        self.meta += o.meta;
        self.cost += o.cost;
        self.ram += o.ram;
        self.entries += o.entries;
        self.disk += o.disk;
        self.held += o.held;
        self.unnamed_held += o.unnamed_held;
    }

    fn sub(&mut self, o: Sum) {
        self.meta -= o.meta;
        self.cost -= o.cost;
        self.ram -= o.ram;
        self.entries -= o.entries;
        self.disk -= o.disk;
        self.held -= o.held;
        self.unnamed_held -= o.unnamed_held;
    }
}

pub(crate) fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

fn fresh_key() -> [u8; 32] {
    let mut k = [0u8; 32];
    if rsm_sys::crypto::random_bytes(&mut k).is_err() {
        // Sin aleatoriedad del sistema: una clave fija sigue ocultando el tamano real.
        k = [0xA5; 32];
    }
    k
}

impl Part {
    pub(crate) fn with_key(pad_key: [u8; 32]) -> Part {
        Part {
            names: Vec::new(),
            caches: HashMap::new(),
            next: 1,
            next_body: 1,
            usage: 0,
            pad_key,
            garbage: Vec::new(),
            last_use: 0,
            modified: now(),
            sum: Sum::default(),
        }
    }

    fn id_of(&self, name: &[u16]) -> Option<u64> {
        self.names.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    /// Cambia una cache y deja las sumas al dia.
    fn edit<R>(&mut self, id: u64, f: impl FnOnce(&mut CacheData) -> R) -> Option<R> {
        let c = self.caches.get_mut(&id)?;
        self.sum.sub(Sum::of(c));
        let r = f(c);
        self.sum.add(Sum::of(c));
        Some(r)
    }

    pub(crate) fn add(&mut self, id: u64, data: CacheData) {
        self.sum.add(Sum::of(&data));
        if let Some(old) = self.caches.insert(id, data) {
            self.sum.sub(Sum::of(&old));
        }
    }

    fn take(&mut self, id: u64) -> Option<CacheData> {
        let c = self.caches.remove(&id)?;
        self.sum.sub(Sum::of(&c));
        Some(c)
    }

    fn meta(&self) -> u64 {
        self.sum.meta
    }

    fn cost(&self) -> u64 {
        self.sum.cost
    }

    fn ram(&self) -> u64 {
        self.sum.ram
    }

    fn entry_count(&self) -> usize {
        self.sum.entries
    }

    fn has_refs(&self) -> bool {
        self.sum.held > 0
    }

    /// Todo lo que tiene abierto esta guardado (caches con nombre): se puede descargar y volver a
    /// cargar sin perder nada.
    fn reloadable(&self) -> bool {
        self.sum.unnamed_held == 0
    }

    /// Suelta una cache que ya no tiene nombre ni manejadores; devuelve los bytes liberados.
    fn collect(&mut self, id: u64) -> u64 {
        if let Some(c) = self.caches.get(&id)
            && !c.named
            && c.refs == 0
            && let Some(c) = self.take(id)
        {
            let freed: u64 = c.entries.values().map(Entry::size).sum();
            self.garbage.extend(c.entries.values().map(|e| e.body_id).filter(|b| *b != 0));
            self.usage = self.usage.saturating_sub(freed);
            return freed;
        }
        0
    }
}

/// Lo que otras APIs (IndexedDB) usan de un sitio, para la cuota compartida.
pub type OtherUsage = Box<dyn Fn(&str) -> u64 + Send>;
/// Avisa del uso de Cache Storage de una particion cada vez que cambia (para la otra API).
pub type UsageSink = Box<dyn Fn(&OriginKey, u64) + Send>;
/// Uso de IndexedDB de una particion (para `navigator.storage.estimate()`).
pub type PartUsage = Box<dyn Fn(&OriginKey) -> u64 + Send>;

/// Sitio de un origen serializado: esquema y dominio registrable (o el host si no tiene).
pub fn site_of(origin: &str) -> String {
    rsm_url::Url::parse(origin).map_or_else(|_| origin.to_string(), |u| u.origin().site().serialize())
}

/// Lo que se sabe de cada particion, cargada o no: su uso y cuando se uso.
#[derive(Clone, Debug)]
struct Cat {
    usage: u64,
    last_use: u64,
    /// Ultimo uso en segundos desde 1970 (guardado en disco): ordena el desalojo entre sesiones.
    used: i64,
    site: String,
}

/// Cuota total minima con disco, aunque quede poco espacio libre.
pub const MIN_TOTAL: u64 = 1 << 30;
/// Ventana del tope de desalojo que puede provocar un mismo sitio o un mismo renderer.
const EVICT_WINDOW: i64 = 3600;

/// Cuotas a partir del espacio del disco, como Chrome: el total es el 60 % de lo libre mas lo que
/// ya usa Cache Storage (con un minimo), y cada sitio, una quinta parte (al menos 512 MiB).
pub fn quota_for_disk(free: u64, used: u64) -> Quota {
    let total = ((free.saturating_add(used)) / 10 * 6).max(MIN_TOTAL);
    Quota { per_site: (total / 5).max(512 << 20).min(total), total }
}

/// Motor de un perfil: el normal (con disco) o el de incognito (solo en memoria).
pub struct Engine {
    pub(crate) parts: HashMap<OriginKey, Part>,
    handles: HashMap<(Client, u32), (OriginKey, u64)>,
    next_handle: HashMap<Client, u32>,
    /// Manejadores abiertos de cada cliente.
    open_handles: HashMap<Client, usize>,
    /// Consultas y lotes que cedieron el hilo, por particion (una como mucho en cada una).
    running: HashMap<OriginKey, Running>,
    turn_steps: u64,
    quota: Quota,
    other: Option<OtherUsage>,
    sink: Option<UsageSink>,
    idb_usage: Option<PartUsage>,
    store: Option<Box<dyn Store>>,
    /// Todas las particiones (las del disco, al primer uso del catalogo).
    catalog: HashMap<OriginKey, Cat>,
    cataloged: bool,
    /// Particiones cuyo indice existe pero no se puede leer: no se escriben (no se pisan).
    broken: HashSet<OriginKey>,
    /// De las rotas, las que se leyeron y no se entienden: no se vuelven a intentar.
    undecodable: HashSet<OriginKey>,
    dirty: HashSet<OriginKey>,
    clock: u64,
    budget: u64,
    /// La cuota sale del espacio del disco (hasta que se fija con `set_quota`).
    auto_quota: bool,
    /// Desalojo provocado por sitio y por renderer: (inicio de la ventana, bytes).
    evicted: HashMap<String, (i64, u64)>,
    /// Tope de lo que cuesta leer un indice (ver [`INDEX_DECODE_BUDGET`]).
    index_budget: u64,
    /// Tope de cuerpos en memoria de caches sin nombre (ver [`MAX_RAM_BODIES`]).
    ram_limit: u64,
    ram_site_limit: u64,
    /// Los clientes cuyo documento exige `Cross-Origin-Embedder-Policy`.
    embedders: HashMap<Client, Embedder>,
    /// Donde el navegador tiene el contenido de las opacas.
    bodies: Option<Arc<dyn Bodies>>,
}

/// La `Cross-Origin-Embedder-Policy` de quien consulta, la que le asigno el navegador. Una
/// respuesta opaca guardada por otro documento del origen (que no la tenga) solo se le entrega si
/// su politica la admite (Service Workers, "Query Cache", y la comprobacion CORP de Fetch).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Embedder {
    #[default]
    UnsafeNone,
    RequireCorp,
    Credentialless,
}

impl Embedder {
    fn allows(self, r: &Response) -> bool {
        let has = |mark: (&str, &str)| r.headers.iter().any(|(n, v)| n == mark.0 && v == mark.1);
        r.kind != ResponseType::Opaque
            || match self {
                Embedder::UnsafeNone => true,
                Embedder::RequireCorp => has(MARK_EMBEDDABLE),
                Embedder::Credentialless => has(MARK_EMBEDDABLE) || has(MARK_NO_CREDENTIALS),
            }
    }
}

impl Default for Engine {
    fn default() -> Engine {
        Engine::new()
    }
}

/// Relleno de una respuesta opaca: HMAC-SHA-256, con la clave de la particion, de la URL de la
/// respuesta y su numero de red, reducido al rango. Guardar otra vez la misma respuesta (tambien
/// desde la cache HTTP o tras `match`) no da otro valor que permita promediar. No depende del
/// contenido: si no, dos usos iguales dirian que dos respuestas son iguales.
fn padding(key: &[u8; 32], (url, identity): &(String, u64)) -> u64 {
    let data = [url.as_bytes(), &[0], &identity.to_le_bytes()].concat();
    match rsm_sys::crypto::keys::hmac(rsm_sys::crypto::HashAlg::Sha256, key, &data) {
        Ok(h) => {
            let mut b = [0u8; 8];
            b.copy_from_slice(&h[..8]);
            u64::from_le_bytes(b) % PADDING_RANGE
        }
        Err(_) => PADDING_RANGE - 1,
    }
}

/// Un cambio de un lote: la entrada que ocupaba `.0` y ahora no esta, o `None` si el lote la puso.
type Undo = (u64, Option<Entry>);

/// Cambia el estado de un cambio de un lote: aplicado sobre todos en orden inverso lo deshace, y
/// despues en orden lo rehace.
fn toggle(c: &mut CacheData, u: &mut Undo) {
    match u.1.take() {
        Some(e) => c.put_at(u.0, e),
        None => u.1 = c.remove(u.0),
    }
}

/// Que ha pasado con un mensaje en [`Engine::start`] o [`Engine::resume`].
#[derive(Debug)]
pub enum Progress {
    /// Atendido: la respuesta (`None`: el mensaje no la tiene).
    Done(Option<Item>),
    /// Cedio el hilo: se sigue con [`Engine::resume`]; hasta entonces su particion no admite otro.
    More,
}

/// Una llamada a medias.
struct Running {
    id: u32,
    work: Work,
}

enum Work {
    Query(Box<QueryRun>),
    Batch(Box<BatchRun>),
}

/// Entrada encontrada: la peticion y, salvo en `keys`, la respuesta y el numero de su cuerpo.
type Found = (Request, Option<(Response, u64)>);

struct QueryRun {
    /// Caches que quedan por mirar, al reves.
    caches: Vec<u64>,
    /// La que se esta mirando y sus candidatas que quedan.
    cache: u64,
    candidates: std::vec::IntoIter<u64>,
    query: Option<Query>,
    mode: Mode,
    skip: usize,
    seen: usize,
    bytes: usize,
    more: bool,
    found: Vec<Found>,
    /// Con todo encontrado: se leen los cuerpos.
    reading: Option<std::vec::IntoIter<Found>>,
    entries: Vec<(Request, Option<Response>)>,
    client: Client,
    embedder: Embedder,
}

struct BatchRun {
    client: Client,
    cache: u64,
    /// Los cuerpos van a disco (perfil con disco y cache con nombre).
    persist: bool,
    ops: std::vec::IntoIter<BatchOp>,
    undo: Vec<Undo>,
    /// Lo anadido en el lote: el estandar no admite que otra operacion del mismo lote case con ello.
    added: HashSet<u64>,
    written: Vec<u64>,
    next_body: u64,
    ram_before: u64,
    grow: i64,
    results: Vec<bool>,
    fail: Option<Failure>,
}

impl Engine {
    /// Motor solo en memoria (incognito); los cuerpos cuentan contra `quota.total`.
    pub fn new() -> Engine {
        Engine {
            parts: HashMap::new(),
            handles: HashMap::new(),
            next_handle: HashMap::new(),
            open_handles: HashMap::new(),
            running: HashMap::new(),
            turn_steps: TURN_STEPS,
            quota: Quota::default(),
            other: None,
            sink: None,
            idb_usage: None,
            store: None,
            catalog: HashMap::new(),
            cataloged: true,
            broken: HashSet::new(),
            undecodable: HashSet::new(),
            dirty: HashSet::new(),
            clock: 0,
            budget: MEMORY_BUDGET,
            auto_quota: false,
            evicted: HashMap::new(),
            index_budget: INDEX_DECODE_BUDGET,
            ram_limit: MAX_RAM_BODIES,
            ram_site_limit: MAX_RAM_BODIES_SITE,
            embedders: HashMap::new(),
            bodies: None,
        }
    }

    /// Motor que guarda en `store` (el perfil normal).
    pub fn with_store(store: Box<dyn Store>) -> Engine {
        Engine { store: Some(store), cataloged: false, auto_quota: true, ..Engine::new() }
    }

    /// Presupuesto de memoria de los indices cargados (por omision [`MEMORY_BUDGET`]).
    pub fn set_memory_budget(&mut self, bytes: u64) {
        self.budget = bytes;
    }

    /// Tope de lo que cuesta leer un indice (por omision [`INDEX_DECODE_BUDGET`]); el almacen lee
    /// con el mismo tope, asi que nada de lo que se acepta deja de poder leerse.
    pub fn set_index_budget(&mut self, bytes: u64) {
        self.index_budget = bytes;
        if let Some(s) = self.store.as_mut() {
            s.set_index_budget(bytes);
        }
    }

    /// Tope de cuerpos en memoria de caches sin nombre (por omision [`MAX_RAM_BODIES`]).
    /// y por sitio (por omision [`MAX_RAM_BODIES_SITE`]).
    pub fn set_ram_bodies_limit(&mut self, total: u64, per_site: u64) {
        self.ram_limit = total;
        self.ram_site_limit = per_site;
    }

    /// Donde el navegador tiene el contenido de las opacas.
    pub fn set_bodies(&mut self, bodies: Arc<dyn Bodies>) {
        self.bodies = Some(bodies);
    }

    /// La COEP de `client`, hasta que se vaya. Antes de atender sus llamadas.
    pub fn set_embedder(&mut self, client: Client, embedder: Embedder) {
        match embedder {
            Embedder::UnsafeNone => self.embedders.remove(&client),
            _ => self.embedders.insert(client, embedder),
        };
    }

    /// Pasos por turno (por omision [`TURN_STEPS`]).
    pub fn set_turn_steps(&mut self, steps: u64) {
        self.turn_steps = steps.max(1);
    }

    /// Hay una llamada de la particion a medias: no se le puede atender otra hasta que termine.
    pub fn busy(&self, part: &OriginKey) -> bool {
        self.running.contains_key(part)
    }

    /// Particiones cargadas en memoria.
    pub fn loaded(&self) -> usize {
        self.parts.len()
    }

    pub fn set_quota(&mut self, q: Quota) {
        self.auto_quota = false;
        self.quota = q;
    }

    /// Uso de otras APIs del sitio que cuenta en la misma cuota.
    pub fn set_other_usage(&mut self, f: OtherUsage) {
        self.other = Some(f);
    }

    /// Uso de IndexedDB de cada particion, que `estimate` suma al de Cache Storage.
    pub fn set_idb_usage(&mut self, f: PartUsage) {
        self.idb_usage = Some(f);
    }

    /// A quien contar el uso de cada particion cuando cambia.
    pub fn set_usage_sink(&mut self, f: UsageSink) {
        self.sink = Some(f);
    }

    /// Bytes que usa la particion (con el relleno de las opacas), cargandola si hace falta.
    pub fn usage(&mut self, part: &OriginKey) -> u64 {
        self.ensure(part);
        self.parts.get(part).map_or(0, |p| p.usage)
    }

    /// Bytes de los indices cargados en memoria (y de los cuerpos, sin disco).
    pub fn memory(&self) -> u64 {
        self.parts.values().map(|p| if self.store.is_some() { p.meta() + p.ram() } else { p.usage }).sum()
    }

    /// Hay algo que hacer en disco: indices por guardar o borrados por reintentar.
    pub fn dirty(&self) -> bool {
        !self.dirty.is_empty() || self.store.as_ref().is_some_and(|s| s.pending())
    }

    /// Lee la lista de particiones del disco una vez (en el hilo de E/S, al primer uso).
    fn catalog(&mut self) {
        if self.cataloged {
            return;
        }
        self.cataloged = true;
        let Some(store) = self.store.as_mut() else { return };
        for (k, m) in store.list() {
            let usage = store.size(Some(&k));
            let site = site_of(&k.1);
            let used = store.used(&k).unwrap_or(m);
            self.catalog.entry(k).or_insert(Cat { usage, last_use: 0, used, site });
        }
        if self.auto_quota
            && let Some(free) = store.free_space()
        {
            let used = self.catalog.values().map(|c| c.usage).sum();
            self.quota = quota_for_disk(free, used);
        }
    }

    /// Cuotas en vigor.
    pub fn quota(&mut self) -> Quota {
        self.catalog();
        self.quota
    }

    fn note_usage(&mut self, part: &OriginKey) {
        let (usage, last) = self.parts.get(part).map_or((0, self.clock), |p| (p.usage, p.last_use));
        self.catalog.insert(part.clone(), Cat { usage, last_use: last, used: now(), site: site_of(&part.1) });
        if let Some(s) = &self.sink {
            s(part, usage);
        }
    }

    /// Carga la particion del disco si no esta en memoria.
    fn ensure(&mut self, part: &OriginKey) {
        self.clock += 1;
        if let Some(p) = self.parts.get_mut(part) {
            p.last_use = self.clock;
            return;
        }
        // Lo que no se dejo leer se intenta otra vez: puede que ya se deje.
        if self.broken.contains(part) && self.undecodable.contains(part) {
            return;
        }
        self.broken.remove(part);
        let Some(store) = self.store.as_mut() else { return };
        let Some(index) = store.load(part) else {
            // Hay indice pero no se lee: no se toca (ni se pisa) mientras siga asi.
            if store.exists(part) {
                self.broken.insert(part.clone());
            }
            return;
        };
        let Some(mut p) = crate::persist::decode(part, &index) else {
            self.broken.insert(part.clone());
            self.undecodable.insert(part.clone());
            return;
        };
        self.undecodable.remove(part);
        // Cuerpos que ningun indice cita (una escritura interrumpida): fuera.
        let keep: HashSet<u64> = p.caches.values().flat_map(|c| c.entries.values()).map(|e| e.body_id).filter(|b| *b != 0).collect();
        store.sweep(part, &keep);
        store.touch_used(part);
        p.modified = store.modified(part).unwrap_or(p.modified);
        p.last_use = self.clock;
        // Manejadores que seguian abiertos cuando se descargo.
        for (k, id) in self.handles.values() {
            if k == part {
                p.edit(*id, |c| c.refs += 1);
            }
        }
        self.parts.insert(part.clone(), p);
        self.note_usage(part);
        self.evict();
    }

    /// Descarga particiones hasta caber en el presupuesto: primero las que no tienen nada abierto;
    /// si no basta (tope duro, el doble), tambien las abiertas que se pueden recargar sin perder
    /// nada. Nunca la que se acaba de usar ni una con cambios pendientes.
    fn evict(&mut self) {
        if self.store.is_none() {
            return;
        }
        let mut used: u64 = self.parts.values().map(Part::meta).sum();
        for hard in [false, true] {
            let limit = if hard { self.budget.saturating_mul(2) } else { self.budget };
            while used > limit {
                let victim = self
                    .parts
                    .iter()
                    .filter(|(k, p)| {
                        !self.dirty.contains(*k)
                            && !self.running.contains_key(*k)
                            && p.last_use != self.clock
                            && (if hard { p.reloadable() } else { !p.has_refs() })
                    })
                    .min_by_key(|(_, p)| p.last_use)
                    .map(|(k, _)| k.clone());
                let Some(k) = victim else { break };
                if let Some(p) = self.parts.remove(&k) {
                    used = used.saturating_sub(p.meta());
                }
            }
        }
    }

    /// Guarda los indices cambiados y borra los cuerpos que ya no se usan. De un lote a medias no
    /// se guarda nada: se guarda lo confirmado antes de el.
    pub fn flush(&mut self) {
        let Some(store) = self.store.as_mut() else {
            self.dirty.clear();
            return;
        };
        store.retry();
        for k in std::mem::take(&mut self.dirty) {
            self.revert_pending(&k, true);
            self.save(&k);
            self.revert_pending(&k, false);
        }
        self.evict();
    }

    /// Quita (`revert`) o repone los cambios del lote a medias de la particion, si lo hay.
    fn revert_pending(&mut self, part: &OriginKey, revert: bool) {
        let Some(Running { work: Work::Batch(b), .. }) = self.running.get_mut(part) else { return };
        let Some(p) = self.parts.get_mut(part) else { return };
        let undo = &mut b.undo;
        p.edit(b.cache, |c| {
            if revert {
                undo.iter_mut().rev().for_each(|u| toggle(c, u));
            } else {
                undo.iter_mut().for_each(|u| toggle(c, u));
            }
        });
    }

    fn save(&mut self, k: &OriginKey) {
        let Some(store) = self.store.as_mut() else { return };
        // Solo se guarda o se borra lo cargado: una particion con el indice ilegible nunca llega a
        // `parts` (ni, por tanto, se pisa).
        match self.parts.get_mut(k) {
            // Sin caches con nombre ni nada en disco no queda nada que guardar: lo abierto vive en
            // memoria. Con cuerpos en disco que un manejador sigue usando, se guarda el indice (sin
            // caches) y se borra todo al soltar el ultimo.
            Some(p) if p.names.is_empty() && p.sum.disk == 0 => {
                store.remove(k);
                p.garbage.clear();
                if !p.has_refs() {
                    self.parts.remove(k);
                    self.catalog.remove(k);
                }
            }
            Some(p) => {
                if store.save(k, &crate::persist::encode(k, p)) {
                    for b in std::mem::take(&mut p.garbage) {
                        store.remove_body(k, b);
                    }
                } else {
                    // Se reintenta en el siguiente guardado.
                    self.dirty.insert(k.clone());
                }
            }
            None => {}
        }
    }

    fn touch(&mut self, part: &OriginKey) {
        if let Some(p) = self.parts.get_mut(part) {
            p.modified = now();
        }
        self.dirty.insert(part.clone());
        self.note_usage(part);
    }

    /// Atiende un mensaje de `client`, cuya particion fija el navegador, entero. `Ok(None)`: sin
    /// respuesta.
    pub fn handle(&mut self, client: Client, part: &OriginKey, msg: &Item) -> Result<Option<Item>, Violation> {
        let mut progress = self.start(client, part, msg)?;
        loop {
            match progress {
                Progress::Done(reply) => return Ok(reply),
                Progress::More => progress = self.resume(part),
            }
        }
    }

    /// Como [`Engine::handle`], por turnos: una consulta o un lote largos ceden el hilo cada
    /// [`TURN_STEPS`] pasos y se siguen con [`Engine::resume`], para atender entretanto a otras
    /// particiones. La suya queda [ocupada](Engine::busy): otra llamada de ella es un error.
    pub fn start(&mut self, client: Client, part: &OriginKey, msg: &Item) -> Result<Progress, Violation> {
        let (id, call) = Call::decode(msg).ok_or(Violation("mensaje de Cache Storage mal formado"))?;
        if self.busy(part) {
            return Err(Violation("particion de Cache Storage ocupada"));
        }
        self.ensure(part);
        // De lo que esta y no se puede leer no se contesta como si no hubiera nada.
        if self.broken.contains(part) && !matches!(call, Call::Release { .. } | Call::Gone | Call::Estimate) {
            return Ok(Progress::Done(Some(Reply { id, outcome: Outcome::Failed(Failure::Unknown) }.encode())));
        }
        let outcome = match call {
            Call::Open { name } => self.open(client, part, name)?,
            Call::Has { name } => Outcome::Bool(self.parts.get(part).is_some_and(|p| p.id_of(&name).is_some())),
            Call::Delete { name } => Outcome::Bool(self.delete_cache(part, &name)),
            Call::Names => Outcome::Names(self.parts.get(part).map_or(Vec::new(), |p| p.names.iter().map(|(n, _)| n.clone()).collect())),
            Call::Match { target, query, options, mode, skip } => {
                let run = self.query(client, part, target, query.as_ref(), options, mode, skip)?;
                return Ok(self.turn(part, Running { id, work: Work::Query(Box::new(run)) }));
            }
            Call::Batch { handle, ops } => {
                let cache = self.resolve(client, part, handle)?;
                match self.batch(client, part, cache, ops) {
                    Some(run) => return Ok(self.turn(part, Running { id, work: Work::Batch(Box::new(run)) })),
                    None => Outcome::Failed(Failure::Unknown),
                }
            }
            Call::Release { handle } => {
                self.release(client, part, handle)?;
                return Ok(Progress::Done(None));
            }
            // Solo de la particion del que pregunta: ni otros origenes ni otros perfiles.
            Call::Estimate => {
                let cache = self.usage(part);
                Outcome::Usage { idb: self.idb_usage.as_ref().map_or(0, |f| f(part)), cache }
            }
            Call::Gone => {
                self.clients_gone(|c| *c == client);
                return Ok(Progress::Done(None));
            }
        };
        Ok(Progress::Done(Some(Reply { id, outcome }.encode())))
    }

    /// Otro turno de la llamada a medias de la particion.
    pub fn resume(&mut self, part: &OriginKey) -> Progress {
        self.ensure(part);
        match self.running.remove(part) {
            Some(r) => self.turn(part, r),
            None => Progress::Done(None),
        }
    }

    fn turn(&mut self, part: &OriginKey, mut r: Running) -> Progress {
        let outcome = match &mut r.work {
            Work::Query(q) => self.query_turn(part, q),
            Work::Batch(b) => self.batch_turn(part, b),
        };
        match outcome {
            Some(outcome) => Progress::Done(Some(Reply { id: r.id, outcome }.encode())),
            None => {
                self.running.insert(part.clone(), r);
                Progress::More
            }
        }
    }

    /// Abandona las llamadas a medias: los lotes se deshacen (no se habian confirmado) y ninguna
    /// tiene respuesta.
    pub fn abort_pending(&mut self) {
        for (part, r) in std::mem::take(&mut self.running) {
            if let Work::Batch(mut b) = r.work {
                self.rollback(&part, &mut b);
            }
        }
    }

    fn open(&mut self, client: Client, part: &OriginKey, name: Vec<u16>) -> Result<Outcome, Violation> {
        let n = self.next_handle.get(&client).copied().unwrap_or(0);
        if self.open_handles.get(&client).is_some_and(|&n| n >= MAX_HANDLES) {
            return Err(Violation("demasiados manejadores de Cache Storage"));
        }
        if self.broken.contains(part) {
            return Ok(Outcome::Failed(Failure::Unknown));
        }
        let p = self.parts.entry(part.clone()).or_insert_with(|| Part::with_key(fresh_key()));
        p.last_use = self.clock;
        let id = match p.id_of(&name) {
            Some(id) => id,
            None => {
                if p.names.len() >= MAX_CACHES {
                    return Ok(Outcome::Failed(Failure::Quota));
                }
                let id = p.next;
                p.next += 1;
                p.names.push((name, id));
                p.add(id, CacheData::named());
                self.touch(part);
                id
            }
        };
        if let Some(p) = self.parts.get_mut(part) {
            p.edit(id, |c| c.refs += 1);
        }
        *self.open_handles.entry(client).or_default() += 1;
        let h = n.wrapping_add(1);
        self.next_handle.insert(client, h);
        self.handles.insert((client, h), (part.clone(), id));
        Ok(Outcome::Handle(h))
    }

    fn delete_cache(&mut self, part: &OriginKey, name: &[u16]) -> bool {
        let Some(p) = self.parts.get_mut(part) else { return false };
        let Some(i) = p.names.iter().position(|(n, _)| n == name) else { return false };
        let (_, id) = p.names.remove(i);
        p.edit(id, |c| c.named = false);
        p.collect(id);
        self.touch(part);
        true
    }

    /// Cache de un manejador: debe ser de este cliente y de esta particion.
    fn resolve(&self, client: Client, part: &OriginKey, handle: u32) -> Result<u64, Violation> {
        match self.handles.get(&(client, handle)) {
            Some((p, id)) if p == part => Ok(*id),
            _ => Err(Violation("manejador de Cache Storage ajeno o inexistente")),
        }
    }

    fn release(&mut self, client: Client, part: &OriginKey, handle: u32) -> Result<(), Violation> {
        let id = self.resolve(client, part, handle)?;
        self.handles.remove(&(client, handle));
        if let Some(n) = self.open_handles.get_mut(&client) {
            *n = n.saturating_sub(1);
        }
        self.decref(part, id);
        Ok(())
    }

    fn decref(&mut self, part: &OriginKey, id: u64) {
        let Some(p) = self.parts.get_mut(part) else { return };
        p.edit(id, |c| c.refs = c.refs.saturating_sub(1));
        if p.collect(id) > 0 {
            self.touch(part);
        }
    }

    /// Los clientes que cumplen `pred` ya no existen: se sueltan sus manejadores.
    pub fn clients_gone(&mut self, pred: impl Fn(&Client) -> bool) {
        let gone: Vec<_> = self.handles.keys().filter(|(c, _)| pred(c)).copied().collect();
        for k in gone {
            if let Some((part, id)) = self.handles.remove(&k) {
                self.decref(&part, id);
            }
        }
        self.next_handle.retain(|c, _| !pred(c));
        self.open_handles.retain(|c, _| !pred(c));
        self.embedders.retain(|c, _| !pred(c));
    }

    #[allow(clippy::too_many_arguments)]
    fn query(
        &mut self,
        client: Client,
        part: &OriginKey,
        target: Target,
        q: Option<&Request>,
        options: Options,
        mode: Mode,
        skip: u32,
    ) -> Result<QueryRun, Violation> {
        let mut caches: Vec<u64> = match target {
            Target::Handle(h) => vec![self.resolve(client, part, h)?],
            Target::Storage { cache_name } => match (self.parts.get(part), cache_name) {
                (None, _) => Vec::new(),
                (Some(p), Some(n)) => p.id_of(&n).into_iter().collect(),
                (Some(p), None) => p.names.iter().map(|(_, id)| *id).collect(),
            },
        };
        caches.reverse();
        Ok(QueryRun {
            caches,
            cache: 0,
            candidates: Vec::new().into_iter(),
            query: q.map(|q| Query::new(q, options)),
            mode,
            skip: skip as usize,
            seen: 0,
            bytes: 0,
            more: false,
            found: Vec::new(),
            reading: None,
            entries: Vec::new(),
            client,
            embedder: self.embedders.get(&client).copied().unwrap_or_default(),
        })
    }

    /// Un turno de una consulta: primero busca y despues lee los cuerpos.
    fn query_turn(&mut self, part: &OriginKey, q: &mut QueryRun) -> Option<Outcome> {
        let mut left = self.turn_steps;
        if q.reading.is_none() {
            while let Some(p) = self.parts.get(part) {
                if left == 0 {
                    return None;
                }
                let Some(seq) = q.candidates.next() else {
                    let Some(id) = q.caches.pop() else { break };
                    q.cache = id;
                    // Solo las entradas de la URL de la consulta (o todas, sin consulta).
                    let found = p.caches.get(&id).map_or(Vec::new(), |c| c.candidates(q.query.as_ref()));
                    let url = q.query.as_ref().map_or(0, |x| x.url.len() as u64 / STEP_BYTES);
                    left = left.saturating_sub(1 + url + found.len() as u64 / 64);
                    q.candidates = found.into_iter();
                    continue;
                };
                let Some(e) = p.caches.get(&q.cache).and_then(|c| c.entries.get(&seq)) else { continue };
                left = left.saturating_sub(if q.query.is_some() { match_steps(e) } else { 1 });
                if q.query.as_ref().is_some_and(|x| !x.matches(&e.req, Some(&e.vary))) {
                    continue;
                }
                q.seen += 1;
                if q.seen <= q.skip {
                    continue;
                }
                // Una que no le puede llegar hace fallar la llamada entera (`keys` no la entrega).
                if q.mode != Mode::Keys && !q.embedder.allows(&e.resp) {
                    return Some(Outcome::Failed(Failure::Type));
                }
                let size = (e.meta_size() + e.body_len) as usize;
                if q.found.len() >= rsm_cache_wire::MAX_RESULTS || (!q.found.is_empty() && q.bytes + size > MAX_REPLY_BYTES) {
                    q.more = true;
                    break;
                }
                q.bytes += size;
                left = left.saturating_sub((size + e.resp.body.len()) as u64 / STEP_BYTES / 4);
                q.found.push((e.req.clone(), (q.mode != Mode::Keys).then(|| (e.resp.clone(), e.body_id))));
                if q.mode == Mode::First {
                    break;
                }
            }
            q.reading = Some(std::mem::take(&mut q.found).into_iter());
        }
        // Los cuerpos del disco, al final.
        let reading = q.reading.as_mut()?;
        while reading.len() > 0 {
            if left == 0 {
                return None;
            }
            let (req, resp) = reading.next()?;
            let resp = match resp {
                Some((mut r, body_id)) => {
                    if body_id != 0
                        && let Some(store) = self.store.as_mut()
                    {
                        match store.get_body(part, body_id) {
                            Some(b) => {
                                left = left.saturating_sub(BODY_READ_STEPS + b.len() as u64 / STEP_BYTES);
                                r.body = b;
                            }
                            // Un cuerpo que falta o no se lee: la entrada no se devuelve.
                            None => continue,
                        }
                    }
                    Some(bodies::hand(self.bodies.as_deref(), q.client, r))
                }
                None => None,
            };
            q.entries.push((req, resp));
        }
        Some(Outcome::Entries { entries: std::mem::take(&mut q.entries), more: q.more })
    }

    /// Uso de Cache Storage del sitio de `origin` (todas sus particiones, cargadas o no).
    fn site_usage(&mut self, site: &str) -> u64 {
        self.catalog();
        self.catalog.values().filter(|c| c.site == site).map(|c| c.usage).sum()
    }

    fn total_usage(&mut self) -> u64 {
        self.catalog();
        self.catalog.values().map(|c| c.usage).sum()
    }

    /// Libera espacio desalojando particiones enteras, de la menos usada a la mas, que no tengan
    /// nada abierto y no sean de `keep`, hasta bajar de `target` en total. Asi, llegar a la cuota
    /// total no hace fallar a todo el mundo ni deja ver por biseccion lo que usan otros.
    fn free_total(&mut self, target: u64, keep: &OriginKey, renderer: u32) -> bool {
        let need = self.total_usage().saturating_sub(target);
        if need == 0 {
            return true;
        }
        // Un mismo sitio o un mismo renderer no puede vaciar a los demas: como mucho la mitad del
        // total por hora. Se decide con lo que hace falta liberar, antes de mirar a las victimas,
        // para que el resultado no diga cuanto ocupa ninguna; lo liberado de verdad se cobra
        // despues.
        let t = now();
        let cap = self.quota.total / 2;
        let who = [format!("sitio {}", site_of(&keep.1)), format!("renderer {renderer}")];
        for w in &who {
            let e = self.evicted.entry(w.clone()).or_insert((t, 0));
            if t - e.0 >= EVICT_WINDOW {
                *e = (t, 0);
            }
            if e.1 + need > cap {
                return false;
            }
        }
        let mut freed = 0;
        let open: HashSet<OriginKey> = self.handles.values().map(|(p, _)| p.clone()).chain(self.running.keys().cloned()).collect();
        let ok = loop {
            if self.total_usage() <= target {
                break true;
            }
            let victim = self
                .catalog
                .iter()
                .filter(|(k, _)| *k != keep && !open.contains(*k))
                .min_by_key(|(_, c)| (c.used, c.last_use))
                .map(|(k, c)| (k.clone(), c.usage));
            let Some((v, bytes)) = victim else { break false };
            freed += bytes;
            self.parts.remove(&v);
            self.catalog.remove(&v);
            self.dirty.remove(&v);
            if let Some(store) = self.store.as_mut() {
                store.remove(&v);
            }
            if let Some(s) = &self.sink {
                s(&v, 0);
            }
        };
        for w in &who {
            if let Some(e) = self.evicted.get_mut(w) {
                e.1 += freed;
            }
        }
        ok
    }

    /// Lote atomico (Service Workers, "Batch Cache Operations"): o se aplica entero o nada. Sin
    /// copiar la cache: lo que cambia se apunta y se deshace si algo falla. Mientras dura, la cache
    /// se mantiene abierta aunque se vaya quien lo pidio.
    fn batch(&mut self, client: Client, part: &OriginKey, id: u64, ops: Vec<BatchOp>) -> Option<BatchRun> {
        if self.broken.contains(part) {
            return None;
        }
        let in_store = self.store.is_some();
        let p = self.parts.get_mut(part)?;
        let named = p.edit(id, |c| {
            c.refs += 1;
            c.named
        })?;
        Some(BatchRun {
            client,
            cache: id,
            // Una cache sin nombre (borrada) vive solo en memoria: sus cuerpos no van a disco
            // (cuentan en `memory()`, con tope, y se sueltan con el ultimo manejador).
            persist: in_store && named,
            ops: ops.into_iter(),
            undo: Vec::new(),
            added: HashSet::new(),
            written: Vec::new(),
            next_body: p.next_body,
            ram_before: p.ram(),
            grow: 0,
            results: Vec::new(),
            fail: None,
        })
    }

    fn batch_turn(&mut self, part: &OriginKey, b: &mut BatchRun) -> Option<Outcome> {
        let mut left = self.turn_steps;
        while b.fail.is_none() && b.ops.len() > 0 {
            if left == 0 {
                return None;
            }
            let op = b.ops.next()?;
            left = left.saturating_sub(self.batch_op(part, b, op));
        }
        Some(self.commit(part, b))
    }

    /// Aplica una operacion de un lote (o apunta por que falla); devuelve los pasos que ha costado.
    fn batch_op(&mut self, part: &OriginKey, b: &mut BatchRun, op: BatchOp) -> u64 {
        let (req, options, resp) = match op {
            BatchOp::Delete(req, o) => (req, o, None),
            BatchOp::Put(req, resp) => (req, Options::default(), Some(resp)),
        };
        // De una opaca vale lo que tiene el navegador, no lo que manda el renderer. `seed`: de que
        // sale su relleno.
        let (mut seed, mut bare) = ((String::new(), 0), false);
        let resp = match resp {
            Some(r) if r.kind == ResponseType::Opaque => match bodies::resolve(self.bodies.as_deref(), b.client, &req.url, &r) {
                Ok(k) => {
                    (seed, bare) = (k.seed, k.bare);
                    Some(k.resp)
                }
                Err(f) => {
                    b.fail = Some(f);
                    return 1;
                }
            },
            Some(r) if r.kind == ResponseType::OpaqueRedirect => {
                seed.0.clone_from(&req.url);
                Some(bodies::hidden(&r))
            }
            other => other,
        };
        let Some(p) = self.parts.get_mut(part) else {
            b.fail = Some(Failure::Unknown);
            return 1;
        };
        let pad_key = p.pad_key;
        let Some(cache) = p.caches.get(&b.cache) else {
            b.fail = Some(Failure::Unknown);
            return 1;
        };
        let (hits, mut steps) = cache.matching(&Query::new(&req, options));
        if hits.iter().any(|s| b.added.contains(s)) {
            b.fail = Some(Failure::InvalidState);
            return steps;
        }
        let deleting = resp.is_none();
        // Un `put` que no vale no quita nada.
        // De una opaca no se miran el estado ni `Vary`: la pagina no los ve y rechazarla se los
        // diria.
        if let Some(r) = &resp
            && (req.method != "GET" || (!r.kind.is_opaque() && r.status == 206) || stored_vary(r).is_none())
        {
            b.fail = Some(Failure::Type);
            return steps;
        }
        let (undo, grow) = (&mut b.undo, &mut b.grow);
        p.edit(b.cache, |c| {
            for s in &hits {
                if let Some(e) = c.remove(*s) {
                    *grow -= e.size() as i64;
                    undo.push((*s, Some(e)));
                }
            }
        });
        steps += hits.len() as u64;
        if deleting {
            b.results.push(!hits.is_empty());
            return steps;
        }
        let Some(mut resp) = resp else { return steps };
        let charge = if bare { bodies::MAX_OPAQUE as u64 } else { 0 };
        let pad = if resp.kind.is_opaque() { charge + padding(&pad_key, &seed) } else { 0 };
        let body_len = resp.body.len() as u64;
        steps += body_len / STEP_BYTES;
        let mut body_id = 0;
        if b.persist
            && body_len > 0
            && let Some(store) = self.store.as_mut()
        {
            body_id = b.next_body;
            b.next_body += 1;
            steps += BODY_WRITE_STEPS;
            if !store.put_body(part, body_id, &resp.body) {
                b.fail = Some(Failure::Unknown);
                return steps;
            }
            b.written.push(body_id);
            resp.body = Vec::new();
        }
        let vary = stored_vary(&resp);
        let e = Entry { req, resp, padding: pad, body_id, body_len, vary };
        b.grow += e.size() as i64;
        if let Some(seq) = p.edit(b.cache, |c| c.insert(e)) {
            b.undo.push((seq, None));
            b.added.insert(seq);
            b.results.push(true);
        }
        steps
    }

    /// Termina un lote: si cabe en los limites y las cuotas se confirma; si no, se deshace.
    fn commit(&mut self, part: &OriginKey, b: &mut BatchRun) -> Outcome {
        let site = site_of(&part.1);
        let grow = b.grow;
        let Some(p) = self.parts.get(part) else { return Outcome::Failed(Failure::Unknown) };
        let p_usage = p.usage;
        if b.fail.is_none() && p.caches.get(&b.cache).is_some_and(|c| c.entries.len() > MAX_ENTRIES) {
            b.fail = Some(Failure::Quota);
        }
        // Limites del indice de la particion (lo que se guarda y se vuelve a leer) y de los cuerpos
        // en memoria, con el lote ya aplicado.
        if b.fail.is_none() && grow > 0 {
            let over_index = p.entry_count() > MAX_PART_ENTRIES || p.meta() > MAX_INDEX_BYTES || p.cost() > self.index_budget;
            let grew = self.store.is_some() && p.ram() > b.ram_before;
            let ram: u64 = self.parts.values().map(Part::ram).sum();
            let site_ram = || self.parts.iter().filter(|(k, _)| site_of(&k.1) == site).map(|(_, p)| p.ram()).sum::<u64>();
            if over_index || (grew && (ram > self.ram_limit || site_ram() > self.ram_site_limit)) {
                b.fail = Some(Failure::Quota);
            }
        }
        let usage = (p_usage as i64 + grow).max(0) as u64;
        if b.fail.is_none() && grow > 0 {
            // Cuota del sitio: Cache Storage de todas sus particiones mas lo que use IndexedDB.
            let other = self.other.as_ref().map_or(0, |f| f(&site));
            let site_now = self.site_usage(&site);
            let mine = self.catalog.get(part).map_or(p_usage, |c| c.usage);
            if site_now - mine.min(site_now) + usage + other > self.quota.per_site {
                b.fail = Some(Failure::Quota);
            } else {
                // Cuota total: se hace sitio desalojando a otros antes que fallar.
                let others = self.total_usage() - mine.min(self.total_usage());
                if others + usage > self.quota.total && !self.free_total(self.quota.total.saturating_sub(usage), part, b.client.host) {
                    b.fail = Some(Failure::Quota);
                }
            }
        }
        if let Some(f) = b.fail {
            self.rollback(part, b);
            return Outcome::Failed(f);
        }
        let Some(p) = self.parts.get_mut(part) else { return Outcome::Failed(Failure::Unknown) };
        // Cuerpos que ya no cita nadie: se borran tras guardar el indice.
        p.garbage.extend(b.undo.iter().filter_map(|u| u.1.as_ref()).map(|e| e.body_id).filter(|id| *id != 0));
        p.next_body = b.next_body;
        p.usage = usage;
        self.decref(part, b.cache);
        self.touch(part);
        Outcome::Batch(std::mem::take(&mut b.results))
    }

    /// Deshace un lote sin confirmar.
    fn rollback(&mut self, part: &OriginKey, b: &mut BatchRun) {
        let Some(p) = self.parts.get_mut(part) else { return };
        let undo = &mut b.undo;
        p.edit(b.cache, |c| undo.iter_mut().rev().for_each(|u| toggle(c, u)));
        p.next_body = b.next_body;
        if let Some(store) = self.store.as_mut() {
            for id in b.written.drain(..) {
                store.remove_body(part, id);
            }
        }
        self.decref(part, b.cache);
    }

    /// Borra los datos de las particiones que cumplen `pred` (sitio superior, origen, ultimo
    /// cambio en segundos desde 1970), cargadas o solo en disco. Las que tienen el indice ilegible
    /// se preguntan con sitio y origen vacios. Los manejadores abiertos siguen
    /// valiendo, sobre caches vacias y sin nombre que viven solo en memoria, y la particion estrena
    /// clave de relleno.
    pub fn clear(&mut self, pred: impl Fn(&str, &str, i64) -> bool) {
        // Quien borra espera antes a lo que este a medias; si queda algo, no se confirma.
        self.abort_pending();
        let mut targets: Vec<OriginKey> = self.parts.iter().filter(|(k, p)| pred(&k.0, &k.1, p.modified)).map(|(k, _)| k.clone()).collect();
        if let Some(store) = self.store.as_mut() {
            // Las que no se pueden atribuir a un sitio: solo con un borrado que no mira el sitio
            // (borrar todo, o todo lo de un intervalo), que se pregunta con sitio y origen vacios.
            for (name, m) in store.unreadable() {
                if pred("", "", m) {
                    store.remove_unreadable(&name);
                }
            }
            self.broken.retain(|k| store.exists(k));
            for (k, m) in store.list() {
                if !self.parts.contains_key(&k) && pred(&k.0, &k.1, m) {
                    store.remove(&k);
                    self.catalog.remove(&k);
                    if let Some(s) = &self.sink {
                        s(&k, 0);
                    }
                }
            }
        }
        targets.sort();
        for k in targets {
            if let Some(p) = self.parts.get_mut(&k) {
                p.names.clear();
                for id in p.caches.keys().copied().collect::<Vec<_>>() {
                    p.edit(id, |c| {
                        c.entries.clear();
                        c.by_url.clear();
                        c.by_key.clear();
                        (c.meta, c.cost, c.ram, c.disk) = (0, 0, 0, 0);
                        c.named = false;
                    });
                    if p.caches.get(&id).is_some_and(|c| c.refs == 0) {
                        p.take(id);
                    }
                }
                p.usage = 0;
                p.garbage.clear();
                p.pad_key = fresh_key();
            }
            if let Some(store) = self.store.as_mut() {
                store.remove(&k);
            }
            self.touch(&k);
        }
        self.flush();
    }

    /// [`Self::clear`] de una particion, tambien si su indice no se puede leer: su carpeta se
    /// reconoce por el nombre.
    pub fn forget(&mut self, key: &OriginKey) {
        self.clear(|partition, origin, _| partition == key.0 && origin == key.1);
        if let Some(store) = self.store.as_mut()
            && store.exists(key)
        {
            store.remove(key);
            self.broken.remove(key);
            self.catalog.remove(key);
            self.touch(key);
            self.flush();
        }
    }
}
