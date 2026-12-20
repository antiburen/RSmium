//! Cache Storage desde la pagina con procesos reales: `caches` en un renderer en sandbox, el broker
//! con la particion que fija el navegador y el disco sellado. Lo guardado sobrevive a un reinicio, no
//! se ve desde otro origen ni desde incognito y se va al borrar los datos del sitio.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`).

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Cuerpo que no debe aparecer en claro en el disco.
const SECRET: &str = "secreto-de-la-pagina-en-cache";

const WRITE: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const c = await caches.open('v1');
    await c.put('/a', new Response('secreto-de-la-pagina-en-cache', { headers: { 'X-Mia': 'si' } }));
    await c.add('/dato');
    document.title = 'escrito ' + (await c.keys()).length;
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

const READ: &str = r#"<!DOCTYPE html><title>empezando</title><script>
(async () => {
  try {
    const a = await caches.match('/a');
    const d = await caches.match('/dato', { cacheName: 'v1' });
    document.title = 'leido ' + (await a.text()) + ' ' + a.headers.get('x-mia') + ' ' + (await d.text()) + ' ' + (await caches.keys()).join(',');
  } catch (e) { document.title = 'error ' + e.name + ' ' + e.message; }
})();
</script>"#;

const LIST: &str = r#"<!DOCTYPE html><title>empezando</title><script>
caches.keys().then(k => { document.title = 'caches [' + k.join(',') + ']'; }, e => { document.title = 'error ' + e.name; });
</script>"#;

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

/// Servidor en 127.0.0.1 con las paginas de la prueba y `/dato`.
fn server() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let (ct, body) = match path.as_str() {
                    "/escribir" => ("text/html; charset=utf-8", WRITE),
                    "/leer" => ("text/html; charset=utf-8", READ),
                    "/listar" => ("text/html; charset=utf-8", LIST),
                    "/dato" => ("text/plain", "dato-del-servidor"),
                    _ => ("text/html; charset=utf-8", "<!DOCTYPE html><title>vacia</title>"),
                };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    port
}

/// Contexto de red sin disco; `incognito` elige el perfil de Cache Storage.
fn net(incognito: bool) -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("localhost");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
}

fn processes() -> Processes {
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(5),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

fn load(p: &mut Processes, net: &NetContext, url: &str) -> u32 {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions {
            key: SiteKey::for_url(&head.url, net.incognito),
            net: net.clone(),
            width: 640,
            height: 400,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
        })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, body.as_ref()));
    p.document_end(page, doc, None);
    page
}

/// Titulo final de la pagina (el primero que no sea `empezando`).
fn title_of(p: &mut Processes, page: u32) -> String {
    let end = Instant::now() + Duration::from_secs(30);
    let mut last = String::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { page: x, title } = e
                && x == page
                && title != "empezando"
            {
                last = title;
            }
        }
        if !last.is_empty() {
            return last;
        }
    }
    last
}

#[test]
fn guarda_lee_y_aisla_desde_la_pagina() {
    let port = server();
    let dir = std::env::temp_dir().join(format!("rsm-cache-pagina-e2e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let mut p = processes();
        p.cache.open_profile(&dir, true);
        let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/escribir"));
        assert_eq!(title_of(&mut p, page), "escrito 2");
        assert!(p.violations.is_empty(), "{:?}", p.violations);
        p.close_page(page);
        p.cache.flush_wait();
    }
    // En disco, sellado: ni el cuerpo ni lo que dio el servidor en claro.
    let mut n = 0;
    for d in std::fs::read_dir(&dir).unwrap().flatten() {
        for f in std::fs::read_dir(d.path()).unwrap().flatten() {
            let raw = std::fs::read(f.path()).unwrap();
            assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()) && !raw.windows(17).any(|w| w == b"dato-del-servidor"), "{:?}", f.path());
            n += 1;
        }
    }
    assert!(n >= 3, "indice y dos cuerpos en disco: {n}");
    // Otro navegador con el mismo perfil lo lee.
    let mut p = processes();
    p.cache.open_profile(&dir, true);
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/leer"));
    assert_eq!(title_of(&mut p, page), format!("leido {SECRET} si dato-del-servidor v1"));
    // Otro origen e incognito no ven esas caches.
    let page = load(&mut p, &net(false), &format!("http://localhost:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    let page = load(&mut p, &net(true), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches [v1]");
    // Borrar los datos del sitio las quita.
    p.cache.clear(false, |_, o, _| o.contains("127.0.0.1"));
    let page = load(&mut p, &net(false), &format!("http://127.0.0.1:{port}/listar"));
    assert_eq!(title_of(&mut p, page), "caches []");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    drop(p);
    let _ = std::fs::remove_dir_all(&dir);
}
