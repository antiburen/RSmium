//! Cache HTTP privada (RFC 9111) en memoria y disco, con presupuesto en bytes y particionada
//! por sitio de nivel superior.

use crate::headers::Headers;
use crate::time;
use rsm_idb::erase::Erase;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

/// Fraccion del tiempo desde Last-Modified usada como frescura heuristica (RFC 9111, 4.2.2).
const HEURISTIC_FRACTION: i64 = 10;
/// Frescura heuristica maxima: una semana.
const HEURISTIC_MAX: i64 = 7 * 24 * 3600;
/// Bytes maximos de una entrada en disco (cabeceras incluidas) al leerla.
const MAX_DISK_ENTRY: u64 = 64 * 1024 * 1024;
/// Entradas maximas del indice de disco.
const MAX_DISK_ENTRIES: usize = 100_000;

/// Codigos cacheables por defecto (RFC 9110, 15.1).
fn heuristically_cacheable(status: u16) -> bool {
    matches!(status, 200 | 203 | 204 | 300 | 301 | 308 | 404 | 405 | 410 | 414 | 501)
}

/// Directivas de `Cache-Control`.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CacheControl {
    pub max_age: Option<i64>,
    pub no_store: bool,
    pub no_cache: bool,
    pub must_revalidate: bool,
    pub public: bool,
    pub private: bool,
    pub immutable: bool,
    pub only_if_cached: bool,
    pub max_stale: Option<i64>,
    pub min_fresh: Option<i64>,
}

impl CacheControl {
    pub fn parse(h: &Headers) -> CacheControl {
        let mut cc = CacheControl::default();
        for item in h.get_list("cache-control") {
            let (k, v) = match item.find('=') {
                Some(i) => (item[..i].trim().to_ascii_lowercase(), Some(item[i + 1..].trim().trim_matches('"').to_string())),
                None => (item.trim().to_ascii_lowercase(), None),
            };
            let secs = |v: &Option<String>| -> Option<i64> {
                let v = v.as_ref()?;
                if v.is_empty() || !v.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                Some(v.parse::<i64>().unwrap_or(i64::MAX / 4).min(i64::MAX / 4))
            };
            match k.as_str() {
                "max-age" => {
                    // Valores repetidos o invalidos: se trata como caducada (RFC 9111, 4.2.1).
                    cc.max_age = Some(if cc.max_age.is_some() { 0 } else { secs(&v).unwrap_or(0) });
                }
                "no-store" => cc.no_store = true,
                "no-cache" => cc.no_cache = true,
                "must-revalidate" | "proxy-revalidate" => cc.must_revalidate = true,
                "public" => cc.public = true,
                "private" => cc.private = true,
                "immutable" => cc.immutable = true,
                "only-if-cached" => cc.only_if_cached = true,
                "max-stale" => cc.max_stale = Some(secs(&v).unwrap_or(i64::MAX / 4)),
                "min-fresh" => cc.min_fresh = secs(&v),
                _ => {}
            }
        }
        if h.get_list("pragma").iter().any(|p| p.eq_ignore_ascii_case("no-cache")) && !h.contains("cache-control") {
            cc.no_cache = true;
        }
        cc
    }
}

/// Respuesta guardada. El cuerpo va tal como llego (con su Content-Encoding).
#[derive(Debug, Clone)]
pub struct CachedResponse {
    /// Clave completa (particion + URL); sirve para detectar colisiones en disco.
    pub url: String,
    pub status: u16,
    pub reason: String,
    pub headers: Headers,
    pub body: Arc<Vec<u8>>,
    pub request_time: i64,
    pub response_time: i64,
    /// Valores de las cabeceras de peticion nombradas en `Vary`.
    pub vary: Vec<(String, Option<String>)>,
    /// Espacio de direcciones del servidor que la dio: la pagina que se carga de la cache sigue
    /// siendo de esa red (proteccion de red local).
    pub address_space: crate::request::AddressSpace,
    /// El numero de la respuesta de la red ([`crate::response::ResponseHead::identity`]).
    pub identity: u64,
}

impl CachedResponse {
    fn size(&self) -> usize {
        self.body.len() + self.headers.byte_size() + self.url.len() + 128
    }

    /// Edad actual (RFC 9111, 4.2.3).
    pub fn current_age(&self, now: i64) -> i64 {
        let date = self.headers.get("date").and_then(time::parse_http_date).unwrap_or(self.response_time);
        let age_value = self.headers.get("age").and_then(|a| a.trim().parse::<i64>().ok()).unwrap_or(0).max(0);
        let apparent = (self.response_time - date).max(0);
        let delay = (self.response_time - self.request_time).max(0);
        let corrected_initial = apparent.max(age_value.saturating_add(delay));
        corrected_initial.saturating_add((now - self.response_time).max(0))
    }

    /// Tiempo de frescura (RFC 9111, 4.2.1).
    pub fn freshness_lifetime(&self) -> i64 {
        let cc = CacheControl::parse(&self.headers);
        if let Some(m) = cc.max_age {
            return m;
        }
        let date = self.headers.get("date").and_then(time::parse_http_date).unwrap_or(self.response_time);
        if let Some(exp) = self.headers.get("expires") {
            // Expires invalido = ya caducada.
            return time::parse_http_date(exp).map(|e| (e - date).max(0)).unwrap_or(0);
        }
        if heuristically_cacheable(self.status)
            && let Some(lm) = self.headers.get("last-modified").and_then(time::parse_http_date)
        {
            return ((date - lm).max(0) / HEURISTIC_FRACTION).min(HEURISTIC_MAX);
        }
        0
    }

    pub fn is_fresh(&self, now: i64, req_cc: &CacheControl) -> bool {
        let cc = CacheControl::parse(&self.headers);
        if cc.no_cache {
            return false;
        }
        let mut lifetime = self.freshness_lifetime();
        if let Some(m) = req_cc.max_age {
            lifetime = lifetime.min(m);
        }
        let age = self.current_age(now) + req_cc.min_fresh.unwrap_or(0);
        if age < lifetime {
            return true;
        }
        !cc.must_revalidate && req_cc.max_stale.is_some_and(|s| age < lifetime.saturating_add(s))
    }

    pub fn has_validator(&self) -> bool {
        self.headers.contains("etag") || self.headers.contains("last-modified")
    }

    /// Cabeceras condicionales para revalidar.
    pub fn conditional_headers(&self) -> Vec<(&'static str, String)> {
        let mut v = Vec::new();
        if let Some(e) = self.headers.get("etag") {
            v.push(("if-none-match", e.to_string()));
        }
        if let Some(l) = self.headers.get("last-modified") {
            v.push(("if-modified-since", l.to_string()));
        }
        v
    }

    /// Combina las cabeceras de un 304 (RFC 9111, 3.2). `None` si el resultado pasa del tope de
    /// cabeceras de una respuesta: recortarlo podria dejar fuera `Content-Security-Policy` o
    /// `X-Frame-Options` (y la pagina quedaria sin ellas), asi que no se fusiona.
    pub fn updated_with(&self, fresh: &Headers, request_time: i64, response_time: i64) -> Option<CachedResponse> {
        let mut headers = self.headers.clone();
        for (n, _) in fresh.iter() {
            if matches!(n, "content-length" | "content-encoding" | "transfer-encoding" | "content-range" | "set-cookie") {
                continue;
            }
            headers.remove(n);
        }
        for (n, v) in fresh.iter() {
            if matches!(n, "content-length" | "content-encoding" | "transfer-encoding" | "content-range" | "set-cookie") {
                continue;
            }
            headers.push_raw(n.to_string(), v.to_string());
        }
        if headers.len() > crate::h1::MAX_HEADER_FIELDS {
            return None;
        }
        Some(CachedResponse { headers, request_time, response_time, ..self.clone() })
    }
}

/// Clave: particion (sitio de nivel superior) + URL sin fragmento; las peticiones sin credenciales
/// van aparte (`-` delante), como `SplitCacheByIncludeCredentials` de Chrome: una respuesta
/// personalizada con cookies nunca llega a quien pidio sin ellas (COEP `credentialless`).
pub fn cache_key(partition: &str, url: &str, credentials: bool) -> String {
    if credentials { format!("{partition} {url}") } else { format!("-{partition} {url}") }
}

/// Cabeceras de la peticion seleccionadas por `Vary`. `None` si Vary es `*`.
pub fn vary_values(resp_headers: &Headers, req_headers: &Headers) -> Option<Vec<(String, Option<String>)>> {
    let mut out = Vec::new();
    for name in resp_headers.get_list("vary") {
        if name == "*" {
            return None;
        }
        let n = name.to_ascii_lowercase();
        let v = req_headers.get_combined(&n);
        out.push((n, v));
    }
    Some(out)
}

/// Si una respuesta se puede guardar (RFC 9111, seccion 3).
pub fn is_storable(status: u16, req_headers: &Headers, resp_headers: &Headers, had_authorization: bool) -> bool {
    let rcc = CacheControl::parse(req_headers);
    let cc = CacheControl::parse(resp_headers);
    if rcc.no_store || cc.no_store || status == 206 || (100..200).contains(&status) {
        return false;
    }
    if had_authorization && !(cc.public || cc.must_revalidate) {
        return false;
    }
    if resp_headers.get_list("vary").iter().any(|v| v == "*") {
        return false;
    }
    let explicit = cc.max_age.is_some() || resp_headers.contains("expires") || cc.public;
    let validator = resp_headers.contains("etag") || resp_headers.contains("last-modified");
    explicit || (heuristically_cacheable(status) && validator)
}

struct MemEntry {
    resp: Arc<CachedResponse>,
    size: usize,
    tick: u64,
}

struct DiskEntry {
    size: u64,
    tick: u64,
}

struct Inner {
    mem: HashMap<String, MemEntry>,
    mem_lru: BTreeMap<u64, String>,
    mem_bytes: usize,
    disk: HashMap<String, DiskEntry>,
    disk_lru: BTreeMap<u64, String>,
    disk_bytes: u64,
    tick: u64,
    /// Los borrados de disco que no se han podido hacer.
    erase: Option<Erase>,
    /// Lo que no se lee porque no se sabe si esta borrado.
    hidden: Vec<String>,
}

/// Cache HTTP. Sin directorio, solo memoria (modo incognito).
pub struct HttpCache {
    inner: Mutex<Inner>,
    mem_budget: usize,
    disk_budget: u64,
    dir: Option<PathBuf>,
    pub(crate) max_entry: usize,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl HttpCache {
    pub fn new(mem_budget: usize, disk_budget: u64, dir: Option<PathBuf>) -> HttpCache {
        let max_entry = (mem_budget / 4).max((disk_budget / 8).min(usize::MAX as u64) as usize).min(32 * 1024 * 1024);
        let cache = HttpCache {
            inner: Mutex::new(Inner {
                mem: HashMap::new(),
                mem_lru: BTreeMap::new(),
                mem_bytes: 0,
                disk: HashMap::new(),
                disk_lru: BTreeMap::new(),
                disk_bytes: 0,
                tick: 0,
                erase: None,
                hidden: Vec::new(),
            }),
            mem_budget,
            disk_budget,
            dir,
            max_entry,
        };
        cache.scan_disk();
        cache
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Construye el indice del disco a partir de los archivos (mas recientes primero en conservar).
    fn scan_disk(&self) {
        let Some(dir) = &self.dir else { return };
        // Antes de mirar nada: lo que quedo por borrar.
        let erase = Erase::open(dir, None);
        let mut hidden = Vec::new();
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        let mut files: Vec<(String, u64, std::time::SystemTime)> = Vec::new();
        for e in rd.flatten().take(MAX_DISK_ENTRIES) {
            let name = e.file_name().to_string_lossy().to_string();
            if name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            if erase.hides(&name) {
                if erase.unread() {
                    hidden.push(name);
                }
                continue;
            }
            if let Ok(m) = e.metadata() {
                files.push((name, m.len(), m.modified().unwrap_or(std::time::UNIX_EPOCH)));
            }
        }
        files.sort_by_key(|f| f.2);
        let mut g = self.lock();
        g.erase = Some(erase);
        g.hidden = hidden;
        for (name, size, _) in files {
            g.tick += 1;
            let t = g.tick;
            g.disk_bytes += size;
            g.disk_lru.insert(t, name.clone());
            g.disk.insert(name, DiskEntry { size, tick: t });
        }
        self.evict_disk(&mut g);
    }

    fn file_name(key: &str) -> Option<String> {
        rsm_sys::crypto::sha256(key.as_bytes()).ok().map(|h| hex(&h))
    }

    pub fn lookup(&self, key: &str) -> Option<Arc<CachedResponse>> {
        let mut g = self.lock();
        g.tick += 1;
        let t = g.tick;
        if let Some(e) = g.mem.get_mut(key) {
            let old = e.tick;
            e.tick = t;
            let resp = e.resp.clone();
            g.mem_lru.remove(&old);
            g.mem_lru.insert(t, key.to_string());
            return Some(resp);
        }
        let dir = self.dir.as_ref()?;
        let name = Self::file_name(key)?;
        let old = g.disk.get(&name)?.tick;
        drop(g);
        let path = dir.join(&name);
        let resp = std::fs::metadata(&path)
            .ok()
            .filter(|m| m.len() <= MAX_DISK_ENTRY)
            .and_then(|_| std::fs::read(&path).ok())
            .and_then(|data| decode_entry(&data))
            .filter(|r| r.url == key);
        let mut g = self.lock();
        match resp {
            Some(r) => {
                if let Some(e) = g.disk.get_mut(&name) {
                    e.tick = t;
                }
                g.disk_lru.remove(&old);
                g.disk_lru.insert(t, name);
                let r = Arc::new(r);
                self.insert_mem(&mut g, key, r.clone());
                Some(r)
            }
            None => {
                self.remove_disk(&mut g, &name);
                None
            }
        }
    }

    fn insert_mem(&self, g: &mut Inner, key: &str, resp: Arc<CachedResponse>) {
        let size = resp.size();
        if size > self.mem_budget {
            return;
        }
        if let Some(old) = g.mem.remove(key) {
            g.mem_bytes -= old.size;
            g.mem_lru.remove(&old.tick);
        }
        g.tick += 1;
        let t = g.tick;
        g.mem_bytes += size;
        g.mem_lru.insert(t, key.to_string());
        g.mem.insert(key.to_string(), MemEntry { resp, size, tick: t });
        while g.mem_bytes > self.mem_budget {
            let Some((&t, _)) = g.mem_lru.iter().next() else { break };
            if let Some(k) = g.mem_lru.remove(&t)
                && let Some(e) = g.mem.remove(&k)
            {
                g.mem_bytes -= e.size;
            }
        }
    }

    pub fn store(&self, key: &str, resp: CachedResponse) {
        if resp.size() > self.max_entry {
            return;
        }
        let resp = Arc::new(resp);
        let mut g = self.lock();
        self.insert_mem(&mut g, key, resp.clone());
        let (Some(dir), Some(name)) = (&self.dir, Self::file_name(key)) else { return };
        if g.disk.len() >= MAX_DISK_ENTRIES
            && !g.disk.contains_key(&name)
            && let Some((_, n)) = g.disk_lru.iter().next().map(|(a, b)| (*a, b.clone()))
        {
            self.remove_disk(&mut g, &n);
        }
        drop(g);
        let data = encode_entry(key, &resp);
        let path = dir.join(&name);
        let tmp = dir.join(format!("{name}.tmp"));
        if std::fs::write(&tmp, &data).is_err() || std::fs::rename(&tmp, &path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            // Lo que hubiera ya no vale: que no vuelva.
            let mut g = self.lock();
            if g.disk.contains_key(&name) {
                self.remove_disk(&mut g, &name);
            }
            return;
        }
        let mut g = self.lock();
        g.hidden.retain(|h| *h != name);
        if let Some(erase) = &mut g.erase {
            erase.written(&name);
        }
        if let Some(old) = g.disk.remove(&name) {
            g.disk_bytes -= old.size;
            g.disk_lru.remove(&old.tick);
        }
        g.tick += 1;
        let t = g.tick;
        g.disk_bytes += data.len() as u64;
        g.disk_lru.insert(t, name.clone());
        g.disk.insert(name, DiskEntry { size: data.len() as u64, tick: t });
        self.evict_disk(&mut g);
    }

    fn remove_disk(&self, g: &mut Inner, name: &str) {
        self.remove_disk_all(g, [name]);
    }

    /// Saca del indice y borra; la lista de lo que no se deje borrar se escribe una vez.
    fn remove_disk_all<'a>(&self, g: &mut Inner, names: impl IntoIterator<Item = &'a str> + Clone) {
        for name in names.clone() {
            if let Some(e) = g.disk.remove(name) {
                g.disk_bytes -= e.size;
                g.disk_lru.remove(&e.tick);
            }
        }
        if let Some(erase) = &mut g.erase {
            erase.remove_all(names);
        }
    }

    /// Reintenta, si ya toca, los borrados que no se pudieron hacer.
    pub(crate) fn retry_erase(&self) {
        if let Some(erase) = &mut self.lock().erase {
            erase.retry();
        }
    }

    /// Sin esperar: al cerrar.
    pub(crate) fn retry_erase_now(&self) {
        if let Some(erase) = &mut self.lock().erase {
            erase.retry_now();
        }
    }

    fn evict_disk(&self, g: &mut Inner) {
        let mut over = g.disk_bytes.saturating_sub(self.disk_budget);
        let mut names = Vec::new();
        for name in g.disk_lru.values() {
            if over == 0 {
                break;
            }
            over = over.saturating_sub(g.disk.get(name).map_or(0, |e| e.size));
            names.push(name.clone());
        }
        self.remove_disk_all(g, names.iter().map(String::as_str));
    }

    pub fn remove(&self, key: &str) {
        let mut g = self.lock();
        if let Some(e) = g.mem.remove(key) {
            g.mem_bytes -= e.size;
            g.mem_lru.remove(&e.tick);
        }
        if let Some(name) = Self::file_name(key)
            && g.disk.contains_key(&name)
        {
            self.remove_disk(&mut g, &name);
        }
    }

    /// Vacia memoria y disco.
    pub fn clear(&self) {
        let mut g = self.lock();
        g.mem.clear();
        g.mem_lru.clear();
        g.mem_bytes = 0;
        let mut names: Vec<String> = g.disk.keys().cloned().collect();
        names.append(&mut g.hidden);
        self.remove_disk_all(&mut g, names.iter().map(String::as_str));
    }

    /// Borra las entradas guardadas en el intervalo del filtro cuya URL o particion son de su
    /// sitio. Devuelve cuantas. Las del disco se identifican leyendo solo su cabecera.
    pub fn clear_matching(&self, filter: &crate::ClearFilter) -> usize {
        let mut gone: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut g = self.lock();
        let keys: Vec<String> = g.mem.iter().filter(|(k, e)| filter.cache_key_matches(k, e.resp.response_time)).map(|(k, _)| k.clone()).collect();
        for k in keys {
            if let Some(e) = g.mem.remove(&k) {
                g.mem_bytes -= e.size;
                g.mem_lru.remove(&e.tick);
            }
            gone.insert(k);
        }
        // Tambien lo que no se esta leyendo: borrarlo se cumple igual.
        let names: Vec<String> = g.disk.keys().chain(&g.hidden).cloned().collect();
        drop(g);
        let Some(dir) = &self.dir else { return gone.len() };
        let mut doomed = Vec::new();
        for name in names {
            match read_entry_head(&dir.join(&name)) {
                Some((key, time)) if filter.cache_key_matches(&key, time) => {
                    gone.insert(key);
                    doomed.push(name);
                }
                Some(_) => {}
                // Ilegible: solo se borra si se borra todo.
                None if filter.is_everything() => {
                    gone.insert(name.clone());
                    doomed.push(name);
                }
                None => {}
            }
        }
        let mut g = self.lock();
        g.hidden.retain(|h| !doomed.contains(h));
        self.remove_disk_all(&mut g, doomed.iter().map(String::as_str));
        gone.len()
    }

    /// Bytes usados en memoria y en disco.
    pub fn usage(&self) -> (usize, u64) {
        let g = self.lock();
        (g.mem_bytes, g.disk_bytes)
    }
}

/// Version 3: el espacio de direcciones y el numero de la respuesta van en lineas fijas, antes de
/// `Vary` y las cabeceras. Las entradas de versiones anteriores no se leen (se descartan).
const DISK_MAGIC: &[u8] = b"RSMC3\n";
/// Cabeceras y valores de `Vary` que puede tener una entrada; si dice mas, se descarta.
const MAX_ENTRY_HEADERS: usize = 1024;
const MAX_ENTRY_VARY: usize = 64;

fn encode_entry(key: &str, r: &CachedResponse) -> Vec<u8> {
    use crate::store::escape;
    let mut head = String::new();
    head.push_str(&escape(key));
    head.push('\n');
    head.push_str(&format!("{}\n{}\n{}\n{}\n", r.status, escape(&r.reason), r.request_time, r.response_time));
    head.push_str(&format!("{}\n{}\n", space_code(r.address_space), r.identity));
    head.push_str(&format!("{}\n", r.vary.len()));
    for (n, v) in &r.vary {
        match v {
            Some(v) => head.push_str(&format!("{}\t1\t{}\n", escape(n), escape(v))),
            None => head.push_str(&format!("{}\t0\t\n", escape(n))),
        }
    }
    head.push_str(&format!("{}\n", r.headers.len()));
    for (n, v) in r.headers.iter() {
        head.push_str(&format!("{}\t{}\n", n, escape(v)));
    }
    let hb = head.into_bytes();
    let mut out = Vec::with_capacity(DISK_MAGIC.len() + 8 + hb.len() + r.body.len());
    out.extend_from_slice(DISK_MAGIC);
    out.extend_from_slice(&(hb.len() as u64).to_le_bytes());
    out.extend_from_slice(&hb);
    out.extend_from_slice(&r.body);
    out
}

/// Cabeceras maximas que se leen de una entrada para conocer su clave.
const MAX_ENTRY_HEAD: u64 = 1 << 20;

/// Clave y hora de respuesta de una entrada del disco, sin leer el cuerpo.
fn read_entry_head(path: &std::path::Path) -> Option<(String, i64)> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut pre = [0u8; DISK_MAGIC.len() + 8];
    f.read_exact(&mut pre).ok()?;
    if &pre[..DISK_MAGIC.len()] != DISK_MAGIC {
        return None;
    }
    let hl = u64::from_le_bytes(pre[DISK_MAGIC.len()..].try_into().ok()?);
    if hl > MAX_ENTRY_HEAD {
        return None;
    }
    let mut head = vec![0u8; hl as usize];
    f.read_exact(&mut head).ok()?;
    let head = std::str::from_utf8(&head).ok()?;
    let mut lines = head.split('\n');
    let key = crate::store::unescape(lines.next()?);
    let response_time: i64 = lines.nth(3)?.parse().ok()?;
    Some((key, response_time))
}

fn decode_entry(data: &[u8]) -> Option<CachedResponse> {
    use crate::store::unescape;
    let rest = data.strip_prefix(DISK_MAGIC)?;
    let hl = u64::from_le_bytes(rest.get(..8)?.try_into().ok()?) as usize;
    let head = std::str::from_utf8(rest.get(8..8usize.checked_add(hl)?)?).ok()?;
    let body = rest.get(8 + hl..)?.to_vec();
    let mut lines = head.split('\n');
    let key = unescape(lines.next()?);
    let status: u16 = lines.next()?.parse().ok()?;
    let reason = unescape(lines.next()?);
    let request_time: i64 = lines.next()?.parse().ok()?;
    let response_time: i64 = lines.next()?.parse().ok()?;
    // Posicion fija, antes de lo que manda el servidor: ninguna cabecera la puede suplantar.
    let address_space = space_from_code(lines.next()?)?;
    let identity: u64 = lines.next()?.parse().ok()?;
    let nv: usize = lines.next()?.parse().ok()?;
    if nv > MAX_ENTRY_VARY {
        return None;
    }
    let mut vary = Vec::new();
    for _ in 0..nv {
        let l = lines.next()?;
        let f: Vec<&str> = l.splitn(3, '\t').collect();
        if f.len() != 3 {
            return None;
        }
        vary.push((unescape(f[0]), if f[1] == "1" { Some(unescape(f[2])) } else { None }));
    }
    let nh: usize = lines.next()?.parse().ok()?;
    if nh > MAX_ENTRY_HEADERS {
        return None;
    }
    let mut headers = Headers::new();
    for _ in 0..nh {
        let l = lines.next()?;
        let (n, v) = l.split_once('\t')?;
        headers.push_raw(n.to_string(), unescape(v));
    }
    // Nada despues de las cabeceras (la cabecera acaba en salto de linea).
    if lines.next() != Some("") || lines.next().is_some() {
        return None;
    }
    // La URL no se guarda aparte: la clave lleva particion + URL.
    let url = key;
    Some(CachedResponse { url, status, reason, headers, body: Arc::new(body), request_time, response_time, vary, address_space, identity })
}

use crate::request::AddressSpace;

fn space_code(s: AddressSpace) -> &'static str {
    match s {
        AddressSpace::Local => "local",
        AddressSpace::Private => "privada",
        AddressSpace::Public => "publica",
    }
}

fn space_from_code(c: &str) -> Option<AddressSpace> {
    match c {
        "local" => Some(AddressSpace::Local),
        "privada" => Some(AddressSpace::Private),
        "publica" => Some(AddressSpace::Public),
        _ => None,
    }
}

/// Comprueba si las cabeceras de la peticion coinciden con las guardadas por `Vary`.
pub fn vary_matches(stored: &CachedResponse, req_headers: &Headers) -> bool {
    stored.vary.iter().all(|(n, v)| req_headers.get_combined(n).as_deref() == v.as_deref())
}

/// URL de las cabeceras `Location`/`Content-Location` de la respuesta para invalidar.
pub fn invalidation_targets(resp: &Headers) -> Vec<String> {
    let mut v = Vec::new();
    for n in ["location", "content-location"] {
        if let Some(l) = resp.get(n) {
            v.push(l.to_string());
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClearFilter;

    fn h(pairs: &[(&str, &str)]) -> Headers {
        let mut x = Headers::new();
        for (n, v) in pairs {
            x.append(n, v);
        }
        x
    }

    fn resp(headers: Headers, body: &[u8]) -> CachedResponse {
        let now = time::now();
        CachedResponse {
            url: "p https://a.com/".into(),
            status: 200,
            reason: "OK".into(),
            headers,
            body: Arc::new(body.to_vec()),
            request_time: now,
            response_time: now,
            vary: vec![],
            address_space: AddressSpace::Public,
            identity: 7,
        }
    }

    /// El espacio de direcciones se guarda en disco; las entradas del formato anterior (sin el)
    /// se descartan.
    #[test]
    fn address_space_persists() {
        for s in [AddressSpace::Local, AddressSpace::Private, AddressSpace::Public] {
            let r = CachedResponse { address_space: s, ..resp(h(&[("cache-control", "max-age=60")]), b"x") };
            let back = decode_entry(&encode_entry("k", &r)).unwrap();
            assert_eq!(back.address_space, s);
        }
        let mut old = encode_entry("k", &resp(h(&[]), b"x"));
        old[..DISK_MAGIC.len()].copy_from_slice(b"RSMC1\n");
        assert!(decode_entry(&old).is_none());
    }

    /// Regresion: el espacio iba detras de las cabeceras y la lectura solo tomaba 1024; con mas,
    /// una cabecera del servidor (`espacio: local`) ocupaba su lugar y la pagina publica pasaba a
    /// local al leerla del disco. Ni con muchas cabeceras ni tras fusionar 304 deja de ser publica.
    #[test]
    fn many_headers_cannot_forge_the_address_space() {
        let spoof = |n: usize| {
            let mut x = Headers::new();
            for i in 0..n {
                x.push_raw(format!("x-{i}"), "v".into());
            }
            x.push_raw("espacio".into(), "local".into());
            x
        };
        let r = CachedResponse { address_space: AddressSpace::Public, ..resp(spoof(1024), b"x") };
        // Con mas de las que se admiten, la entrada se descarta; nunca sale local.
        assert!(decode_entry(&encode_entry("k", &r)).is_none_or(|e| e.address_space == AddressSpace::Public));
        // Tras dos 304 que caben, sigue publica; uno que pasaria del tope no se fusiona.
        let base = CachedResponse { address_space: AddressSpace::Public, ..resp(spoof(10), b"x") };
        let once = base.updated_with(&spoof(200), 1, 1).unwrap();
        let twice = once.updated_with(&spoof(300), 2, 2).unwrap();
        let back = decode_entry(&encode_entry("k", &twice)).expect("cabe en una entrada");
        assert_eq!(back.address_space, AddressSpace::Public);
        assert!(twice.updated_with(&spoof(900), 3, 3).is_none());
        // Basura tras las cabeceras: se descarta.
        let mut enc = encode_entry("k", &base);
        let hl = u64::from_le_bytes(enc[DISK_MAGIC.len()..DISK_MAGIC.len() + 8].try_into().unwrap());
        let at = DISK_MAGIC.len() + 8 + hl as usize;
        enc.splice(at..at, b"local\n".iter().copied());
        enc[DISK_MAGIC.len()..DISK_MAGIC.len() + 8].copy_from_slice(&(hl + 6).to_le_bytes());
        assert!(decode_entry(&enc).is_none());
    }

    /// Regresion: la fusion de un 304 quitaba las cabeceras que repetia y volvia a anadir solo
    /// hasta 512, asi que con 512 `x-*` delante perdia `Content-Security-Policy` y
    /// `X-Frame-Options`. Ahora, si pasaria del tope, no hay fusion (la entrada se descarta).
    #[test]
    fn oversized_304_merge_never_drops_security_headers() {
        let stored = resp(h(&[("content-security-policy", "default-src 'self'"), ("x-frame-options", "DENY"), ("etag", "\"1\"")]), b"x");
        let mut fresh = Headers::new();
        for i in 0..512 {
            fresh.push_raw(format!("x-{i}"), "v".into());
        }
        fresh.push_raw("content-security-policy".into(), "default-src 'self'".into());
        fresh.push_raw("x-frame-options".into(), "DENY".into());
        assert!(stored.updated_with(&fresh, 1, 2).is_none(), "no se fusiona");
        // Un 304 normal si se fusiona, con sus cabeceras de seguridad.
        let ok = stored.updated_with(&h(&[("content-security-policy", "default-src 'none'")]), 1, 2).unwrap();
        assert_eq!(ok.headers.get("content-security-policy"), Some("default-src 'none'"));
        assert_eq!(ok.headers.get("x-frame-options"), Some("DENY"));
    }

    #[test]
    fn freshness() {
        let now = time::now();
        let r = resp(h(&[("cache-control", "max-age=60")]), b"x");
        assert!(r.is_fresh(now, &CacheControl::default()));
        assert!(!r.is_fresh(now + 61, &CacheControl::default()));
        let r = resp(h(&[("cache-control", "max-age=60, no-cache")]), b"x");
        assert!(!r.is_fresh(now, &CacheControl::default()));
        let date = time::format_http_date(now);
        let lm = time::format_http_date(now - 1000);
        let r = resp(h(&[("date", &date), ("last-modified", &lm)]), b"x");
        assert_eq!(r.freshness_lifetime(), 100);
        let r = resp(h(&[("date", &date), ("expires", "0")]), b"x");
        assert_eq!(r.freshness_lifetime(), 0);
        let r = resp(h(&[("cache-control", "max-age=10"), ("age", "20")]), b"x");
        assert!(!r.is_fresh(now, &CacheControl::default()));
    }

    #[test]
    fn storability() {
        let empty = Headers::new();
        assert!(is_storable(200, &empty, &h(&[("cache-control", "max-age=1")]), false));
        assert!(!is_storable(200, &empty, &h(&[("cache-control", "no-store")]), false));
        assert!(!is_storable(200, &h(&[("cache-control", "no-store")]), &h(&[("cache-control", "max-age=1")]), false));
        assert!(!is_storable(200, &empty, &h(&[("cache-control", "max-age=1")]), true));
        assert!(is_storable(200, &empty, &h(&[("etag", "\"a\"")]), false));
        assert!(!is_storable(500, &empty, &h(&[("etag", "\"a\"")]), false));
        assert!(!is_storable(200, &empty, &h(&[("cache-control", "max-age=1"), ("vary", "*")]), false));
    }

    #[test]
    fn memory_budget_and_disk_roundtrip() {
        let dir = std::env::temp_dir().join(format!("rsm-net-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = HttpCache::new(20_000, 40_000, Some(dir.clone()));
        for i in 0..20 {
            let mut r = resp(h(&[("cache-control", "max-age=60")]), &vec![b'a'; 3000]);
            r.url = format!("p https://a.com/{i}");
            c.store(&r.url.clone(), r);
        }
        let (mem, disk) = c.usage();
        assert!(mem <= 20_000);
        assert!(disk <= 40_000);
        // La ultima sigue; la primera ya no.
        assert!(c.lookup("p https://a.com/19").is_some());
        assert!(c.lookup("p https://a.com/0").is_none());
        // Nueva instancia: lee del disco.
        let c2 = HttpCache::new(20_000, 40_000, Some(dir.clone()));
        let r = c2.lookup("p https://a.com/19").unwrap();
        assert_eq!(r.body.len(), 3000);
        assert_eq!(r.headers.get("cache-control"), Some("max-age=60"));
        c2.clear();
        assert_eq!(c2.usage(), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_by_time_and_site() {
        let dir = std::env::temp_dir().join(format!("rsm-net-cache-clear-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let c = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        let now = time::now();
        let entries = [
            ("https://a.com https://a.com/x", now - 7200),
            ("https://a.com https://cdn.b.com/y", now - 60),
            ("https://b.com https://b.com/z", now - 60),
            ("https://c.com https://c.com/w", now - 7200),
        ];
        for (key, t) in entries {
            let mut r = resp(h(&[("cache-control", "max-age=600")]), b"x");
            r.url = key.into();
            r.response_time = t;
            c.store(key, r);
        }
        // Ultima hora y solo b.com: la de b.com y la de su CDN, aunque la particion sea otra.
        let f = ClearFilter { since: now - 3600, until: i64::MAX, site: Some("b.com".into()) };
        assert_eq!(c.clear_matching(&f), 2);
        assert!(c.lookup("https://b.com https://b.com/z").is_none());
        assert!(c.lookup("https://a.com https://cdn.b.com/y").is_none());
        assert!(c.lookup("https://a.com https://a.com/x").is_some());
        // Una instancia nueva solo tiene el disco: el sitio se lee de la cabecera de cada archivo.
        let c2 = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        assert_eq!(c2.clear_matching(&ClearFilter::site("www.c.com")), 1);
        assert!(c2.lookup("https://c.com https://c.com/w").is_none());
        assert!(c2.lookup("https://a.com https://a.com/x").is_some());
        assert_eq!(c2.clear_matching(&ClearFilter::all()), 1);
        assert_eq!(c2.usage(), (0, 0));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Como lo tiene un programa que no deja borrarlo.
    #[cfg(windows)]
    fn hold(path: &std::path::Path, share: u32) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        std::fs::OpenOptions::new().read(true).share_mode(share).open(path).unwrap()
    }

    /// Una cache con una entrada en disco, y su archivo.
    #[cfg(windows)]
    fn saved(name: &str) -> (std::path::PathBuf, std::path::PathBuf, &'static str) {
        let dir = std::env::temp_dir().join(format!("rsm-net-cache-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = "https://a.com https://a.com/x";
        let c = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        let mut r = resp(h(&[("cache-control", "max-age=600")]), b"x");
        r.url = key.into();
        c.store(key, r);
        let file = dir.join(HttpCache::file_name(key).unwrap());
        (dir, file, key)
    }

    #[cfg(windows)]
    #[test]
    fn lo_borrado_no_vuelve_aunque_el_archivo_no_se_deje_borrar() {
        let (dir, file, key) = saved("tomado");
        let c = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        let held = hold(&file, 1 | 2);
        c.clear();
        assert!(c.lookup(key).is_none());
        drop(c);
        let c = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        assert!(c.lookup(key).is_none(), "vuelve");
        drop(held);
        c.retry_erase_now();
        assert!(!file.exists(), "no se borro al poder");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn borrar_todo_alcanza_a_lo_que_no_se_puede_leer() {
        let (dir, file, key) = saved("oculto");
        std::fs::write(dir.join("pendientes"), b"sin leer").unwrap();
        let exclusive = hold(&dir.join("pendientes"), 0);
        let c = HttpCache::new(1 << 20, 1 << 20, Some(dir.clone()));
        assert!(c.lookup(key).is_none());
        c.clear_matching(&ClearFilter::site("otro.com"));
        assert!(file.exists(), "un borrado de otro sitio no lo toca");
        c.clear_matching(&ClearFilter::since(time::now() - 3600));
        assert!(!file.exists(), "borrar la ultima hora");
        drop(exclusive);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_disk_entries_are_dropped() {
        assert!(decode_entry(b"RSMC1\n\xff\xff\xff\xff\xff\xff\xff\xff").is_none());
        assert!(decode_entry(b"garbage").is_none());
        let r = resp(h(&[("a", "b")]), b"body");
        let enc = encode_entry("p https://a.com/", &r);
        let d = decode_entry(&enc).unwrap();
        assert_eq!(d.body.as_slice(), b"body");
        // Truncada en la cabecera: se rechaza sin panics.
        assert!(decode_entry(&enc[..12]).is_none());
    }

    #[test]
    fn vary_and_304_merge() {
        let mut r = resp(h(&[("vary", "accept-language"), ("etag", "\"1\""), ("content-length", "4")]), b"body");
        r.vary = vary_values(&r.headers, &h(&[("accept-language", "en")])).unwrap();
        assert!(vary_matches(&r, &h(&[("accept-language", "en")])));
        assert!(!vary_matches(&r, &h(&[("accept-language", "es")])));
        let u = r.updated_with(&h(&[("etag", "\"2\""), ("content-length", "0")]), 1, 2).unwrap();
        assert_eq!(u.headers.get("etag"), Some("\"2\""));
        assert_eq!(u.headers.get("content-length"), Some("4"));
        assert_eq!(r.conditional_headers()[0].0, "if-none-match");
    }
}
