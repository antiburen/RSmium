//! Reparto de los hilos de red entre pestanas con procesos reales: una con muchos sondeos sin
//! respuesta no deja sin red a la carga y los `fetch` de otra.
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
use std::sync::atomic::{AtomicBool, Ordering};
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

/// Servidor de las dos paginas: `/larga` no se contesta hasta que la prueba la suelta (el plazo
/// solo evita que se cuelgue, y queda apuntado en `expired`).
fn server(page: &'static str, free: Arc<AtomicBool>, expired: Arc<AtomicBool>) -> String {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (free, expired) = (free.clone(), expired.clone());
            std::thread::spawn(move || {
                let Some(p) = path(&mut s) else { return };
                if p.starts_with("/larga") {
                    let end = Instant::now() + Duration::from_secs(60);
                    while !free.load(Ordering::SeqCst) {
                        if Instant::now() >= end {
                            expired.store(true, Ordering::SeqCst);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                }
                let body = if p == "/" { page } else { "ok" };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    base
}

/// Carga `url` en una pestana nueva y espera a que su titulo sea `want`.
fn open(p: &mut Processes, net: &NetContext, url: &str, want: &str) {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let id = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 400, height: 300, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(id, &head, String::new(), 1).unwrap();
    assert!(p.document_data(id, doc, &body));
    p.document_end(id, doc, None);
    let end = Instant::now() + Duration::from_secs(90);
    let mut title = String::new();
    while title != want && Instant::now() < end {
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
    assert_eq!(title, want, "consola: {:#?}", p.console(id));
}

#[test]
fn a_tab_full_of_long_polls_does_not_leave_another_without_network() {
    let (free, expired) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let a = server(
        "<!DOCTYPE html><script>for (let i = 0; i < 40; i++) fetch('/larga?' + i).catch(() => {}); document.title = 'pedidas'</script>",
        free.clone(),
        expired.clone(),
    );
    let b = server("<!DOCTYPE html><script>fetch('/rapida').then(r => r.text()).then(t => document.title = t)</script>", free.clone(), expired.clone());
    // 16 hilos de red: sin reparto, los 40 sondeos de la primera pestana los ocupan todos.
    let client = Client::new(Config { incognito: true, max_workers: 16, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        log_console: true,
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    open(&mut p, &net, &format!("{a}/"), "pedidas");
    open(&mut p, &net, &format!("{b}/"), "ok");
    assert!(!expired.load(Ordering::SeqCst), "la segunda pestana espero a los sondeos de la primera");
    free.store(true, Ordering::SeqCst);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
