//! Intermediario de red frente a un servidor en 127.0.0.1 que guarda lo que recibe: lo que un
//! renderer puede pedir (`no-cors`, `same-origin`, navegaciones) y lo que ve de las respuestas opacas.
#![forbid(unsafe_code)]

use rsm_host::host::broker::{DocContext, Reject, build_request, filter_head, form_navigation, opaque_content_class};
use rsm_net::{Event, Method, Request};
use rsm_protocol as p;
use rsm_url::{Site, Url};
use std::time::Duration;

/// Servidor HTTP en 127.0.0.1 que guarda la cabecera de cada peticion y responde con `body`
/// del tipo `ct`.
fn recording_server(ct: &'static str, body: &'static [u8]) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let rec = seen.clone();
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let mut buf = Vec::new();
            let mut b = [0u8; 1024];
            while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                match s.read(&mut b) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => buf.extend_from_slice(&b[..n]),
                }
            }
            rec.lock().unwrap().push(String::from_utf8_lossy(&buf).to_ascii_lowercase());
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes());
            let _ = s.write_all(body);
        }
    });
    (port, seen)
}

fn local_doc(port: u16) -> DocContext {
    let url = Url::parse(&format!("http://127.0.0.1:{port}/pagina")).unwrap();
    DocContext {
        origin: url.origin(),
        top_site: Site::from_url(&url),
        top_origin: url.origin(),
        url,
        address_space: rsm_net::AddressSpace::Local,
        isolation: Default::default(),
        policy: Default::default(),
        sandbox: 0,
    }
}

fn no_cors(doc: &DocContext, url: &str, method: &str, headers: &[(&str, &str)]) -> Result<Request, Reject> {
    let headers: Vec<(String, String)> = headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
    let body = (method == "POST").then(|| b"x=1".to_vec());
    build_request(
        doc,
        url,
        method,
        &headers,
        body.map(rsm_net::Body::from),
        p::Destination::Script,
        p::RequestMode::NoCors,
        p::Credentials::Include,
        p::CacheMode::NoStore,
        p::RedirectMode::Follow,
        p::ReferrerPolicy::Default,
    )
}

fn client() -> rsm_net::Client {
    let c = rsm_net::Client::new(rsm_net::Config {
        response_timeout: Duration::from_secs(10),
        read_timeout: Duration::from_secs(10),
        ..rsm_net::Config::default()
    })
    .unwrap();
    c.allow_http("127.0.0.1");
    c.allow_http("localhost");
    c
}

/// En `no-cors` solo salen las cabeceras no-CORS-safelisted y los metodos GET, HEAD y POST;
/// `Range` no la pone nunca el renderer.
#[test]
fn no_cors_requests_only_carry_safelisted_headers() {
    let (port, seen) = recording_server("text/javascript", b"var a = 1;");
    let doc = local_doc(port);
    let url = format!("http://localhost:{port}/s.js");
    let hs = [
        ("X-Requested-With", "XMLHttpRequest"),
        ("Range", "bytes=0-10"),
        ("Accept", "text/plain"),
        ("Accept-Language", "es"),
        ("Content-Type", "application/json"),
        ("X-Propia", "1"),
    ];
    for method in ["PUT", "DELETE", "PATCH", "OPTIONS", "CONNECT"] {
        assert!(no_cors(&doc, &url, method, &hs).is_err(), "{method}");
    }
    let c = client();
    let req = no_cors(&doc, &url, "POST", &hs).unwrap();
    let _ = c.fetch(req).collect();
    let req = no_cors(&doc, &url, "GET", &[("Content-Type", "text/plain"), ("Range", "bytes=5-")]).unwrap();
    let _ = c.fetch(req).collect();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[0].starts_with("post /s.js"), "{}", seen[0]);
    for h in &seen {
        assert!(!h.contains("x-requested-with") && !h.contains("x-propia") && !h.contains("\r\nrange:"), "{h}");
        assert!(!h.contains("application/json"), "{h}");
    }
    assert!(seen[0].contains("\r\naccept: text/plain") && seen[0].contains("\r\naccept-language: es"), "{}", seen[0]);
    assert!(seen[1].contains("\r\ncontent-type: text/plain"), "{}", seen[1]);
    // En `cors` las demas siguen saliendo (el preflight las autoriza), `Range` incluida (Fetch
    // la admite; la usan dash.js, hls.js o PDF.js).
    let r = build_request(
        &doc,
        &url,
        "GET",
        &[("X-Propia".into(), "1".into()), ("Range".into(), "bytes=0-1".into())],
        None,
        p::Destination::Empty,
        p::RequestMode::Cors,
        p::Credentials::Omit,
        p::CacheMode::Default,
        p::RedirectMode::Follow,
        p::ReferrerPolicy::Default,
    )
    .unwrap();
    assert_eq!(r.headers.get("x-propia"), Some("1"));
    assert_eq!(r.headers.get("range"), Some("bytes=0-1"));
}

/// El renderer solo ve la clase de una respuesta opaca, no si es HTML o JSON.
#[test]
fn opaque_response_reveals_only_its_class() {
    for (ct, class) in [
        ("text/html; charset=utf-8", "application/octet-stream; charset=UTF-8"),
        ("application/json", "application/octet-stream"),
        ("text/javascript; charset=gbk", "text/javascript; charset=GBK"),
        ("text/javascript; charset=\"latin1\"", "text/javascript; charset=windows-1252"),
        ("text/javascript; charset=nada", "text/javascript"),
        ("application/x-javascript", "text/javascript"),
        ("text/css", "text/css"),
        ("image/png", "image/*"),
        ("image/svg+xml", "image/svg+xml"),
        ("text/plain; charset=\"x\\\"; evil=1\"", "application/octet-stream"),
    ] {
        assert_eq!(opaque_content_class(ct), class, "{ct}");
    }
    let (port, _) = recording_server("application/json; charset=utf-8", b"{\"secreto\":1}");
    let doc = local_doc(port);
    let req = no_cors(&doc, &format!("http://localhost:{port}/d"), "GET", &[]).unwrap();
    let mut head = None;
    for ev in client().fetch(req) {
        if let Event::Head(h) = ev {
            head = Some(filter_head(&h));
        }
    }
    let (h, withheld) = head.expect("respuesta");
    assert_eq!(h.kind, p::ResponseKind::Opaque);
    assert!(withheld);
    // Retenida: sin `charset`, que nada distinga una respuesta de otra.
    assert_eq!(h.content_type, "application/octet-stream");
    assert!(h.headers.is_empty() && h.url.is_empty() && h.status == 0);
}

/// `same-origin` hacia otro origen: error antes de enviar nada, en el intermediario y en la
/// red (tambien si una redireccion lleva a otro origen).
#[test]
fn same_origin_mode_never_reaches_another_origin() {
    let (port, seen) = recording_server("text/plain", b"x");
    let doc = local_doc(port);
    let build = |url: &str, method: &str, headers: &[(&str, &str)]| {
        let headers: Vec<(String, String)> = headers.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect();
        build_request(
            &doc,
            url,
            method,
            &headers,
            (method != "GET").then(|| b"{}".to_vec().into()),
            p::Destination::Empty,
            p::RequestMode::SameOrigin,
            p::Credentials::Include,
            p::CacheMode::NoStore,
            p::RedirectMode::Follow,
            p::ReferrerPolicy::Default,
        )
    };
    let other = format!("http://localhost:{port}/borrar");
    for method in ["PUT", "DELETE", "POST", "GET"] {
        assert_eq!(
            build(&other, method, &[("X-HTTP-Method-Override", "DELETE"), ("Content-Type", "application/json")]).err(),
            Some(Reject::Policy("same-origin a otro origen"))
        );
    }
    assert!(build("data:text/plain,x", "GET", &[]).is_ok(), "data: es del mismo origen");
    let same = build(&format!("http://127.0.0.1:{port}/propio"), "PUT", &[("X-Propia", "1")]).unwrap();
    // La red tambien lo para, aunque la peticion no venga del intermediario.
    let mut forged = same.clone();
    forged.url = Url::parse(&other).unwrap();
    assert!(client().fetch(forged).collect().is_err());
    let _ = client().fetch(same).collect();
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1, "solo la del mismo origen llega: {seen:?}");
    assert!(seen[0].starts_with("put /propio"), "{}", seen[0]);
}

/// Una redireccion a otro origen en `same-origin` es un error de red antes de seguirla.
#[test]
fn same_origin_redirect_to_another_origin_is_not_followed() {
    use std::io::{Read, Write};
    let (port, seen) = recording_server("text/plain", b"x");
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let rport = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        if let Some(mut s) = l.incoming().flatten().next() {
            let mut b = [0u8; 2048];
            let _ = s.read(&mut b);
            let _ = s.write_all(
                format!("HTTP/1.1 307 Temporary Redirect\r\nLocation: http://localhost:{port}/x\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
            );
        }
    });
    let doc = local_doc(rport);
    let r = build_request(
        &doc,
        &format!("http://127.0.0.1:{rport}/salto"),
        "PUT",
        &[],
        Some(b"x".to_vec().into()),
        p::Destination::Empty,
        p::RequestMode::SameOrigin,
        p::Credentials::Include,
        p::CacheMode::NoStore,
        p::RedirectMode::Follow,
        p::ReferrerPolicy::Default,
    )
    .unwrap();
    assert!(client().fetch(r).collect().is_err());
    assert!(seen.lock().unwrap().is_empty(), "el otro origen no debe recibir nada");
}

/// El valor que cuenta en `no-cors` es el combinado de las cabeceras repetidas.
#[test]
fn no_cors_checks_combined_header_values() {
    let doc = local_doc(1);
    let long = "a".repeat(100);
    let r =
        no_cors(&doc, "http://localhost:1/x", "GET", &[("Accept", &long), ("Accept", &long), ("Accept-Language", "es"), ("Accept-Language", "en")]).unwrap();
    assert!(r.headers.get("accept").is_none(), "dos de 100 suman mas de 128");
    assert_eq!(r.headers.get_list("accept-language").len(), 2);
    let r = no_cors(&doc, "http://localhost:1/x", "GET", &[("Content-Type", "text/plain"), ("Content-Type", "application/json")]).unwrap();
    assert!(r.headers.get("content-type").is_none());
}

/// Navegaciones pedidas por un renderer: solo GET y POST con los tipos de un formulario.
#[test]
fn navigations_only_get_or_form_post() {
    assert_eq!(form_navigation("get", Some("application/json"), Some(b"x".to_vec().into())), Some((Method::Get, None, None)));
    for m in ["PUT", "DELETE", "PATCH", "OPTIONS", "TRACE", ""] {
        assert_eq!(form_navigation(m, None, None), None, "{m}");
    }
    for ct in [
        "application/x-www-form-urlencoded",
        "text/plain",
        "text/plain;charset=UTF-8",
        "multipart/form-data; boundary=----RsmFormBoundaryab12",
        "Multipart/Form-Data; Boundary=x",
    ] {
        assert!(form_navigation("POST", Some(ct), Some(b"a=1".to_vec().into())).is_some(), "{ct}");
    }
    for ct in [
        "application/json",
        "text/xml",
        "multipart/form-data",
        "multipart/form-data; boundary=",
        "multipart/form-data; boundary=a b",
        "multipart/form-data; boundary=x; otro=1",
        "text/plain; x=1",
        "text/plain\r\nX-Inyectada: 1",
    ] {
        assert_eq!(form_navigation("POST", Some(ct), None), None, "{ct}");
    }
    assert_eq!(form_navigation("post", None, None), Some((Method::Post, Some("application/x-www-form-urlencoded".into()), Some(Vec::new().into()))));
}

/// Lo que recibe el renderer de una peticion `no-cors` de otro origen: (clase del tipo, cuerpo
/// entregado, error).
fn through_pump(ct: &'static str, body: &'static [u8]) -> (String, Vec<u8>, Option<p::NetErrorCode>) {
    let (port, _) = recording_server(ct, body);
    let doc = local_doc(port);
    let req = no_cors(&doc, &format!("http://localhost:{port}/r"), "GET", &[]).unwrap();
    let (a, b) = rsm_sys::ipc::Channel::pair().unwrap();
    let chan = std::sync::Arc::new(a.spawn(|_| {}).unwrap());
    let page: p::PageId = 1;
    // El canal sigue vivo hasta leerlo todo (al cerrarlo se pierde lo que quede en cola).
    let sender = chan.clone();
    let pumping = std::thread::spawn(move || rsm_host::host::broker::pump(client().fetch(req), sender, (page, 7), None, None, None, &Default::default(), None));
    let (mut class, mut got) = (None, Vec::new());
    let error;
    loop {
        match p::ToRenderer::decode(&b.recv().unwrap()).unwrap() {
            p::ToRenderer::NetResponse { head, .. } => {
                assert!(class.is_none(), "una sola cabecera");
                class = Some(head.content_type);
            }
            p::ToRenderer::NetData { data, .. } => {
                assert!(class.is_some(), "datos antes de la cabecera");
                got.extend_from_slice(&data.0);
            }
            p::ToRenderer::NetEnd { error: e, .. } => {
                error = e;
                break;
            }
            _ => {}
        }
    }
    pumping.join().unwrap();
    drop(chan);
    (class.unwrap_or_default(), got, error)
}

/// ORB de punta a punta: lo bloqueado llega con la cabecera opaca y sin cuerpo; lo demas,
/// entero.
#[test]
fn orb_through_the_pump() {
    let (class, body, err) = through_pump("text/html; charset=utf-8", b"<!doctype html><p>SECRETO</p>");
    assert_eq!((class.as_str(), body.as_slice(), err), ("application/octet-stream", &b""[..], None));
    let (_, body, _) = through_pump("application/json", b"{\"token\": \"SECRETO\"}");
    assert!(body.is_empty());
    let (_, body, _) = through_pump("text/plain", b")]}'\n[\"SECRETO\"]");
    assert!(body.is_empty());
    // JavaScript servido como HTML (como `servertime.php` de jjwxc), mas largo que lo que se olfatea.
    let js: &'static [u8] = Box::leak(format!("serverTime_new=1797669160188.6;{}", " ".repeat(3000)).into_bytes().into_boxed_slice());
    let (class, body, err) = through_pump("text/html", js);
    assert_eq!((class.as_str(), err), ("application/octet-stream", None));
    assert_eq!(body, js);
    // Una imagen con tipo equivocado y un script corto, enteros.
    let (_, body, _) = through_pump("text/html", b"\x89PNG\r\n\x1A\n\0\0\0\rIHDR");
    assert_eq!(body.len(), 16);
    let (class, body, _) = through_pump("text/javascript; charset=gbk", b"var a = 1;");
    assert_eq!((class.as_str(), body.as_slice()), ("text/javascript; charset=GBK", &b"var a = 1;"[..]));
    // Bloqueada tras olfatear un `text/plain` con `charset`: el tipo no dice nada.
    let (class, body, _) = through_pump("text/plain; charset=utf-8", b"{\"a\": 1}");
    assert_eq!((class.as_str(), body.as_slice()), ("application/octet-stream", &b""[..]));
}

/// Al bloquear se corta la descarga (como Chrome) y el renderer recibe lo mismo que con una
/// respuesta vacia: la cabecera opaca y el fin sin error, sin datos.
#[test]
fn blocked_download_is_cancelled() {
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let written = std::sync::Arc::new(AtomicUsize::new(0));
    let w = written.clone();
    const TOTAL: usize = 64 << 20;
    std::thread::spawn(move || {
        if let Some(mut s) = l.incoming().flatten().next() {
            let mut b = [0u8; 4096];
            let _ = s.read(&mut b);
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {TOTAL}\r\nConnection: close\r\n\r\n<!doctype html>");
            if s.write_all(head.as_bytes()).is_err() {
                return;
            }
            let chunk = vec![b'x'; 64 << 10];
            while w.load(Ordering::SeqCst) < TOTAL - 15 {
                if s.write_all(&chunk).is_err() {
                    return;
                }
                w.fetch_add(chunk.len(), Ordering::SeqCst);
            }
        }
    });
    let doc = local_doc(port);
    let req = no_cors(&doc, &format!("http://localhost:{port}/grande"), "GET", &[]).unwrap();
    let (a, b) = rsm_sys::ipc::Channel::pair().unwrap();
    let chan = std::sync::Arc::new(a.spawn(|_| {}).unwrap());
    let sender = chan.clone();
    let pumping = std::thread::spawn(move || rsm_host::host::broker::pump(client().fetch(req), sender, (1, 9), None, None, None, &Default::default(), None));
    let mut seen = Vec::new();
    loop {
        let m = p::ToRenderer::decode(&b.recv().unwrap()).unwrap();
        let end = matches!(m, p::ToRenderer::NetEnd { .. });
        seen.push(m);
        if end {
            break;
        }
    }
    pumping.join().unwrap();
    drop(chan);
    assert!(matches!(seen.as_slice(), [p::ToRenderer::NetResponse { .. }, p::ToRenderer::NetEnd { error: None, .. }]), "{seen:?}");
    // El servidor deja de poder escribir mucho antes del final: la descarga se corto.
    std::thread::sleep(Duration::from_millis(500));
    assert!(written.load(Ordering::SeqCst) < TOTAL / 2, "{} de {TOTAL}", written.load(Ordering::SeqCst));
}

/// Mensajes que recibe el renderer de una peticion del mismo origen a un servidor que escribe
/// `pieces` (cada una tras `gate`, si la hay, para cuando el renderer ya tiene la anterior).
/// `missing`: bytes que la cabecera anuncia de mas; el servidor cierra sin mandarlos.
fn pump_pieces(pieces: Vec<Vec<u8>>, gate: Option<std::sync::mpsc::Receiver<()>>, missing: usize) -> std::sync::mpsc::Receiver<p::ToRenderer> {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let Some(mut s) = l.incoming().flatten().next() else { return };
        let mut b = [0u8; 4096];
        let _ = s.read(&mut b);
        let total: usize = pieces.iter().map(Vec::len).sum::<usize>() + missing;
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {total}\r\nConnection: close\r\n\r\n");
        if s.write_all(head.as_bytes()).is_err() {
            return;
        }
        for (i, piece) in pieces.iter().enumerate() {
            if i > 0
                && let Some(g) = &gate
                && g.recv().is_err()
            {
                return;
            }
            if s.write_all(piece).and_then(|_| s.flush()).is_err() {
                return;
            }
        }
        // Que el cliente lea hasta el final antes de cerrar (si no falta nada).
        if missing == 0 {
            let _ = s.read(&mut b);
        }
    });
    let doc = local_doc(port);
    let req = no_cors(&doc, &format!("http://127.0.0.1:{port}/datos"), "GET", &[]).unwrap();
    let (a, b) = rsm_sys::ipc::Channel::pair().unwrap();
    let chan = std::sync::Arc::new(a.spawn(|_| {}).unwrap());
    let sender = chan.clone();
    std::thread::spawn(move || rsm_host::host::broker::pump(client().fetch(req), sender, (1, 5), None, None, None, &Default::default(), None));
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(m) = b.recv() {
            let m = p::ToRenderer::decode(&m).unwrap();
            let end = matches!(m, p::ToRenderer::NetEnd { .. });
            if tx.send(m).is_err() || end {
                break;
            }
        }
        drop(chan);
    });
    rx
}

/// Una respuesta que llega poco a poco (como eventos del servidor): cada trozo llega al renderer
/// sin esperar al siguiente, aunque el servidor no escriba mas hasta que lo tenga.
#[test]
fn streamed_bodies_are_not_held_back() {
    let (go, gate) = std::sync::mpsc::channel();
    let rx = pump_pieces(vec![b"uno ".to_vec(), b"dos ".to_vec(), b"tres".to_vec()], Some(gate), 0);
    let mut got = Vec::new();
    let mut body = Vec::new();
    while got.len() < 3 {
        match rx.recv_timeout(Duration::from_secs(30)).expect("un trozo retenido sin mas entrada") {
            p::ToRenderer::NetData { data, .. } => {
                body.extend_from_slice(&data.0);
                got.push(data.0);
                let _ = go.send(());
            }
            p::ToRenderer::NetEnd { .. } => break,
            _ => {}
        }
    }
    assert_eq!(body, b"uno dos tres");
    assert_eq!(got.len(), 3, "{got:?}");
}

/// Un cuerpo grande que llega a trozos pequenos llega entero y en orden, en mensajes de como
/// mucho el maximo del protocolo, y con el fin despues de todos los datos.
#[test]
fn joined_bodies_arrive_whole_and_in_order() {
    let pieces: Vec<Vec<u8>> = (0..1500u32).map(|i| (0..2048u32).map(|k| (i * 31 + k) as u8).collect()).collect();
    let expected = pieces.concat();
    let rx = pump_pieces(pieces, None, 0);
    let mut body = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            p::ToRenderer::NetData { data, .. } => {
                assert!(data.0.len() <= p::limits::MAX_DATA_CHUNK);
                body.extend_from_slice(&data.0);
            }
            p::ToRenderer::NetEnd { error, .. } => {
                assert_eq!(error, None);
                break;
            }
            _ => {}
        }
    }
    assert!(body == expected, "{} de {} bytes", body.len(), expected.len());
}

/// Un cuerpo cortado a medias: lo recibido, tambien lo que estuviera juntado, llega antes del
/// error.
#[test]
fn joined_data_goes_before_the_error() {
    let rx = pump_pieces(vec![b"uno ".to_vec(), b"dos ".to_vec(), b"tres".to_vec()], None, 100);
    let mut body = Vec::new();
    loop {
        match rx.recv_timeout(Duration::from_secs(30)).unwrap() {
            p::ToRenderer::NetData { data, .. } => body.extend_from_slice(&data.0),
            p::ToRenderer::NetEnd { error, .. } => {
                assert!(error.is_some());
                break;
            }
            _ => {}
        }
    }
    assert_eq!(body, b"uno dos tres");
}

/// De un cuerpo que el renderer no consume no se le entrega mas que el tope y el servidor deja de
/// poder escribir; segun avisa de lo consumido, llega el resto.
#[test]
fn a_body_nobody_reads_stops_at_its_cap() {
    use rsm_host::host::broker::{Pace, UNREAD_PER_REQUEST};
    use std::io::{Read, Write};
    use std::sync::atomic::{AtomicUsize, Ordering};
    const TOTAL: usize = 64 << 20;
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let written = std::sync::Arc::new(AtomicUsize::new(0));
    let w = written.clone();
    std::thread::spawn(move || {
        let Some(mut s) = l.incoming().flatten().next() else { return };
        let mut b = [0u8; 4096];
        let _ = s.read(&mut b);
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {TOTAL}\r\nConnection: close\r\n\r\n");
        if s.write_all(head.as_bytes()).is_err() {
            return;
        }
        let chunk = vec![b'x'; 64 << 10];
        for _ in 0..TOTAL / chunk.len() {
            if s.write_all(&chunk).is_err() {
                return;
            }
            w.fetch_add(chunk.len(), Ordering::SeqCst);
        }
        let _ = s.read(&mut b);
    });
    let doc = local_doc(port);
    let req = no_cors(&doc, &format!("http://127.0.0.1:{port}/grande"), "GET", &[]).unwrap();
    let (a, b) = rsm_sys::ipc::Channel::pair().unwrap();
    let chan = std::sync::Arc::new(a.spawn(|_| {}).unwrap());
    let sender = chan.clone();
    let pace = Pace::new(Default::default());
    let theirs = Some(pace.clone());
    let pumping = std::thread::spawn(move || rsm_host::host::broker::pump(client().fetch(req), sender, (1, 3), None, None, None, &Default::default(), theirs));
    let (tx, rx) = std::sync::mpsc::channel();
    let reading = std::thread::spawn(move || {
        while let Ok(m) = b.recv() {
            let m = p::ToRenderer::decode(&m).unwrap();
            let end = matches!(m, p::ToRenderer::NetEnd { .. });
            if tx.send(m).is_err() || end {
                break;
            }
        }
    });
    let size = |m: &p::ToRenderer| match m {
        p::ToRenderer::NetData { data, .. } => data.0.len(),
        _ => 0,
    };
    // Sin avisar de nada: hasta que deja de llegar.
    let mut got = size(&rx.recv_timeout(Duration::from_secs(30)).expect("la cabecera"));
    while let Ok(m) = rx.recv_timeout(Duration::from_millis(500)) {
        got += size(&m);
    }
    assert!(got <= UNREAD_PER_REQUEST, "{got} bytes sin consumir");
    assert!(written.load(Ordering::SeqCst) < TOTAL / 2, "el servidor escribio {} de {TOTAL}", written.load(Ordering::SeqCst));
    // Avisando de lo consumido llega entero.
    pace.consumed(got);
    loop {
        let m = rx.recv_timeout(Duration::from_secs(30)).expect("el resto del cuerpo");
        pace.consumed(size(&m));
        got += size(&m);
        if let p::ToRenderer::NetEnd { error, .. } = m {
            assert_eq!(error, None);
            break;
        }
    }
    assert_eq!(got, TOTAL);
    pumping.join().unwrap();
    reading.join().unwrap();
    drop(chan);
}
