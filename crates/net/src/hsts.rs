//! HTTP Strict Transport Security (RFC 6797) con persistencia cifrada.

use crate::held::{Gone, Keep};
use crate::time;
use std::collections::HashMap;
use std::sync::Mutex;

/// Hosts maximos recordados.
pub const MAX_ENTRIES: usize = 10_000;
/// `max-age` maximo que se respeta (2 anos).
const MAX_AGE_CAP: i64 = 2 * 365 * 24 * 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
    expires: i64,
    include_subdomains: bool,
    /// Ultima vez que se vio la cabecera; 0 si no se sabe (guardada por una version anterior).
    observed: i64,
}

#[derive(Debug, Default)]
struct State {
    map: HashMap<String, Entry>,
    dirty: bool,
    /// Con `Some`, retenido: lo que se borre se apunta (ver [`crate::held`]).
    held: Option<Vec<Gone>>,
}

impl State {
    fn note(&mut self, gone: Gone) {
        if let Some(list) = &mut self.held {
            Gone::note(list, gone);
        }
    }
}

/// Almacen HSTS.
#[derive(Debug, Default)]
pub struct HstsStore {
    st: Mutex<State>,
}

/// Analiza `Strict-Transport-Security`. `None` si no es valida (directivas repetidas, sin max-age...).
pub fn parse_header(v: &str) -> Option<(i64, bool)> {
    let mut max_age = None;
    let mut sub = false;
    for d in v.split(';') {
        let d = d.trim_matches([' ', '\t']);
        if d.is_empty() {
            continue;
        }
        let (k, val) = match d.find('=') {
            Some(i) => (d[..i].trim_matches([' ', '\t']), Some(d[i + 1..].trim_matches([' ', '\t']))),
            None => (d, None),
        };
        match k.to_ascii_lowercase().as_str() {
            "max-age" => {
                if max_age.is_some() {
                    return None;
                }
                let raw = val?.trim_matches('"');
                if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                max_age = Some(raw.parse::<i64>().unwrap_or(i64::MAX).min(MAX_AGE_CAP));
            }
            "includesubdomains" => {
                if sub || val.is_some() {
                    return None;
                }
                sub = true;
            }
            _ => {}
        }
    }
    max_age.map(|m| (m, sub))
}

fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

impl HstsStore {
    pub fn new() -> HstsStore {
        HstsStore::default()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        match self.st.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// Procesa la cabecera de una respuesta HTTPS sin errores de certificado.
    pub fn observe(&self, host: &str, header: &str) {
        if is_ip(host) {
            return;
        }
        let Some((max_age, sub)) = parse_header(header) else { return };
        let host = host.to_ascii_lowercase();
        let mut st = self.lock();
        if max_age == 0 {
            st.note(Gone::One(host.clone()));
            st.map.remove(&host);
        } else {
            if st.map.len() >= MAX_ENTRIES && !st.map.contains_key(&host) {
                // Se descarta la que caduca antes.
                if let Some(k) = st.map.iter().min_by_key(|(_, e)| e.expires).map(|(k, _)| k.clone()) {
                    st.map.remove(&k);
                }
            }
            let now = time::now();
            st.map.insert(host, Entry { expires: now.saturating_add(max_age), include_subdomains: sub, observed: now });
        }
        st.dirty = true;
    }

    /// `true` si `host` debe usarse solo por HTTPS.
    pub fn is_known(&self, host: &str) -> bool {
        if is_ip(host) {
            return false;
        }
        let host = host.to_ascii_lowercase();
        let now = time::now();
        let st = self.lock();
        if let Some(e) = st.map.get(&host)
            && e.expires > now
        {
            return true;
        }
        let mut rest = host.as_str();
        while let Some(i) = rest.find('.') {
            rest = &rest[i + 1..];
            if let Some(e) = st.map.get(rest)
                && e.expires > now
                && e.include_subdomains
            {
                return true;
            }
        }
        false
    }

    /// Olvida un host (ajustes del usuario).
    pub fn remove(&self, host: &str) {
        let mut st = self.lock();
        st.note(Gone::One(host.to_ascii_lowercase()));
        st.map.remove(&host.to_ascii_lowercase());
        st.dirty = true;
    }

    pub fn clear(&self) {
        let mut st = self.lock();
        st.note(Gone::All);
        st.map.clear();
        st.dirty = true;
    }

    /// Olvida los hosts vistos en el intervalo del filtro y de su sitio. Devuelve cuantos.
    pub fn clear_matching(&self, filter: &crate::ClearFilter) -> usize {
        let mut st = self.lock();
        st.note(Gone::Matching(filter.clone()));
        let before = st.map.len();
        st.map.retain(|h, e| !(filter.time_matches(e.observed) && filter.site_matches(h)));
        let removed = before - st.map.len();
        if removed > 0 {
            st.dirty = true;
        }
        removed
    }

    /// Lo ultimo que se tomo para guardar no se pudo escribir.
    pub(crate) fn mark_dirty(&self) {
        self.lock().dirty = true;
    }

    pub(crate) fn take_dirty_snapshot(&self) -> Option<Vec<u8>> {
        let mut st = self.lock();
        if !st.dirty {
            return None;
        }
        st.dirty = false;
        let now = time::now();
        let mut out = String::new();
        for (h, e) in st.map.iter().filter(|(_, e)| e.expires > now) {
            out.push_str(&format!("{}\t{}\t{}\t{}\n", h, e.expires, e.include_subdomains as u8, e.observed));
        }
        Some(out.into_bytes())
    }

    pub(crate) fn load_snapshot(&self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let now = time::now();
        let mut st = self.lock();
        for line in text.lines().take(MAX_ENTRIES) {
            let f: Vec<&str> = line.split('\t').collect();
            // La cuarta columna (cuando se vio) es opcional: las versiones anteriores no la tenian.
            if !(3..=4).contains(&f.len()) || f[0].is_empty() || f[0].len() > 253 {
                continue;
            }
            let Ok(exp) = f[1].parse::<i64>() else { continue };
            let observed = f.get(3).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0).clamp(0, now);
            if exp > now {
                let exp = exp.min(now.saturating_add(MAX_AGE_CAP));
                st.map.insert(f[0].to_ascii_lowercase(), Entry { expires: exp, include_subdomains: f[2] == "1", observed });
            }
        }
        st.dirty = false;
    }
}

impl HstsStore {
    /// Lo que hay en `file` menos lo borrado.
    fn saved(file: &[u8], gone: &[Gone]) -> Vec<(String, Entry)> {
        let kept = HstsStore::new();
        kept.load_snapshot(file);
        for g in gone {
            match g {
                Gone::All => kept.clear(),
                Gone::Matching(f) => {
                    kept.clear_matching(f);
                }
                Gone::One(host) => kept.remove(host),
            }
        }
        let st = kept.lock();
        st.map.iter().map(|(h, e)| (h.clone(), *e)).collect()
    }
}

impl Keep for HstsStore {
    fn gone(&self) -> Option<Vec<Gone>> {
        self.lock().held.clone()
    }

    fn hold(&self) {
        self.lock().held.get_or_insert_default();
    }

    fn note(&self, gone: Gone) {
        self.lock().note(gone);
    }

    fn fulfilled(&self) {
        if let Some(list) = &mut self.lock().held {
            list.clear();
        }
    }

    fn release(&self, file: Option<&[u8]>) {
        let mut st = self.lock();
        let gone = st.held.take().unwrap_or_default();
        for (host, entry) in file.map(|f| HstsStore::saved(f, &gone)).unwrap_or_default() {
            if st.map.len() < MAX_ENTRIES {
                st.map.entry(host).or_insert(entry);
            }
        }
        st.dirty = true;
    }

    fn filtered(file: &[u8], gone: &[Gone]) -> Vec<u8> {
        let kept = HstsStore::new();
        kept.lock().map = HstsStore::saved(file, gone).into_iter().collect();
        kept.mark_dirty();
        kept.take_dirty_snapshot().unwrap_or_default()
    }

    fn load(&self, file: &[u8]) {
        self.load_snapshot(file);
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        self.take_dirty_snapshot()
    }

    fn unsaved(&self) {
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_parsing() {
        assert_eq!(parse_header("max-age=31536000; includeSubDomains"), Some((31_536_000, true)));
        assert_eq!(parse_header("max-age=\"10\""), Some((10, false)));
        assert_eq!(parse_header("includeSubDomains"), None);
        assert_eq!(parse_header("max-age=1; max-age=2"), None);
        assert_eq!(parse_header("max-age=abc"), None);
    }

    #[test]
    fn matching() {
        let s = HstsStore::new();
        s.observe("example.com", "max-age=100; includeSubDomains");
        s.observe("only.org", "max-age=100");
        s.observe("127.0.0.1", "max-age=100");
        assert!(s.is_known("example.com"));
        assert!(s.is_known("a.b.example.com"));
        assert!(s.is_known("only.org"));
        assert!(!s.is_known("sub.only.org"));
        assert!(!s.is_known("127.0.0.1"));
        s.observe("only.org", "max-age=0");
        assert!(!s.is_known("only.org"));
        let snap = s.take_dirty_snapshot().unwrap();
        let t = HstsStore::new();
        t.load_snapshot(&snap);
        assert!(t.is_known("x.example.com"));
        // Formato anterior, sin la hora en que se vio.
        let u = HstsStore::new();
        u.load_snapshot(format!("old.org\t{}\t0\n", time::now() + 100).as_bytes());
        assert!(u.is_known("old.org"));
    }

    #[test]
    fn clear_by_time_and_site() {
        let s = HstsStore::new();
        s.observe("a.example.com", "max-age=100");
        s.observe("other.org", "max-age=100");
        let now = time::now();
        // Nada visto antes de ayer.
        assert_eq!(s.clear_matching(&crate::ClearFilter { since: 0, until: now - 86_400, site: None }), 0);
        assert_eq!(s.clear_matching(&crate::ClearFilter::site("www.example.com")), 1);
        assert!(!s.is_known("a.example.com") && s.is_known("other.org"));
        assert_eq!(s.clear_matching(&crate::ClearFilter::since(now - 60)), 1);
        assert!(!s.is_known("other.org"));
        // Las cargadas sin hora solo caen al borrar desde el principio.
        s.load_snapshot(format!("old.org\t{}\t0\n", now + 100).as_bytes());
        assert_eq!(s.clear_matching(&crate::ClearFilter::since(now - 3600)), 0);
        assert_eq!(s.clear_matching(&crate::ClearFilter::since(0)), 1);
    }
}
