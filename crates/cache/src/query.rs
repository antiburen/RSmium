//! Algoritmo de consulta de Cache Storage (Service Workers, "Request Matches Cached Item"):
//! URL sin fragmento (y sin consulta si `ignoreSearch`), metodo y `Vary`.

use rsm_cache_wire::{Headers, Options, Request, Response};
use std::collections::HashMap;
use std::collections::hash_map::Entry::{Occupied, Vacant};

/// URL sin consulta ni fragmento: la clave del indice de cada cache.
pub fn base_url(url: &str) -> &str {
    key_url(url, true)
}

/// URL sin fragmento y, si `ignore_search`, sin consulta.
fn key_url(url: &str, ignore_search: bool) -> &str {
    let u = url.split('#').next().unwrap_or(url);
    if ignore_search { u.split('?').next().unwrap_or(u) } else { u }
}

/// Nombres distintos de un `Vary` como mucho: una respuesta con mas no se guarda (como `*`).
pub const MAX_VARY: usize = 64;

/// Valor combinado de una cabecera (valores separados por ", "), como `get` de `Headers`.
fn combined(h: &Headers) -> HashMap<&str, String> {
    let mut out: HashMap<&str, String> = HashMap::new();
    for (n, v) in h {
        match out.entry(n.as_str()) {
            Occupied(e) => {
                let s = e.into_mut();
                s.push_str(", ");
                s.push_str(v);
            }
            Vacant(e) => {
                e.insert(v.clone());
            }
        }
    }
    out
}

/// El valor combinado de `name` en `h` es `want` (sin construirlo).
fn combined_is(h: &Headers, name: &str, want: Option<&str>) -> bool {
    let mut values = h.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let (Some(first), Some(want)) = (values.next(), want) else { return want.is_none() && !h.iter().any(|(n, _)| n == name) };
    let Some(mut rest) = want.strip_prefix(first) else { return false };
    for v in values {
        let Some(r) = rest.strip_prefix(", ").and_then(|r| r.strip_prefix(v)) else { return false };
        rest = r;
    }
    rest.is_empty()
}

/// Nombres de cabecera que lista `Vary`.
fn vary_fields(h: &Headers) -> impl Iterator<Item = &str> {
    h.iter().filter(|(n, _)| n == "vary").flat_map(|(_, v)| v.split(',')).map(str::trim).filter(|f| !f.is_empty())
}

/// El `Vary` de una respuesta, leido una vez al guardarla: los nombres en minusculas, sin repetir y
/// separados por comas (vacio: sin `Vary`). `None`: lleva `*` o mas de [`MAX_VARY`] nombres, y no
/// casa con nada salvo con `ignoreVary`.
pub(crate) fn parse_vary(h: &Headers) -> Option<Box<str>> {
    let mut names: Vec<String> = Vec::new();
    for f in vary_fields(h) {
        if f == "*" {
            return None;
        }
        if !names.iter().any(|n| n.eq_ignore_ascii_case(f)) {
            if names.len() == MAX_VARY {
                return None;
            }
            names.push(f.to_ascii_lowercase());
        }
    }
    Some(names.join(",").into_boxed_str())
}

/// El `Vary` con el que se guarda una respuesta. El de una opaca no cuenta: la pagina no ve sus
/// cabeceras, y ni guardarla ni encontrarla puede depender de ellas.
pub(crate) fn stored_vary(r: &Response) -> Option<Box<str>> {
    if r.kind.is_opaque() { Some("".into()) } else { parse_vary(&r.headers) }
}

/// La respuesta lleva `Vary: *` (no se puede guardar).
pub fn vary_star(r: &Response) -> bool {
    vary_fields(&r.headers).any(|f| f == "*")
}

/// Una consulta preparada una vez para compararla con muchas entradas.
pub(crate) struct Query {
    /// URL sin fragmento (y sin consulta si `ignoreSearch`).
    pub url: String,
    method: bool,
    headers: HashMap<String, String>,
    pub options: Options,
}

impl Query {
    pub fn new(q: &Request, options: Options) -> Query {
        Query {
            url: key_url(&q.url, options.ignore_search).to_string(),
            method: options.ignore_method || q.method == "GET",
            headers: combined(&q.headers).into_iter().map(|(n, v)| (n.to_string(), v)).collect(),
            options,
        }
    }

    /// Puede casar con algo (solo `GET`, salvo con `ignoreMethod`).
    pub fn can_match(&self) -> bool {
        self.method
    }

    /// La URL guardada es la de la consulta (sin fragmento, y sin consulta si `ignoreSearch`).
    fn url_matches(&self, url: &str) -> bool {
        url.strip_prefix(self.url.as_str())
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('#') || (self.options.ignore_search && rest.starts_with('?')))
    }

    /// Casa con la entrada de peticion `req` y `Vary` leido `vary` (`None`: no se mira el `Vary`).
    pub fn matches(&self, req: &Request, vary: Option<&Option<Box<str>>>) -> bool {
        if !self.method || !self.url_matches(&req.url) {
            return false;
        }
        let Some(vary) = vary else { return true };
        if self.options.ignore_vary {
            return true;
        }
        let Some(names) = vary else { return false };
        names.split(',').filter(|n| !n.is_empty()).all(|n| combined_is(&req.headers, n, self.headers.get(n).map(String::as_str)))
    }
}

/// La peticion de una consulta casa con una entrada guardada.
pub fn matches(query: &Request, req: &Request, resp: Option<&Response>, o: &Options) -> bool {
    let vary = resp.map(|r| parse_vary(&r.headers));
    Query::new(query, *o).matches(req, vary.as_ref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_cache_wire::ResponseType;

    fn rq(url: &str, h: &[(&str, &str)]) -> Request {
        Request { url: url.into(), method: "GET".into(), headers: h.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect() }
    }

    fn rs(h: &[(&str, &str)]) -> Response {
        Response {
            kind: ResponseType::Basic,
            status: 200,
            status_text: String::new(),
            headers: h.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect(),
            url_list: vec![],
            body: vec![],
        }
    }

    #[test]
    fn url_metodo_y_vary() {
        let o = Options::default();
        let stored = rq("https://a.example/x?q=1#f", &[("accept", "a"), ("x-y", "1")]);
        assert!(matches(&rq("https://a.example/x?q=1", &[]), &stored, None, &o));
        assert!(matches(&rq("https://a.example/x?q=1#otro", &[]), &stored, None, &o));
        assert!(!matches(&rq("https://a.example/x?q=2", &[]), &stored, None, &o));
        assert!(matches(&rq("https://a.example/x?q=2", &[]), &stored, None, &Options { ignore_search: true, ..o }));
        let mut post = rq("https://a.example/x?q=1", &[]);
        post.method = "POST".into();
        assert!(!matches(&post, &stored, None, &o));
        assert!(matches(&post, &stored, None, &Options { ignore_method: true, ..o }));
        // Vary: la cabecera nombrada debe coincidir (nombres sin distinguir mayusculas).
        let vary = rs(&[("vary", "Accept , X-Y")]);
        assert!(matches(&rq("https://a.example/x?q=1", &[("accept", "a"), ("x-y", "1")]), &stored, Some(&vary), &o));
        assert!(!matches(&rq("https://a.example/x?q=1", &[("accept", "b"), ("x-y", "1")]), &stored, Some(&vary), &o));
        assert!(!matches(&rq("https://a.example/x?q=1", &[("accept", "a")]), &stored, Some(&vary), &o));
        assert!(matches(&rq("https://a.example/x?q=1", &[]), &stored, Some(&vary), &Options { ignore_vary: true, ..o }));
        let star = rs(&[("vary", "*")]);
        assert!(vary_star(&star));
        assert!(!matches(&rq("https://a.example/x?q=1", &[]), &stored, Some(&star), &o));
        // Una cabecera repetida se combina, a los dos lados.
        let twice = rq("https://a.example/x?q=1", &[("accept", "a"), ("accept", "b")]);
        let by_accept = rs(&[("vary", "accept")]);
        assert!(matches(&rq("https://a.example/x?q=1", &[("accept", "a"), ("accept", "b")]), &twice, Some(&by_accept), &o));
        assert!(matches(&rq("https://a.example/x?q=1", &[("accept", "a, b")]), &twice, Some(&by_accept), &o));
        for other in [&[("accept", "a")][..], &[("accept", "a, b, c")], &[("accept", "b, a")], &[]] {
            assert!(!matches(&rq("https://a.example/x?q=1", other), &twice, Some(&by_accept), &o), "{other:?}");
        }
    }

    #[test]
    fn vary_se_lee_una_vez_sin_repetidos_y_con_tope() {
        let h = |v: &str| vec![("vary".to_string(), v.to_string())];
        assert_eq!(parse_vary(&[].to_vec()).as_deref(), Some(""));
        assert_eq!(parse_vary(&h(&"a,A, a ,".repeat(5000))).as_deref(), Some("a"));
        let many = |n: usize| (0..n).map(|i| format!("x{i}")).collect::<Vec<_>>().join(",");
        assert!(parse_vary(&h(&many(MAX_VARY))).is_some());
        assert_eq!(parse_vary(&h(&many(MAX_VARY + 1))), None);
        assert_eq!(parse_vary(&h("a, *")), None);
    }
}
