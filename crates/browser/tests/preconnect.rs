//! `preconnect` con procesos reales: el `<link>` de la pagina (por el renderer) y la cabecera
//! `Link` de su respuesta (en el navegador) abren la conexion sin enviar ninguna peticion, y con
//! `crossorigin` la conexion es la de las peticiones sin credenciales.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`). Servidores solo en
//! 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Lee la peticion entera y devuelve su ruta; `None` si la conexion no envio ninguna.
fn path(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 4096];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    }
    String::from_utf8_lossy(&buf).split_whitespace().nth(1).map(str::to_string)
}

/// Servidor que solo cuenta las conexiones y las peticiones que llegan.
fn counter() -> (String, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let (conns, reqs) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (c, r) = (conns.clone(), reqs.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            c.fetch_add(1, Ordering::SeqCst);
            let r = r.clone();
            std::thread::spawn(move || {
                if path(&mut s).is_some() {
                    r.fetch_add(1, Ordering::SeqCst);
                    let _ = s.write_all(b"HTTP/1.1 200 OK\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: 0\r\n\r\n");
                }
            });
        }
    });
    (base, conns, reqs)
}

#[test]
fn link_element_and_header_open_a_connection_without_a_request() {
    let (b, b_conns, b_reqs) = counter();
    let (c, c_conns, c_reqs) = counter();
    let (d, d_conns, d_reqs) = counter();
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    let page = format!(
        "<!DOCTYPE html><title>espera</title><link rel=preconnect href='{b}/ruta'>
        <link rel=preconnect href='{d}' crossorigin>
        <script>fetch('/listo').then(r => r.text()).then(t => fetch('{d}/x', {{credentials: 'omit'}}).then(() => document.title = t))</script>"
    );
    let header = format!("Link: <{c}/otra>; rel=preconnect\r\n");
    let (b2, c2, d2) = (b_conns.clone(), c_conns.clone(), d_conns.clone());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (page, header, b, c, d) = (page.clone(), header.clone(), b2.clone(), c2.clone(), d2.clone());
            std::thread::spawn(move || {
                let Some(p) = path(&mut s) else { return };
                let (extra, body) = if p == "/listo" {
                    // No contesta hasta que los tres han visto su conexion (el plazo solo evita que
                    // la prueba se cuelgue).
                    let end = Instant::now() + Duration::from_secs(40);
                    let all = || [&b, &c, &d].iter().all(|n| n.load(Ordering::SeqCst) > 0);
                    while !all() && Instant::now() < end {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    let ok = all();
                    (String::new(), if ok { "ok".to_string() } else { "sin conexion".to_string() })
                } else {
                    (header, page)
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        log_console: true,
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&format!("{a}/")).unwrap())).collect().unwrap();
    let id = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 400, height: 300, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(id, &head, String::new(), 1).unwrap();
    assert!(p.document_data(id, doc, &body));
    p.document_end(id, doc, None);
    let end = Instant::now() + Duration::from_secs(60);
    let mut title = String::new();
    while title != "ok" && title != "sin conexion" && Instant::now() < end {
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { page, title: t } = e
                && page == id
            {
                title = t;
            }
        }
        p.wait(Duration::from_millis(30));
    }
    assert_eq!(title, "ok", "consola: {:#?}", p.console(id));
    // Una conexion cada uno y ninguna peticion en las de B y C; la de D la usa el `fetch` anonimo.
    let n = |a: &Arc<AtomicUsize>| a.load(Ordering::SeqCst);
    assert_eq!([n(&b_conns), n(&b_reqs), n(&c_conns), n(&c_reqs)], [1, 0, 1, 0]);
    assert_eq!([n(&d_conns), n(&d_reqs)], [1, 1]);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
