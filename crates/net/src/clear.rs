//! Seleccion de datos a borrar: por intervalo de tiempo y por sitio.

/// Datos a borrar: los creados (o guardados) en `[since, until)` y, si se da `site`, solo
/// los de ese sitio registrable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClearFilter {
    /// Segundos Unix, incluido.
    pub since: i64,
    /// Segundos Unix, excluido.
    pub until: i64,
    /// Host o dominio: se borra todo su sitio registrable (`www.ejemplo.com` y
    /// `ejemplo.com` borran lo mismo). `None` para todos los sitios.
    pub site: Option<String>,
}

impl Default for ClearFilter {
    fn default() -> Self {
        Self::all()
    }
}

impl ClearFilter {
    /// Todo, de cualquier fecha y sitio.
    pub fn all() -> ClearFilter {
        ClearFilter { since: i64::MIN, until: i64::MAX, site: None }
    }

    /// Lo creado desde `since` (segundos Unix) hasta ahora.
    pub fn since(since: i64) -> ClearFilter {
        ClearFilter { since, ..ClearFilter::all() }
    }

    /// Todo lo de un sitio.
    pub fn site(host: &str) -> ClearFilter {
        ClearFilter { site: Some(host.to_string()), ..ClearFilter::all() }
    }

    /// Restringe ademas a un sitio.
    pub fn with_site(mut self, host: &str) -> ClearFilter {
        self.site = Some(host.to_string());
        self
    }

    /// No restringe nada.
    pub fn is_everything(&self) -> bool {
        self.since == i64::MIN && self.until == i64::MAX && self.site.is_none()
    }

    pub fn time_matches(&self, t: i64) -> bool {
        t >= self.since && t < self.until
    }

    /// `host` (o dominio de cookie) pertenece al sitio del filtro, o no hay sitio.
    pub fn site_matches(&self, host: &str) -> bool {
        let Some(site) = &self.site else { return true };
        let norm = |h: &str| h.trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
        let (a, b) = (norm(host), norm(site));
        !b.is_empty() && crate::cookies::registrable_or_host(&a) == crate::cookies::registrable_or_host(&b)
    }

    /// Entrada de la cache (`particion URL`, ver [`crate::cache::cache_key`]): vale si la URL
    /// o el sitio de nivel superior de la particion son del sitio.
    pub(crate) fn cache_key_matches(&self, key: &str, time: i64) -> bool {
        if !self.time_matches(time) {
            return false;
        }
        if self.site.is_none() {
            return true;
        }
        let (partition, url) = key.split_once(' ').unwrap_or(("", key));
        let partition = partition.strip_prefix('-').unwrap_or(partition);
        [partition, url].iter().any(|s| rsm_url::Url::parse(s).ok().and_then(|u| u.host_str().map(str::to_string)).is_some_and(|h| self.site_matches(&h)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matching() {
        let f = ClearFilter { since: 100, until: 200, site: Some("www.ejemplo.com".into()) };
        assert!(f.time_matches(100) && f.time_matches(199) && !f.time_matches(200) && !f.time_matches(99));
        assert!(f.site_matches("ejemplo.com") && f.site_matches(".sub.ejemplo.com") && !f.site_matches("otro.com"));
        assert!(f.cache_key_matches("https://otro.com https://cdn.ejemplo.com/a.js", 150));
        assert!(f.cache_key_matches("https://ejemplo.com https://cdn.otro.com/a.js", 150));
        assert!(!f.cache_key_matches("https://otro.com https://cdn.otro.com/a.js", 150));
        assert!(f.cache_key_matches("-https://ejemplo.com https://cdn.otro.com/a.js", 150), "sin credenciales, la misma particion");
        assert!(!f.cache_key_matches("https://ejemplo.com https://ejemplo.com/", 250));
        assert!(ClearFilter::all().is_everything() && !ClearFilter::since(5).is_everything());
        assert!(ClearFilter::site("127.0.0.1").site_matches("127.0.0.1"));
        assert!(!ClearFilter::site("127.0.0.1").site_matches("127.0.0.2"));
    }
}
