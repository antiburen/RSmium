//! User-Agent Client Hints en la red, como Chrome: las de baja entropia (`Sec-CH-UA`,
//! `Sec-CH-UA-Mobile`, `Sec-CH-UA-Platform`) van en toda peticion a una URL confiable; las de alta
//! entropia (version de la plataforma, lista de versiones...) solo si el origen las pidio con
//! `Accept-CH` en la respuesta a una navegacion de nivel superior, y solo en peticiones a ese mismo
//! origen cuando es el de nivel superior (`Request::top_level_origin`). No se delegan con
//! Permissions-Policy: ningun otro origen las recibe. La preferencia vive en memoria mientras
//! vive el cliente; no hay `Critical-CH` (no se repite la peticion).

use crate::headers::Headers;
use rsm_url::Url;
use std::collections::HashMap;
use std::sync::Mutex;

/// Lo que se anuncia (lo fija el integrador; con `None` en `Config` no hay Client Hints).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientHints {
    /// Valor de `Sec-CH-UA`: `"Marca";v="mayor", ...`.
    pub brands: String,
    /// Valor de `Sec-CH-UA-Full-Version-List`: `"Marca";v="x.y.z.w", ...`.
    pub full_version_list: String,
    /// `Sec-CH-UA-Full-Version` (sin comillas).
    pub full_version: String,
    /// `Sec-CH-UA-Platform-Version` (sin comillas).
    pub platform_version: String,
}

/// Cabeceras de alta entropia que un origen puede pedir, con su bit.
const HIGH: &[(&str, u16)] = &[
    ("sec-ch-ua-arch", 1),
    ("sec-ch-ua-bitness", 2),
    ("sec-ch-ua-full-version", 4),
    ("sec-ch-ua-full-version-list", 8),
    ("sec-ch-ua-model", 16),
    ("sec-ch-ua-platform-version", 32),
    ("sec-ch-ua-wow64", 64),
    ("sec-ch-ua-form-factors", 128),
];

/// Origenes con preferencia guardada como mucho; al llenarse se olvida la menos usada.
const MAX_ORIGINS: usize = 1024;

/// Preferencia de un origen.
struct Pref {
    mask: u16,
    /// Cuando se vio (segundos Unix), para borrar por fecha.
    observed: i64,
    /// Ultimo uso (contador), para olvidar la menos usada.
    used: u64,
}

#[derive(Default)]
struct Prefs {
    map: HashMap<String, Pref>,
    tick: u64,
}

/// Lo que pidio cada origen con `Accept-CH`. Se borra con las cookies y los datos de sitios: si
/// no, un sitio podria guardar unos bits de identidad que sobrevivieran al borrado.
#[derive(Default)]
pub(crate) struct AcceptCh {
    origins: Mutex<Prefs>,
}

impl AcceptCh {
    /// Respuesta a una navegacion de nivel superior de `url`: su `Accept-CH` sustituye a lo que
    /// hubiera (sin la cabecera, el origen deja de pedir nada).
    pub fn observe(&self, url: &Url, accept_ch: Option<&str>) {
        if url.scheme() != "https" && !url.origin().is_potentially_trustworthy() {
            return;
        }
        let mask = accept_ch.map_or(0, parse);
        let key = url.origin().serialize();
        let mut st = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        if mask == 0 {
            st.map.remove(&key);
            return;
        }
        if st.map.len() >= MAX_ORIGINS
            && !st.map.contains_key(&key)
            && let Some(old) = st.map.iter().min_by_key(|(_, p)| p.used).map(|(k, _)| k.clone())
        {
            st.map.remove(&old);
        }
        st.tick += 1;
        let used = st.tick;
        st.map.insert(key, Pref { mask, observed: crate::time::now(), used });
    }

    pub fn get(&self, url: &Url) -> u16 {
        let mut st = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        st.tick += 1;
        let tick = st.tick;
        st.map.get_mut(&url.origin().serialize()).map_or(0, |p| {
            p.used = tick;
            p.mask
        })
    }

    /// Olvida lo que pidieron los origenes cuyo host cumple `goes`.
    pub fn forget_hosts(&self, goes: impl Fn(&str) -> bool) {
        let mut st = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        st.map.retain(|origin, _| !Url::parse(origin).ok().is_some_and(|u| u.host_str().is_some_and(&goes)));
    }

    /// Olvida lo que pidieron los origenes del filtro (por sitio y fecha en que se vio).
    pub fn clear_matching(&self, filter: &crate::ClearFilter) -> usize {
        let mut st = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        let before = st.map.len();
        st.map.retain(|origin, p| {
            let host = Url::parse(origin).ok().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
            !(filter.time_matches(p.observed) && filter.site_matches(&host))
        });
        before - st.map.len()
    }
}

/// Bits de las cabeceras de alta entropia que nombra un `Accept-CH`.
pub(crate) fn parse(v: &str) -> u16 {
    v.split(',').map(|t| t.trim().to_ascii_lowercase()).filter_map(|t| HIGH.iter().find(|(n, _)| *n == t).map(|(_, b)| *b)).fold(0, |a, b| a | b)
}

/// Anade las Client Hints de una peticion: las de baja entropia siempre; las de `mask`, ademas.
pub(crate) fn append(h: &mut Headers, ch: &ClientHints, mask: u16) {
    h.append("sec-ch-ua", &ch.brands);
    h.append("sec-ch-ua-mobile", "?0");
    h.append("sec-ch-ua-platform", "\"Windows\"");
    for (name, bit) in HIGH {
        if mask & bit == 0 {
            continue;
        }
        let v = match *name {
            "sec-ch-ua-arch" => "\"x86\"".to_string(),
            "sec-ch-ua-bitness" => "\"64\"".to_string(),
            "sec-ch-ua-full-version" => format!("\"{}\"", ch.full_version),
            "sec-ch-ua-full-version-list" => ch.full_version_list.clone(),
            "sec-ch-ua-model" => "\"\"".to_string(),
            "sec-ch-ua-platform-version" => format!("\"{}\"", ch.platform_version),
            "sec-ch-ua-wow64" => "?0".to_string(),
            _ => "\"Desktop\"".to_string(),
        };
        h.append(name, &v);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ch() -> ClientHints {
        ClientHints {
            brands: "\"RSmium\";v=\"0\", \"Not A(Brand\";v=\"24\"".into(),
            full_version_list: "\"RSmium\";v=\"0.1.0\", \"Not A(Brand\";v=\"24.0.0.0\"".into(),
            full_version: "143.0.0.0".into(),
            platform_version: "19.0.0".into(),
        }
    }

    fn names(h: &Headers) -> Vec<String> {
        h.iter().map(|(k, _)| k.to_string()).collect()
    }

    #[test]
    fn low_entropy_only_by_default() {
        let mut h = Headers::new();
        append(&mut h, &ch(), 0);
        assert_eq!(names(&h), ["sec-ch-ua", "sec-ch-ua-mobile", "sec-ch-ua-platform"]);
        assert!(h.get("sec-ch-ua-platform-version").is_none());
    }

    #[test]
    fn accept_ch_per_origin() {
        let s = AcceptCh::default();
        let a = Url::parse("https://a.test/x").unwrap();
        let b = Url::parse("https://b.test/").unwrap();
        assert_eq!(s.get(&a), 0);
        s.observe(&a, Some("Sec-CH-UA-Platform-Version, sec-ch-ua-full-version-list, Sec-CH-Viewport-Width, nada"));
        assert_eq!(s.get(&a), 32 | 8);
        assert_eq!(s.get(&Url::parse("https://a.test/otra").unwrap()), 32 | 8);
        assert_eq!(s.get(&b), 0);
        let mut h = Headers::new();
        append(&mut h, &ch(), s.get(&a));
        assert_eq!(h.get("sec-ch-ua-platform-version"), Some("\"19.0.0\""));
        assert_eq!(h.get("sec-ch-ua-full-version-list"), Some(ch().full_version_list.as_str()));
        assert!(h.get("sec-ch-ua-arch").is_none());
        // Una navegacion sin la cabecera la olvida; en `http:` no se guarda.
        s.observe(&a, None);
        assert_eq!(s.get(&a), 0);
        let insecure = Url::parse("http://c.test/").unwrap();
        s.observe(&insecure, Some("sec-ch-ua-platform-version"));
        assert_eq!(s.get(&insecure), 0);
    }

    /// Con el cupo lleno se olvida el origen menos usado; olvidar uno (navegacion sin `Accept-CH`)
    /// libera su sitio sin echar a otro.
    #[test]
    fn full_store_forgets_the_least_used() {
        let s = AcceptCh::default();
        let url = |i: usize| Url::parse(&format!("https://o{i}.test/")).unwrap();
        for i in 0..MAX_ORIGINS {
            s.observe(&url(i), Some("sec-ch-ua-arch"));
        }
        // o0 se usa: el menos usado pasa a ser o1.
        assert_eq!(s.get(&url(0)), 1);
        let extra = Url::parse("https://extra.test/").unwrap();
        s.observe(&extra, Some("sec-ch-ua-arch"));
        assert_eq!((s.get(&extra), s.get(&url(0)), s.get(&url(1)), s.get(&url(2))), (1, 1, 0, 1));
        // o2 deja de pedir: otro nuevo cabe sin echar a nadie (o3 es ahora el menos usado).
        s.observe(&url(2), None);
        let other = Url::parse("https://otro.test/").unwrap();
        s.observe(&other, Some("sec-ch-ua-arch"));
        assert_eq!((s.get(&other), s.get(&url(3))), (1, 1));
    }

    /// Se borra con las cookies: por sitio (todos sus origenes) o todo lo visto desde una fecha.
    #[test]
    fn cleared_with_site_data() {
        let s = AcceptCh::default();
        let (a, www, b) = (Url::parse("https://a.test/").unwrap(), Url::parse("https://www.a.test/").unwrap(), Url::parse("https://b.test/").unwrap());
        for u in [&a, &www, &b] {
            s.observe(u, Some("sec-ch-ua-arch"));
        }
        assert_eq!(s.clear_matching(&crate::ClearFilter::site("a.test")), 2);
        assert_eq!((s.get(&a), s.get(&www), s.get(&b)), (0, 0, 1));
        assert_eq!(s.clear_matching(&crate::ClearFilter::since(crate::time::now() + 3600)), 0);
        assert_eq!(s.clear_matching(&crate::ClearFilter::since(0)), 1);
        assert_eq!(s.get(&b), 0);
    }

    #[test]
    fn every_high_entropy_hint() {
        let mut h = Headers::new();
        append(
            &mut h,
            &ch(),
            parse(
                "sec-ch-ua-arch,sec-ch-ua-bitness,sec-ch-ua-full-version,sec-ch-ua-full-version-list,sec-ch-ua-model,sec-ch-ua-platform-version,sec-ch-ua-wow64,sec-ch-ua-form-factors",
            ),
        );
        let got: Vec<(String, String)> = h.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        assert_eq!(got.len(), 11);
        assert!(got.contains(&("sec-ch-ua-arch".into(), "\"x86\"".into())));
        assert!(got.contains(&("sec-ch-ua-model".into(), "\"\"".into())));
        assert!(got.contains(&("sec-ch-ua-wow64".into(), "?0".into())));
        assert!(got.contains(&("sec-ch-ua-form-factors".into(), "\"Desktop\"".into())));
    }
}
