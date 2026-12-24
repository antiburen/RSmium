//! Resource Timing hacia el renderer: los tiempos y tamanos que mide `rsm-net` (ya opacos si no
//! paso `Timing-Allow-Origin`; eso lo decide la red, aqui no se cambia) pasados al protocolo, en
//! decimas de milisegundo (la resolucion de `performance.now()`).

use rsm_protocol as p;

/// Tiempos de la cabecera de una respuesta. `withheld`: su cuerpo no llegara al renderer
/// (bloqueado por ORB o por tipo): cuenta como un error de red, con los tiempos opacos.
pub fn resource_timing(t: &rsm_net::Timing, withheld: bool, headers: &rsm_net::Headers) -> p::ResourceTiming {
    if withheld || !t.timing_allow_passed {
        return p::ResourceTiming {
            marks: vec![0; p::limits::TIMING_MARKS],
            next_hop_protocol: String::new(),
            // Tampoco dice si vino de la cache (Fetch: seria un oraculo de visitas).
            from_cache: false,
            timing_allow_passed: false,
            content_type: String::new(),
            content_encoding: String::new(),
            server_timing: String::new(),
        };
    }
    p::ResourceTiming {
        marks: t.marks().map(|m| m.min(p::limits::MAX_TIMING)).to_vec(),
        next_hop_protocol: t.next_hop_protocol.clone(),
        from_cache: t.from_cache,
        timing_allow_passed: true,
        content_type: body_type(headers.get("content-type").unwrap_or("")),
        content_encoding: body_coding(headers.get_all("content-encoding")),
        server_timing: server_timing(headers.get_all("server-timing")),
    }
}

/// El tipo que da `contentType` ("minimize a supported MIME type"): uno por familia para scripts,
/// JSON y XML, la esencia de lo que el navegador entiende y nada de lo demas.
fn body_type(content_type: &str) -> String {
    let e = content_type.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let Some((top, sub)) = e.split_once('/') else { return String::new() };
    const SCRIPT: [&str; 6] = ["javascript", "ecmascript", "x-javascript", "x-ecmascript", "jscript", "livescript"];
    let minimized = if matches!(top, "text" | "application") && SCRIPT.contains(&sub) {
        "text/javascript"
    } else if sub == "json" || sub.ends_with("+json") {
        "application/json"
    } else if e == "image/svg+xml" {
        "image/svg+xml"
    } else if sub == "xml" || sub.ends_with("+xml") {
        "application/xml"
    } else if matches!(top, "image" | "audio" | "video" | "font")
        || matches!(e.as_str(), "text/html" | "text/css" | "text/plain" | "application/pdf" | "application/wasm")
    {
        e.as_str()
    } else {
        ""
    };
    if minimized.len() > p::limits::MAX_BODY_TYPE { String::new() } else { minimized.to_string() }
}

/// `contentEncoding`: la codificacion del cuerpo, `multiple` si son varias y `unknown` si no es
/// ninguna conocida.
fn body_coding<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let mut codings = values.flat_map(|v| v.split(',')).map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty() && c != "identity");
    let Some(first) = codings.next() else { return String::new() };
    if codings.next().is_some() {
        return "multiple".into();
    }
    match first.as_str() {
        "gzip" | "x-gzip" | "br" | "deflate" | "zstd" | "dcb" | "dcz" => first,
        _ => "unknown".into(),
    }
}

/// Las cabeceras `Server-Timing` en una, hasta lo que cabe (se corta entre metricas).
fn server_timing<'a>(values: impl Iterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for v in values {
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(v);
        if out.len() > p::limits::MAX_SERVER_TIMING {
            let end = (0..=p::limits::MAX_SERVER_TIMING).rev().find(|&i| out.is_char_boundary(i) && out.as_bytes().get(i) == Some(&b','));
            out.truncate(end.unwrap_or(0));
            break;
        }
    }
    out
}

/// Tiempos de la peticion de un documento (Navigation Timing). Las redirecciones solo se ven si
/// todas fueron del mismo origen que el documento.
pub fn navigation_timing(head: &rsm_net::ResponseHead) -> p::ResourceTiming {
    document_timing(&head.timing, &head.url_list, &head.url, &head.headers)
}

fn document_timing(timing: &rsm_net::Timing, url_list: &[rsm_url::Url], url: &rsm_url::Url, headers: &rsm_net::Headers) -> p::ResourceTiming {
    // El documento recibe sus tiempos aunque venga de otro origen (HTML): `Timing-Allow-Origin`
    // solo decide lo que ve quien lo pidio.
    let mut t = resource_timing(&rsm_net::Timing { timing_allow_passed: true, ..timing.clone() }, false, headers);
    if url_list.iter().any(|u| u.origin() != url.origin()) {
        t.marks[..2].fill(0);
    }
    t
}

/// `redirectCount` del documento: cuantas redirecciones siguio su peticion, o 0 si alguna paso
/// por otro origen (como sus tiempos).
pub fn redirect_count(head: &rsm_net::ResponseHead) -> u32 {
    let origin = head.url.origin();
    if head.url_list.iter().any(|u| u.origin() != origin) {
        return 0;
    }
    (head.url_list.len().saturating_sub(1) as u32).min(p::limits::MAX_REDIRECTS)
}

/// Tiempos de un documento que no vino de la red.
pub fn no_timing() -> p::ResourceTiming {
    resource_timing(&rsm_net::Timing::default(), false, &rsm_net::Headers::new())
}

/// Fin y tamanos del cuerpo. `withheld`: el cuerpo no llego al renderer (bloqueado por ORB o
/// por tipo): como un error de red, sin tamanos.
pub fn body_timing(b: &rsm_net::BodyTiming, withheld: bool) -> p::BodyTiming {
    let (transfer_size, encoded_body_size, decoded_body_size) = if withheld { (0, 0, 0) } else { (b.transfer_size, b.encoded_body_size, b.decoded_body_size) };
    p::BodyTiming { response_end: b.response_end_tenths().min(p::limits::MAX_TIMING), transfer_size, encoded_body_size, decoded_body_size }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que se bloquea (ORB) o no pasa TAO sale opaco, y lo demas tal cual, validado por el
    /// protocolo.
    #[test]
    fn opaque_when_blocked_or_without_tao() {
        let t = rsm_net::Timing {
            fetch_start: 1000,
            domain_lookup_start: 1000,
            domain_lookup_end: 2000,
            connect_start: 2000,
            connect_end: 3000,
            request_start: 3000,
            response_start: 9000,
            next_hop_protocol: "h2".into(),
            timing_allow_passed: true,
            ..Default::default()
        };
        let mut headers = rsm_net::Headers::new();
        for (n, v) in
            [("content-type", "application/ld+json; charset=utf-8"), ("content-encoding", "br"), ("server-timing", "db;dur=5"), ("server-timing", "app")]
        {
            headers.append(n, v);
        }
        let resource_timing = |t: &rsm_net::Timing, withheld: bool| super::resource_timing(t, withheld, &headers);
        let shown = resource_timing(&t, false);
        assert_eq!((shown.content_type.as_str(), shown.content_encoding.as_str(), shown.server_timing.as_str()), ("application/json", "br", "db;dur=5,app"));
        assert_eq!(shown.marks, vec![0, 0, 10, 10, 20, 20, 30, 0, 30, 0, 90]);
        // De la cache pero retenida (ORB) o sin TAO: el estado de la cache no sale.
        let cached = rsm_net::Timing { from_cache: true, ..t.clone() };
        assert!(resource_timing(&cached, false).from_cache);
        assert!(!resource_timing(&cached, true).from_cache);
        assert!(!resource_timing(&rsm_net::Timing { timing_allow_passed: false, ..cached }, false).from_cache);
        let blocked = resource_timing(&t, true);
        assert!(!blocked.timing_allow_passed && blocked.marks.iter().all(|m| *m == 0) && blocked.next_hop_protocol.is_empty());
        assert!(blocked.content_type.is_empty() && blocked.content_encoding.is_empty() && blocked.server_timing.is_empty());
        let no_tao = resource_timing(&rsm_net::Timing { timing_allow_passed: false, ..t }, false);
        assert!(!no_tao.timing_allow_passed);
        for timing in [shown, blocked, no_tao] {
            let head = p::ResponseHead {
                url: "https://a.example/".into(),
                status: 200,
                status_text: "OK".into(),
                content_type: String::new(),
                headers: vec![],
                kind: p::ResponseKind::Basic,
                redirected: false,
            };
            assert!(p::ToRenderer::NetResponse { page: 1, request: 1, head, timing: Box::new(timing) }.validate().is_ok());
        }
        let b = rsm_net::BodyTiming { response_end: 12_345, transfer_size: 1300, encoded_body_size: 1000, decoded_body_size: 4000 };
        assert_eq!(body_timing(&b, false).encoded_body_size, 1000);
        assert_eq!(body_timing(&b, false).response_end, 123);
        let w = body_timing(&b, true);
        assert_eq!((w.transfer_size, w.encoded_body_size, w.decoded_body_size), (0, 0, 0));
    }

    /// Lo que se cuenta de las cabeceras: el tipo abreviado, la codificacion y `Server-Timing`
    /// acotado.
    #[test]
    fn body_info_from_the_headers() {
        for (ty, want) in [
            ("text/html; charset=utf-8", "text/html"),
            ("application/x-javascript", "text/javascript"),
            ("Application/Manifest+JSON", "application/json"),
            ("image/svg+xml", "image/svg+xml"),
            ("application/atom+xml", "application/xml"),
            ("image/avif", "image/avif"),
            ("application/octet-stream", ""),
            ("secreto", ""),
        ] {
            assert_eq!(body_type(ty), want, "{ty}");
        }
        for (coding, want) in [("", ""), ("identity", ""), ("GZIP", "gzip"), ("gzip, br", "multiple"), ("rot13", "unknown")] {
            assert_eq!(body_coding([coding].into_iter()), want, "{coding}");
        }
        let long = vec!["metrica;dur=1"; 2000];
        let cut = server_timing(long.iter().copied());
        assert!(cut.len() <= p::limits::MAX_SERVER_TIMING && cut.ends_with("metrica;dur=1"), "{}", cut.len());
        assert_eq!(server_timing(["x".repeat(20_000).as_str()].into_iter()), "");
    }

    /// En la entrada de navegacion las redirecciones solo se ven si todas son del mismo origen.
    #[test]
    fn navigation_redirects_are_hidden_across_origins() {
        let url = rsm_url::Url::parse("https://a.example/fin").unwrap();
        let t = rsm_net::Timing { redirect_start: 100, redirect_end: 900, fetch_start: 900, timing_allow_passed: true, ..Default::default() };
        let none = rsm_net::Headers::new();
        let marks = |from: &str| document_timing(&t, &[rsm_url::Url::parse(from).unwrap(), url.clone()], &url, &none).marks[..3].to_vec();
        assert_eq!(marks("https://a.example/inicio"), [1, 9, 9]);
        assert_eq!(marks("https://b.example/inicio"), [0, 0, 9]);
        let t = rsm_net::Timing { timing_allow_passed: false, ..t };
        assert_eq!(document_timing(&t, std::slice::from_ref(&url), &url, &none).marks[2], 9);
    }
}
