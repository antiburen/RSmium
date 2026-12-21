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

/// Origenes con preferencia guardada como mucho.
const MAX_ORIGINS: usize = 1024;

/// Lo que pidio cada origen con `Accept-CH`.
#[derive(Default)]
pub(crate) struct AcceptCh {
    origins: Mutex<HashMap<String, u16>>,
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
        let mut m = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        if mask == 0 {
            m.remove(&key);
        } else if m.len() < MAX_ORIGINS || m.contains_key(&key) {
            m.insert(key, mask);
        }
    }

    pub fn get(&self, url: &Url) -> u16 {
        let m = self.origins.lock().unwrap_or_else(|p| p.into_inner());
        m.get(&url.origin().serialize()).copied().unwrap_or(0)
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

    /// Olvidar libera el sitio: con el cupo lleno de origenes que dejaron de pedir, otro puede pedir.
    #[test]
    fn forgetting_frees_room() {
        let s = AcceptCh::default();
        let url = |i: usize| Url::parse(&format!("https://o{i}.test/")).unwrap();
        for i in 0..MAX_ORIGINS {
            s.observe(&url(i), Some("sec-ch-ua-arch"));
        }
        let extra = Url::parse("https://extra.test/").unwrap();
        s.observe(&extra, Some("sec-ch-ua-arch"));
        assert_eq!(s.get(&extra), 0);
        for i in 0..MAX_ORIGINS {
            s.observe(&url(i), None);
        }
        s.observe(&extra, Some("sec-ch-ua-arch"));
        assert_eq!(s.get(&extra), 1);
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
