//! Motor de Cache Storage del navegador: caches por particion, manejadores de cada cliente,
//! consultas, lotes atomicos, cuotas por sitio y, con un [`Store`], el disco (indices y cuerpos
//! sellados, carga perezosa por particion y un presupuesto de memoria para los indices cargados).
//!
//! Lo usa un solo hilo (el de E/S de la cache en el navegador): nada de esto corre en el hilo de la
//! interfaz.

use crate::query::{base_url, matches, vary_star};
use crate::store::Store;
use rsm_cache_wire::{BatchOp, Call, Failure, Mode, Options, Outcome, Reply, Request, Response, Target};
use rsm_idb::engine::{Client, OriginKey};
use rsm_idb::tlv::Item;
use std::collections::{BTreeMap, HashMap, HashSet};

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

/// Una cache: entradas en orden de insercion e indice por URL base (sin consulta ni fragmento),
/// para que buscar y reemplazar no recorran todo.
#[derive(Default, Clone)]
pub(crate) struct CacheData {
    pub entries: BTreeMap<u64, Entry>,
    by_url: HashMap<String, Vec<u64>>,
    next_seq: u64,
    /// Manejadores abiertos que la nombran.
    refs: u32,
    /// Sigue teniendo nombre (no se borro con `caches.delete` ni con el borrado de datos).
    named: bool,
    /// Bytes de las entradas sin cuerpo (lo que va en el indice).
    meta: u64,
    /// Memoria que cuesta leer sus entradas del indice (ver [`decode_cost`]).
    cost: u64,
    /// Bytes de cuerpos que viven en memoria (sin disco, o de una cache sin nombre).
    ram: u64,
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

    fn put_at(&mut self, seq: u64, e: Entry) {
        self.meta += e.meta_size();
        self.cost += decode_cost(&e);
        self.ram += e.resp.body.len() as u64;
        let list = self.by_url.entry(base_url(&e.req.url).to_string()).or_default();
        let at = list.partition_point(|s| *s < seq);
        list.insert(at, seq);
        self.entries.insert(seq, e);
    }

    fn remove(&mut self, seq: u64) -> Option<Entry> {
        let e = self.entries.remove(&seq)?;
        self.meta -= e.meta_size();
        self.cost -= decode_cost(&e);
        self.ram -= e.resp.body.len() as u64;
        let base = base_url(&e.req.url);
        if let Some(l) = self.by_url.get_mut(base) {
            l.retain(|s| *s != seq);
            if l.is_empty() {
                self.by_url.remove(base);
            }
        }
        Some(e)
    }

    /// Entradas que pueden casar con `q` (las de su URL base), en orden; todas sin consulta.
    fn candidates(&self, q: Option<&Request>) -> Vec<u64> {
        match q {
            Some(q) => self.by_url.get(base_url(&q.url)).cloned().unwrap_or_default(),
            None => self.entries.keys().copied().collect(),
        }
    }

    fn matching(&self, q: &Request, o: &Options, with_response: bool) -> Vec<u64> {
        self.candidates(Some(q)).into_iter().filter(|s| self.entries.get(s).is_some_and(|e| matches(q, &e.req, with_response.then_some(&e.resp), o))).collect()
    }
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
        Part { names: Vec::new(), caches: HashMap::new(), next: 1, next_body: 1, usage: 0, pad_key, garbage: Vec::new(), last_use: 0, modified: now() }
    }

    fn id_of(&self, name: &[u16]) -> Option<u64> {
        self.names.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    fn meta(&self) -> u64 {
        self.caches.values().map(|c| c.meta).sum()
    }

    fn cost(&self) -> u64 {
        self.caches.values().map(|c| c.cost).sum()
    }

    fn ram(&self) -> u64 {
        self.caches.values().map(|c| c.ram).sum()
    }

    fn entry_count(&self) -> usize {
        self.caches.values().map(|c| c.entries.len()).sum()
    }

    fn has_refs(&self) -> bool {
        self.caches.values().any(|c| c.refs > 0)
    }

    /// Todo lo que tiene abierto esta guardado (caches con nombre): se puede descargar y volver a
    /// cargar sin perder nada.
    fn reloadable(&self) -> bool {
        self.caches.values().all(|c| c.refs == 0 || c.named)
    }

    /// Suelta una cache que ya no tiene nombre ni manejadores; devuelve los bytes liberados.
    fn collect(&mut self, id: u64) -> u64 {
        if let Some(c) = self.caches.get(&id)
            && !c.named
            && c.refs == 0
            && let Some(c) = self.caches.remove(&id)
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
}

impl Default for Engine {
    fn default() -> Engine {
        Engine::new()
    }
}

/// Relleno de una respuesta opaca: HMAC-SHA-256 de la URL con la clave de la particion, reducido
/// al rango. Es fijo para cada URL de la particion: volver a guardar la misma respuesta no da otro
/// valor que permita promediar.
fn padding(key: &[u8; 32], url: &str) -> u64 {
    match rsm_sys::crypto::keys::hmac(rsm_sys::crypto::HashAlg::Sha256, key, url.as_bytes()) {
        Ok(h) => {
            let mut b = [0u8; 8];
            b.copy_from_slice(&h[..8]);
            u64::from_le_bytes(b) % PADDING_RANGE
        }
        Err(_) => PADDING_RANGE - 1,
    }
}

/// Lo que hay que deshacer si un lote falla.
enum Undo {
    Removed(u64, Entry),
    Added(u64),
}

impl Engine {
    /// Motor solo en memoria (incognito); los cuerpos cuentan contra `quota.total`.
    pub fn new() -> Engine {
        Engine {
            parts: HashMap::new(),
            handles: HashMap::new(),
            next_handle: HashMap::new(),
            quota: Quota::default(),
            other: None,
            sink: None,
            idb_usage: None,
            store: None,
            catalog: HashMap::new(),
            cataloged: true,
            broken: HashSet::new(),
            dirty: HashSet::new(),
            clock: 0,
            budget: MEMORY_BUDGET,
            auto_quota: false,
            evicted: HashMap::new(),
            index_budget: INDEX_DECODE_BUDGET,
            ram_limit: MAX_RAM_BODIES,
            ram_site_limit: MAX_RAM_BODIES_SITE,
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

    /// Hay cambios sin guardar.
    pub fn dirty(&self) -> bool {
        !self.dirty.is_empty()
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
        if self.broken.contains(part) {
            return;
        }
        let Some(store) = self.store.as_mut() else { return };
        let Some(index) = store.load(part) else {
            // Hay indice pero no se lee: no se toca (ni se pisa) en esta sesion.
            if store.exists(part) {
                self.broken.insert(part.clone());
            }
            return;
        };
        let Some(mut p) = crate::persist::decode(part, &index) else {
            self.broken.insert(part.clone());
            return;
        };
        // Cuerpos que ningun indice cita (una escritura interrumpida): fuera.
        let keep: HashSet<u64> = p.caches.values().flat_map(|c| c.entries.values()).map(|e| e.body_id).filter(|b| *b != 0).collect();
        store.sweep(part, &keep);
        store.touch_used(part);
        p.modified = store.modified(part).unwrap_or(p.modified);
        p.last_use = self.clock;
        // Manejadores que seguian abiertos cuando se descargo.
        for (k, id) in self.handles.values() {
            if k == part
                && let Some(c) = p.caches.get_mut(id)
            {
                c.refs += 1;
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
                    .filter(|(k, p)| !self.dirty.contains(*k) && p.last_use != self.clock && (if hard { p.reloadable() } else { !p.has_refs() }))
                    .min_by_key(|(_, p)| p.last_use)
                    .map(|(k, _)| k.clone());
                let Some(k) = victim else { break };
                if let Some(p) = self.parts.remove(&k) {
                    used = used.saturating_sub(p.meta());
                }
            }
        }
    }

    /// Guarda los indices cambiados y borra los cuerpos que ya no se usan.
    pub fn flush(&mut self) {
        let Some(store) = self.store.as_mut() else {
            self.dirty.clear();
            return;
        };
        for k in std::mem::take(&mut self.dirty) {
            // Solo se guarda o se borra lo cargado: una particion con el indice ilegible nunca llega
            // a `parts` (ni, por tanto, se pisa).
            match self.parts.get_mut(&k) {
                // Sin caches con nombre no queda nada que guardar: lo abierto vive en memoria.
                Some(p) if p.names.is_empty() => {
                    store.remove(&k);
                    if !p.has_refs() {
                        self.parts.remove(&k);
                        self.catalog.remove(&k);
                    }
                }
                Some(p) => {
                    if store.save(&k, &crate::persist::encode(&k, p)) {
                        for b in std::mem::take(&mut p.garbage) {
                            store.remove_body(&k, b);
                        }
                    } else {
                        // Se reintenta en el siguiente guardado.
                        self.dirty.insert(k);
                    }
                }
                None => {}
            }
        }
        self.evict();
    }

    fn touch(&mut self, part: &OriginKey) {
        if let Some(p) = self.parts.get_mut(part) {
            p.modified = now();
        }
        self.dirty.insert(part.clone());
        self.note_usage(part);
    }

    /// Atiende un mensaje de `client`, cuya particion fija el navegador. `Ok(None)`: sin respuesta.
    pub fn handle(&mut self, client: Client, part: &OriginKey, msg: &Item) -> Result<Option<Item>, Violation> {
        let (id, call) = Call::decode(msg).ok_or(Violation("mensaje de Cache Storage mal formado"))?;
        self.ensure(part);
        let outcome = match call {
            Call::Open { name } => self.open(client, part, name)?,
            Call::Has { name } => Outcome::Bool(self.parts.get(part).is_some_and(|p| p.id_of(&name).is_some())),
            Call::Delete { name } => Outcome::Bool(self.delete_cache(part, &name)),
            Call::Names => Outcome::Names(self.parts.get(part).map_or(Vec::new(), |p| p.names.iter().map(|(n, _)| n.clone()).collect())),
            Call::Match { target, query, options, mode, skip } => self.query(client, part, target, query.as_ref(), &options, mode, skip)?,
            Call::Batch { handle, ops } => {
                let cache = self.resolve(client, part, handle)?;
                if self.broken.contains(part) { Outcome::Failed(Failure::Unknown) } else { self.batch(client.host, part, cache, ops) }
            }
            Call::Release { handle } => {
                self.release(client, part, handle)?;
                return Ok(None);
            }
            // Solo de la particion del que pregunta: ni otros origenes ni otros perfiles.
            Call::Estimate => {
                let cache = self.usage(part);
                Outcome::Usage { idb: self.idb_usage.as_ref().map_or(0, |f| f(part)), cache }
            }
            Call::Gone => {
                self.clients_gone(|c| *c == client);
                return Ok(None);
            }
        };
        Ok(Some(Reply { id, outcome }.encode()))
    }

    fn open(&mut self, client: Client, part: &OriginKey, name: Vec<u16>) -> Result<Outcome, Violation> {
        let n = self.next_handle.get(&client).copied().unwrap_or(0);
        if self.handles.keys().filter(|(c, _)| *c == client).count() >= MAX_HANDLES {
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
                p.caches.insert(id, CacheData::named());
                self.touch(part);
                id
            }
        };
        if let Some(c) = self.parts.get_mut(part).and_then(|p| p.caches.get_mut(&id)) {
            c.refs += 1;
        }
        let h = n.wrapping_add(1);
        self.next_handle.insert(client, h);
        self.handles.insert((client, h), (part.clone(), id));
        Ok(Outcome::Handle(h))
    }

    fn delete_cache(&mut self, part: &OriginKey, name: &[u16]) -> bool {
        let Some(p) = self.parts.get_mut(part) else { return false };
        let Some(i) = p.names.iter().position(|(n, _)| n == name) else { return false };
        let (_, id) = p.names.remove(i);
        if let Some(c) = p.caches.get_mut(&id) {
            c.named = false;
        }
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
        self.decref(part, id);
        Ok(())
    }

    fn decref(&mut self, part: &OriginKey, id: u64) {
        let Some(p) = self.parts.get_mut(part) else { return };
        if let Some(c) = p.caches.get_mut(&id) {
            c.refs = c.refs.saturating_sub(1);
        }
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
    }

    #[allow(clippy::too_many_arguments)]
    fn query(
        &mut self,
        client: Client,
        part: &OriginKey,
        target: Target,
        q: Option<&Request>,
        o: &Options,
        mode: Mode,
        skip: u32,
    ) -> Result<Outcome, Violation> {
        let empty = Outcome::Entries { entries: Vec::new(), more: false };
        let ids: Vec<u64> = match target {
            Target::Handle(h) => vec![self.resolve(client, part, h)?],
            Target::Storage { cache_name } => {
                let Some(p) = self.parts.get(part) else { return Ok(empty) };
                match cache_name {
                    Some(n) => p.id_of(&n).into_iter().collect(),
                    None => p.names.iter().map(|(_, id)| *id).collect(),
                }
            }
        };
        let Some(p) = self.parts.get(part) else { return Ok(empty) };
        let mut found: Vec<(Request, Option<(Response, u64)>)> = Vec::new();
        let mut seen = 0usize;
        let mut bytes = 0usize;
        let mut more = false;
        'outer: for id in ids {
            let Some(c) = p.caches.get(&id) else { continue };
            // Solo las entradas de la URL base de la consulta (o todas, sin consulta).
            for seq in c.candidates(q) {
                let Some(e) = c.entries.get(&seq) else { continue };
                if let Some(q) = q
                    && !matches(q, &e.req, Some(&e.resp), o)
                {
                    continue;
                }
                seen += 1;
                if seen <= skip as usize {
                    continue;
                }
                let size = (e.meta_size() + e.body_len) as usize;
                if found.len() >= rsm_cache_wire::MAX_RESULTS || (!found.is_empty() && bytes + size > MAX_REPLY_BYTES) {
                    more = true;
                    break 'outer;
                }
                bytes += size;
                found.push((e.req.clone(), (mode != Mode::Keys).then(|| (e.resp.clone(), e.body_id))));
                if mode == Mode::First {
                    break 'outer;
                }
            }
        }
        // Los cuerpos del disco, al final (sin el indice prestado).
        let mut entries = Vec::with_capacity(found.len());
        for (req, resp) in found {
            let resp = match resp {
                Some((mut r, body_id)) => {
                    if body_id != 0
                        && let Some(store) = self.store.as_mut()
                    {
                        match store.get_body(part, body_id) {
                            Some(b) => r.body = b,
                            // Un cuerpo que falta o no se lee: la entrada no se devuelve.
                            None => continue,
                        }
                    }
                    Some(r)
                }
                None => None,
            };
            entries.push((req, resp));
        }
        Ok(Outcome::Entries { entries, more })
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
        let ok = loop {
            if self.total_usage() <= target {
                break true;
            }
            let open: HashSet<OriginKey> = self.handles.values().map(|(p, _)| p.clone()).collect();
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
    /// copiar la cache: lo que cambia se apunta y se deshace si algo falla.
    fn batch(&mut self, renderer: u32, part: &OriginKey, id: u64, ops: Vec<BatchOp>) -> Outcome {
        let site = site_of(&part.1);
        let ram_before: u64 = self.parts.values().map(Part::ram).sum();
        let Some(p) = self.parts.get_mut(part) else { return Outcome::Failed(Failure::Unknown) };
        let pad_key = p.pad_key;
        let mut next_body = p.next_body;
        let in_store = self.store.is_some();
        let Some(cache) = p.caches.get_mut(&id) else { return Outcome::Failed(Failure::Unknown) };
        // Una cache sin nombre (borrada) vive solo en memoria: sus cuerpos no van a disco (cuentan
        // en `memory()`, con tope, y se sueltan con el ultimo manejador).
        let persist = in_store && cache.named;
        let mut undo: Vec<Undo> = Vec::new();
        // Lo anadido en el lote, con las cabeceras de su respuesta: el estandar compara con el
        // `Vary` de la entrada anterior (Batch Cache Operations, con Query Cache sobre lo anadido).
        let mut added: Vec<(Request, Response)> = Vec::new();
        let mut written: Vec<u64> = Vec::new();
        let mut grow: i64 = 0;
        let mut results = Vec::with_capacity(ops.len());
        let mut fail = None;
        for op in ops {
            match op {
                BatchOp::Delete(req, o) => {
                    if added.iter().any(|(a, r)| matches(&req, a, Some(r), &o)) {
                        fail = Some(Failure::InvalidState);
                        break;
                    }
                    let hits = cache.matching(&req, &o, true);
                    for s in &hits {
                        if let Some(e) = cache.remove(*s) {
                            grow -= e.size() as i64;
                            undo.push(Undo::Removed(*s, e));
                        }
                    }
                    results.push(!hits.is_empty());
                }
                BatchOp::Put(req, mut resp) => {
                    let o = Options::default();
                    if added.iter().any(|(a, r)| matches(&req, a, Some(r), &o)) {
                        fail = Some(Failure::InvalidState);
                        break;
                    }
                    if req.method != "GET" || resp.status == 206 || vary_star(&resp) {
                        fail = Some(Failure::Type);
                        break;
                    }
                    for s in cache.matching(&req, &o, true) {
                        if let Some(e) = cache.remove(s) {
                            grow -= e.size() as i64;
                            undo.push(Undo::Removed(s, e));
                        }
                    }
                    let pad = if resp.kind.is_opaque() {
                        // El cuerpo de una opaca no se guarda ni se devuelve: solo cuenta su relleno.
                        resp.body = Vec::new();
                        resp.headers.clear();
                        resp.status = 0;
                        resp.status_text.clear();
                        resp.url_list.clear();
                        padding(&pad_key, &req.url)
                    } else {
                        0
                    };
                    let body_len = resp.body.len() as u64;
                    let mut body_id = 0;
                    if persist
                        && body_len > 0
                        && let Some(store) = self.store.as_mut()
                    {
                        body_id = next_body;
                        next_body += 1;
                        if !store.put_body(part, body_id, &resp.body) {
                            fail = Some(Failure::Unknown);
                            break;
                        }
                        written.push(body_id);
                        resp.body = Vec::new();
                    }
                    // Sin copiar el cuerpo: solo cuentan las cabeceras (`Vary`).
                    let head = Response {
                        kind: resp.kind,
                        status: resp.status,
                        status_text: String::new(),
                        headers: resp.headers.clone(),
                        url_list: Vec::new(),
                        body: Vec::new(),
                    };
                    added.push((req.clone(), head));
                    let e = Entry { req, resp, padding: pad, body_id, body_len };
                    grow += e.size() as i64;
                    let seq = cache.insert(e);
                    undo.push(Undo::Added(seq));
                    results.push(true);
                }
            }
        }
        if fail.is_none() && cache.entries.len() > MAX_ENTRIES {
            fail = Some(Failure::Quota);
        }
        let p_usage = p.usage;
        // Limites del indice de la particion (lo que se guarda y se vuelve a leer) y de los cuerpos
        // en memoria, con el lote ya aplicado.
        if fail.is_none() && grow > 0 {
            let p = &self.parts[part];
            let over_index = p.entry_count() > MAX_PART_ENTRIES || p.meta() > MAX_INDEX_BYTES || p.cost() > self.index_budget;
            let ram_after: u64 = self.parts.values().map(Part::ram).sum();
            let site_ram = || self.parts.iter().filter(|(k, _)| site_of(&k.1) == site).map(|(_, p)| p.ram()).sum::<u64>();
            if over_index || (in_store && ram_after > ram_before && (ram_after > self.ram_limit || site_ram() > self.ram_site_limit)) {
                fail = Some(Failure::Quota);
            }
        }
        let usage = (p_usage as i64 + grow).max(0) as u64;
        if fail.is_none() && grow > 0 {
            // Cuota del sitio: Cache Storage de todas sus particiones mas lo que use IndexedDB.
            let other = self.other.as_ref().map_or(0, |f| f(&site));
            let site_now = self.site_usage(&site);
            let mine = self.catalog.get(part).map_or(p_usage, |c| c.usage);
            if site_now - mine.min(site_now) + usage + other > self.quota.per_site {
                fail = Some(Failure::Quota);
            } else {
                // Cuota total: se hace sitio desalojando a otros antes que fallar.
                let others = self.total_usage() - mine.min(self.total_usage());
                if others + usage > self.quota.total && !self.free_total(self.quota.total.saturating_sub(usage), part, renderer) {
                    fail = Some(Failure::Quota);
                }
            }
        }
        let Some(p) = self.parts.get_mut(part) else { return Outcome::Failed(Failure::Unknown) };
        let Some(cache) = p.caches.get_mut(&id) else { return Outcome::Failed(Failure::Unknown) };
        if let Some(f) = fail {
            for u in undo.into_iter().rev() {
                match u {
                    Undo::Added(s) => {
                        cache.remove(s);
                    }
                    Undo::Removed(s, e) => cache.put_at(s, e),
                }
            }
            if let Some(store) = self.store.as_mut() {
                for b in written {
                    store.remove_body(part, b);
                }
            }
            p.next_body = next_body;
            return Outcome::Failed(f);
        }
        // Cuerpos que ya no cita nadie: se borran tras guardar el indice.
        for u in &undo {
            if let Undo::Removed(_, e) = u
                && e.body_id != 0
            {
                p.garbage.push(e.body_id);
            }
        }
        p.next_body = next_body;
        p.usage = usage;
        self.touch(part);
        Outcome::Batch(results)
    }

    /// Borra los datos de las particiones que cumplen `pred` (sitio superior, origen, ultimo
    /// cambio en segundos desde 1970), cargadas o solo en disco. Las que tienen el indice ilegible
    /// se preguntan con sitio y origen vacios. Los manejadores abiertos siguen
    /// valiendo, sobre caches vacias y sin nombre que viven solo en memoria, y la particion estrena
    /// clave de relleno.
    pub fn clear(&mut self, pred: impl Fn(&str, &str, i64) -> bool) {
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
                for c in p.caches.values_mut() {
                    c.entries.clear();
                    c.by_url.clear();
                    (c.meta, c.cost, c.ram) = (0, 0, 0);
                    c.named = false;
                }
                p.caches.retain(|_, c| c.refs > 0);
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
}
