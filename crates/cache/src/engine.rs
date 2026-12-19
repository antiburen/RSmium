//! Motor de Cache Storage del navegador: caches por particion, manejadores de cada cliente,
//! consultas, lotes atomicos, cuotas y, con un [`Store`], el disco (indices y cuerpos sellados,
//! carga perezosa por particion y un presupuesto de memoria para los indices cargados).

use crate::query::{matches, vary_star};
use crate::store::Store;
use rsm_cache_wire::{BatchOp, Call, Failure, Mode, Options, Outcome, Reply, Request, Response, Target};
use rsm_idb::engine::{Client, OriginKey};
use rsm_idb::tlv::Item;
use std::collections::{HashMap, HashSet};

/// Caches por particion como mucho.
pub const MAX_CACHES: usize = 1000;
/// Entradas por cache como mucho.
pub const MAX_ENTRIES: usize = 100_000;
/// Manejadores abiertos por cliente como mucho.
pub const MAX_HANDLES: usize = 10_000;
/// Bytes de entradas por respuesta de consulta como mucho (el resto, en otra peticion con `skip`).
pub const MAX_REPLY_BYTES: usize = 64 << 20;
/// Bytes que se anaden a cada entrada por su estructura.
const ENTRY_OVERHEAD: u64 = 64;
/// Relleno de las respuestas opacas: `[0, PADDING_RANGE)` bytes (el de Chrome).
pub const PADDING_RANGE: u64 = 14431 * 1024;
/// Indices cargados en memoria como mucho (sin contar cuerpos, que estan en disco): por encima se
/// descargan las particiones sin manejadores ni cambios pendientes, de la menos usada a la mas.
pub const MEMORY_BUDGET: u64 = 64 << 20;

/// Cuotas: por particion y en total.
#[derive(Clone, Copy, Debug)]
pub struct Quota {
    pub per_partition: u64,
    pub total: u64,
}

impl Default for Quota {
    fn default() -> Quota {
        Quota { per_partition: 512 << 20, total: 4 << 30 }
    }
}

/// El renderer mando algo que un renderer correcto no manda: se le expulsa.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation(pub &'static str);

/// Entrada guardada. Con disco, el cuerpo esta en su archivo (`body_id`, 0 si esta vacio) y
/// `resp.body` va vacio en memoria; sin disco, esta en `resp.body`.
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
    fn meta_size(&self) -> u64 {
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

#[derive(Default, Clone)]
pub(crate) struct CacheData {
    pub entries: Vec<Entry>,
    /// Manejadores abiertos que la nombran.
    refs: u32,
    /// Sigue teniendo nombre (no se borro con `caches.delete`).
    named: bool,
}

impl CacheData {
    pub(crate) fn named() -> CacheData {
        CacheData { entries: Vec::new(), refs: 0, named: true }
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
    /// Ultimo uso (contador del motor), para descargar la menos usada.
    last_use: u64,
    /// Ultimo cambio, en segundos desde 1970 (para borrar por intervalo).
    modified: i64,
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

impl Part {
    pub(crate) fn with_key(pad_key: [u8; 32]) -> Part {
        Part { names: Vec::new(), caches: HashMap::new(), next: 1, next_body: 1, usage: 0, pad_key, garbage: Vec::new(), last_use: 0, modified: now() }
    }

    fn fresh() -> Part {
        let mut k = [0u8; 32];
        if rsm_sys::crypto::random_bytes(&mut k).is_err() {
            // Sin aleatoriedad del sistema: una clave fija sigue ocultando el tamano real.
            k = [0xA5; 32];
        }
        Part::with_key(k)
    }

    fn id_of(&self, name: &[u16]) -> Option<u64> {
        self.names.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    fn meta(&self) -> u64 {
        self.caches.values().flat_map(|c| &c.entries).map(|e| e.meta_size()).sum()
    }

    fn has_refs(&self) -> bool {
        self.caches.values().any(|c| c.refs > 0)
    }

    /// Suelta una cache que ya no tiene nombre ni manejadores; devuelve los bytes liberados.
    fn collect(&mut self, id: u64) -> u64 {
        if let Some(c) = self.caches.get(&id)
            && !c.named
            && c.refs == 0
            && let Some(c) = self.caches.remove(&id)
        {
            let freed: u64 = c.entries.iter().map(Entry::size).sum();
            self.garbage.extend(c.entries.iter().map(|e| e.body_id).filter(|b| *b != 0));
            self.usage = self.usage.saturating_sub(freed);
            return freed;
        }
        0
    }
}

/// Lo que otras APIs ya usan de la particion (IndexedDB), para la cuota compartida.
pub type OtherUsage = Box<dyn Fn(&OriginKey) -> u64 + Send>;

/// Motor de un perfil: el normal (con disco) o el de incognito (solo en memoria).
pub struct Engine {
    pub(crate) parts: HashMap<OriginKey, Part>,
    handles: HashMap<(Client, u32), (OriginKey, u64)>,
    next_handle: HashMap<Client, u32>,
    quota: Quota,
    /// Uso total: el de las particiones cargadas mas lo que ocupan en disco las demas.
    total: u64,
    other: Option<OtherUsage>,
    store: Option<Box<dyn Store>>,
    dirty: HashSet<OriginKey>,
    clock: u64,
    budget: u64,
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

impl Engine {
    /// Motor solo en memoria (incognito).
    pub fn new() -> Engine {
        Engine {
            parts: HashMap::new(),
            handles: HashMap::new(),
            next_handle: HashMap::new(),
            quota: Quota::default(),
            total: 0,
            other: None,
            store: None,
            dirty: HashSet::new(),
            clock: 0,
            budget: MEMORY_BUDGET,
        }
    }

    /// Motor que guarda en `store` (el perfil normal).
    pub fn with_store(store: Box<dyn Store>) -> Engine {
        let total = store.size(None);
        Engine { total, store: Some(store), ..Engine::new() }
    }

    /// Presupuesto de memoria de los indices cargados (por omision [`MEMORY_BUDGET`]).
    pub fn set_memory_budget(&mut self, bytes: u64) {
        self.budget = bytes;
    }

    /// Particiones cargadas en memoria.
    pub fn loaded(&self) -> usize {
        self.parts.len()
    }

    pub fn set_quota(&mut self, q: Quota) {
        self.quota = q;
    }

    /// Uso de otras APIs de la particion que cuenta en la misma cuota.
    pub fn set_other_usage(&mut self, f: OtherUsage) {
        self.other = Some(f);
    }

    /// Bytes que usa la particion (con el relleno de las opacas), cargandola si hace falta.
    pub fn usage(&mut self, part: &OriginKey) -> u64 {
        self.ensure(part);
        self.parts.get(part).map_or(0, |p| p.usage)
    }

    /// Bytes de los indices cargados en memoria (y de los cuerpos, sin disco).
    pub fn memory(&self) -> u64 {
        self.parts.values().map(|p| if self.store.is_some() { p.meta() } else { p.usage }).sum()
    }

    /// Hay cambios sin guardar.
    pub fn dirty(&self) -> bool {
        !self.dirty.is_empty()
    }

    /// Carga la particion del disco si no esta en memoria.
    fn ensure(&mut self, part: &OriginKey) {
        self.clock += 1;
        if let Some(p) = self.parts.get_mut(part) {
            p.last_use = self.clock;
            return;
        }
        let Some(store) = self.store.as_mut() else { return };
        let Some(index) = store.load(part) else { return };
        let Some(mut p) = crate::persist::decode(part, &index) else { return };
        // Cuerpos que ningun indice cita (una escritura interrumpida): fuera.
        let keep: HashSet<u64> = p.caches.values().flat_map(|c| &c.entries).map(|e| e.body_id).filter(|b| *b != 0).collect();
        store.sweep(part, &keep);
        let on_disk = store.size(Some(part));
        self.total = self.total.saturating_sub(on_disk) + p.usage;
        p.last_use = self.clock;
        self.parts.insert(part.clone(), p);
        self.evict();
    }

    /// Descarga particiones sin manejadores ni cambios pendientes hasta caber en el presupuesto (nunca
    /// la que se acaba de usar).
    fn evict(&mut self) {
        if self.store.is_none() {
            return;
        }
        let mut used: u64 = self.parts.values().map(Part::meta).sum();
        while used > self.budget {
            let victim = self
                .parts
                .iter()
                .filter(|(k, p)| !p.has_refs() && !self.dirty.contains(*k) && p.last_use != self.clock)
                .min_by_key(|(_, p)| p.last_use)
                .map(|(k, _)| k.clone());
            let Some(k) = victim else { break };
            if let Some(p) = self.parts.remove(&k) {
                used = used.saturating_sub(p.meta());
                let on_disk = self.store.as_ref().map_or(0, |s| s.size(Some(&k)));
                self.total = self.total.saturating_sub(p.usage) + on_disk;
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
            match self.parts.get_mut(&k) {
                Some(p) if p.names.is_empty() && !p.has_refs() => {
                    store.remove(&k);
                    self.parts.remove(&k);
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
                None => store.remove(&k),
            }
        }
        self.evict();
    }

    fn touch(&mut self, part: &OriginKey) {
        if let Some(p) = self.parts.get_mut(part) {
            p.modified = now();
        }
        self.dirty.insert(part.clone());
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
                self.batch(part, cache, ops)
            }
            Call::Release { handle } => {
                self.release(client, part, handle)?;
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
        let p = self.parts.entry(part.clone()).or_insert_with(Part::fresh);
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
        let freed = p.collect(id);
        self.total = self.total.saturating_sub(freed);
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
        let freed = p.collect(id);
        if freed > 0 {
            self.total = self.total.saturating_sub(freed);
            self.dirty.insert(part.clone());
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
        let ids: Vec<u64> = match target {
            Target::Handle(h) => vec![self.resolve(client, part, h)?],
            Target::Storage { cache_name } => {
                let Some(p) = self.parts.get(part) else { return Ok(Outcome::Entries { entries: Vec::new(), more: false }) };
                match cache_name {
                    Some(n) => p.id_of(&n).into_iter().collect(),
                    None => p.names.iter().map(|(_, id)| *id).collect(),
                }
            }
        };
        let Some(p) = self.parts.get(part) else { return Ok(Outcome::Entries { entries: Vec::new(), more: false }) };
        let mut found: Vec<(Request, Option<(Response, u64)>)> = Vec::new();
        let mut seen = 0usize;
        let mut bytes = 0usize;
        let mut more = false;
        'outer: for id in ids {
            let Some(c) = p.caches.get(&id) else { continue };
            for e in &c.entries {
                let hit = match q {
                    Some(q) => matches(q, &e.req, Some(&e.resp), o),
                    None => true,
                };
                if !hit {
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

    /// Lote atomico (Service Workers, "Batch Cache Operations"): o se aplica entero o nada.
    fn batch(&mut self, part: &OriginKey, id: u64, ops: Vec<BatchOp>) -> Outcome {
        let other = self.other.as_ref().map_or(0, |f| f(part));
        let quota = self.quota;
        let total_before = self.total;
        let Some(p) = self.parts.get_mut(part) else { return Outcome::Failed(Failure::Unknown) };
        let pad_key = p.pad_key;
        let mut next_body = p.next_body;
        let Some(cache) = p.caches.get_mut(&id) else { return Outcome::Failed(Failure::Unknown) };
        let backup = cache.entries.clone();
        let old: u64 = backup.iter().map(Entry::size).sum();
        let mut added: Vec<Request> = Vec::new();
        let mut written: Vec<u64> = Vec::new();
        let mut results = Vec::with_capacity(ops.len());
        let mut fail = None;
        for op in ops {
            match op {
                BatchOp::Delete(req, o) => {
                    if added.iter().any(|a| matches(&req, a, None, &o)) {
                        fail = Some(Failure::InvalidState);
                        break;
                    }
                    let before = cache.entries.len();
                    cache.entries.retain(|e| !matches(&req, &e.req, Some(&e.resp), &o));
                    results.push(cache.entries.len() != before);
                }
                BatchOp::Put(req, mut resp) => {
                    let o = Options::default();
                    if added.iter().any(|a| matches(&req, a, None, &o)) {
                        fail = Some(Failure::InvalidState);
                        break;
                    }
                    if req.method != "GET" || resp.status == 206 || vary_star(&resp) {
                        fail = Some(Failure::Type);
                        break;
                    }
                    cache.entries.retain(|e| !matches(&req, &e.req, Some(&e.resp), &o));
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
                    if let Some(store) = self.store.as_mut()
                        && body_len > 0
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
                    added.push(req.clone());
                    cache.entries.push(Entry { req, resp, padding: pad, body_id, body_len });
                    results.push(true);
                }
            }
        }
        if fail.is_none() && cache.entries.len() > MAX_ENTRIES {
            fail = Some(Failure::Quota);
        }
        let new: u64 = cache.entries.iter().map(Entry::size).sum();
        let usage = p.usage - old + new;
        let total = total_before - old + new;
        if fail.is_none() && new > old && (usage + other > quota.per_partition || total > quota.total) {
            fail = Some(Failure::Quota);
        }
        if let Some(f) = fail {
            if let Some(cache) = p.caches.get_mut(&id) {
                cache.entries = backup;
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
        let live: HashSet<u64> = cache.entries.iter().map(|e| e.body_id).collect();
        p.garbage.extend(backup.iter().map(|e| e.body_id).filter(|b| *b != 0 && !live.contains(b)));
        p.next_body = next_body;
        p.usage = usage;
        self.total = total;
        self.touch(part);
        Outcome::Batch(results)
    }

    /// Borra los datos de las particiones que cumplen `pred` (sitio superior, origen, ultimo
    /// cambio en segundos desde 1970), cargadas o solo en disco. Los manejadores abiertos siguen
    /// valiendo, sobre caches vacias y sin nombre.
    pub fn clear(&mut self, pred: impl Fn(&str, &str, i64) -> bool) {
        let mut targets: Vec<OriginKey> = self.parts.iter().filter(|(k, p)| pred(&k.0, &k.1, p.modified)).map(|(k, _)| k.clone()).collect();
        if let Some(store) = self.store.as_mut() {
            for (k, m) in store.list() {
                if !self.parts.contains_key(&k) && pred(&k.0, &k.1, m) {
                    self.total = self.total.saturating_sub(store.size(Some(&k)));
                    store.remove(&k);
                }
            }
        }
        targets.sort();
        for k in targets {
            if let Some(p) = self.parts.get_mut(&k) {
                self.total = self.total.saturating_sub(p.usage);
                p.names.clear();
                for c in p.caches.values_mut() {
                    c.entries.clear();
                    c.named = false;
                }
                p.caches.retain(|_, c| c.refs > 0);
                p.usage = 0;
                p.garbage.clear();
            }
            if let Some(store) = self.store.as_mut() {
                store.remove(&k);
            }
            self.dirty.insert(k);
        }
        self.flush();
    }
}
