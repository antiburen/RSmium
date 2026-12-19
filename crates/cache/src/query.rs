//! Algoritmo de consulta de Cache Storage (Service Workers, "Request Matches Cached Item"):
//! URL sin fragmento (y sin consulta si `ignoreSearch`), metodo y `Vary`.

use rsm_cache_wire::{Headers, Options, Request, Response};

/// URL sin consulta ni fragmento: la clave del indice de cada cache.
pub fn base_url(url: &str) -> &str {
    key_url(url, true)
}

/// URL sin fragmento y, si `ignore_search`, sin consulta.
fn key_url(url: &str, ignore_search: bool) -> &str {
    let u = url.split('#').next().unwrap_or(url);
    if ignore_search { u.split('?').next().unwrap_or(u) } else { u }
}

/// Valor combinado de una cabecera (valores separados por ", "), como `get` de `Headers`.
fn combined(h: &Headers, name: &str) -> Option<String> {
    let mut vals = h.iter().filter(|(n, _)| n == name).map(|(_, v)| v.as_str());
    let first = vals.next()?;
    let mut out = String::from(first);
    for v in vals {
        out.push_str(", ");
        out.push_str(v);
    }
    Some(out)
}

/// Nombres de cabecera que lista `Vary` (en minusculas).
fn vary_names(h: &Headers) -> Vec<String> {
    h.iter().filter(|(n, _)| n == "vary").flat_map(|(_, v)| v.split(',')).map(|f| f.trim().to_ascii_lowercase()).filter(|f| !f.is_empty()).collect()
}

/// La respuesta lleva `Vary: *` (no se puede guardar).
pub fn vary_star(r: &Response) -> bool {
    vary_names(&r.headers).iter().any(|f| f == "*")
}

/// La peticion de una consulta casa con una entrada guardada.
pub fn matches(query: &Request, req: &Request, resp: Option<&Response>, o: &Options) -> bool {
    if !o.ignore_method && query.method != "GET" {
        return false;
    }
    if key_url(&query.url, o.ignore_search) != key_url(&req.url, o.ignore_search) {
        return false;
    }
    let Some(resp) = resp else { return true };
    if o.ignore_vary {
        return true;
    }
    for f in vary_names(&resp.headers) {
        if f == "*" {
            return false;
        }
        if combined(&query.headers, &f) != combined(&req.headers, &f) {
            return false;
        }
    }
    true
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
    }
}
