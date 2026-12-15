//! HTTP Strict Transport Security (RFC 6797) con persistencia cifrada.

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
}

#[derive(Debug, Default)]
struct State {
    map: HashMap<String, Entry>,
    dirty: bool,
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
            st.map.remove(&host);
        } else {
            if st.map.len() >= MAX_ENTRIES && !st.map.contains_key(&host) {
                // Se descarta la que caduca antes.
                if let Some(k) = st.map.iter().min_by_key(|(_, e)| e.expires).map(|(k, _)| k.clone()) {
                    st.map.remove(&k);
                }
            }
            st.map.insert(host, Entry { expires: time::now().saturating_add(max_age), include_subdomains: sub });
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
            && e.expires > now {
                return true;
            }
        let mut rest = host.as_str();
        while let Some(i) = rest.find('.') {
            rest = &rest[i + 1..];
            if let Some(e) = st.map.get(rest)
                && e.expires > now && e.include_subdomains {
                    return true;
                }
        }
        false
    }

    /// Olvida un host (ajustes del usuario).
    pub fn remove(&self, host: &str) {
        let mut st = self.lock();
        st.map.remove(&host.to_ascii_lowercase());
        st.dirty = true;
    }

    pub fn clear(&self) {
        let mut st = self.lock();
        st.map.clear();
        st.dirty = true;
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
            out.push_str(&format!("{}\t{}\t{}\n", h, e.expires, e.include_subdomains as u8));
        }
        Some(out.into_bytes())
    }

    pub(crate) fn load_snapshot(&self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let now = time::now();
        let mut st = self.lock();
        for line in text.lines().take(MAX_ENTRIES) {
            let f: Vec<&str> = line.split('\t').collect();
            if f.len() != 3 || f[0].is_empty() || f[0].len() > 253 {
                continue;
            }
            let Ok(exp) = f[1].parse::<i64>() else { continue };
            if exp > now {
                let exp = exp.min(now.saturating_add(MAX_AGE_CAP));
                st.map.insert(f[0].to_ascii_lowercase(), Entry { expires: exp, include_subdomains: f[2] == "1" });
            }
        }
        st.dirty = false;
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
    }
}
