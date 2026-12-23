//! Pantalla y ventana reales con procesos reales: la pagina, un marco de su sitio y uno de otro
//! sitio (otro proceso) ven el mismo `screen`, `outerWidth` y `screenX` que da el navegador para la
//! pestana, y los nuevos cuando la ventana se mueve. Antes cada marco veia su propio tamano como
//! pantalla y como ventana.
//!
//! El mismo binario de prueba hace de renderer (`engine_child_entry`). Servidores solo en
//! 127.0.0.1 y 127.0.0.2.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::Rect;
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

/// Lo que cada documento cuenta de su pantalla y su ventana.
const REPORT: &str = "const yo = () => [screen.width, screen.height, screen.availWidth, screen.availHeight, screen.availLeft, screen.availTop,
  outerWidth, outerHeight, screenX, screenY, matchMedia('(device-width: ' + screen.width + 'px)').matches].join(',');";

/// Servidor en `ip` con rutas fijas: (tipo, cuerpo).
fn server(ip: &str, routes: HashMap<&'static str, String>) -> String {
    let l = TcpListener::bind((ip, 0)).unwrap();
    let base = format!("http://{ip}:{}", l.local_addr().unwrap().port());
    let routes = Arc::new(Mutex::new(routes));
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let routes = routes.clone();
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
                let body = routes.lock().unwrap().get(path.as_str()).cloned().unwrap_or_default();
                let ty = if path.ends_with(".js") { "text/javascript" } else { "text/html; charset=utf-8" };
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(head.as_bytes());
                let _ = s.write_all(body.as_bytes());
            });
        }
    });
    base
}

fn wait_title(p: &mut Processes, page: u32, want: &str) {
    let end = Instant::now() + Duration::from_secs(60);
    let mut title = String::new();
    while title != want && Instant::now() < end {
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { page: tp, title: t } = e
                && tp == page
            {
                title = t;
            }
        }
        p.wait(Duration::from_millis(30));
    }
    assert_eq!(title, want, "consola: {:#?}", p.console(page));
}

#[test]
fn frames_see_the_window_of_their_tab() {
    // El marco de otro sitio y el del mismo sitio cuentan sus valores cada poco; la pagina junta
    // los tres en el titulo.
    let child = format!("<!DOCTYPE html><script>{REPORT} setInterval(() => parent.postMessage(yo(), '*'), 100);</script>");
    let b = server("127.0.0.2", HashMap::from([("/marco", child.clone())]));
    let top = format!(
        "<!DOCTYPE html><title>espera</title><body style='margin:0'>
        <iframe id=a src='/marco' style='width:300px;height:150px'></iframe><iframe id=b src='{b}/marco' style='width:200px;height:100px'></iframe>
        <script>{REPORT}
        const v = {{}};
        addEventListener('message', e => {{
          v[e.source === document.getElementById('a').contentWindow ? 'a' : 'b'] = e.data;
          setTimeout(() => {{ const t = yo(); document.title = v.a === t && v.b === t ? t : 'distintos ' + t + ' | ' + v.a + ' | ' + v.b; }}, 0);
        }});
        </script>"
    );
    let a = server("127.0.0.1", HashMap::from([("/", top), ("/marco", child)]));
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("127.0.0.2");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        log_console: true,
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&format!("{a}/")).unwrap())).collect().unwrap();
    // Escala 1,5: la pagina ve px CSS (fisicos entre 1,5).
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 900, height: 600, scale: 1.5, zoom: 1.0, visible: true })
        .unwrap();
    let screen = Rect::new(0, 0, 2880, 1620);
    let avail = Rect::new(0, 0, 2880, 1548);
    p.set_tab_screen(page, screen, avail, Rect::new(150, 75, 1950, 1200));
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    // Pantalla 1920x1080, area de trabajo 1920x1032, ventana 1300x800 en (100, 50).
    wait_title(&mut p, page, "1920,1080,1920,1032,0,0,1300,800,100,50,true");
    assert_eq!(p.frame_pages(page).len(), 2);
    // Windows pone una ventana minimizada en (-32000, -32000): ni llega a las paginas ni las cierra.
    p.set_tab_screen(page, screen, avail, Rect::new(-32000, -32000, 237, 42));
    // La ventana se mueve y crece: lo ven todos, tambien el marco del otro proceso.
    p.set_tab_screen(page, screen, avail, Rect::new(-12, 0, 2904, 1560));
    wait_title(&mut p, page, "1920,1080,1920,1032,0,0,1936,1040,-8,0,true");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}
