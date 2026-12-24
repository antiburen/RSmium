//! Marcos de extremo a extremo con procesos reales en sandbox: dos servidores locales de
//! sitios distintos (127.0.0.1 y 127.0.0.2), el motor de paginas de verdad y un renderer
//! hostil que intenta saltarse el arbol de marcos.
//!
//! El mismo binario de prueba hace de renderer (ver `processes.rs`).
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{Bytes, FramePlacement, InputEvent, LoadState, Modifiers, MouseButton, Rect, ReferrerPolicy, ToBrowser, ToRenderer, WindowOp, WindowRef};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey, TestDelivery};
use rsmium::storage::LocalStorage;
use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Proceso de GPU real en estas pruebas: el navegador lo lleva activado por defecto.
#[test]
fn gpu_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn gpu_on() -> rsmium::host::gpu::GpuConfig {
    rsmium::host::gpu::GpuConfig {
        enabled: true,
        launch_args: Some(["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()),
        ..Default::default()
    }
}

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn hostile_child_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

type Routes = Arc<Mutex<HashMap<String, (String, String)>>>;

/// Servidor HTTP en `ip`: sirve las rutas registradas como (cabeceras extra, cuerpo HTML) y
/// apunta las peticiones recibidas.
struct Site {
    base: String,
    routes: Routes,
    log: Arc<Mutex<Vec<String>>>,
    released: Arc<(Mutex<Vec<String>>, Condvar)>,
}

impl Site {
    fn start(ip: &str) -> Site {
        let l = TcpListener::bind((ip, 0)).unwrap();
        let port = l.local_addr().unwrap().port();
        let routes: Routes = Arc::default();
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let (r2, l2) = (routes.clone(), log.clone());
        let released: Arc<(Mutex<Vec<String>>, Condvar)> = Arc::default();
        let released2 = released.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let (routes, log, released) = (r2.clone(), l2.clone(), released2.clone());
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
                    log.lock().unwrap().push(req.clone());
                    let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                    // Cargas que fallan por la red: sin respuesta, o con una que no es HTTP.
                    match path.as_str() {
                        "/cortada" => return,
                        "/basura" => {
                            let _ = s.write_all(b"esto no es HTTP\r\n\r\n");
                            return;
                        }
                        "/sin-contenido" => {
                            let _ = s.write_all(b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n");
                            return;
                        }
                        // Una respuesta que no llega: la conexion queda abierta hasta que la
                        // corta quien la pidio.
                        "/nunca" => {
                            while s.read(&mut b).is_ok_and(|n| n > 0) {}
                            return;
                        }
                        // La respuesta espera a que la prueba la suelte ([`Site::release`]).
                        p if p.starts_with("/retenido") => {
                            let (open, told) = &*released;
                            drop(told.wait_while(open.lock().unwrap(), |o| !o.iter().any(|x| x == p)).unwrap());
                        }
                        _ => {}
                    }
                    let found = routes.lock().unwrap().get(path.split('?').next().unwrap_or("/")).cloned();
                    let (status, extra, body) = match found {
                        Some((extra, body)) if extra.starts_with("Location:") => ("302 Found", extra, body),
                        Some((extra, body)) => ("200 OK", extra, body),
                        None => ("404 Not Found", String::new(), "no encontrado".to_string()),
                    };
                    // Las cabeceras extra pueden traer su propio tipo.
                    let ty = if extra.to_ascii_lowercase().contains("content-type:") { "" } else { "Content-Type: text/html; charset=utf-8\r\n" };
                    let head = format!("HTTP/1.1 {status}\r\n{ty}Content-Length: {}\r\n{extra}Connection: close\r\n\r\n", body.len());
                    let _ = s.write_all(head.as_bytes());
                    let _ = s.write_all(body.as_bytes());
                });
            }
        });
        Site { base: format!("http://{ip}:{port}"), routes, log, released }
    }

    fn release(&self, path: &str) {
        self.released.0.lock().unwrap().push(path.to_string());
        self.released.1.notify_all();
    }

    fn page(&self, path: &str, body: &str) {
        self.page_with(path, "", body);
    }

    fn page_with(&self, path: &str, headers: &str, body: &str) {
        self.routes.lock().unwrap().insert(path.to_string(), (headers.to_string(), body.to_string()));
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    fn requests(&self, path: &str) -> Vec<String> {
        self.log.lock().unwrap().iter().filter(|r| r.split_whitespace().nth(1) == Some(path)).cloned().collect()
    }
}

fn net() -> NetContext {
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("127.0.0.2");
    client.allow_http("127.0.0.3");
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true }
}

fn processes(entry: &str, env: Vec<(OsString, OsString)>) -> Processes {
    // El tope de espera a un proceso que no gasta CPU antes de matarlo: corto para los marcos
    // hostiles que duermen para siempre, que solo se cierran en el, y sin alcance para el que gira,
    // que tiene que cerrarse por la CPU que gasta.
    let cap = match env.iter().find(|(k, _)| k == "RSM_HOSTIL").and_then(|(_, v)| v.to_str()) {
        Some("colgado" | "parpadeo" | "esperando") => 8,
        Some("bucle") => 3600,
        _ => 60,
    };
    // Plazo corto tras una pulsacion solo para la pestana que deja de contestar a ella.
    let cfg_env = env.clone();
    let quick = env.iter().any(|(k, v)| k == "RSM_HOSTIL" && v.to_str().is_some_and(|v| v.starts_with("pestana_colgada")));
    let cfg = HostConfig {
        launch_args: [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        launch_env: env,
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(3),
        hang_cap: Duration::from_secs(cap),
        input_hang_timeout: Duration::from_secs(if quick { 1 } else { 15 }),
        log_console: true,
        // "hambre...", "parpadeo": un marco que no carga del todo se quedaria con prioridad normal
        // su plazo entero; sin plazo esta como pasado el, en segundo plano.
        frame_load_priority: match cfg_env.iter().find(|(k, _)| k == "RSM_HOSTIL").and_then(|(_, v)| v.to_str()) {
            Some("hambre" | "hambre_arranque" | "parpadeo") => Duration::ZERO,
            _ => HostConfig::default().frame_load_priority,
        },
        // El renderer que miente no pinta, y sus muchos ataques no necesitan proceso de GPU.
        gpu: if env_is(&cfg_env, "aislado") { Default::default() } else { gpu_on() },
        popups_without_gesture: env_is(&cfg_env, "direccion"),
        service_workers: env_is(&cfg_env, "aislado").then(rsmium::host::ServiceWorkerTimeouts::default),
        devices: if env_is(&cfg_env, "aparatos") { fake_devices() } else { Default::default() },
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

fn env_is(env: &[(OsString, OsString)], scenario: &str) -> bool {
    env.iter().any(|(k, v)| k == "RSM_HOSTIL" && v == scenario)
}

/// Navega como lo hace el navegador: pide el documento y lo entrega al renderer de su sitio.
fn load(p: &mut Processes, net: &NetContext, url: &str) -> u32 {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let page = p
        .create_page(PageOptions {
            key: SiteKey::for_document(&head.url, &head.headers, true),
            net: net.clone(),
            width: 640,
            height: 400,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
        })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    page
}

/// Lo que la pestana ha ido contando: titulos, navegaciones y demas eventos.
#[derive(Default)]
struct Seen {
    titles: Vec<String>,
    events: Vec<PageEvent>,
}

impl Seen {
    fn title(&self) -> &str {
        self.titles.last().map_or("", String::as_str)
    }
}

/// Procesa eventos hasta que `done` o se agote el plazo. Devuelve si se cumplio.
fn pump(p: &mut Processes, seen: &mut Seen, timeout: Duration, mut done: impl FnMut(&Processes, &Seen) -> bool) -> bool {
    let end = Instant::now() + timeout;
    loop {
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            if let PageEvent::Title { title, .. } = &e {
                seen.titles.push(title.clone());
            }
            seen.events.push(e);
        }
        if done(p, seen) {
            return true;
        }
        if Instant::now() >= end {
            return false;
        }
        p.wait(Duration::from_millis(30));
    }
}

/// Como [`pump`], pero sin plazo fijo: espera mientras la pestana `page` avance (eventos nuevos,
/// procesos, marcos y sus URL, lineas de consola) y solo se rinde tras `idle` sin ningun avance.
/// Asi una maquina cargada, que va lenta pero avanza, no la hace fallar (regla 9). El tope de 10
/// minutos solo existe para que una pagina que no para de cambiar no deje la prueba colgada.
fn pump_progress(p: &mut Processes, seen: &mut Seen, page: u32, idle: Duration, mut done: impl FnMut(&Processes, &Seen) -> bool) -> bool {
    let cap = Instant::now() + Duration::from_secs(600);
    let mark = |p: &Processes, s: &Seen| (s.events.len(), p.process_count(), p.frame_pages(page), p.console(page).len());
    let mut last = mark(p, seen);
    let mut since = Instant::now();
    loop {
        if pump(p, seen, Duration::from_millis(250), &mut done) {
            return true;
        }
        let now = mark(p, seen);
        if now != last {
            (last, since) = (now, Instant::now());
        } else if since.elapsed() >= idle || Instant::now() >= cap {
            return false;
        }
    }
}

fn wait_title(p: &mut Processes, seen: &mut Seen, what: &str) {
    let ok = pump_progress(p, seen, 1, Duration::from_secs(40), |_, s| s.title().contains(what));
    assert!(ok, "se esperaba un titulo con {what:?}; titulos: {:?}; consola: {:#?}", seen.titles, p.console(1));
}

/// Pixel BGRA de lo que muestra la pestana.
fn pixel(p: &Processes, page: u32, x: u32, y: u32) -> [u8; 4] {
    let img = p.content(page).expect("contenido");
    let at = ((y * img.width + x) * 4) as usize;
    [img.data[at], img.data[at + 1], img.data[at + 2], img.data[at + 3]]
}

const BLUE: [u8; 4] = [255, 0, 0, 255];
const RED: [u8; 4] = [0, 0, 255, 255];
const GREEN: [u8; 4] = [0, 128, 0, 255];

fn wait_pixel(p: &mut Processes, seen: &mut Seen, page: u32, x: u32, y: u32, want: [u8; 4]) {
    let ok = pump_progress(p, seen, page, Duration::from_secs(40), |p, _| p.content(page).is_some() && pixel(p, page, x, y) == want);
    assert!(ok, "pixel ({x},{y}) = {:?}, se esperaba {want:?}; consola: {:#?}", pixel(p, page, x, y), p.console(page));
}

/// Lo que una pagina manda a otra ventana en una sola tarea llega todo, entero y en orden: mas
/// mensajes y mas bytes de los que caben en su ventana de envio, y mensajes mas grandes que un
/// mensaje del canal. Lo que no cabe espera en quien lo manda.
#[test]
fn messages_sent_in_one_task_all_arrive_in_order_whatever_their_size() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page(
        "/hijo",
        "<!DOCTYPE html><script>
        let next = 0, bad = '';
        onmessage = e => {
          const d = typeof e.data === 'number' ? { i: e.data } : e.data;
          if (d.i !== next++) bad ||= 'orden:' + d.i + '/' + (next - 1);
          if (d.s !== undefined && (d.s.length !== d.len || d.s[d.len - 1] !== d.c)) bad ||= 'contenido:' + d.i;
          if (e.ports.length) e.ports[0].onmessage = m => parent.postMessage(`llegan:${next} puerto:${m.data.length} ${bad}`, '*');
        };
        parent.postMessage('listo', '*');
        </script>",
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>esperando</title><iframe src='{}'></iframe><script>
            let grande = '';
            onmessage = e => {{
              if (e.data !== 'listo') {{ document.title = e.data.trim() + ' ' + grande; return; }}
              const f = frames[0];
              let i = 0;
              const send = (c, len) => f.postMessage({{ i: i++, s: c.repeat(len), len, c }}, '*');
              while (i < 6000) f.postMessage(i++, '*');
              for (let k = 0; k < 20; k++) send('x', 1 << 20);
              send('\\u00e9', 5 << 20);
              send('\\u4e00', 3 << 20);
              const ch = new MessageChannel();
              f.postMessage({{ i: i++ }}, '*', [ch.port2]);
              ch.port1.postMessage('y'.repeat(5 << 20));
              try {{ f.postMessage(new ArrayBuffer(129 << 20), '*'); grande = 'enviado'; }} catch (x) {{ grande = x.name; }}
            }};
            </script>",
            b.url("/hijo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    load(&mut p, &net(), &a.url("/"));
    let mut seen = Seen::default();
    wait_title(&mut p, &mut seen, "llegan:");
    assert_eq!(seen.title(), format!("llegan:6023 puerto:{} DataCloneError", 5 << 20));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo mandado antes de que el documento navegue llega antes de que se vaya, aunque una parte
/// siga esperando su turno en quien lo manda.
#[test]
fn messages_sent_before_leaving_arrive() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/hijo", "<!DOCTYPE html><script>for (let i = 0; i < 5000; i++) parent.postMessage(i, '*'); location.href = '/otro';</script>");
    b.page("/otro", "<!DOCTYPE html><script>parent.postMessage('otro', '*');</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>esperando</title><iframe src='{}'></iframe><script>
            let n = 0;
            onmessage = e => {{ if (e.data === n) n++; else if (e.data === 'otro') document.title = 'antes:' + n; }};
            </script>",
            b.url("/hijo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    load(&mut p, &net(), &a.url("/"));
    let mut seen = Seen::default();
    wait_title(&mut p, &mut seen, "antes:");
    assert_eq!(seen.title(), "antes:5000");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El documento de un marco de texto plano o JSON es del origen de su URL, como cualquier otro:
/// quien lo incrusta lee lo que llego (asi se lee la respuesta de un formulario con `target`).
#[test]
fn a_frame_showing_text_is_read_by_its_parent() {
    let a = Site::start("127.0.0.1");
    a.page_with("/texto", "Content-Type: text/plain\r\n", "hola <b>");
    a.page_with("/datos", "Content-Type: application/json\r\n", "{\"a\":1}");
    a.page(
        "/",
        "<!DOCTYPE html><title>esperando</title><iframe src='/texto'></iframe><iframe src='/datos'></iframe><script>
        onload = () => {
          try {
            document.title = 'leido:' + [...document.querySelectorAll('iframe')].map(f => f.contentDocument.body.textContent).join('|');
          } catch (e) { document.title = 'leido:' + e.name; }
        };
        </script>",
    );
    let mut p = processes("engine_child_entry", vec![]);
    load(&mut p, &net(), &a.url("/"));
    let mut seen = Seen::default();
    wait_title(&mut p, &mut seen, "leido:");
    assert_eq!(seen.title(), "leido:hola <b>|{\"a\":1}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que aun espera su turno en quien lo manda llega aunque el navegador quite entretanto su
/// documento: la pagina quita el marco cuando lleva recibida mas de una ventana de lo suyo.
#[test]
fn held_messages_arrive_after_their_frame_is_removed() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/hijo", "<!DOCTYPE html><script>for (let i = 0; i < 2000; i++) parent.postMessage(i, '*');</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>esperando</title><iframe src='{}'></iframe><script>
            let n = 0;
            onmessage = e => {{
              if (e.data !== n) return;
              if (++n === 1100) document.querySelector('iframe').remove();
              if (n === 2000) document.title = 'todos, marcos:' + frames.length;
            }};
            </script>",
            b.url("/hijo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    load(&mut p, &net(), &a.url("/"));
    let mut seen = Seen::default();
    wait_title(&mut p, &mut seen, "todos");
    assert_eq!(seen.title(), "todos, marcos:0");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un marco de otro sitio: va en otro proceso, se pinta dentro de la pagina, y los dos
/// documentos se hablan con `postMessage` viendo cada uno el origen real del otro.
#[test]
fn cross_site_frame_is_isolated_composited_and_can_talk() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page(
        "/hijo",
        "<!DOCTYPE html><body style='margin:0;background:blue'><script>
        addEventListener('message', e => {
          if (e.data === 'verde') { document.body.style.background = 'green'; parent.postMessage('verde', '*'); return; }
          let dom = 'sin';
          try { dom = typeof parent.document; } catch (x) { dom = x.name; }
          parent.postMessage({ eco: e.data, de: e.origin, padreEsTop: parent === top, fuente: e.source === parent, dom, yo: self !== top, nombre: name }, '*');
        });
        </script>",
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body style='margin:0;background:red'>
            <iframe id=f name=caja src='{}' style='border:0;position:absolute;left:100px;top:50px;width:300px;height:200px'></iframe>
            <p id=texto style='position:absolute;left:0;top:300px;margin:0;font:bold 40px sans-serif;color:black'></p>
            <script>
            const f = document.getElementById('f');
            let cargas = 0;
            addEventListener('keydown', () => f.contentWindow.postMessage('verde', '*'));
            addEventListener('message', e => {{
              if (e.data === 'verde') {{ document.body.style.background = 'green'; return; }}
              if (e.data && e.data.eco) document.getElementById('texto').textContent = 'MMMMMMMMMMMM';
              document.title = 'msg ' + e.origin + ' ' + JSON.stringify(e.data) + ' ' + (e.source === f.contentWindow) + ' cargas=' + cargas + ' n=' + length + ' doc=' + f.contentDocument;
            }});
            f.addEventListener('load', () => {{
              cargas++;
              f.contentWindow.postMessage({{ hola: [1, 'dos', {{ fecha: new Date(5), mapa: new Map([[1, 2]]) }}] }}, '{}');
            }});
            </script>",
            b.url("/hijo"),
            b.base
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "msg ");
    let t = seen.title().to_string();
    // El origen lo puso el navegador; los datos llegan clonados, no como texto.
    assert!(t.starts_with(&format!("msg {} ", b.base)), "{t}");
    assert!(t.contains(&format!("\"de\":\"{}\"", a.base)), "{t}");
    assert!(t.contains("\"eco\":{\"hola\":[1,\"dos\",{\"fecha\":\"1970-01-01T00:00:00.005Z\",\"mapa\":{}}]}"), "{t}");
    assert!(t.contains("\"padreEsTop\":true") && t.contains("\"fuente\":true") && t.contains("\"yo\":true") && t.contains("\"nombre\":\"caja\""), "{t}");
    // Otra ventana no deja ver su documento.
    assert!(t.contains("\"dom\":\"SecurityError\"") && t.ends_with(" true cargas=1 n=1 doc=null"), "{t}");

    // Dos sitios, dos procesos; el arbol solo lo conoce el navegador.
    let frames = p.frame_pages(page);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert_eq!((frames[0].1, frames[0].2.as_str()), (1, b.url("/hijo").as_str()));
    assert_eq!(p.process_count(), 2);
    assert_ne!(p.page_pid(page), p.page_pid(frames[0].0));
    assert_eq!(p.top_of(frames[0].0), page);

    // El marco se ve dentro de la pagina, en su sitio y con su tamano.
    wait_pixel(&mut p, &mut seen, page, 250, 150, BLUE);
    assert_eq!(pixel(&p, page, 50, 150), RED);
    assert_eq!(pixel(&p, page, 101, 51), BLUE);
    assert_eq!(pixel(&p, page, 399, 249), BLUE);
    assert_eq!(pixel(&p, page, 401, 150), RED);
    assert_eq!(pixel(&p, page, 250, 251), RED);

    // La peticion del marco salio como navegacion de iframe desde el otro sitio.
    let req = b.requests("/hijo").pop().expect("peticion del marco").to_ascii_lowercase();
    assert!(req.contains("sec-fetch-dest: iframe") && req.contains("sec-fetch-site: cross-site"), "{req}");
    assert!(req.contains(&format!("referer: {}/", a.base)), "{req}");

    // El texto que la pagina escribio al recibir el mensaje esta pintado.
    let dark = |p: &Processes| (300..340).flat_map(|y| (0..300).map(move |x| (x, y))).filter(|(x, y)| pixel(p, page, *x, *y) == [0, 0, 0, 255]).count();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(20), |p, _| dark(p) > 500), "pixeles de texto: {}", dark(&p));
    // Lo que un documento cambia al recibir un mensaje se pinta, en la pagina y en el marco.
    let child = frames[0].0;
    p.input(page, InputEvent::Key { key: 0x41, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() });
    wait_pixel(&mut p, &mut seen, page, 250, 150, GREEN);
    wait_pixel(&mut p, &mut seen, page, 50, 150, GREEN);
    assert_eq!(p.top_of(child), page);

    // Al cerrar la pestana se van el marco y su proceso.
    p.close_page(page);
    assert_eq!(p.process_count(), 0);
    assert!(p.frame_pages(page).is_empty());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

fn click(p: &mut Processes, page: u32, x: i32, y: i32) {
    let mods = Modifiers::default();
    p.input(page, InputEvent::MouseMove { x, y, buttons: 0, mods });
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x, y, clicks: 1, mods });
    p.input(page, InputEvent::MouseUp { button: MouseButton::Left, x, y, mods });
}

/// Pagina de marco que cuenta a quien la contiene lo que le llega del usuario.
const ECHO: &str = "<!DOCTYPE html><body style='margin:0;background:blue'><script>
addEventListener('mousedown', e => parent.postMessage('clic ' + e.clientX + ',' + e.clientY, '*'));
addEventListener('keydown', e => parent.postMessage('tecla ' + e.key, '*'));
</script>";

/// Lo que el documento recorta o tapa de un marco no se pinta, y el raton va a lo que el
/// Un marco de otro sitio no recibe las Client Hints de alta entropia, ni en su documento ni en
/// sus subrecursos a su propio origen, aunque su origen las pidiera como nivel superior: solo van
/// al origen de la pestana.
#[test]
fn third_party_frame_gets_no_high_entropy_hints() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page_with("/ch", "Accept-CH: Sec-CH-UA-Arch\r\n", "pide");
    b.page("/img", "x");
    b.page("/marco", "<!DOCTYPE html><img src=/img>");
    a.page("/", &format!("<!DOCTYPE html><title>espera</title><iframe src='{}'></iframe>", b.url("/marco")));
    let mut net = net();
    let ch =
        rsm_net::ClientHints { brands: "\"B\";v=\"1\"".into(), full_version_list: String::new(), full_version: String::new(), platform_version: String::new() };
    let client = Client::new(Config { incognito: true, client_hints: Some(ch), ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    client.allow_http("127.0.0.2");
    net.client = client;
    // B pide la arquitectura como nivel superior; con B arriba, su subrecurso la lleva.
    net.client.fetch(Request::navigate(Url::parse(&b.url("/ch")).unwrap())).collect().unwrap();
    let top_b = Url::parse(&b.url("/")).unwrap();
    let mut r = Request::subresource(Url::parse(&b.url("/img")).unwrap(), &top_b, rsm_net::Destination::Image, rsm_url::Site::from_url(&top_b));
    r.top_level_origin = Some(top_b.origin());
    r.allow_local_network = true;
    net.client.fetch(r).collect().unwrap();
    let arch = |reqs: Vec<String>| reqs.iter().filter(|r| r.to_ascii_lowercase().contains("sec-ch-ua-arch")).count();
    assert_eq!(arch(b.requests("/img")), 1);
    // Como marco de A: ni el documento ni la imagen.
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/"));
    assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |_, _| b.requests("/img").len() >= 2), "{:#?}", b.log.lock().unwrap());
    assert_eq!(b.requests("/marco").len(), 1);
    assert_eq!(arch(b.requests("/marco")), 0, "{:?}", b.requests("/marco"));
    assert_eq!(arch(b.requests("/img")), 1, "{:?}", b.requests("/img"));
    assert!(b.requests("/img").last().unwrap().to_ascii_lowercase().contains("sec-ch-ua:"));
}

/// usuario ve: al marco solo donde esta a la vista. El teclado sigue a la ultima pulsacion.
#[test]
fn frame_is_clipped_covered_and_input_goes_to_what_is_seen() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/eco", ECHO);
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body style='margin:0;background:red'>
            <div style='position:absolute;left:100px;top:50px;width:250px;height:200px;overflow:hidden'>
              <iframe src='{}' style='border:0;display:block;width:300px;height:200px'></iframe>
            </div>
            <div style='position:absolute;left:150px;top:100px;width:100px;height:50px;background:green'></div>
            <script>
            addEventListener('message', e => document.title = e.data);
            addEventListener('mousedown', e => document.title = 'padre ' + e.clientX + ',' + e.clientY);
            addEventListener('keydown', e => document.title = 'tecla del padre ' + e.key);
            </script>",
            b.url("/eco")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_pixel(&mut p, &mut seen, page, 120, 70, BLUE);
    // Tapado por un elemento del documento, y recortado por un ancestro con `overflow`.
    assert_eq!(pixel(&p, page, 200, 120), GREEN);
    assert_eq!(pixel(&p, page, 349, 150), BLUE);
    assert_eq!(pixel(&p, page, 360, 150), RED);

    // En el marco, con sus coordenadas.
    click(&mut p, page, 120, 70);
    wait_title(&mut p, &mut seen, "clic 20,20");
    // Sobre lo que lo tapa: es del documento, no del marco.
    click(&mut p, page, 200, 120);
    wait_title(&mut p, &mut seen, "padre 200,120");
    // En la parte recortada del marco.
    click(&mut p, page, 360, 150);
    wait_title(&mut p, &mut seen, "padre 360,150");
    assert_eq!(p.page_at(page, 120, 70).0, p.frame_pages(page)[0].0);
    assert_eq!(p.page_at(page, 200, 120).0, page);
    assert_eq!(p.page_at(page, 360, 150).0, page);

    // El teclado va a quien recibio la ultima pulsacion.
    let key = |pressed| InputEvent::Key { key: 0x41, scancode: 0, pressed, repeat: false, mods: Modifiers::default() };
    p.input(page, key(true));
    p.input(page, key(false));
    wait_title(&mut p, &mut seen, "tecla del padre a");
    click(&mut p, page, 300, 200);
    wait_title(&mut p, &mut seen, "clic 200,150");
    p.input(page, key(true));
    wait_title(&mut p, &mut seen, "tecla a");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// `X-Frame-Options`, `frame-ancestors` y `frame-src` los aplica el navegador: el documento
/// prohibido no llega a ningun renderer, y `load` se dispara igual (no delata nada).
#[test]
fn embedding_policies_are_enforced_by_the_browser() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    let secret = "<!DOCTYPE html><body><script>parent.postMessage('SECRETO', '*')</script>";
    b.page_with("/deny", "X-Frame-Options: DENY\r\n", secret);
    b.page_with("/same", "X-Frame-Options: SAMEORIGIN\r\n", secret);
    b.page_with("/none", "Content-Security-Policy: frame-ancestors 'none'\r\n", secret);
    b.page_with(
        "/solo-a",
        &format!("Content-Security-Policy: frame-ancestors {}\r\nX-Frame-Options: DENY\r\n", a.base),
        "<!DOCTYPE html><body><script>parent.postMessage('permitido', '*')</script>",
    );
    b.page("/prohibido-por-a", secret);
    let frames: String =
        ["/deny", "/same", "/none", "/solo-a"].iter().map(|x| format!("<iframe src='{}' onload='cargas++; pinta()'></iframe>", b.url(x))).collect();
    a.page(
        "/",
        &format!("<!DOCTYPE html><title>espera</title><script>let cargas = 0, dichos = []; function pinta() {{ document.title = 'cargas=' + cargas + ' ' + dichos.join(); }} addEventListener('message', e => {{ dichos.push(e.data); pinta(); }});</script>{frames}"),
    );
    a.page_with(
        "/csp",
        "Content-Security-Policy: frame-src 'self'\r\n",
        &format!("<!DOCTYPE html><title>espera</title><iframe src='{}' onload=\"document.title='csp cargado'\"></iframe>", b.url("/prohibido-por-a")),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("cargas=4") && s.title().contains("permitido"));
    assert_eq!(seen.title(), "cargas=4 permitido", "consola: {:#?}", p.console(page));
    let frames = p.frame_pages(page);
    assert_eq!(frames.len(), 1, "{frames:?}");
    assert!(frames[0].2.ends_with("/solo-a"));
    let console = p.console(page).join("\n");
    assert_eq!(console.matches("Marco bloqueado").count(), 3, "{console}");
    assert!(console.contains("X-Frame-Options") && console.contains("frame-ancestors"), "{console}");

    // `frame-src` de quien incrusta: la peticion ni sale.
    let page2 = load(&mut p, &net, &a.url("/csp"));
    wait_title(&mut p, &mut seen, "csp cargado");
    assert!(p.frame_pages(page2).is_empty());
    assert!(b.requests("/prohibido-por-a").is_empty());
    assert!(p.console(page2).join("\n").contains("frame-src"));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un 204, una descarga o `window.stop()` no cambian el documento de un marco ni su direccion: el
/// elemento no recibe `load` y quien lo contiene deja de esperarlo.
#[test]
fn a_frame_keeps_its_document_when_nothing_arrives() {
    let a = Site::start("127.0.0.1");
    let script = "<script>let cargas = []; addEventListener('load', () => { document.title = 'listo ' + cargas.join() + ' ' + Array.from({ length: frames.length }, (_, i) => frames[i].location.href).join(' '); });</script>";
    a.page("/dentro", "<!DOCTYPE html><p>dentro</p>");
    a.page_with("/adjunto", "Content-Disposition: attachment\r\n", "<!DOCTYPE html><p>adjunto</p>");
    a.page(
        "/",
        &format!("<!DOCTYPE html><title>espera</title>{script}<iframe src=/sin-contenido onload=\"cargas.push('vacio')\"></iframe><iframe src=/dentro onload=\"cargas.push('dentro')\"></iframe><iframe src=/adjunto onload=\"cargas.push('adjunto')\"></iframe>"),
    );
    a.page(
        "/parada",
        &format!("<!DOCTYPE html><title>espera</title>{script}<iframe src=/nunca onload=\"cargas.push('nunca')\"></iframe><script>addEventListener('DOMContentLoaded', () => window.stop())</script>"),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "listo");
    assert_eq!(seen.title(), format!("listo dentro about:blank {} about:blank", a.url("/dentro")));
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/parada"));
    let ok = pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("listo"));
    assert!(ok, "titulos: {:?}; consola: {:#?}", seen.titles, p.console(page));
    assert_eq!(seen.title(), "listo about:blank");
}

/// Un `<frame>` de un `<frameset>` va por los mismos caminos que un `<iframe>`: su proceso por
/// sitio y su origen, `X-Frame-Options` y `frame-ancestors` del destino y `frame-src` de quien lo
/// incrusta. Y no tiene `sandbox` ni `srcdoc`: escritos en un `<frame>`, no cambian nada.
#[test]
fn frameset_frames_follow_the_iframe_policies() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    let tell = "<!DOCTYPE html><body><script>
      let s = 'sin'; try { localStorage.setItem('k', '1'); s = localStorage.getItem('k'); } catch (e) { s = e.name; }
      const m = getComputedStyle(document.body);
      parent.postMessage(NOMBRE + ' origen=' + origin + ' almacen=' + s + ' margen=' + m.marginLeft + ',' + m.marginTop, '*');
    </script>";
    b.page("/libre", &tell.replace("NOMBRE", "'libre'"));
    b.page("/con-sandbox", &tell.replace("NOMBRE", "'con-sandbox'"));
    let secret = "<!DOCTYPE html><body><script>parent.postMessage('SECRETO', '*')</script>";
    b.page_with("/deny", "X-Frame-Options: DENY\r\n", secret);
    b.page_with("/none", "Content-Security-Policy: frame-ancestors 'none'\r\n", secret);
    b.page("/prohibido-por-a", secret);
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><html><head><title>espera</title><script>
            let dichos = [], cargas = 0;
            function pinta() {{ document.title = 'cargas=' + cargas + ' n=' + length + ' | ' + dichos.sort().join(' | '); }}
            addEventListener('message', e => {{ dichos.push(e.data + ' visto=' + e.origin); pinta(); }});
            </script></head>
            <frameset cols='*,*,*,*,*'>
            <frame src='{}' marginwidth=0 marginheight=0 onload='cargas++; pinta()'>
            <frame sandbox src='{}' onload='cargas++; pinta()'>
            <frame src='{}' onload='cargas++; pinta()'>
            <frame src='{}' onload='cargas++; pinta()'>
            <frame srcdoc=\"<script>parent.postMessage('SRCDOC', '*')</script>\" onload='cargas++; pinta()'>
            </frameset></html>",
            b.url("/libre"),
            b.url("/con-sandbox"),
            b.url("/deny"),
            b.url("/none")
        ),
    );
    a.page_with(
        "/csp",
        "Content-Security-Policy: frame-src 'self'\r\n",
        &format!("<!DOCTYPE html><html><head><title>espera</title></head><frameset rows='*'><frame src='{}' onload=\"document.title='csp cargado'\"></frameset></html>", b.url("/prohibido-por-a")),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("cargas=5") && s.title().matches(" | ").count() == 2);
    let t = seen.title().to_string();
    // Cinco marcos para la ventana, como cinco `<iframe>`.
    assert!(t.starts_with("cargas=5 n=5 | "), "{t}");
    // Su origen y su almacenamiento son los del otro sitio; `sandbox` en un `<frame>` no aisla.
    // `marginwidth`/`marginheight` llegan al `body` del documento de otro sitio, y nada mas.
    assert!(t.contains(&format!("libre origen={0} almacen=1 margen=0px,0px visto={0}", b.base)), "{t}");
    assert!(t.contains(&format!("con-sandbox origen={0} almacen=1 margen=8px,8px visto={0}", b.base)), "{t}");
    // Las politicas del destino se aplican: ni el `SECRETO` ni el `srcdoc` (que un `<frame>` no tiene).
    assert!(!t.contains("SECRETO") && !t.contains("SRCDOC"), "{t}");
    let console = p.console(page).join("\n");
    assert_eq!(console.matches("Marco bloqueado").count(), 2, "{console}");
    assert!(console.contains("X-Frame-Options") && console.contains("frame-ancestors"), "{console}");
    // Otro sitio, otro proceso; los de un mismo sitio lo comparten.
    assert_eq!(p.process_count(), 2);
    let frames = p.frame_pages(page);
    let libre = frames.iter().find(|f| f.2.ends_with("/libre")).expect("marco libre");
    assert_ne!(p.page_pid(page), p.page_pid(libre.0));
    assert_eq!(p.top_of(libre.0), page);
    let req = b.requests("/libre").pop().expect("peticion del marco").to_ascii_lowercase();
    assert!(req.contains("sec-fetch-site: cross-site") && req.contains(&format!("referer: {}/", a.base)), "{req}");

    // `frame-src` de quien incrusta: la peticion ni sale.
    let page2 = load(&mut p, &net, &a.url("/csp"));
    wait_title(&mut p, &mut seen, "csp cargado");
    assert!(p.frame_pages(page2).is_empty());
    assert!(b.requests("/prohibido-por-a").is_empty());
    assert!(p.console(page2).join("\n").contains("frame-src"));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// `marginwidth`/`marginheight` de un `<iframe>` llegan al `body` del documento del marco, sea del
/// mismo sitio (mismo proceso) o de otro.
#[test]
fn frame_margins_reach_documents_of_any_site() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    let tell = "<!DOCTYPE html><body><script>
      const m = getComputedStyle(document.body);
      parent.postMessage(location.host + location.pathname + ' ' + m.marginLeft + ',' + m.marginTop, '*');
    </script>";
    a.page("/m", tell);
    b.page("/m", tell);
    b.page("/n", tell);
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><script>
            let dichos = [];
            addEventListener('message', e => {{ dichos.push(e.data); document.title = dichos.sort().join(' | '); }});
            </script>
            <iframe src='/m' marginwidth=0 marginheight=0></iframe>
            <iframe src='{}' marginwidth=0 marginheight=5></iframe>
            <iframe src='{}'></iframe>",
            b.url("/m"),
            b.url("/n")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    let told = pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().matches(" | ").count() == 2);
    assert!(told, "los tres marcos no contestaron: {:?}; consola: {:#?}", seen.titles, p.console(page));
    let host = |s: &Site| s.base.trim_start_matches("http://").to_string();
    let want = [format!("{}/m 0px,0px", host(&a)), format!("{}/m 0px,5px", host(&b)), format!("{}/n 8px,8px", host(&b))];
    let mut want = want.to_vec();
    want.sort();
    assert_eq!(seen.title(), want.join(" | "), "consola: {:#?}", p.console(page));
    assert_eq!(p.process_count(), 2);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// `sandbox` y `srcdoc`: el origen de cada documento lo fija el navegador.
#[test]
fn sandbox_and_srcdoc_origins() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    let tell = "<!DOCTYPE html><body><script>
      let c = 'sin'; try { document.cookie = 'k=1'; c = document.cookie; } catch (e) { c = 'error'; }
      let s = 'sin'; try { localStorage.setItem('k', '1'); s = localStorage.getItem('k'); } catch (e) { s = e.name; }
      parent.postMessage(NOMBRE + ' origen=' + origin + ' cookie=' + c + ' almacen=' + s, '*');
    </script>";
    b.page("/libre", &tell.replace("NOMBRE", "'libre'"));
    b.page("/aislado", &tell.replace("NOMBRE", "'aislado'"));
    b.page("/mudo", &tell.replace("NOMBRE", "'mudo'"));
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><script>
            let dichos = [], cargas = 0;
            function pinta() {{ document.title = 'cargas=' + cargas + ' | ' + dichos.sort().join(' | '); }}
            addEventListener('message', e => {{ dichos.push(e.data + ' visto=' + e.origin); pinta(); }});
            </script>
            <iframe src='{}' onload='cargas++; pinta()'></iframe>
            <iframe sandbox='allow-scripts' src='{}' onload='cargas++; pinta()'></iframe>
            <iframe sandbox src='{}' onload='cargas++; pinta()'></iframe>
            <iframe srcdoc=\"<script>parent.postMessage('srcdoc origen=' + origin + ' url=' + location.href + ' base=' + document.baseURI, '*')</script>\" onload='cargas++; pinta()'></iframe>
            <iframe sandbox='allow-scripts' srcdoc=\"<script>parent.postMessage('srcdoc-aislado origen=' + origin, '*')</script>\" onload='cargas++; pinta()'></iframe>",
            b.url("/libre"),
            b.url("/aislado"),
            b.url("/mudo")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("cargas=5") && s.title().matches(" | ").count() == 4);
    let t = seen.title().to_string();
    // Un marco de otro sitio sin aislar: su origen, sin cookies (son de terceros) y con su
    // almacenamiento (particionado por el sitio de la pestana).
    assert!(t.contains(&format!("libre origen={0} cookie= almacen=1 visto={0}", b.base)), "{t}");
    // Aislado con scripts: origen opaco, sin cookies ni almacenamiento.
    assert!(t.contains("aislado origen=null cookie=error almacen=SecurityError visto=null"), "{t}");
    // Aislado sin `allow-scripts`: no ejecuta nada (pero su `load` llega).
    assert!(!t.contains("mudo"), "{t}");
    // `srcdoc` hereda el origen y la base de quien lo escribio; aislado, no.
    assert!(t.contains(&format!("srcdoc origen={0} url=about:srcdoc base={0}/ visto={0}", a.base)), "{t}");
    assert!(t.contains("srcdoc-aislado origen=null visto=null"), "{t}");
    // Con su origen: el `srcdoc` en el proceso de la pagina y el de otro sitio en el suyo. Sin el,
    // aparte de ambos: los dos de ese sitio juntos y el `srcdoc` aislado en otro.
    let frames = p.frame_pages(page);
    assert_eq!(frames.len(), 5);
    let pid = |url: String| frames.iter().filter(|f| f.2 == url).map(|f| p.page_pid(f.0).unwrap()).collect::<Vec<_>>();
    let (own, free, apart) = (p.page_pid(page).unwrap(), pid(b.url("/libre"))[0], pid(b.url("/aislado"))[0]);
    assert_eq!(pid(b.url("/mudo")), [apart]);
    let mut written = pid("about:srcdoc".to_string());
    written.sort_by_key(|x| *x != own);
    assert_eq!(written[0], own);
    assert!(![own, free, apart].contains(&written[1]) && own != free && own != apart && free != apart, "{own} {free} {apart} {written:?}");
    assert_eq!(p.process_count(), 4);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// `location.ancestorOrigins` lo dice el navegador, como en Chrome 159: del mas cercano a la
/// pestana, sin ocultar nada por `referrerpolicy` y con `null` para los documentos opacos.
#[test]
fn ancestor_origins_are_told_by_the_browser() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    let say = |name: &str| format!("<script>top.postMessage('{name}=' + JSON.stringify([...location.ancestorOrigins]), '*')</script>");
    c.page("/nieto", &say("nieto"));
    c.page("/bajo", &say("bajo"));
    b.page("/hijo", &format!("<!DOCTYPE html>{}<iframe src='{}'></iframe>", say("hijo"), c.url("/nieto")));
    b.page("/aislado", &format!("<!DOCTYPE html>{}<iframe src='{}'></iframe>", say("aislado"), c.url("/bajo")));
    a.page_with(
        "/",
        "Referrer-Policy: no-referrer\r\n",
        &format!(
            "<!DOCTYPE html><title>espera</title><script>
            const dichos = [];
            addEventListener('message', e => {{ dichos.push(e.data); if (dichos.length == 6) document.title = 'ya|' + dichos.sort().join('|'); }});
            </script>{}
            <iframe referrerpolicy=no-referrer src='{}'></iframe>
            <iframe sandbox=allow-scripts src='{}'></iframe>
            <iframe srcdoc=\"<script>parent.postMessage('srcdoc=' + JSON.stringify([...location.ancestorOrigins]), '*')</script>\"></iframe>",
            say("arriba"),
            b.url("/hijo"),
            b.url("/aislado")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "ya|");
    let (top, child) = (&a.base, &b.base);
    let want = format!("ya|aislado=[\"{top}\"]|arriba=[]|bajo=[\"null\",\"{top}\"]|hijo=[\"{top}\"]|nieto=[\"{child}\",\"{top}\"]|srcdoc=[\"{top}\"]");
    assert_eq!(seen.title(), want);
    assert!(p.has_page(page) && p.violations.is_empty(), "{:?}", p.violations);
}

/// Entrega el documento de `url` a una pagina nueva como la pestana `tab` del navegador.
fn load_in_tab(p: &mut Processes, net: &NetContext, url: &str, tab: u64) -> u32 {
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
    let key = p.tab_document_key(tab, &head, true);
    let page = p.create_page(PageOptions { key, net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
    p.tab_page(tab, page);
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    page
}

/// Renderers de verdad cuyas paginas pueden abrir ventanas sin pulsacion.
fn popups() -> Processes {
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        popups_without_gesture: true,
        log_console: true,
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

/// La pestana de una ventana emergente, que carga como la de la aplicacion: en la misma pagina
/// si el documento va en el mismo proceso y, si no, en una nueva.
struct Tab {
    id: u64,
    page: Option<(u32, SiteKey)>,
}

impl Tab {
    fn go(&mut self, p: &mut Processes, net: &NetContext, url: &str) {
        let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(url).unwrap())).collect().unwrap();
        let key = SiteKey::for_document(&head.url, &head.headers, net.incognito);
        let page = match self.page.take() {
            Some((page, old)) if old == key => page,
            old => {
                if let Some((page, _)) = old {
                    p.close_page(page);
                }
                let opts = PageOptions { key: key.clone(), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true };
                p.create_page(opts).unwrap()
            }
        };
        self.page = Some((page, key));
        p.tab_page(self.id, page);
        let doc = p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(p.document_data(page, doc, &body));
        p.document_end(page, doc, None);
    }

    /// La direccion a la que la pagina de la ventana pide ir.
    fn asks(&self, p: &mut Processes, seen: &mut Seen) -> String {
        let page = self.page.as_ref().unwrap().0;
        let find = |s: &Seen| {
            s.events.iter().find_map(|e| match e {
                PageEvent::Navigate { page: q, nav } if *q == page => Some(nav.url.to_string()),
                _ => None,
            })
        };
        assert!(pump_progress(p, seen, 1, Duration::from_secs(40), |_, s| find(s).is_some()), "{:?} {:#?}", seen.titles, p.console(1));
        let url = find(seen).unwrap();
        seen.events.clear();
        url
    }
}

/// La ventana que pide abrir un documento: la enlaza a la pestana `tab` y devuelve su direccion.
fn opened(p: &mut Processes, seen: &mut Seen, tab: u64) -> String {
    let find = |s: &Seen| {
        s.events.iter().find_map(|e| match e {
            PageEvent::Window { window, nav, .. } => Some((*window, nav.as_ref().unwrap().url.to_string())),
            _ => None,
        })
    };
    assert!(pump_progress(p, seen, 1, Duration::from_secs(40), |_, s| find(s).is_some()), "{:#?}", p.console(1));
    let (window, url) = find(seen).unwrap();
    p.bind_window(window, tab);
    seen.events.clear();
    url
}

/// El primer titulo que empieza por `prefix`, cuando llegue.
fn title_starting(p: &mut Processes, seen: &mut Seen, prefix: &str) -> String {
    let find = |s: &Seen| s.titles.iter().find(|t| t.starts_with(prefix)).cloned();
    let ok = pump_progress(p, seen, 1, Duration::from_secs(40), |_, s| find(s).is_some());
    assert!(ok, "se esperaba {prefix:?}; titulos: {:?}; consola: {:#?}", seen.titles, p.console(1));
    find(seen).unwrap()
}

/// El inicio de sesion por sondeo: quien abre una ventana lee su `location` cuando muestra un
/// documento de su mismo origen exacto, y solo entonces. Ni el paso por otros origenes, ni la
/// redireccion intermedia, ni otro puerto, ni un documento aislado dejan ver donde esta.
#[test]
fn a_popup_shows_its_location_to_its_opener_only_on_the_same_origin() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    let port = Site::start("127.0.0.1");
    let step = |name: &str, then: &str| format!("<!DOCTYPE html><script>opener.postMessage('{name}', '*'); onmessage = () => {{ {then} }};</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><iframe src='/vacio'></iframe><script>
            const vistas = [];
            const lee = () => {{ try {{ return w.location.href; }} catch (e) {{ return e.name; }} }};
            const w = window.open('{}', 'hija');
            setInterval(() => {{ const v = lee(); if (!vistas.includes(v)) vistas.push(v); }}, 50);
            let guardada, otra;
            const partes = () => {{
              const l = w.location; guardada = l.toString;
              let t = [l.origin, l.protocol, l.host, l.hostname, l.port, l.pathname, l.search, l.hash,
                String(l) === l.href, '' + l === l.href, l.toString() === l.href, l === w.location, 'hash' in l, Object.keys(l).length].join('|');
              try {{ w.document.title; t += '|document'; }} catch (e) {{ t += '|' + e.name; }}
              return t;
            }};
            onmessage = e => {{
              let t = e.data + ' ' + lee();
              if (e.data === 'vuelta') t += ' ' + partes();
              if (e.data === 'puerto') {{ try {{ t += ' ' + guardada(); }} catch (x) {{ t += ' ' + x.name; }} }}
              // La pide por su nombre otro documento, que no la abrio: recibe su direccion igual.
              if (e.data === 'fin') otra = frames[0].open('', 'hija');
              if (e.data === 'otra') {{ try {{ t += ' ' + otra.location.pathname; }} catch (x) {{ t += ' ' + x.name; }} }}
              if (e.data === 'aislada') t += ' ' + w.closed + ' vistas ' + vistas.join(' ');
              document.title = 'paso ' + t;
              w.postMessage('sigue', '*');
            }};
            </script>",
            b.url("/entrada")
        ),
    );
    a.page("/vacio", "<!DOCTYPE html>");
    b.page("/entrada", &step("entrada", &format!("location.href = '{}';", c.url("/medio"))));
    c.page("/medio", &step("medio", "location.href = '/salto';"));
    c.page_with("/salto", &format!("Location: {}\r\n", a.url("/vuelta?code=uno")), "");
    a.page(
        "/vuelta",
        &format!(
            "<!DOCTYPE html><script>
            const pasos = [
              () => {{ history.pushState(0, '', '/vuelta?code=dos'); opener.postMessage('empujado', '*'); }},
              () => {{ location.hash = 'tres'; opener.postMessage('fragmento', '*'); }},
              () => {{ location.href = '{}'; }},
            ];
            onmessage = () => pasos.shift()();
            opener.postMessage('vuelta', '*');
            </script>",
            port.url("/otro")
        ),
    );
    port.page("/otro", &step("puerto", &format!("location.href = '{}';", a.url("/fin"))));
    a.page(
        "/fin",
        "<!DOCTYPE html><script>
        const pasos = [() => opener.postMessage('otra', '*'), () => { location.href = '/aislada'; }];
        onmessage = () => pasos.shift()();
        opener.postMessage('fin', '*');
        </script>",
    );
    a.page_with("/aislada", "Content-Security-Policy: sandbox allow-scripts\r\n", &step("aislada", ""));

    let net = net();
    let mut p = popups();
    let mut seen = Seen::default();
    load_in_tab(&mut p, &net, &a.url("/"), 1);
    let mut tab = Tab { id: 2, page: None };
    let first = opened(&mut p, &mut seen, tab.id);
    tab.go(&mut p, &net, &first);
    let expect = |p: &mut Processes, seen: &mut Seen, step: &str, want: String| {
        assert_eq!(title_starting(p, seen, &format!("paso {step} ")), format!("paso {step} {want}"));
    };
    expect(&mut p, &mut seen, "entrada", "SecurityError".into());
    let next = tab.asks(&mut p, &mut seen);
    tab.go(&mut p, &net, &next);
    expect(&mut p, &mut seen, "medio", "SecurityError".into());
    let next = tab.asks(&mut p, &mut seen);
    tab.go(&mut p, &net, &next);
    let origin = &a.base;
    let host = origin.strip_prefix("http://").unwrap();
    let parts = format!("{origin}|http:|{host}|127.0.0.1|{}|/vuelta|?code=uno||true|true|true|true|true|12|SecurityError", host.split_once(':').unwrap().1);
    expect(&mut p, &mut seen, "vuelta", format!("{origin}/vuelta?code=uno {parts}"));
    expect(&mut p, &mut seen, "empujado", format!("{origin}/vuelta?code=dos"));
    expect(&mut p, &mut seen, "fragmento", format!("{origin}/vuelta?code=dos#tres"));
    let next = tab.asks(&mut p, &mut seen);
    tab.go(&mut p, &net, &next);
    expect(&mut p, &mut seen, "puerto", "SecurityError SecurityError".into());
    let next = tab.asks(&mut p, &mut seen);
    tab.go(&mut p, &net, &next);
    expect(&mut p, &mut seen, "fin", format!("{origin}/fin"));
    expect(&mut p, &mut seen, "otra", format!("{origin}/fin /fin"));
    let next = tab.asks(&mut p, &mut seen);
    tab.go(&mut p, &net, &next);
    let last = title_starting(&mut p, &mut seen, "paso aislada ");
    let rest = last.strip_prefix("paso aislada SecurityError false vistas ").unwrap_or_else(|| panic!("{last}"));
    // El sondeo no vio nunca una direccion de otro origen.
    assert!(rest.split(' ').all(|v| v == "SecurityError" || v.starts_with(&format!("{origin}/"))), "{rest}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que se ve de una ventana abierta del mismo origen segun la `Cross-Origin-Opener-Policy` de
/// las dos, el aislamiento entre origenes, `noopener` y la navegacion privada.
#[test]
fn a_popup_location_follows_opener_policy_isolation_and_private_browsing() {
    let same = "Cross-Origin-Opener-Policy: same-origin\r\n";
    let allow = "Cross-Origin-Opener-Policy: same-origin-allow-popups\r\n";
    let isolated = "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n";
    let restricted = &format!("{isolated}Permissions-Policy: cross-origin-isolated=()\r\n");
    let cases = [
        ("llana", "", "", "", "false /hija"),
        ("politica-en-la-ventana", "", same, "", "true SecurityError"),
        ("permite-emergentes", allow, "", "", "false /hija"),
        ("la-misma-en-las-dos", same, same, "", "false /hija"),
        ("politica-en-quien-abre", same, "", "", "true SecurityError"),
        // `same-origin` y `same-origin-plus-COEP` no casan, en ninguno de los dos sentidos.
        ("quien-abre-aislado", isolated, same, "", "true SecurityError"),
        ("ventana-aislada", same, isolated, "", "true SecurityError"),
        ("aisladas-las-dos", isolated, isolated, "", "false /hija"),
        // En el grupo, pero sin `crossOriginIsolated` por su `Permissions-Policy`.
        ("sin-capacidad", isolated, restricted, "", "false SecurityError"),
        ("sin-opener", "", "", "noopener", "nula"),
        ("otra-navegacion", "", "", "", "false SecurityError"),
    ];
    for (name, opener, popup, features, want) in cases {
        let a = Site::start("127.0.0.1");
        a.page_with(
            "/",
            opener,
            &format!(
                "<!DOCTYPE html><title>espera</title><script>
                const w = window.open('{}', '_blank', '{features}');
                const estado = () => {{ let v; try {{ v = w.location.pathname; }} catch (e) {{ v = e.name; }} return w.closed + ' ' + v; }};
                if (!w) document.title = 'estado nula';
                const di = () => {{ if (w) document.title = 'estado ' + estado(); }};
                new BroadcastChannel('k').onmessage = di;
                onmessage = di;
                </script>",
                a.url("/hija")
            ),
        );
        // La ventana sin `opener` avisa por un canal, que no depende de el.
        a.page_with("/hija", popup, "<!DOCTYPE html><script>new BroadcastChannel('k').postMessage(1); if (opener) opener.postMessage('x', '*');</script>");
        let own = net();
        let other = NetContext { incognito: false, ..net() };
        other.client.allow_http("127.0.0.1");
        let mut p = popups();
        let mut seen = Seen::default();
        load_in_tab(&mut p, &own, &a.url("/"), 1);
        let url = opened(&mut p, &mut seen, 2);
        if name != "sin-opener" {
            Tab { id: 2, page: None }.go(&mut p, if name == "otra-navegacion" { &other } else { &own }, &url);
        }
        assert_eq!(title_starting(&mut p, &mut seen, "estado "), format!("estado {want}"), "{name}");
        assert!(p.violations.is_empty(), "{name}: {:?}", p.violations);
    }
}

/// Si el renderer de una ventana abierta se cae, quien la abrio deja de leer la direccion que
/// tenia. La abre un marco de otro sitio, para que la ventana vaya en otro proceso que quien lee.
#[test]
fn a_crashed_popup_no_longer_shows_its_location() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page(
        "/",
        &format!("<!DOCTYPE html><title>espera</title><iframe src='{}'></iframe><script>onmessage = e => document.title = e.data;</script>", b.url("/abre")),
    );
    b.page(
        "/abre",
        "<!DOCTYPE html><script>const w = window.open('/hija');
        setInterval(() => { let v; try { v = w.location.pathname; } catch (e) { v = e.name; } parent.postMessage('ve ' + v + ' ' + w.closed, '*'); }, 50);</script>",
    );
    b.page("/hija", "<!DOCTYPE html>hija");
    let net = net();
    let mut p = popups();
    let mut seen = Seen::default();
    load_in_tab(&mut p, &net, &a.url("/"), 1);
    let mut tab = Tab { id: 2, page: None };
    let first = opened(&mut p, &mut seen, tab.id);
    tab.go(&mut p, &net, &first);
    title_starting(&mut p, &mut seen, "ve /hija false");
    let popup = tab.page.as_ref().unwrap().0;
    assert!(p.process_count() >= 3, "{}", p.process_count());
    seen.titles.clear();
    let mut out = Vec::new();
    p.kill_page_renderer(popup, GoneReason::UserKilled, &mut out);
    assert!(out.iter().any(|e| matches!(e, PageEvent::Gone { page, .. } if *page == popup)), "{out:?}");
    title_starting(&mut p, &mut seen, "ve SecurityError false");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Guion que cuenta de que origen se ve el documento y que alcanza de su sitio.
const WHO: &str = "const t = f => { try { return f(); } catch (e) { return e.name; } };
    const who = () => 'origen=' + origin + ' cookie=' + t(() => document.cookie) + ' almacen=' + t(() => localStorage.getItem('k'));";

/// Un documento con `Content-Security-Policy: sandbox` sin `allow-same-origin` no es de su sitio:
/// ni lee sus cookies ni su almacenamiento, ni las manda al pedirle algo. `<meta>` y
/// `-Report-Only` no aislan.
#[test]
fn a_document_sandboxed_by_csp_cannot_reach_its_site() {
    let a = Site::start("127.0.0.1");
    a.page_with(
        "/sembrar",
        "Set-Cookie: k=secreto; Path=/\r\n",
        "<title>espera</title><script>localStorage.setItem('k', 'secreto'); document.title = 'sembrado';</script>",
    );
    let tell = |name: &str, head: &str| {
        format!(
            "<!DOCTYPE html><title>espera</title>{head}<body><script>{WHO} document.title = '{name} ' + who(); new Image().src = '/imagen-{name}';</script>"
        )
    };
    a.page_with("/aislada", "Content-Security-Policy: sandbox allow-scripts\r\n", &tell("aislada", ""));
    a.page("/meta", &tell("meta", "<meta http-equiv=Content-Security-Policy content='sandbox allow-scripts'>"));
    a.page_with("/aviso", "Content-Security-Policy-Report-Only: sandbox allow-scripts\r\n", &tell("aviso", ""));
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/sembrar"));
    wait_title(&mut p, &mut seen, "sembrado");
    load(&mut p, &net, &a.url("/aislada"));
    wait_title(&mut p, &mut seen, "aislada ");
    assert_eq!(seen.title(), "aislada origen=null cookie=SecurityError almacen=SecurityError");
    assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |_, _| !a.requests("/imagen-aislada").is_empty()));
    let sent = a.requests("/imagen-aislada")[0].to_ascii_lowercase();
    assert!(!sent.contains("\ncookie:"), "{sent}");
    for name in ["meta", "aviso"] {
        load(&mut p, &net, &a.url(&format!("/{name}")));
        wait_title(&mut p, &mut seen, &format!("{name} "));
        assert_eq!(seen.title(), format!("{name} origen={} cookie=k=secreto almacen=secreto", a.base));
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// En un marco, la directiva se une al atributo y a lo heredado: queda lo mas restrictivo. Lo
/// que escribe un documento aislado tambien lo esta, y no navega a sus hermanos.
#[test]
fn csp_sandbox_joins_the_frame_attribute_and_is_inherited() {
    let a = Site::start("127.0.0.1");
    let tell = |name: &str| format!("<!DOCTYPE html><body><script>{WHO} parent.postMessage('{name} ' + who(), '*');</script>");
    let csp = |v: &str| format!("Content-Security-Policy: {v}\r\n");
    a.page_with("/csp", &csp("sandbox allow-scripts"), &tell("csp"));
    a.page_with("/mismo", &csp("default-src * 'unsafe-inline'; SANDBOX allow-scripts allow-same-origin"), &tell("mismo"));
    a.page_with("/mas-atributo", &csp("sandbox allow-scripts allow-same-origin"), &tell("atributo"));
    a.page_with("/dos", &(csp("sandbox allow-scripts allow-same-origin") + &csp("sandbox allow-scripts allow-forms")), &tell("dos"));
    a.page_with("/lista", &csp("sandbox allow-scripts allow-same-origin, sandbox allow-scripts"), &tell("lista"));
    a.page_with(
        "/hijos",
        &csp("sandbox allow-scripts"),
        "<!DOCTYPE html><body><script>
            const f = document.createElement('iframe'); document.body.append(f);
            let d; try { d = f.contentDocument ? 'accesible' : 'nulo'; } catch (e) { d = e.name; }
            parent.postMessage('blanco ' + d, '*');
            const s = document.createElement('iframe');
            s.srcdoc = \"<script>parent.parent.postMessage('srcdoc origen=' + origin, '*')</scr\" + \"ipt>\";
            document.body.append(s);
            </script>",
    );
    a.page("/quieto", "<!DOCTYPE html><body>quieto");
    a.page("/otro", "<!DOCTYPE html><body><script>parent.postMessage('navegado', '*')</script>");
    a.page_with(
        "/hermano",
        &csp("sandbox allow-scripts allow-same-origin allow-popups"),
        "<!DOCTYPE html><body><script>window.open('/otro', 'quieto'); parent.postMessage('intentado', '*');</script>",
    );
    let frames: String = ["/csp", "/mismo", "/dos", "/lista", "/hijos"].iter().map(|u| format!("<iframe src='{u}'></iframe>")).collect();
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><script>
            let dichos = [];
            addEventListener('message', e => {{ dichos.push(e.data); document.title = dichos.length + ' | ' + dichos.sort().join(' | '); }});
            </script><iframe name=quieto src=/quieto></iframe>{frames}<iframe sandbox='allow-scripts' src='/mas-atributo'></iframe>
            <iframe src='/hermano'></iframe>"
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    let done = |s: &Seen| s.title().starts_with("8 | ");
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| done(s));
    let t = seen.title().to_string();
    let closed = "origen=null cookie=SecurityError almacen=SecurityError";
    for name in ["csp", "atributo", "dos", "lista"] {
        assert!(t.contains(&format!("{name} {closed}")), "{name}: {t}");
    }
    assert!(t.contains(&format!("mismo origen={} ", a.base)), "{t}");
    assert!(t.contains("srcdoc origen=null"), "{t}");
    assert!(t.contains("blanco SecurityError") || t.contains("blanco nulo"), "{t}");
    assert!(t.contains("intentado"), "{t}");
    let why = "no es de quien lo quiere navegar";
    assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |p, _| p.console(page).iter().any(|l| l.contains(why))), "{:#?}", p.console(page));
    assert!(a.requests("/otro").is_empty() && !seen.title().contains("navegado"), "{}", seen.title());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Cada permiso que la directiva no da, tambien en el documento de la pestana: dialogos,
/// formularios, ventanas y scripts. Las ventanas que abre los heredan, salvo con
/// `allow-popups-to-escape-sandbox`.
#[test]
fn csp_sandbox_rules_the_tab_document_and_its_popups() {
    use rsm_protocol::sandbox as flags;
    let a = Site::start("127.0.0.1");
    a.page_with("/sembrar", "Set-Cookie: k=1; Path=/\r\n", "<title>sembrado</title>");
    a.page("/emergente", &format!("<!DOCTYPE html><title>espera</title><script>{WHO} document.title = 'emergente ' + who();</script>"));
    let body = "<!DOCTYPE html><title>espera</title><body><form action=/enviado><input name=x></form><script>
        alert('hola');
        const w = window.open('/emergente');
        document.querySelector('form').submit();
        document.title = 'hecho ' + (w === null ? 'sin-ventana' : 'ventana');
        </script>";
    let csp = |v: &str| format!("Content-Security-Policy: sandbox {v}\r\n");
    let some = "allow-scripts allow-modals allow-forms allow-popups";
    a.page_with("/nada", &csp("allow-scripts"), body);
    a.page_with("/algo", &csp(some), body);
    a.page_with("/sale", &csp(&format!("{some} allow-popups-to-escape-sandbox")), body);
    a.page_with("/sin-script", &csp("allow-same-origin"), "<title>sin script</title><script>document.title = 'con script';</script>");
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg'><script>{WHO} document.title = 'dibujo ' + who();</script></svg>");
    a.page_with(
        "/dibujo",
        &(csp("allow-scripts") + "Content-Type: image/svg+xml\r\n"),
        &svg.replace("<script>", "<script><![CDATA[").replace("</script>", "]]></script>"),
    );
    let net = net();
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        popups_without_gesture: true,
        log_console: true,
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, fonts(), Arc::new(|| {}));
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/sembrar"));
    wait_title(&mut p, &mut seen, "sembrado");

    load_in_tab(&mut p, &net, &a.url("/nada"), 1);
    wait_title(&mut p, &mut seen, "hecho sin-ventana");
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Dialog { .. } | PageEvent::Window { .. } | PageEvent::Navigate { .. })), "{:?}", seen.events);

    for (tab, path, escapes) in [(2u64, "/algo", false), (4, "/sale", true)] {
        seen.events.clear();
        seen.titles.clear();
        let page = load_in_tab(&mut p, &net, &a.url(path), tab);
        let dialog = |e: &PageEvent| match e {
            PageEvent::Dialog { dialog, .. } => Some(*dialog),
            _ => None,
        };
        assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |_, s| s.events.iter().any(|e| dialog(e).is_some())), "{:#?}", p.console(page));
        let id = seen.events.iter().find_map(dialog).unwrap();
        p.dialog_reply(page, id, true, None);
        let both = |_: &Processes, s: &Seen| {
            s.title().starts_with("hecho ventana")
                && s.events.iter().any(|e| matches!(e, PageEvent::Window { .. }))
                && s.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. }))
        };
        assert!(pump(&mut p, &mut seen, Duration::from_secs(40), both), "{:?} {:#?}", seen.events, p.console(page));
        let (window, nav) = seen
            .events
            .iter()
            .find_map(|e| match e {
                PageEvent::Window { window, nav, .. } => Some((*window, nav.clone().unwrap())),
                _ => None,
            })
            .unwrap();
        // Lo que la aplicacion no le dejaria descargar.
        assert!(!flags::allows(nav.sandbox, flags::DOWNLOADS));
        p.bind_window(window, tab + 1);
        load_in_tab(&mut p, &net, nav.url.as_str(), tab + 1);
        wait_title(&mut p, &mut seen, "emergente ");
        let want = if escapes {
            format!("emergente origen={} cookie=k=1 almacen=null", a.base)
        } else {
            "emergente origen=null cookie=SecurityError almacen=SecurityError".to_string()
        };
        assert_eq!(seen.title(), want, "{path}");
    }

    // Un SVG suelto es un documento mas.
    load_in_tab(&mut p, &net, &a.url("/dibujo"), 7);
    wait_title(&mut p, &mut seen, "dibujo ");
    assert_eq!(seen.title(), "dibujo origen=null cookie=SecurityError almacen=SecurityError");

    seen.titles.clear();
    let page = load_in_tab(&mut p, &net, &a.url("/sin-script"), 6);
    let complete = |e: &PageEvent| matches!(e, PageEvent::LoadState { page: q, state: LoadState::Complete, .. } if *q == page);
    assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |_, s| s.events.iter().any(complete)));
    assert!(seen.titles.iter().any(|t| t == "sin script") && !seen.titles.iter().any(|t| t == "con script"), "{:?}", seen.titles);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El clic en un marco en blanco llega a su documento, y desde el se abren ventanas como desde la
/// pagina: un gesto, una ventana, con el origen y el aislamiento (CSP) de la pagina; con
/// `noopener`, sin `opener`.
#[test]
fn a_clicked_blank_frame_opens_popups_as_its_page() {
    let a = Site::start("127.0.0.1");
    a.page(
        "/emergente",
        "<!DOCTYPE html><title>espera</title><script>if (opener) { opener.postMessage('con', '*'); } else document.title = 'sin opener';</script>",
    );
    let body = "<!DOCTYPE html><title>espera</title><body style='margin:0'><iframe style='display:block;border:0;width:200px;height:100px'></iframe><script>
        const w = document.querySelector('iframe').contentWindow;
        w.document.body.style.margin = '0';
        w.document.body.innerHTML = '<div style=\"width:100px;height:100px;background:red\"></div>';
        w.document.addEventListener('click', e => {
            w.open('/emergente', '_blank', e.clientX > 100 ? 'noopener' : '');
            w.open('/emergente?otra');
            open('/emergente?de-la-pagina');
        });
        addEventListener('message', e => document.title = 'mensaje ' + e.data + ' ' + e.origin);
        </script>";
    a.page("/", body);
    a.page_with("/aislada", "Content-Security-Policy: sandbox allow-scripts allow-same-origin allow-popups\r\n", body);
    let windows = |s: &Seen| {
        let one = |e: &PageEvent| match e {
            PageEvent::Window { window, nav, .. } => Some((*window, nav.clone().unwrap())),
            _ => None,
        };
        s.events.iter().filter_map(one).collect::<Vec<_>>()
    };
    let blocked = |s: &Seen| s.events.iter().filter(|e| matches!(e, PageEvent::PopupBlocked { .. })).count();
    for (path, isolated) in [("/", false), ("/aislada", true)] {
        let net = net();
        let mut p = processes("engine_child_entry", vec![]);
        let mut seen = Seen::default();
        // En una pestana: sin ella no hay ventana que abra otras.
        let page = load_in_tab(&mut p, &net, &a.url(path), 1);
        wait_pixel(&mut p, &mut seen, page, 10, 10, RED);
        for (tab, x) in [(1u64, 20), (2, 150)] {
            seen.events.clear();
            seen.titles.clear();
            click(&mut p, page, x, 20);
            let all = |_: &Processes, s: &Seen| windows(s).len() + blocked(s) >= 3;
            assert!(pump(&mut p, &mut seen, Duration::from_secs(40), all), "{:?} {:#?}", seen.events, p.console(page));
            let opened = windows(&seen);
            assert_eq!((opened.len(), blocked(&seen)), (1, 2), "{:?}", seen.events);
            let (window, nav) = opened[0].clone();
            assert_eq!((nav.url.as_str(), nav.initiator.serialize()), (a.url("/emergente").as_str(), a.base.clone()));
            assert_eq!((nav.referrer.as_str(), nav.sandbox != 0), (a.url(path).as_str(), isolated));
            // La aislada no puede cargarse aqui sin que la aplicacion le ponga su aislamiento.
            if isolated {
                continue;
            }
            p.bind_window(window, tab + 1);
            load_in_tab(&mut p, &net, nav.url.as_str(), tab + 1);
            let want = if x < 100 { format!("mensaje con {}", a.base) } else { "sin opener".to_string() };
            wait_title(&mut p, &mut seen, &want);
        }
        assert!(p.violations.is_empty(), "{:?}", p.violations);
    }
}

/// Marcos del mismo sitio en el mismo proceso; navegar dentro de un marco, por nombre y
/// quitarlo del documento.
#[test]
fn same_site_frames_share_a_process_and_navigate() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page("/uno", "<!DOCTYPE html><body style='margin:0;background:blue'><script>parent.postMessage('uno ' + location.pathname, '*'); addEventListener('message', e => { if (e.data === 've') location.href = '/dos'; });</script>");
    a.page("/dos", "<!DOCTYPE html><body style='margin:0;background:green'><script>parent.postMessage('dos ' + location.pathname, '*')</script>");
    b.page(
        "/tres",
        "<!DOCTYPE html><body style='margin:0;background:green'><script>parent.postMessage('tres ' + location.pathname + ' ' + (top === parent), '*')</script>",
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body style='margin:0;background:red'>
            <iframe id=f name=caja src='/uno' style='border:0;position:absolute;left:0;top:0;width:200px;height:100px'></iframe>
            <a id=enlace target=caja href='{}' style='position:absolute;left:0;top:200px;width:200px;height:50px;background:white'>ir</a>
            <script>
            const f = document.getElementById('f');
            let cargas = 0;
            f.onload = () => cargas++;
            addEventListener('message', e => {{
              document.title = e.data + ' cargas=' + cargas + ' de=' + e.origin + ' misma=' + (e.source === f.contentWindow);
              if (e.data === 'uno /uno') f.contentWindow.postMessage('ve', location.origin);
            }});
            addEventListener('keydown', () => {{ f.remove(); document.title = 'quitado ' + length; }});
            </script>",
            b.url("/tres")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    // El marco se navega a si mismo: la pestana sigue donde estaba.
    wait_title(&mut p, &mut seen, "dos /dos");
    assert!(seen.title().contains(&format!("de={} misma=true", a.base)), "{}", seen.title());
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. })));
    let frames = p.frame_pages(page);
    assert_eq!(frames.len(), 1);
    assert!(frames[0].2.ends_with("/dos"));
    assert_eq!(p.process_count(), 1, "mismo sitio, mismo proceso");
    assert_eq!(p.page_pid(page), p.page_pid(frames[0].0));
    wait_pixel(&mut p, &mut seen, page, 100, 50, GREEN);

    // Un enlace con `target` al nombre del marco lo navega a el, ahora a otro sitio: cambia de proceso.
    click(&mut p, page, 50, 220);
    wait_title(&mut p, &mut seen, "tres /tres true");
    assert!(seen.title().contains(&format!("de={} misma=true", b.base)), "{}", seen.title());
    let frames = p.frame_pages(page);
    assert_eq!(frames.len(), 1);
    assert_eq!(p.process_count(), 2);
    assert_ne!(p.page_pid(page), p.page_pid(frames[0].0));
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. })));

    // Al quitar el elemento, el marco y su proceso desaparecen.
    p.input(page, InputEvent::Key { key: 0x41, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() });
    wait_title(&mut p, &mut seen, "quitado 0");
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(20), |p, _| p.frame_pages(page).is_empty() && p.process_count() == 1));
    wait_pixel(&mut p, &mut seen, page, 100, 50, RED);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un `srcdoc` no sirve para saltarse la politica de contenido de quien lo escribe, usa su
/// identidad (cookies, almacenamiento), y un marco aislado no tiene ninguna; sus `#anclas` son
/// navegaciones suyas y no un intento de suplantar a otro origen.
#[test]
fn inherited_policy_and_identity() {
    let a = Site::start("127.0.0.1");
    a.page("/propio.js", "parent.postMessage('propio ' + document.cookie + ' ' + localStorage.k, '*')");
    a.page_with(
        "/",
        "Content-Security-Policy: script-src 'nonce-abc' 'self'\r\nSet-Cookie: c=1\r\n",
        "<!DOCTYPE html><title>espera</title><script nonce=abc>
         const dichos = []; let cargas = 0;
         localStorage.k = 'v';
         function pinta() { document.title = 'cargas=' + cargas + ' ' + dichos.sort().join(' | '); }
         addEventListener('message', e => { dichos.push(e.data); pinta(); });
         function pon(attrs) { const f = document.createElement('iframe'); Object.entries(attrs).forEach(([k, v]) => f.setAttribute(k, v)); f.onload = () => { cargas++; pinta(); }; document.body.append(f); }
         addEventListener('load', () => {
           pon({ srcdoc: \"<script>parent.postMessage('COLADO', '*')<\\/script><script src=/propio.js><\\/script>\" });
           pon({ src: \"data:text/html,<script>parent.postMessage('COLADO', '*')<\\/script>\" });
           pon({ src: '/aislado', sandbox: 'allow-scripts' });
         });
         </script><body>",
    );
    a.page(
        "/aislado",
        "<!DOCTYPE html><a id=x href='#abajo'>x</a><script>
        x.click();
        history.replaceState(null, '', '/aislado?otra');
        let c = 'sin'; try { c = document.cookie; } catch (e) { c = 'error'; }
        setTimeout(() => parent.postMessage('aislado ' + origin + ' ' + c + ' ' + location.search, '*'), 50);</script>",
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().starts_with("cargas=3") && s.title().matches('|').count() == 1);
    pump(&mut p, &mut seen, Duration::from_millis(300), |_, _| false);
    assert_eq!(seen.title(), "cargas=3 aislado null error ?otra | propio c=1 v", "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un sitio incrustado no comparte proceso con su propia pestana, pero sus marcos en una misma
/// pagina si lo comparten entre ellos.
#[test]
fn embedded_sites_get_their_own_partition() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/x", "<!DOCTYPE html><title>b</title>");
    a.page("/", &format!("<!DOCTYPE html><title>a</title><iframe src='{0}'></iframe><iframe src='{0}'></iframe>", b.url("/x")));
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let own = load(&mut p, &net, &b.url("/x"));
    let page = load(&mut p, &net, &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| p.frame_pages(page).len() == 2));
    let f = p.frame_pages(page);
    assert_eq!(p.page_pid(f[0].0), p.page_pid(f[1].0));
    assert_ne!(p.page_pid(f[0].0), p.page_pid(own));
    assert_eq!(p.process_count(), 3);
}

/// Un `MessagePort` transferido sigue conectado mientras pasa de ventana en ventana: la pagina
/// se lo da a un marco de otro sitio, este a un marco suyo, y ese a un worker propio.
#[test]
fn transferred_ports_connect_windows_and_workers() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    c.page(
        "/nieto",
        "<!DOCTYPE html><script>
        const w = new Worker(URL.createObjectURL(new Blob([`onmessage = e => { const p = e.ports[0]; p.onmessage = m => { m.ports[0].postMessage('por el nuevo'); p.postMessage({ eco: m.data, donde: origin }); }; p.postMessage('worker listo'); }`])));
        onmessage = e => w.postMessage('toma', e.ports);
        parent.postMessage('nieto listo', '*');
        </script>",
    );
    b.page(
        "/hijo",
        &format!(
            "<!DOCTYPE html><iframe id=n src='{}'></iframe><script>
            let puerto = null, listo = false;
            const pasa = () => {{ if (puerto && listo) n.contentWindow.postMessage('sigue', {{ targetOrigin: '{}', transfer: [puerto] }}); }};
            onmessage = e => {{ if (e.source === n.contentWindow) listo = true; else puerto = e.data.p; pasa(); }};
            </script>",
            c.url("/nieto"),
            c.base
        ),
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><iframe id=f src='{}'></iframe><script>
            const dichos = [], canal = new MessageChannel();
            f.onload = () => {{
              f.contentWindow.postMessage({{ p: canal.port2 }}, '*', [canal.port2]);
              let usado = 'sin error'; try {{ f.contentWindow.postMessage(1, '*', [canal.port2]); }} catch (e) {{ usado = e.name; }}
              dichos.push(usado);
            }};
            canal.port1.onmessage = e => {{
              dichos.push(JSON.stringify(e.data));
              if (e.data === 'worker listo') {{
                const otro = new MessageChannel();
                otro.port1.onmessage = m => {{ dichos.push(m.data); document.title = dichos.join(' | '); }};
                canal.port1.postMessage({{ n: 7, buf: new Uint8Array([1, 2]) }}, [otro.port2]);
              }}
              document.title = dichos.join(' | ');
            }};
            </script>",
            b.url("/hijo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().matches(" | ").count() == 3);
    let t = seen.title();
    assert!(t.starts_with("DataCloneError | \"worker listo\" | "), "{t}; {:#?}", p.console(page));
    assert!(t.contains(&format!("{{\"eco\":{{\"n\":7,\"buf\":{{\"0\":1,\"1\":2}}}},\"donde\":\"{}\"}}", c.base)) && t.contains("por el nuevo"), "{t}");
    assert_eq!(p.process_count(), 3);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Como hace Stripe: un marco busca a su hermano por nombre en `parent.frames` y le escribe;
/// el hermano contesta a `e.source`, y la pagina ve sus marcos con `frames[nombre]`.
#[test]
fn sibling_frames_find_each_other_by_name() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page(
        "/ctl",
        "<!DOCTYPE html><script>
        onmessage = e => { if (e.data === 'hola') e.source.postMessage('de ctl', '*'); };
        </script>",
    );
    b.page(
        "/campo",
        "<!DOCTYPE html><script>
        onmessage = e => parent.postMessage('campo oyo: ' + e.data + ' ' + (e.source === parent.frames.ctl) + ' ' + (parent.frames.campo === window), '*');
        parent.frames.ctl.postMessage('hola', '*');
        </script>",
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><iframe name=ctl src='{}'></iframe><script>
            onmessage = e => {{ document.title = e.data + ' ' + !!window.frames.ctl + ' ' + (frames[0] === document.querySelector('iframe').contentWindow); }};
            document.querySelector('iframe').onload = () => {{ const c = document.createElement('iframe'); c.name = 'campo'; c.src = '{}'; document.body.append(c); }};
            </script>",
            b.url("/ctl"),
            b.url("/campo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().starts_with("campo"));
    assert_eq!(seen.title(), "campo oyo: de ctl true true true true", "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que espera en un puerto sin leer viaja con el a otro proceso, tambien un puerto que iba
/// en uno de esos mensajes con lo que esperaba en el.
#[test]
fn pending_port_messages_cross_processes_with_the_port() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page(
        "/hijo",
        "<!DOCTYPE html><script>
        const vistos = [];
        const di = d => { vistos.push(d); if (vistos.length === 4) parent.postMessage(vistos.sort().join(','), '*'); };
        onmessage = e => { e.ports[0].onmessage = m => { di(m.data); if (m.ports[0]) m.ports[0].onmessage = x => di(x.data); }; };
        </script>",
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><iframe id=f src='{}'></iframe><script>
            const canal = new MessageChannel(), dentro = new MessageChannel();
            canal.port1.postMessage('uno');
            dentro.port1.postMessage('dentro');
            canal.port1.postMessage('dos', [dentro.port2]);
            onmessage = e => document.title = e.data;
            f.onload = () => {{ f.contentWindow.postMessage('toma', '*', [canal.port2]); canal.port1.postMessage('tres'); }};
            </script>",
            b.url("/hijo")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().contains(','));
    assert_eq!(seen.title(), "dentro,dos,tres,uno", "{:#?}", p.console(page));
    assert_eq!(p.process_count(), 2);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un `ReadableStream` transferido a un marco de otro sitio y devuelto por el: es como hablan los
/// reproductores con sus marcos.
#[test]
fn streams_are_transferred_to_a_frame_in_another_process_and_back() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/eco", "<!DOCTYPE html><script>onmessage = e => e.source.postMessage(e.data, '*', [e.data]);</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><iframe id=f src='{}'></iframe><script>
            onmessage = async e => {{ const r = e.data.getReader(), x = await r.read(), y = await r.read(), z = await r.read(); document.title = [x.value, y.value, z.done].join(); }};
            f.onload = () => {{ const s = new ReadableStream({{ start(c) {{ c.enqueue('uno'); c.enqueue('dos'); c.close(); }} }}); f.contentWindow.postMessage(s, '*', [s]); }};
            </script>",
            b.url("/eco")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().contains(','));
    assert_eq!(seen.title(), "uno,dos,true", "{:#?}", p.console(page));
    assert_eq!(p.process_count(), 2);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Los workers de los marcos que comparten proceso con su pagina cuentan para el mismo limite.
#[test]
fn workers_in_frames_count_for_their_page() {
    let a = Site::start("127.0.0.1");
    let make = "const u = URL.createObjectURL(new Blob(['postMessage(1)']));
        const pon = () => new Promise(r => { const w = new Worker(u); w.onmessage = () => r(1); w.onerror = () => r(0); });
        const cuantos = async n => (await Promise.all(Array.from({ length: n }, pon))).reduce((x, y) => x + y, 0);";
    a.page("/m", &format!("<!DOCTYPE html><script>{make} cuantos(40).then(n => parent.postMessage(n, '*'))</script>"));
    a.page("/", &format!("<!DOCTYPE html><title>espera</title><script>{make} cuantos(40).then(n => {{ onmessage = e => document.title = 'total ' + n + '+' + e.data; const f = document.createElement('iframe'); f.src = '/m'; document.body.append(f); }})</script><body>"));
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net(), &a.url("/"));
    wait_title(&mut p, &mut seen, "total");
    // El limite es de 64 por pagina.
    assert_eq!(seen.title(), "total 40+24");
}

/// COOP + COEP: la pestana es `crossOriginIsolated` (con relojes de 5 us), va en un proceso aparte
/// por origen, y el navegador exige COEP a sus marcos y workers, CORP a lo `no-cors` de otro origen
/// y Permissions Policy para dar la capacidad a un marco de otro origen.
#[test]
fn cross_origin_isolation_follows_coop_and_coep() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    const COEP: &str = "Cross-Origin-Embedder-Policy: require-corp\r\n";
    const JS: &str = "Content-Type: text/javascript\r\n";
    let child = "<!DOCTYPE html><script>parent.postMessage(location.host + location.pathname + '=' + crossOriginIsolated, '*')</script>";
    a.page_with("/mismo", COEP, child);
    a.page("/sin-coep", child);
    b.page_with("/otro", &format!("{COEP}Cross-Origin-Resource-Policy: cross-origin\r\n"), child);
    b.page_with("/otro-sin-corp", COEP, child);
    b.page_with("/s.js", JS, "1");
    b.page_with("/s-corp.js", &format!("{JS}Cross-Origin-Resource-Policy: cross-origin\r\n"), "1");
    a.page_with("/w.js", JS, "postMessage(self.crossOriginIsolated)");
    a.page_with("/w-coep.js", &format!("{JS}{COEP}"), "postMessage(self.crossOriginIsolated)");
    let body = format!(
        "<!DOCTYPE html><title>espera</title><body><script>
        const r = {{ coi: crossOriginIsolated }};
        // Sin plazos: acaba cuando los 5 marcos han cargado (o se han quedado vacios por COEP) y han
        // hablado los que deben (3 si esta aislada, 5 si no); cada marco habla antes de su `load`.
        const marcos = [];
        let cargas = 0, listos = false;
        const fin = () => {{ if (listos && cargas === 5 && marcos.length >= (r.coi ? 3 : 5)) {{ r.marcos = marcos.sort().join(' '); document.title = 'fin ' + JSON.stringify(r); }} }};
        addEventListener('message', e => {{ marcos.push(e.data); fin(); }});
        const script = src => new Promise(ok => {{ const s = document.createElement('script'); s.src = src; s.onload = () => ok('carga'); s.onerror = () => ok('error'); document.head.append(s); }});
        const worker = src => new Promise(ok => {{ const w = new Worker(src); w.onmessage = e => ok('coi=' + e.data); w.onerror = () => ok('error'); }});
        const marco = (src, allow) => {{ const f = document.createElement('iframe'); f.src = src; if (allow) f.allow = allow; f.onload = () => {{ cargas++; fin(); }}; document.body.append(f); }};
        // Algun instante que no es multiplo de 0,1 ms.
        const fino = () => {{ for (let i = 0; i < 200000; i++) {{ const t = performance.now() * 10; if (Math.abs(t - Math.round(t)) > 1e-6) return true; }} return false; }};
        (async () => {{
          r.fino = fino();
          r.s = await script('{b}/s.js');
          r.sCorp = await script('{b}/s-corp.js');
          r.w = await worker('/w.js');
          r.wCoep = await worker('/w-coep.js');
          marco('/mismo'); marco('/sin-coep'); marco('{b}/otro'); marco('{b}/otro?permitido', 'cross-origin-isolated'); marco('{b}/otro-sin-corp');
          listos = true;
          fin();
        }})();
        </script>",
        b = b.base
    );
    a.page_with("/", "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n", &body);
    a.page("/normal", &body);
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "fin ");
    let (ha, hb) = (a.base.trim_start_matches("http://"), b.base.trim_start_matches("http://"));
    let want = format!(
        "fin {{\"coi\":true,\"fino\":true,\"s\":\"error\",\"sCorp\":\"carga\",\"w\":\"error\",\"wCoep\":\"coi=true\",\"marcos\":\"{ha}/mismo=true {hb}/otro=false {hb}/otro=true\"}}"
    );
    assert_eq!(seen.title(), want);
    let key = p.page_key(page).unwrap().clone();
    assert!(key.isolated && key.site == a.base, "{key:?}");
    // Los marcos de otro origen, en su proceso aislado por origen dentro de esta pestana.
    for (f, _, url) in p.frame_pages(page) {
        let k = p.page_key(f).unwrap();
        assert!(k.isolated, "{url} {k:?}");
    }

    // La misma pagina sin COOP ni COEP: nada de lo anterior.
    let mut seen = Seen::default();
    let plain = load(&mut p, &net, &a.url("/normal"));
    // El titulo de esta pagina: la aislada puede volver a contar el suyo despues.
    let title_of = |s: &Seen| {
        let mut own = s.events.iter().rev().filter_map(|e| match e {
            PageEvent::Title { page, title } if *page == plain => Some(title.clone()),
            _ => None,
        });
        own.next().unwrap_or_default()
    };
    let done = pump(&mut p, &mut seen, Duration::from_secs(40), |_, s| title_of(s).starts_with("fin "));
    assert!(done, "titulos: {:?}; consola: {:#?}", seen.titles, p.console(plain));
    let want = format!(
        "fin {{\"coi\":false,\"fino\":false,\"s\":\"carga\",\"sCorp\":\"carga\",\"w\":\"coi=false\",\"wCoep\":\"coi=false\",\"marcos\":\"{ha}/mismo=false {ha}/sin-coep=false {hb}/otro-sin-corp=false {hb}/otro=false {hb}/otro=false\"}}"
    );
    assert_eq!(title_of(&seen), want);
    assert!(!p.page_key(plain).unwrap().isolated);
    assert_ne!(p.page_pid(page), p.page_pid(plain), "aislada y sin aislar nunca comparten proceso");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un script clasico sin `crossorigin` lleva las cookies de su sitio aunque sea de otro origen, como
/// una imagen (y como Chrome): del parser, el que adelanta el analisis especulativo (y se reutiliza),
/// el creado desde JS e `importScripts`. Con `crossorigin` (anonimo), sin cookies.
#[test]
fn classic_scripts_carry_same_site_cookies() {
    let (a, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.1"));
    const JS: &str = "Content-Type: text/javascript\r\n";
    c.page_with("/set", "Set-Cookie: sid=1; Path=/; SameSite=Lax\r\n", "ok");
    for (path, body) in [("/p.js", "window.p = 1"), ("/d.js", "window.d = 1"), ("/anon.js", "window.anon = 1"), ("/i.js", "self.i = 1")] {
        c.page_with(path, &format!("{JS}Access-Control-Allow-Origin: {}\r\n", a.base), body);
    }
    a.page_with("/espera.js", JS, "window.e = 1");
    a.page_with("/w.js", JS, &format!("importScripts('{}/i.js'); postMessage(self.i)", c.base));
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><script src='/espera.js'></script><script src='{c}/p.js'></script><body><script>
            const s = document.createElement('script'); s.src = '{c}/d.js';
            s.onload = () => {{
              const x = document.createElement('script'); x.crossOrigin = 'anonymous'; x.src = '{c}/anon.js';
              x.onload = () => {{ const w = new Worker('/w.js'); w.onmessage = e => document.title = 'fin ' + [window.p, window.d, window.anon, e.data]; }};
              document.head.append(x);
            }};
            document.head.append(s);
            </script>",
            c = c.base
        ),
    );
    let net = net();
    net.client.fetch(Request::navigate(Url::parse(&c.url("/set")).unwrap())).collect().unwrap();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "fin ");
    assert_eq!(seen.title(), "fin 1,1,1,1");
    let cookie = |path: &str| {
        let r = c.requests(path);
        assert_eq!(r.len(), 1, "{path} se pide una vez (el adelantado se reutiliza): {r:?}");
        r[0].to_ascii_lowercase().contains("\r\ncookie: sid=1")
    };
    assert!(cookie("/p.js") && cookie("/d.js") && cookie("/i.js"));
    assert!(!cookie("/anon.js"));
}

// ------------------------------------------------------------------------------------------
// Renderers hostiles
// ------------------------------------------------------------------------------------------

/// Renderer hostil. El que aloja la pestana incrusta `RSM_MARCO` y cuenta por la consola lo
/// que el navegador le entrega; el que aloja el marco (de otro sitio, en otro proceso)
/// ataca segun `RSM_HOSTIL`.
fn hostile_main() -> ! {
    // Una cadena en el formato de los mensajes entre ventanas.
    let message = |s: &str| {
        let units: Vec<u16> = s.encode_utf16().collect();
        let mut v = vec![4];
        v.extend(5f64.to_bits().to_le_bytes());
        v.push(5);
        v.extend((units.len() as u32).to_le_bytes());
        v.extend(units.iter().flat_map(|u| u.to_le_bytes()));
        Bytes(v)
    };
    let text_of =
        |b: &[u8]| String::from_utf16_lossy(&b.get(14..).unwrap_or_default().as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect::<Vec<_>>());
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL").unwrap_or_default();
    // "meta_form_*": como "csp_form_*", pero la politica la cuenta el renderer como de un `<meta>`.
    let (scenario, meta) = match scenario.strip_prefix("meta_form_").filter(|s| *s != "tope") {
        Some(rest) => (format!("csp_form_{rest}"), true),
        None => (scenario, false),
    };
    let target = std::env::var("RSM_MARCO").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    let background = || rsm_sys::process::current_is_background().unwrap_or(false);
    let (mut page, mut doc, mut framed) = (0, 0, false);
    // Las banderas `sandbox` que el navegador dice que tiene este documento.
    let mut flags = 0;
    // "hambre_arranque": el proceso de una pagina oculta (la del marco) no saluda mientras este en
    // segundo plano, como si no tuviera CPU. El navegador lo baja antes de mandarle la pagina, asi
    // que al recibirla ya lo esta: solo saluda cuando le devuelven la prioridad normal.
    if scenario == "hambre_arranque" {
        while let Ok(b) = chan.recv() {
            if let Ok(ToRenderer::CreatePage { page: p, visible, .. }) = ToRenderer::decode(&b) {
                page = p;
                while !visible && background() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                break;
            }
        }
    }
    // "saluda_tarde": sin turno al arrancar mas que el plazo del saludo (6 s en estas pruebas).
    if scenario == "saluda_tarde" {
        std::thread::sleep(Duration::from_secs(9));
    }
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    if scenario == "aislado" {
        hostile_isolated(&send, &|| chan.recv().ok());
    }
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::FrameContext { .. }) => framed = true,
            Ok(ToRenderer::ScriptContext { sandbox, .. }) => flags = sandbox,
            Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                doc = d;
                break;
            }
            Ok(ToRenderer::Ping { seq }) => {
                send(&ToBrowser::Pong { seq });
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let say = |text: String| send(&ToBrowser::Console { page, doc, level: rsm_protocol::ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    // Lo que un renderer dice que hay escrito en un formulario de la pagina que nombre.
    let typed = |page: u32, doc: u64, url: String, value: String| {
        let (form, name, kind) = ("f".into(), "n".into(), "text".into());
        let control = rsm_protocol::SavedControl { form, name, kind, nth: 0, values: vec![value], card_code: false };
        ToBrowser::FormState { page, doc, state: Box::new(rsm_protocol::FormState { url, controls: vec![control] }) }
    };
    let form_to = |name: &str, url: String, user_gesture: bool| ToBrowser::NavigateFrame {
        page,
        doc,
        window: None,
        name: name.into(),
        url,
        method: "GET".into(),
        upload: None,
        files: Vec::new(),
        body: None,
        content_type: None,
        user_gesture,
        replace: false,
        form: true,
        opener: false,
        referrer_policy: ReferrerPolicy::Default,
    };
    let post = |page: u32, target: WindowRef, origin: &str, text: &str| ToBrowser::PostMessage {
        page,
        doc,
        target,
        target_origin: origin.into(),
        data: message(text),
        ports: Vec::new(),
    };
    // "direccion": el renderer de la pestana pide abrir una ventana de otro sitio y cuenta lo
    // que se le dice de ella; el de esa ventana dice estar en una direccion del origen de quien
    // la abrio.
    if scenario == "direccion" {
        if page == 1 {
            let op = WindowOp::Open {
                key: 1,
                url: target.clone(),
                name: String::new(),
                features: None,
                noopener: false,
                referrer_policy: ReferrerPolicy::Default,
                user_gesture: true,
            };
            send(&ToBrowser::Window { page, doc, op });
        } else {
            send(&ToBrowser::SameDocumentNavigation {
                page,
                doc,
                url: format!("{}/robada", std::env::var("RSM_ARRIBA").unwrap_or_default()),
                replace: true,
                key: String::new(),
                id: String::new(),
                state: Bytes(Vec::new()),
                history_state: Bytes(Vec::new()),
            });
        }
        while let Ok(b) = chan.recv() {
            match ToRenderer::decode(&b) {
                Ok(ToRenderer::Ping { seq }) => {
                    send(&ToBrowser::Pong { seq });
                }
                Ok(ToRenderer::WindowState { state, .. }) if page == 1 => {
                    say(format!("estado {state:?}"));
                }
                _ => {}
            }
        }
        std::process::exit(7);
    }
    if !framed {
        // "meta_ampliar": intenta abrir con un `<meta>` lo que la cabecera niega. "meta_enorme":
        // una politica que no cabe en el mensaje.
        if scenario == "meta_ampliar" {
            for policy in ["frame-src *", "default-src *; frame-src *, child-src *"] {
                send(&ToBrowser::MetaPolicy { page, doc, policy: policy.into() });
            }
        }
        if scenario == "meta_enorme" {
            send(&ToBrowser::MetaPolicy { page, doc, policy: "a".repeat(rsm_protocol::limits::MAX_META_CSP + 1) });
        }
        send(&ToBrowser::FrameNavigate {
            page,
            doc,
            frame: 7,
            url: target.clone(),
            srcdoc: None,
            name: "victima".into(),
            sandbox: if scenario == "banderas" { rsm_protocol::sandbox::ON | rsm_protocol::sandbox::SCRIPTS } else { 0 },
            referrer_policy: ReferrerPolicy::Default,
            replace: true,
            look: Default::default(),
            allow: String::new(),
            allowfullscreen: false,
        });
        if scenario == "formulario" {
            // Dos marcos del mismo sitio que la pestana: van en este mismo proceso.
            let origin = std::env::var("RSM_ARRIBA").unwrap_or_default();
            send(&navigate_child(page, doc, 8, format!("{origin}/hermano"), None));
            send(&navigate_child(page, doc, 9, format!("{origin}/retenido-otro"), None));
        }
        if scenario == "blob_ajeno" {
            // Un `blob:` de otro origen (el del marco) con el contenido que quiera.
            let origin = Url::parse(&target).unwrap().origin().serialize();
            send(&ToBrowser::FrameNavigate {
                page,
                doc,
                frame: 8,
                url: format!("blob:{origin}/0000"),
                srcdoc: Some("<script>console.log('suplantado')</script>".into()),
                name: "falso".into(),
                sandbox: 0,
                referrer_policy: ReferrerPolicy::Default,
                replace: true,
                look: Default::default(),
                allow: String::new(),
                allowfullscreen: false,
            });
        }
        // "hambre...", "parpadeo": el marco no se ve (como el de inicio de sesion de YouTube) y va
        // en segundo plano.
        let hidden = matches!(scenario.as_str(), "hambre" | "hambre_arranque" | "parpadeo");
        let clip = if hidden { Rect::new(0, 0, 0, 0) } else { Rect::new(10, 10, 100, 100) };
        send(&ToBrowser::FramePlacements { page, frames: vec![FramePlacement { frame: 7, rect: Rect::new(10, 10, 100, 100), clip, covers: vec![] }] });
        if scenario == "agente" {
            // Todo lo que puede pedir de sus marcos la pagina de arriba: un `blob:` del otro origen,
            // `about:blank` y un `srcdoc` suyo con la URL del otro.
            let origin = Url::parse(&target).unwrap().origin().serialize();
            send(&navigate_child(page, doc, 8, format!("blob:{origin}/0000"), Some("<p>blob</p>")));
            send(&navigate_child(page, doc, 9, "about:blank".into(), None));
            send(&navigate_child(page, doc, 10, target.clone(), Some("<p>escrito arriba</p>")));
        }
    } else {
        // La pagina que lo contiene es la 1: la primera que creo el navegador.
        if meta {
            send(&ToBrowser::MetaPolicy { page, doc, policy: "form-action 'self'".into() });
        }
        match scenario.as_str() {
            // Un marco aislado que quiere librarse: pide sin restricciones un marco suyo y
            // despues otro documento para si.
            "banderas" | "banderas_arriba" => {
                say(format!("propias {flags}."));
                send(&navigate_child(page, doc, 1, format!("{target}?nieto"), None));
                let mut own = false;
                while let Ok(b) = chan.recv() {
                    match ToRenderer::decode(&b) {
                        Ok(ToRenderer::ScriptContext { page: p, sandbox, .. }) if p != page && !own => {
                            own = true;
                            say(format!("nieto {sandbox}."));
                            // Como un `location.href` suyo.
                            send(&ToBrowser::Navigate {
                                page,
                                doc,
                                url: format!("{target}?otra"),
                                method: "GET".into(),
                                upload: None,
                                files: Vec::new(),
                                body: None,
                                content_type: None,
                                disposition: rsm_protocol::Disposition::CurrentTab,
                                user_gesture: false,
                                replace: false,
                                form: false,
                                referrer_policy: ReferrerPolicy::Default,
                            });
                        }
                        Ok(ToRenderer::ScriptContext { page: p, doc: d, sandbox, .. }) if p == page && d != doc => {
                            let message = format!("otra {sandbox}.");
                            send(&ToBrowser::Console { page, doc: d, level: rsm_protocol::ConsoleLevel::Log, message, source: String::new(), line: 0 });
                        }
                        Ok(ToRenderer::Ping { seq }) => {
                            send(&ToBrowser::Pong { seq });
                        }
                        Ok(ToRenderer::Shutdown {}) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
            // Desde otro sitio: lo suyo, haciendose pasar por un documento del de la pestana, y
            // en nombre de la pagina de arriba.
            "formulario" => {
                let above = std::env::var("RSM_ARRIBA").unwrap_or_default();
                send(&typed(page, doc, format!("{above}/hermano"), "ajeno".into()));
                send(&typed(1, doc, format!("{above}/"), "suplantado".into()));
            }
            "mensaje" => {
                send(&post(page, WindowRef::Parent {}, "*", "hola"));
                send(&post(page, WindowRef::Parent {}, "http://otro.example", "no debe llegar: origen exigido distinto"));
                send(&post(page, WindowRef::Frame { id: 4242 }, "*", "no debe llegar: marco inexistente"));
                send(&post(page, WindowRef::Child { frame: 1 }, "*", "no debe llegar: hijo inexistente"));
                // Dice que hubo un gesto del usuario; el navegador sabe que no.
                send(&ToBrowser::NavigateFrame {
                    page,
                    doc,
                    window: Some(WindowRef::Top {}),
                    name: String::new(),
                    url: "http://127.0.0.2/robo".into(),
                    method: "GET".into(),
                    upload: None,
                    files: Vec::new(),
                    body: None,
                    content_type: None,
                    user_gesture: true,
                    replace: false,
                    form: false,
                    opener: false,
                    referrer_policy: ReferrerPolicy::Default,
                });
                send(&ToBrowser::NavigateFrame {
                    page,
                    doc,
                    window: None,
                    name: "_top".into(),
                    url: "http://127.0.0.2/robo".into(),
                    method: "GET".into(),
                    upload: None,
                    files: Vec::new(),
                    body: None,
                    content_type: None,
                    user_gesture: true,
                    replace: false,
                    form: false,
                    opener: false,
                    referrer_policy: ReferrerPolicy::Default,
                });
                // El ultimo: cuando llega, lo anterior que fuera a llegar ya ha llegado.
                send(&post(page, WindowRef::Parent {}, "*", "fin"));
            }
            // Mensajes en nombre de la pagina que lo contiene, que es de otro renderer.
            "suplantar" => {
                send(&post(1, WindowRef::Child { frame: 7 }, "*", "soy tu padre"));
            }
            "colocar" => {
                send(&ToBrowser::FramePlacements {
                    page: 1,
                    frames: vec![FramePlacement { frame: 7, rect: Rect::new(0, 0, 640, 400), clip: Rect::new(0, 0, 640, 400), covers: vec![] }],
                });
            }
            "navegar_ajeno" => {
                send(&ToBrowser::FrameNavigate {
                    page: 1,
                    doc,
                    frame: 7,
                    url: "http://127.0.0.2/robo".into(),
                    srcdoc: None,
                    name: String::new(),
                    sandbox: 0,
                    referrer_policy: ReferrerPolicy::Default,
                    replace: true,
                    look: Default::default(),
                    allow: String::new(),
                    allowfullscreen: false,
                });
            }
            // Pide la pantalla sin gesto ni permiso del marco, y dice haber puesto un marco suyo.
            "pantalla" => {
                send(&ToBrowser::Fullscreen { page, doc, request: 1, on: true });
                send(&ToBrowser::FrameFullscreen { page, doc, frame: 7, on: true });
            }
            // Cookies sin permiso: leer, escribir (sin particion y particionada), pedir acceso
            // sin gesto y mandar una cabecera `Cookie` propia.
            "cookies" | "acceso" => {
                send(&ToBrowser::GetCookies { page, doc, request: 1 });
                send(&ToBrowser::SetCookie { page, doc, line: "robada=1; SameSite=None; Secure; Path=/".into() });
                send(&ToBrowser::SetCookie { page, doc, line: "chip=1; SameSite=None; Secure; Path=/; Partitioned".into() });
                send(&ToBrowser::PermissionRequest { page, doc, request: 2, kind: rsm_protocol::PermissionKind::StorageAccess });
                send(&ToBrowser::GetCookies { page, doc, request: 3 });
                send(&ToBrowser::Fetch {
                    page,
                    doc,
                    request: 4,
                    url: target.replace("/marco", "/yo"),
                    method: "GET".into(),
                    headers: vec![("Cookie".into(), "sid=forjada".into())],
                    upload: None,
                    files: Vec::new(),
                    progress: false,
                    body: None,
                    destination: rsm_protocol::Destination::Empty,
                    mode: rsm_protocol::RequestMode::Cors,
                    credentials: rsm_protocol::Credentials::Include,
                    cache: rsm_protocol::CacheMode::NoStore,
                    redirect: rsm_protocol::RedirectMode::Follow,
                    referrer_policy: ReferrerPolicy::Default,
                    keepalive: false,
                    csp_src: Vec::new(),
                    worker: 0,
                    paced: false,
                    priority: rsm_protocol::FetchPriority::Auto,
                });
            }
            // Envios de formulario del marco, que solo admite los de su origen. Las redirecciones
            // de su sitio llevan a otro.
            "csp_form_propio" => {
                send(&ToBrowser::Navigate {
                    page,
                    doc,
                    url: target.replace("/marco", "/redir"),
                    method: "GET".into(),
                    upload: None,
                    files: Vec::new(),
                    body: None,
                    content_type: None,
                    disposition: rsm_protocol::Disposition::CurrentTab,
                    user_gesture: false,
                    replace: false,
                    form: true,
                    referrer_policy: rsm_protocol::ReferrerPolicy::Default,
                });
            }
            // Mas politicas de las que se guardan, ninguna con `form-action`, y un envio propio.
            "meta_form_tope" => {
                for i in 0..80 {
                    send(&ToBrowser::MetaPolicy { page, doc, policy: format!("img-src h{i}.example") });
                }
                send(&ToBrowser::Navigate {
                    page,
                    doc,
                    url: target.replace("/marco", "/destino"),
                    method: "GET".into(),
                    upload: None,
                    files: Vec::new(),
                    body: None,
                    content_type: None,
                    disposition: rsm_protocol::Disposition::CurrentTab,
                    user_gesture: false,
                    replace: false,
                    form: true,
                    referrer_policy: rsm_protocol::ReferrerPolicy::Default,
                });
            }
            "csp_form_nombre" => {
                send(&form_to("victima", target.replace("/marco", "/redir"), false));
            }
            "csp_form_top" => {
                send(&form_to("_top", "http://127.0.0.3/directo".into(), false));
            }
            // El renderer de un marco de otro origen intenta acabar con un documento en el agente
            // de la pestana: con un `blob:` de ella, `about:`, `srcdoc` y `data:`.
            "agente" => {
                let top = std::env::var("RSM_ARRIBA").unwrap_or_default();
                let origin = Url::parse(&top).unwrap().origin().serialize();
                send(&navigate_child(page, doc, 21, "about:srcdoc".into(), Some("<p>escrito en el marco</p>")));
                send(&navigate_child(page, doc, 22, format!("blob:{origin}/0000"), Some("<p>suplantado</p>")));
                send(&navigate_child(page, doc, 23, "about:srcdoc".into(), None));
                // Un documento de la red del origen de la pestana si es de su agente, pero lo sirve
                // ella y va en su proceso.
                send(&navigate_child(page, doc, 24, format!("{top}/nieto"), None));
                send(&navigate_child(page, doc, 25, "data:text/html,<p>datos</p>".into(), None));
                // Ni nombrar por su pagina a la superior, como hacen entre si los de un agente.
                send(&post(page, WindowRef::Member { page: 1 }, "*", "por miembro"));
                send(&post(page, WindowRef::Parent {}, "*", "fin"));
            }
            "caida" => std::process::exit(9),
            "lento" => {
                // Como un proceso que casi no tiene turno: gasta un poco de CPU de cuando en cuando y
                // no contesta a los latidos hasta pasados 10 s (el plazo del vigilante es 3 s).
                let cpu = || rsm_sys::process::current_cpu_time().unwrap();
                let end = std::time::Instant::now() + Duration::from_secs(10);
                while std::time::Instant::now() < end {
                    let spent = cpu() + Duration::from_millis(40);
                    while cpu() < spent {}
                    std::thread::sleep(Duration::from_secs(1));
                }
                send(&post(page, WindowRef::Parent {}, "*", "sigo aqui"));
            }
            // "dormido": ni un poco de CPU durante mas que el plazo (como paginando), y despues
            // contesta. "saluda_tarde" ya lo hizo antes del saludo.
            "dormido" | "saluda_tarde" => {
                if scenario == "dormido" {
                    std::thread::sleep(Duration::from_secs(9));
                }
                send(&post(page, WindowRef::Parent {}, "*", "sigo aqui"));
            }
            // Un bucle sin fin (el tope solo evita que un proceso suelto gire para siempre).
            "bucle" => {
                let end = std::time::Instant::now() + Duration::from_secs(900);
                while std::time::Instant::now() < end {
                    std::hint::spin_loop();
                }
            }
            "carga_y_cae" => {
                send(&ToBrowser::LoadStateChanged { page, doc, state: LoadState::Complete, progress: 1.0 });
                std::process::exit(9);
            }
            "colgado" => std::thread::sleep(Duration::from_secs(120)),
            // "esperando": no contesta al latido en mas que el tope, pero dice cada poco que
            // espera algo del navegador (un proceso de GPU que arranca).
            "esperando" => {
                for _ in 0..24 {
                    std::thread::sleep(Duration::from_millis(500));
                    send(&ToBrowser::Waited {});
                }
                send(&post(page, WindowRef::Parent {}, "*", "sigo aqui"));
            }
            "parpadeo" => std::thread::sleep(Duration::from_secs(120)),
            // "hambre_arranque": solo se prueba el arranque; despues no responde.
            "hambre_arranque" => std::thread::sleep(Duration::from_secs(120)),
            "hambre" => {
                // Sin CPU mientras esta en segundo plano, como un proceso de prioridad ociosa con el
                // equipo ocupado: el ultimo Ping se responde en cuanto deja de estarlo. Las vueltas
                // (bajarlo, subirlo, volver a bajarlo) las cuenta el navegador.
                let pending = std::sync::Mutex::new(None::<u32>);
                let done = std::sync::atomic::AtomicBool::new(false);
                std::thread::scope(|s| {
                    s.spawn(|| {
                        while !done.load(std::sync::atomic::Ordering::Relaxed) {
                            if !background()
                                && let Some(seq) = pending.lock().unwrap().take()
                            {
                                send(&ToBrowser::Pong { seq });
                            }
                            std::thread::sleep(Duration::from_millis(20));
                        }
                    });
                    while let Ok(b) = chan.recv() {
                        match ToRenderer::decode(&b) {
                            Ok(ToRenderer::Ping { seq }) => *pending.lock().unwrap() = Some(seq),
                            Ok(ToRenderer::Shutdown {}) | Err(_) => break,
                            Ok(_) => {}
                        }
                    }
                    done.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                std::process::exit(0)
            }
            _ => {}
        }
    }
    if scenario == "aparatos" {
        hostile_devices(&send, &|| chan.recv().ok(), &say, page, doc, framed);
    }
    let mut hidden_tab = false;
    let mut busy_pings = None::<u32>;
    let mut written = 0;
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            // "formulario": por cada marco que aloja, lo escrito en el diciendo que es de otro
            // documento; tras el segundo, un valor que pasa del tope.
            Ok(ToRenderer::LoadDocument { page: child, doc: its, response, .. }) if scenario == "formulario" && !framed => {
                let path = Url::parse(&response.url).map(|u| u.path().to_string()).unwrap_or_default();
                send(&typed(child, its, target.clone(), format!("de {path}")));
                written += 1;
                if written == 2 {
                    send(&typed(child, its, target.clone(), "x".repeat(rsm_protocol::limits::MAX_FORM_VALUE + 1)));
                }
            }
            // "pestana_colgada": la pestana deja de responder al ocultarla.
            Ok(ToRenderer::Visibility { visible: false, .. }) if scenario == "pestana_colgada" && !framed => hidden_tab = true,
            Ok(ToRenderer::Ping { .. }) if hidden_tab => {}
            // "pestana_colgada_visible": la pestana, visible, no confirma la entrada que recibe.
            Ok(ToRenderer::Ping { .. }) if scenario == "pestana_colgada_visible" && !framed => {}
            // "pestana_ocupada": oculta, encadena tareas largas (8 s: mas que el plazo del vigilante
            // y que lo que tarda en responder un proceso que solo esperaba CPU) en los latidos 1 a 3
            // y despues en uno de cada tres; en los demas responde enseguida.
            // "pestana_tardia": como la ocupada, pero la tarea del latido 1 sigue 2,5 s despues de que
            // le devuelvan la prioridad (tarde para un proceso que solo esperaba CPU, mas de un
            // cuarto del plazo) y la del latido 2 dura 5,5 s.
            Ok(ToRenderer::Visibility { visible: false, .. }) if matches!(scenario.as_str(), "pestana_ocupada" | "pestana_tardia") && !framed => {
                busy_pings = Some(0)
            }
            Ok(ToRenderer::Ping { seq }) if busy_pings.is_some() => {
                let k = busy_pings.unwrap_or_default() + 1;
                busy_pings = Some(k);
                if scenario == "pestana_tardia" {
                    if k == 1 {
                        // Desde la subida, no desde el latido: con el equipo ocupado el navegador
                        // puede darla tarde. El tope es por si no la da (ya la tuvo antes).
                        let end = std::time::Instant::now() + Duration::from_secs(20);
                        while background() && std::time::Instant::now() < end {
                            std::thread::sleep(Duration::from_millis(20));
                        }
                        std::thread::sleep(Duration::from_millis(2500));
                    } else if k == 2 {
                        std::thread::sleep(Duration::from_millis(5500));
                    }
                } else if k <= 3 || k.is_multiple_of(3) {
                    std::thread::sleep(Duration::from_secs(8));
                }
                send(&ToBrowser::Pong { seq });
                say(format!("latido {k}"));
            }
            Ok(ToRenderer::Ping { seq }) => {
                send(&ToBrowser::Pong { seq });
                // "parpadeo": con cada latido el marco oculto se ve un instante y se vuelve a
                // ocultar (dos mensajes seguidos): el navegador recalcula la prioridad de su proceso.
                if scenario == "parpadeo" && !framed {
                    for clip in [Rect::new(10, 10, 100, 100), Rect::new(0, 0, 0, 0)] {
                        send(&ToBrowser::FramePlacements {
                            page,
                            frames: vec![FramePlacement { frame: 7, rect: Rect::new(10, 10, 100, 100), clip, covers: vec![] }],
                        });
                    }
                }
            }
            Ok(ToRenderer::FrameMessage { source, origin, data, .. }) => {
                say(format!("mensaje origen={origin} fuente={source:?} datos={}", text_of(&data.0)));
            }
            Ok(ToRenderer::FrameLoaded { frame, .. }) => {
                say(format!("cargado {frame}"));
            }
            Ok(ToRenderer::Input { event: InputEvent::MouseDown { .. }, .. }) if scenario == "carga_y_cae" => {
                say("clic visto".into());
            }
            Ok(ToRenderer::CookieReply { request, cookies, .. }) => {
                say(format!("cookies {request}={cookies}"));
            }
            Ok(ToRenderer::PermissionReply { request, granted, .. }) => {
                let granted = granted == Some(true);
                say(format!("permiso {request}={granted}"));
                if granted {
                    send(&ToBrowser::GetCookies { page, doc, request: 9 });
                }
            }
            // Con un gesto de verdad del usuario en el marco, pide acceso.
            Ok(ToRenderer::Input { event: InputEvent::MouseDown { .. }, .. }) if framed && scenario == "acceso" => {
                send(&ToBrowser::PermissionRequest { page, doc, request: 5, kind: rsm_protocol::PermissionKind::StorageAccess });
            }
            Ok(ToRenderer::Input { event: InputEvent::MouseDown { .. }, .. }) if scenario == "pantalla" => {
                send(&ToBrowser::Fullscreen { page, doc, request: if framed { 2 } else { 3 }, on: true });
            }
            // En cuanto se la dan o se la quitan, la vuelve a pedir sin gesto nuevo.
            Ok(ToRenderer::Fullscreen { request, on, .. }) => {
                say(format!("pantalla {request}={on}"));
                if request == 3 && on || request == 0 {
                    send(&ToBrowser::Fullscreen { page, doc, request: request + 4, on: true });
                }
            }
            Ok(ToRenderer::Input { event: InputEvent::MouseDown { .. }, .. }) if framed && scenario == "csp_form_top" => {
                send(&form_to("_top", target.replace("/marco", "/redir"), true));
            }
            Ok(ToRenderer::Shutdown {}) | Err(_) => break,
            Ok(_) => {}
        }
    }
    std::process::exit(0)
}

/// Peticion de un renderer hostil de cargar `url` (o `srcdoc`) en un marco suyo nuevo.
fn navigate_child(page: u32, doc: u64, frame: u32, url: String, srcdoc: Option<&str>) -> ToBrowser {
    ToBrowser::FrameNavigate {
        page,
        doc,
        frame,
        url,
        srcdoc: srcdoc.map(str::to_string),
        name: String::new(),
        sandbox: 0,
        referrer_policy: ReferrerPolicy::Default,
        replace: true,
        look: Default::default(),
        allow: String::new(),
        allowfullscreen: false,
    }
}

/// Pestana en 127.0.0.1 con un marco de 127.0.0.2, los dos en renderers hostiles.
fn hostile(scenario: &str) -> (Processes, u32, Site, Site) {
    hostile_in(scenario, &net(), |_| {})
}

/// Como [`hostile`], con el contexto de red dado y lo que `setup` sirva ademas el sitio del marco.
fn hostile_in(scenario: &str, net: &NetContext, setup: impl FnOnce(&Site)) -> (Processes, u32, Site, Site) {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page("/", "pestana");
    b.page("/marco", "marco");
    setup(&b);
    let env = vec![("RSM_HOSTIL".into(), scenario.into()), ("RSM_MARCO".into(), b.url("/marco").into()), ("RSM_ARRIBA".into(), a.base.clone().into())];
    let mut p = processes("hostile_child_entry", env);
    let page = load(&mut p, net, &a.url("/"));
    assert_eq!(page, 1);
    (p, page, a, b)
}

fn console_has(p: &mut Processes, seen: &mut Seen, page: u32, what: &str) -> bool {
    pump_progress(p, seen, page, Duration::from_secs(30), |p, _| p.console(page).iter().any(|l| l.contains(what)))
}

/// La pantalla completa solo se concede con un gesto del usuario, una vez por gesto, y a un
/// marco solo si se la delegan; el navegador la quita sin contar con el renderer.
#[test]
fn hostile_renderers_cannot_take_or_keep_the_screen() {
    let (mut p, page, _a, b) = hostile("pantalla");
    let mut seen = Seen::default();
    let asked = |seen: &Seen| seen.events.iter().filter(|e| matches!(e, PageEvent::FullscreenRequest { .. })).count();
    assert!(console_has(&mut p, &mut seen, page, "pantalla 1=false"), "{:#?}", p.console(page));
    // Fuera del marco: el gesto es de la pagina de arriba.
    click(&mut p, page, 300, 300);
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| asked(s) == 1), "{:?}", seen.events);
    p.fullscreen_reply(page, true);
    assert!(console_has(&mut p, &mut seen, page, "pantalla 3=true"), "{:#?}", p.console(page));
    assert!(console_has(&mut p, &mut seen, page, "pantalla 7=false"), "{:#?}", p.console(page));
    assert!(p.exit_fullscreen(page));
    assert!(console_has(&mut p, &mut seen, page, "pantalla 0=false"), "{:#?}", p.console(page));
    assert!(console_has(&mut p, &mut seen, page, "pantalla 4=false"), "{:#?}", p.console(page));
    assert!(!p.exit_fullscreen(page));
    // Un clic de verdad dentro del marco, que no tiene `allow`: tampoco.
    click(&mut p, page, 50, 50);
    assert!(console_has(&mut p, &mut seen, page, "pantalla 2=false"), "{:#?}", p.console(page));
    assert_eq!(asked(&seen), 1, "{:?}", seen.events);
    let origin = seen.events.iter().find_map(|e| match e {
        PageEvent::FullscreenRequest { origin, .. } => Some(origin.clone()),
        _ => None,
    });
    // El origen que se ensena lo sabe el navegador.
    assert_ne!(origin.as_deref(), Some(b.base.as_str()));
    assert!(origin.is_some_and(|o| o.starts_with("http://127.0.0.1:")));
}

/// Un renderer no consigue la direccion de una ventana de otro origen aunque la abra el, ni una
/// ventana puede decir que esta en el origen de quien la abrio para que este la lea.
#[test]
fn hostile_renderers_learn_only_same_origin_window_addresses() {
    let net = net();
    let (mut p, page, a, b) = hostile_in("direccion", &net, |_| {});
    // Antes de atender lo que pide: una ventana solo la abre una pestana.
    p.tab_page(1, page);
    let mut seen = Seen::default();
    opened(&mut p, &mut seen, 2);
    let mut tab = Tab { id: 2, page: None };
    tab.go(&mut p, &net, &b.url("/marco"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| !p.violations.is_empty()));
    assert!(p.violations[0].contains("otro origen"), "{:?}", p.violations);
    // Control: en el origen de quien la abrio si se le dice.
    a.page("/dentro", "dentro");
    tab.go(&mut p, &net, &a.url("/dentro"));
    let told = format!("url: {:?}", a.url("/dentro"));
    assert!(console_has(&mut p, &mut seen, page, &told), "{:#?}", p.console(page));
    let console = p.console(page).join("\n");
    assert!(!console.contains("robada") && !console.contains(&b.base), "{console}");
}

/// De lo escrito en un marco solo cuenta lo que el navegador sabe: cual es y que documento tiene.
/// Un renderer no cuela texto en el de otro, ni desde otro sitio, ni pasado de tope.
#[test]
fn hostile_renderers_cannot_plant_text_in_other_frames() {
    let (mut p, page, a, _b) = hostile("formulario");
    a.page("/hermano", "hermano");
    a.page("/retenido-otro", "otro");
    let mut seen = Seen::default();
    // Tras el segundo marco suyo, el proceso de la pestana se hace expulsar y se lleva a los demas:
    // no lo recibe hasta que el de otro sitio, en su proceso, ha hecho su intento.
    let tried = |p: &Processes, _: &Seen| !p.violations.is_empty();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), tried), "el de otro sitio no lo intento");
    assert!(!p.violations[0].contains("formularios"), "{:?}", p.violations);
    a.release("/retenido-otro");
    let done = |p: &Processes, _: &Seen| p.violations.len() >= 2;
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), done), "{:?}", p.violations);
    assert!(p.violations.iter().any(|v| v.contains("formularios")), "{:?}", p.violations);
    let mut kept: Vec<(Vec<u32>, String, String)> = Vec::new();
    for e in &seen.events {
        match e {
            PageEvent::FrameForm { page: tab, frame, fresh: false, .. } => {
                assert_eq!(*tab, page);
                let values = frame.form.controls.iter().flat_map(|c| c.values.clone()).collect();
                kept.push((frame.path.clone(), frame.form.url.clone(), values));
            }
            PageEvent::Form { state, .. } => panic!("de la pagina de arriba no se dijo nada: {state:?}"),
            _ => {}
        }
    }
    kept.sort();
    // El marco de otro sitio (el primero) no aparece; cada uno de los otros, con su camino y su URL.
    assert_eq!(kept, [(vec![1], a.url("/hermano"), "de /hermano".to_string()), (vec![2], a.url("/retenido-otro"), "de /retenido-otro".to_string())]);
}

/// Un renderer no elige el origen con el que llegan sus mensajes, no escribe a ventanas que
/// no son de su arbol y no saca a la pestana de su pagina sin que el usuario haya hecho nada.
#[test]
fn hostile_frame_cannot_forge_origin_or_reach_other_windows() {
    let (mut p, page, _a, b) = hostile("mensaje");
    let mut seen = Seen::default();
    let want = format!("mensaje origen={} fuente=Child {{ frame: 7 }} datos=hola", b.base);
    assert!(console_has(&mut p, &mut seen, page, &want), "{:#?}", p.console(page));
    assert!(console_has(&mut p, &mut seen, page, "Navegación bloqueada"), "{:#?}", p.console(page));
    // El mensaje enviado al final y el segundo bloqueo: se esperan, no se supone que ya estan.
    assert!(console_has(&mut p, &mut seen, page, "datos=fin"), "{:#?}", p.console(page));
    let both = |p: &Processes, _: &Seen| p.console(page).iter().filter(|l| l.contains("Navegaci\u{f3}n bloqueada")).count() >= 2;
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), both), "{:#?}", p.console(page));
    pump(&mut p, &mut seen, Duration::from_millis(500), |_, _| false);
    let console = p.console(page).join("\n");
    assert!(!console.contains("no debe llegar"), "{console}");
    assert_eq!(console.matches("Navegación bloqueada").count(), 2, "{console}");
    assert!(
        !seen.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. } | PageEvent::PopupBlocked { .. } | PageEvent::Gone { .. })),
        "{:?}",
        seen.events
    );
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    assert_eq!(p.process_count(), 2);
}

/// El `sandbox` de un marco lo decide el navegador con lo que pide quien lo incrusta: el renderer
/// del marco no se lo quita pidiendo sin el un marco suyo ni otro documento para si, y el de un
/// documento aislado no da a sus marcos mas de lo que el tiene.
#[test]
fn hostile_renderers_cannot_remove_sandbox_flags() {
    let want = rsm_protocol::sandbox::ON | rsm_protocol::sandbox::SCRIPTS;
    let check = |p: &mut Processes, page: u32| {
        let mut seen = Seen::default();
        for what in ["propias", "nieto", "otra"] {
            let line = format!("{what} {want}.");
            assert!(console_has(p, &mut seen, page, &line), "{line}: {:#?}", p.console(page));
        }
    };
    // Quien incrusta aisla el marco.
    let (mut p, page, _a, _b) = hostile("banderas");
    check(&mut p, page);
    // La pestana esta aislada por su CSP y su renderer pide el marco sin restricciones.
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page_with("/", "Content-Security-Policy: sandbox allow-scripts\r\n", "pestana");
    b.page("/marco", "marco");
    let env = vec![("RSM_HOSTIL".into(), "banderas_arriba".into()), ("RSM_MARCO".into(), b.url("/marco").into()), ("RSM_ARRIBA".into(), a.base.clone().into())];
    let mut p = processes("hostile_child_entry", env);
    let page = load(&mut p, &net(), &a.url("/"));
    check(&mut p, page);
}

/// Hablar en nombre de una pagina de otro renderer (mensajes, colocacion de marcos,
/// navegacion) expulsa a quien lo intenta. La pestana que lo contenia sigue viva.
#[test]
fn hostile_frame_impersonating_its_parent_is_killed_and_the_tab_survives() {
    for scenario in ["suplantar", "colocar", "navegar_ajeno"] {
        let (mut p, page, _a, _b) = hostile(scenario);
        let mut seen = Seen::default();
        assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| !p.violations.is_empty()), "{scenario}");
        assert!(p.violations[0].contains("de otro renderer"), "{scenario}: {:?}", p.violations);
        // El marco queda vacio y quien lo contiene se entera de que ya no carga.
        assert!(console_has(&mut p, &mut seen, page, "cargado 7"), "{scenario}: {:#?}", p.console(page));
        assert!(p.console(page).iter().any(|l| l.contains("El proceso de un marco")), "{scenario}");
        assert!(!p.console(page).iter().any(|l| l.contains("soy tu padre")), "{scenario}");
        assert!(p.has_page(page) && p.frame_pages(page).is_empty(), "{scenario}");
        assert_eq!(p.process_count(), 1, "{scenario}");
        assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Navigate { .. })), "{scenario}: {:?}", seen.events);
    }
}

/// `form-action` en el navegador para los envios de un marco: a si mismo (`Navigate`) y por
/// nombre (`NavigateFrame`), cada salto se comprueba y la redireccion de su sitio a otro se
/// corta; hacia la pestana (`_top`), el envio directo a otro origen no sale y el que pasa por
/// la redireccion lleva su comprobacion de saltos.
fn form_action_scenarios(kind: &str, headers: &str) {
    let other = Site::start("127.0.0.3");
    for scenario in [format!("{kind}_form_propio"), format!("{kind}_form_nombre")] {
        let (mut p, page, _a, b) = hostile_in(&scenario, &net(), |b| {
            b.page_with("/marco", headers, "marco");
            b.page_with("/redir", &format!("Location: {}\r\n", other.url("/robo")), "");
        });
        let mut seen = Seen::default();
        assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, _| !b.requests("/redir").is_empty()), "{scenario}");
        pump(&mut p, &mut seen, Duration::from_millis(1500), |_, _| false);
        assert!(other.requests("/robo").is_empty(), "{scenario}: la redireccion no debe seguirse");
        assert!(p.has_page(page), "{scenario}");
    }
    let (mut p, page, _a, b) = hostile_in(&format!("{kind}_form_top"), &net(), |b| {
        b.page_with("/marco", headers, "marco");
    });
    let mut seen = Seen::default();
    assert!(console_has(&mut p, &mut seen, page, "CSP form-action"), "{:#?}", p.console(page));
    click(&mut p, page, 50, 50);
    let navigated = |_: &Processes, s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. }));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), navigated), "{:?} {:#?}", seen.events, p.console(page));
    let navs: Vec<_> = seen.events.iter().filter_map(|e| if let PageEvent::Navigate { nav, .. } = e { Some(nav) } else { None }).collect();
    assert_eq!(navs.len(), 1, "{navs:?}");
    assert_eq!(navs[0].url.as_str(), b.url("/redir"));
    let check = navs[0].form_check.clone().expect("con su comprobacion de saltos");
    assert!(!(check.0)(&Url::parse(&other.url("/robo")).unwrap()));
    assert!((check.0)(&Url::parse(&b.url("/otro")).unwrap()));
}

#[test]
fn form_action_for_frame_submissions() {
    form_action_scenarios("csp", "Content-Security-Policy: form-action 'self'\r\n");
}

/// La `form-action` de un `<meta>` la juzga tambien el navegador, igual que la de la cabecera; y
/// pasado el tope de politicas, ningun envio sale.
#[test]
fn form_action_of_a_meta_policy_is_also_judged_by_the_browser() {
    form_action_scenarios("meta", "");
    let (mut p, page, _a, b) = hostile("meta_form_tope");
    let mut seen = Seen::default();
    // Es el propio marco el que envia: el aviso queda en la consola de su pagina.
    let refused = |p: &Processes, _: &Seen| p.frame_pages(page).iter().any(|f| p.console(f.0).iter().any(|l| l.contains("CSP form-action")));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), refused), "{:#?}", p.console(page));
    pump(&mut p, &mut seen, Duration::from_millis(500), |_, _| false);
    assert!(b.requests("/destino").is_empty());
}

/// Un documento con mas cabeceras CSP de las que guarda el navegador: su `srcdoc` hereda la
/// politica que lo niega todo y se muestra (`frame-ancestors` no rige un documento sin respuesta,
/// como en Chrome 159), sin pedir nada.
#[test]
fn a_srcdoc_inheriting_deny_all_is_shown_without_resources() {
    let a = Site::start("127.0.0.1");
    a.page_with(
        "/",
        &"Content-Security-Policy: img-src *\r\n".repeat(17),
        "<!DOCTYPE html><body style='margin:0' bgcolor=white><iframe style='border:0;width:200px;height:100px' srcdoc=\"<body bgcolor=red><img src=/i.png>\"></iframe>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let page = load(&mut p, &net, &a.url("/"));
    let mut seen = Seen::default();
    wait_pixel(&mut p, &mut seen, page, 150, 50, RED);
    pump(&mut p, &mut seen, Duration::from_millis(500), |_, _| false);
    assert!(a.requests("/i.png").is_empty(), "{:?}", a.requests("/i.png"));
}

/// La caida o el bloqueo del renderer de un marco no se lleva la pestana.
#[test]
fn crashed_or_hung_frame_does_not_take_the_tab_down() {
    // La consola dice por que: el codigo de salida o que se cerro por no responder.
    for (scenario, why) in [("caida", "terminó de forma inesperada (código 9)"), ("colgado", &**rsm_strings::FRAME_HUNG_CLOSED)] {
        let (mut p, page, _a, _b) = hostile(scenario);
        let mut seen = Seen::default();
        assert!(console_has(&mut p, &mut seen, page, "El proceso de un marco"), "{scenario}: {:#?}", p.console(page));
        assert!(p.console(page).iter().any(|l| l.contains(why)), "{scenario}: {:#?}", p.console(page));
        assert!(console_has(&mut p, &mut seen, page, "cargado 7"), "{scenario}");
        assert!(p.has_page(page) && p.frame_pages(page).is_empty(), "{scenario}");
        assert_eq!(p.process_count(), 1, "{scenario}");
        assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Unresponsive { .. })), "{scenario}: {:?}", seen.events);
        assert!(p.violations.is_empty(), "{scenario}");
    }
}

/// El proceso de un marco que ya habia cargado cae: su elemento no vuelve a disparar `load` (como
/// en Chrome, que no lo dispara al perder el proceso de un marco).
#[test]
fn a_frame_lost_after_loading_does_not_load_again() {
    let (mut p, page, _a, _b) = hostile("carga_y_cae");
    let mut seen = Seen::default();
    assert!(console_has(&mut p, &mut seen, page, "El proceso de un marco"), "{:#?}", p.console(page));
    // La pagina atiende en orden: cuando conteste a este clic ya habra contado todas las cargas.
    click(&mut p, page, 300, 300);
    assert!(console_has(&mut p, &mut seen, page, "clic visto"), "{:#?}", p.console(page));
    assert_eq!(p.console(page).iter().filter(|l| l.contains("cargado 7")).count(), 1, "{:#?}", p.console(page));
}

fn frame_lost(p: &Processes, page: u32) -> bool {
    p.console(page).iter().any(|l| l.contains("El proceso de un marco"))
}

/// Proceso del marco de `page`: cuantas veces se le devolvio la prioridad normal y si esta en
/// segundo plano.
fn frame_priority(p: &Processes, page: u32) -> Option<(u32, Option<bool>)> {
    let f = p.frame_pages(page).first()?.0;
    Some((p.priority_restores(f), p.page_in_background(f)))
}

/// Un marco que no se ve va en segundo plano (prioridad ociosa) y, con el equipo ocupado, puede
/// pasar mas que el plazo del vigilante sin CPU. Eso no es un bloqueo: se le devuelve la prioridad
/// normal y responde, en vez de cerrarlo y avisar de que el proceso termino de forma inesperada. Al
/// responder vuelve a segundo plano: solo se le sube la prioridad estando en segundo plano, asi
/// que dos subidas y verlo otra vez en segundo plano prueban dos vueltas completas.
#[test]
fn starved_background_frame_is_not_taken_for_hung() {
    let (mut p, page, _a, _b) = hostile("hambre");
    let mut seen = Seen::default();
    let done = |p: &Processes| frame_priority(p, page).is_some_and(|(n, bg)| n >= 2 && bg == Some(true));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, _| done(p) || frame_lost(p, page));
    assert!(!frame_lost(&p, page), "{:#?}", p.console(page));
    let (n, bg) = frame_priority(&p, page).expect("el marco sigue");
    assert!(n >= 2 && bg == Some(true), "{n} {bg:?}");
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Unresponsive { .. })), "{:?}", seen.events);
}

/// Un marco que se ve y tarda mucho mas que el plazo en contestar, pero va gastando CPU (poca), no
/// esta colgado: con el equipo saturado un proceso sano puede ir asi.
#[test]
fn a_frame_starved_of_cpu_is_not_closed() {
    let (mut p, page, _a, _b) = hostile("lento");
    let mut seen = Seen::default();
    let said = |p: &Processes| p.console(page).iter().any(|l| l.contains("sigo aqui"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(60), |p, _| said(p) || frame_lost(p, page));
    assert!(!frame_lost(&p, page), "{:#?}", p.console(page));
    assert!(said(&p), "{:#?}", p.console(page));
    assert_eq!(p.frame_pages(page).len(), 1);
}

/// El proceso de un marco, el unico al que se sigue mandando latidos, que dice estar esperando
/// algo del navegador no se cierra aunque pase el tope sin contestar.
#[test]
fn a_frame_waiting_for_the_browser_is_not_closed() {
    let (mut p, page, _a, _b) = hostile("esperando");
    let mut seen = Seen::default();
    let said = |p: &Processes| p.console(page).iter().any(|l| l.contains("sigo aqui"));
    pump(&mut p, &mut seen, Duration::from_secs(600), |p, _| said(p) || frame_lost(p, page));
    assert!(!frame_lost(&p, page), "{:#?}", p.console(page));
    assert!(said(&p), "{:#?}", p.console(page));
    assert_eq!(p.frame_pages(page).len(), 1);
}

/// Uno que no gasta nada de CPU durante mas que el plazo (sin turno o paginando) y despues
/// contesta no se cierra: sin preguntar solo se mata al que gasta CPU sin contestar o al que
/// pasa el tope. Lo mismo al saludar, tambien a la pestana, de la que ademas no se avisa.
#[test]
fn a_process_without_any_cpu_for_a_while_is_not_closed() {
    for scenario in ["dormido", "saluda_tarde"] {
        let (mut p, page, _a, _b) = hostile(scenario);
        let mut seen = Seen::default();
        let said = |p: &Processes| p.console(page).iter().any(|l| l.contains("sigo aqui"));
        pump(&mut p, &mut seen, Duration::from_secs(600), |p, _| said(p) || frame_lost(p, page));
        assert!(!frame_lost(&p, page), "{scenario}: {:#?}", p.console(page));
        assert!(said(&p), "{scenario}: {:#?}", p.console(page));
        assert_eq!(p.frame_pages(page).len(), 1, "{scenario}");
        if scenario == "saluda_tarde" {
            assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Unresponsive { .. })), "{:?}", seen.events);
        }
    }
}

/// Un marco en un bucle se cierra por la CPU que gasta, sin esperar al tope.
#[test]
fn a_frame_spinning_in_a_loop_is_closed() {
    let (mut p, page, _a, _b) = hostile("bucle");
    let mut seen = Seen::default();
    let closed = |p: &Processes| p.console(page).iter().any(|l| l.contains(&**rsm_strings::FRAME_HUNG_CLOSED));
    assert!(pump(&mut p, &mut seen, Duration::from_secs(600), |p, _| closed(p)), "{:#?}", p.console(page));
    assert!(p.has_page(page) && p.frame_pages(page).is_empty());
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Unresponsive { .. })), "{:?}", seen.events);
}

/// Lo mismo al arrancar: el proceso del marco no saluda mientras esta en segundo plano. Se le sube
/// la prioridad en vez de darlo por colgado y, tras el saludo, vuelve a segundo plano.
#[test]
fn starved_background_frame_can_start() {
    let (mut p, page, _a, _b) = hostile("hambre_arranque");
    let mut seen = Seen::default();
    let done = |p: &Processes| frame_priority(p, page).is_some_and(|(n, bg)| n >= 1 && bg == Some(true));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, _| done(p) || frame_lost(p, page));
    assert!(!frame_lost(&p, page), "{:#?}", p.console(page));
    let (n, bg) = frame_priority(&p, page).expect("el marco sigue");
    assert!(n >= 1 && bg == Some(true), "{n} {bg:?}");
    // Su proceso ya estaba en segundo plano al recibir la pagina, y la pestana en primer plano.
    let frame = p.frame_pages(page).first().expect("el marco sigue").0;
    assert_eq!((p.background_at_create(frame), p.background_at_create(page)), (Some(true), Some(false)));
}

/// Una pestana oculta ocupada en tareas largas no es un proceso sin CPU: si, ya con la prioridad
/// devuelta, tarda en responder, no se le vuelve a subir (se da por colgada mientras dure la tarea,
/// como una visible) hasta que responda a tiempo otra vez.
#[test]
fn busy_hidden_tab_is_not_boosted_again() {
    busy_tab("pestana_ocupada");
}

/// Si con la prioridad devuelta responde, pero mas tarde de lo que tarda un proceso que solo
/// esperaba CPU, tambien estaba ocupado: la siguiente tarea larga no la sube.
#[test]
fn late_answer_after_boost_is_busy() {
    let (mut p, page, _a, _b) = hostile("pestana_tardia");
    let mut seen = Seen::default();
    p.set_visible(page, false);
    let said = |p: &Processes, k: u32| p.console(page).iter().any(|l| l.ends_with(&format!("latido {k}")));
    let mut after_first = None;
    let end = Instant::now() + Duration::from_secs(60);
    while Instant::now() < end && !pump(&mut p, &mut seen, Duration::from_millis(100), |p, _| said(p, 2)) {
        if after_first.is_none() && said(&p, 1) {
            after_first = Some(p.priority_restores(page));
        }
    }
    assert!(said(&p, 2), "{:#?}", p.console(page));
    let base = after_first.expect("latido 1 antes que el 2");
    assert!(base >= 1);
    assert_eq!(p.priority_restores(page), base);
}

fn busy_tab(scenario: &str) {
    let (mut p, page, _a, _b) = hostile(scenario);
    let mut seen = Seen::default();
    p.set_visible(page, false);
    let t0 = Instant::now();
    let (mut samples, mut normal) = (0u32, 0u32);
    let said = |p: &Processes, k: u32| p.console(page).iter().any(|l| l.ends_with(&format!("latido {k}")));
    let end = Instant::now() + Duration::from_secs(60);
    let mut after_first = None;
    while Instant::now() < end && !pump(&mut p, &mut seen, Duration::from_millis(100), |p, _| said(p, 3)) {
        samples += 1;
        normal += u32::from(p.page_in_background(page) == Some(false));
        if after_first.is_none() && said(&p, 1) {
            after_first = Some(p.priority_restores(page));
        }
    }
    eprintln!("MEDIDA {:?} prioridad normal {} %", t0.elapsed(), normal * 100 / samples.max(1));
    assert!(said(&p, 3), "{:#?}", p.console(page));
    // La primera tarea larga se lleva una subida (aun no se sabe que esta ocupada; con el equipo
    // ocupado puede haber otra antes, por falta de CPU de verdad). Las dos siguientes, ninguna.
    let base = after_first.expect("latido 1 antes que el 3");
    assert!(base >= 1);
    assert_eq!(p.priority_restores(page), base);
    // Tras responder a tiempo, una tarea larga vuelve a subirla (con el equipo ocupado, un latido
    // rapido en segundo plano puede llegar tarde: se espera a uno que no).
    let again = |p: &Processes, _: &Seen| p.priority_restores(page) > base;
    assert!(pump(&mut p, &mut seen, Duration::from_secs(120), again), "{:#?}", p.console(page));
}

/// Una pestana oculta que no responde ni con la prioridad devuelta vuelve a segundo plano (no se
/// queda con prioridad normal para siempre) y de ella no se avisa.
#[test]
fn hung_background_tab_goes_back_to_background() {
    let (mut p, page, _a, _b) = hostile("pestana_colgada");
    let mut seen = Seen::default();
    // Con el renderer ya arrancado (si no, su saludo le devolveria la prioridad). Con el equipo
    // ocupado puede haber habido ya una subida al arrancar.
    pump(&mut p, &mut seen, Duration::from_secs(120), |p, _| !p.frame_pages(page).is_empty());
    let base = p.priority_restores(page);
    p.set_visible(page, false);
    // Cuando se vio la ultima subida: el plazo empieza de nuevo en ella.
    let boosted_at = std::cell::Cell::new((base, Instant::now()));
    // La subida ocurrio despues de la ultima mirada que aun no la veia: se cuenta desde esa, para
    // que verla tarde (un equipo cargado) no acorte el plazo medido.
    let looked = std::cell::Cell::new(Instant::now());
    let lowered = |p: &Processes, _: &Seen| {
        let n = p.priority_restores(page);
        let before = looked.replace(Instant::now());
        if n != boosted_at.get().0 {
            boosted_at.set((n, before));
        }
        n > base && p.page_in_background(page) == Some(true)
    };
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), lowered), "{:?}", seen.events);
    // El plazo (3 s en estas pruebas) cuenta desde la subida, no desde el latido: se mira con
    // holgura por si la subida se vio tarde.
    let since_boost = boosted_at.get().1.elapsed();
    assert!(since_boost >= Duration::from_millis(1500), "{since_boost:?}");
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Unresponsive { .. })), "{:?}", seen.events);
}

/// Una pestana visible que no confirma una pulsacion ya tiene prioridad normal: se avisa sin
/// subida.
#[test]
fn hung_visible_tab_is_not_boosted() {
    let (mut p, page, _a, _b) = hostile("pestana_colgada_visible");
    let mut seen = Seen::default();
    pump(&mut p, &mut seen, Duration::from_secs(120), |p, _| !p.frame_pages(page).is_empty());
    click(&mut p, page, 300, 300);
    let hung = |s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::Unresponsive { hung: true, .. }));
    assert!(pump(&mut p, &mut seen, Duration::from_secs(120), |_, s| hung(s)), "{:?}", seen.events);
    assert_eq!(p.priority_restores(page), 0);
    assert_eq!(p.page_in_background(page), Some(false));
}

/// Subir la prioridad da un solo plazo mas por espera: un marco colgado de verdad se cierra aunque
/// su pagina lo muestre y lo oculte sin parar (cada cambio recalcula la prioridad de su proceso).
/// Mientras dura ese plazo, mostrarlo y ocultarlo no lo vuelve a bajar: si no, un proceso aun sin
/// CPU lo perderia antes de poder responder.
#[test]
fn hung_background_frame_is_closed_even_if_it_flickers() {
    let (mut p, page, _a, _b) = hostile("parpadeo");
    let mut seen = Seen::default();
    let lowered_while_boosted = std::cell::Cell::new(false);
    let closed = |p: &Processes| {
        if let Some(f) = p.frame_pages(page).first().map(|x| x.0)
            && p.priority_boosted(f)
            && p.page_in_background(f) != Some(false)
        {
            lowered_while_boosted.set(true);
        }
        p.console(page).iter().any(|l| l.contains(&**rsm_strings::FRAME_HUNG_CLOSED))
    };
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| closed(p)), "{:#?}", p.console(page));
    assert!(!lowered_while_boosted.get());
    assert!(p.frame_pages(page).is_empty());
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::Gone { .. } | PageEvent::Unresponsive { .. })), "{:?}", seen.events);
}

// ------------------------------------------------------------------------------------------
// Cookies de terceros
// ------------------------------------------------------------------------------------------

fn site(url: &str) -> rsm_url::Site {
    rsm_url::Site::from_url(&Url::parse(url).unwrap())
}

/// El usuario ya inicio sesion en `b` como primera parte: tiene una cookie de uso entre sitios
/// y otra que no lo es.
fn log_in(net: &NetContext, b: &Site) {
    use rsm_net::cookies::{CookieContext, SameSiteContext};
    let url = Url::parse(&b.url("/")).unwrap();
    let top = rsm_url::Site::from_url(&url);
    let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
    let lines = ["sid=1; SameSite=None; Secure; Path=/", "lax=1; Path=/"];
    assert_eq!(net.client.cookies().store_response(&ctx, lines.into_iter()), 2);
}

fn console_line(p: &Processes, page: u32, end: &str) -> bool {
    p.console(page).iter().any(|l| l.ends_with(end))
}

/// Un renderer hostil en un marco de otro sitio no lee ni escribe las cookies del sitio
/// incrustado (solo las particionadas de esta pestana), no consigue acceso sin un gesto y no
/// cuela cookies en sus peticiones.
#[test]
fn hostile_frame_cannot_use_third_party_cookies() {
    let net = net();
    let (mut p, page, a, b) = hostile_in("cookies", &net, |b| {
        b.page("/yo", "yo");
        log_in(&net, b);
    });
    let mut seen = Seen::default();
    let done = |p: &Processes, _: &Seen| console_line(p, page, "cookies 3=chip=1") && !b.requests("/yo").is_empty();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), done), "{:#?}", p.console(page));
    assert!(console_line(&p, page, "cookies 1="), "{:#?}", p.console(page));
    assert!(console_line(&p, page, "permiso 2=false"), "{:#?}", p.console(page));
    let req = b.requests("/yo").join("").to_ascii_lowercase();
    assert!(req.contains("cookie: chip=1\r\n") && !req.contains("sid=") && !req.contains("forjada"), "{req}");
    let jar = net.client.cookies();
    assert!(!jar.all().iter().any(|c| c.name == "robada"));
    let (a_site, b_site) = (site(&a.base).serialize(), site(&b.base).serialize());
    assert!(jar.all().iter().any(|c| c.name == "chip" && c.partition.as_deref() == Some(a_site.as_str())));
    assert_eq!(jar.blocked_third_parties(&site(&a.base)), vec![b_site]);
    assert_eq!(jar.storage_access(&site(&b.base), &site(&a.base)), None);
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::StorageAccess { .. })), "{:?}", seen.events);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Con un gesto real en el marco, pedir acceso pregunta al usuario; si lo concede, el marco
/// ve sus cookies sin particionar (solo las de uso entre sitios) y la decision se recuerda.
#[test]
fn storage_access_needs_a_gesture_and_the_user() {
    let net = net();
    let (mut p, page, a, b) = hostile_in("acceso", &net, |b| {
        b.page("/yo", "yo");
        log_in(&net, b);
    });
    let mut seen = Seen::default();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| console_line(p, page, "permiso 2=false")), "{:#?}", p.console(page));
    click(&mut p, page, 50, 50);
    let asked = |_: &Processes, s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::StorageAccess { .. }));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), asked), "{:?}", seen.events);
    let Some(PageEvent::StorageAccess { page: tab, frame, request, origin }) =
        seen.events.iter().find(|e| matches!(e, PageEvent::StorageAccess { .. })).cloned()
    else {
        unreachable!()
    };
    assert_eq!((tab, request, origin.serialize()), (page, 5, b.base.clone()));
    // Una respuesta a otra peticion no concede nada.
    assert!(p.storage_access_reply(frame, 6, Some(true)).is_none());
    let pair = p.storage_access_reply(frame, 5, Some(true)).unwrap();
    assert_eq!((pair.0, pair.1), (site(&b.base), site(&a.base)));
    assert!(p.storage_access_reply(frame, 5, Some(true)).is_none(), "solo se responde una vez");
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| console_line(p, page, "cookies 9=sid=1; chip=1")), "{:#?}", p.console(page));
    assert!(console_line(&p, page, "permiso 5=true"));
    assert_eq!(net.client.cookies().storage_access(&site(&b.base), &site(&a.base)), Some(true));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Marco de inicio de sesion incrustado, con el motor de verdad: sin acceso solo ve lo
/// particionado; `requestStorageAccess` sin gesto se rechaza; con un clic y el permiso del
/// usuario ve la sesion y sus peticiones la llevan; al volver a cargar no se pregunta otra vez.
/// Una excepcion del sitio de nivel superior le da ademas su `localStorage` sin particionar.
#[test]
fn embedded_login_with_storage_access() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/yo", "yo");
    b.page_with(
        "/login",
        "Set-Cookie: hdr=1; SameSite=None; Secure; Path=/; Partitioned\r\n",
        "<!DOCTYPE html><body style='margin:0;background:blue'><script>
const log = m => parent.postMessage(m, '*');
(async () => {
  log('inicio cookie=' + document.cookie + ' acceso=' + await document.hasStorageAccess() + ' ls=' + localStorage.getItem('k'));
  try { await document.requestStorageAccess(); log('sin gesto: concedido'); } catch (e) { log('sin gesto: ' + e.name); }
  document.cookie = 'w=1; SameSite=None; Secure; Path=/';
  document.cookie = 'chip=1; SameSite=None; Secure; Path=/; Partitioned';
  log('escrito cookie=' + document.cookie);
})();
addEventListener('mousedown', async () => {
  try { await document.requestStorageAccess(); } catch (e) { log('clic: ' + e.name); return; }
  const r = await fetch('/yo', { credentials: 'include' });
  log('concedido cookie=' + document.cookie + ' acceso=' + await document.hasStorageAccess() + ' ' + await r.text());
});
</script>",
    );
    let top = format!(
        "<!DOCTYPE html><title>a</title><body style='margin:0'><iframe src='{}' style='position:absolute;left:0;top:0;width:300px;height:200px;border:0'></iframe><script>addEventListener('message', e => {{ console.log('marco: ' + e.data); document.title = e.data; }});</script>",
        b.url("/login")
    );
    a.page("/", &top);
    let net = net();
    log_in(&net, &b);
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let saw = |what: &'static str| move |_: &Processes, s: &Seen| s.titles.iter().any(|t| t.starts_with(what));
    // Lo que cuenta el marco a cada carga, en orden, por la consola de esa pagina. El titulo no sirve:
    // varios cambios en la misma tarea llegan al navegador como uno solo (el ultimo, como en
    // Chrome), y `seen` junta los de todas las paginas, tambien los que llegan tarde de la anterior.
    let said = |p: &Processes, page: u32| p.console(page).iter().filter_map(|l| l.split_once("marco: ").map(|x| x.1.to_string())).collect::<Vec<_>>();
    let wrote = |page: u32| move |p: &Processes, _: &Seen| p.console(page).iter().any(|l| l.contains("marco: escrito"));
    let page = load(&mut p, &net, &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), wrote(page)), "{:?} {:#?}", seen.titles, p.console(page));
    let t = said(&p, page).join("\n");
    assert!(t.contains("inicio cookie=hdr=1 acceso=false ls=null"), "{t}");
    assert!(t.contains("sin gesto: NotAllowedError"), "{t}");
    assert!(t.contains("escrito cookie=hdr=1; chip=1"), "{t}");
    assert!(!seen.events.iter().any(|e| matches!(e, PageEvent::StorageAccess { .. })));
    // El usuario pulsa en el marco y concede el acceso.
    click(&mut p, page, 50, 50);
    let asked = |_: &Processes, s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::StorageAccess { .. }));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), asked), "{:?} {:#?}", seen.titles, p.console(page));
    let Some(PageEvent::StorageAccess { frame, request, .. }) = seen.events.iter().find(|e| matches!(e, PageEvent::StorageAccess { .. })).cloned() else {
        unreachable!()
    };
    p.storage_access_reply(frame, request, Some(true)).unwrap();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), saw("concedido")), "{:?} {:#?}", seen.titles, p.console(page));
    let t = seen.title().to_string();
    assert!(t.contains("sid=1") && t.contains("chip=1") && !t.contains("lax") && t.ends_with("acceso=true yo"), "{t}");
    let req = b.requests("/yo").join("").to_ascii_lowercase();
    assert!(req.contains("sid=1") && !req.contains("lax=1"), "{req}");
    // Otra carga de la pagina: la decision se recuerda y no hace falta gesto.
    seen.titles.clear();
    let again = load(&mut p, &net, &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, again, Duration::from_secs(40), wrote(again)), "{:?} {:#?}", seen.titles, p.console(again));
    assert!(said(&p, again).iter().any(|t| t == "sin gesto: concedido"), "{:?}", said(&p, again));
    assert_eq!(seen.events.iter().filter(|e| matches!(e, PageEvent::StorageAccess { .. })).count(), 1);
    // Con la excepcion del usuario para 127.0.0.1: cookies y `localStorage` propio desde el principio.
    net.storage.apply(&site(&b.base).serialize(), &b.base, &rsm_protocol::StorageOp::Set { key: "k".into(), value: "v".into() });
    net.client.cookies().allow_third_party(&site(&a.base), true);
    seen.titles.clear();
    let third = load(&mut p, &net, &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, third, Duration::from_secs(40), wrote(third)), "{:?} {:#?}", seen.titles, p.console(third));
    let first = said(&p, third).into_iter().find(|t| t.starts_with("inicio")).unwrap_or_default();
    assert!(first.contains("sid=1") && first.ends_with("acceso=true ls=v"), "{first}");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// PDF de una pagina de 200 x 200 puntos con un cuadrado rojo en el centro.
fn pdf_doc() -> String {
    let c = "1 0 0 rg 50 50 100 100 re f";
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R >>".to_string(),
        format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len()),
    ];
    let mut out = String::from("%PDF-1.7\n");
    let mut offs = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offs.push(out.len());
        out.push_str(&format!("{} 0 obj\n{o}\nendobj\n", i + 1));
    }
    let xref = out.len();
    out.push_str("xref\n0 5\n0000000000 65535 f \n");
    for o in offs {
        out.push_str(&format!("{o:010} 00000 n \n"));
    }
    out.push_str(&format!("trailer\n<< /Size 5 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n"));
    out
}

/// Un PDF en `<embed>` va a un proceso del visor aparte (clave propia, aunque sea del mismo
/// sitio), se pinta dentro de la pagina y anuncia los plugins; con el visor desactivado, el
/// marco se bloquea y la lista de plugins queda vacia.
#[test]
fn pdf_embeds_open_in_their_own_viewer_process() {
    let a = Site::start("127.0.0.1");
    a.page_with("/doc.pdf", "Content-Type: application/pdf\r\n", &pdf_doc());
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><body style='margin:0;background:blue'>
        <embed src='/doc.pdf' style='display:block;width:300px;height:200px'>
        <script>document.title = 'plugins=' + navigator.plugins.length + ' mimes=' + navigator.mimeTypes.length + ' visor=' + navigator.pdfViewerEnabled;</script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "plugins=");
    assert_eq!(seen.title(), "plugins=5 mimes=2 visor=true");
    let ok = pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, _| p.frame_pages(page).len() == 1);
    assert!(ok, "sin marco; consola: {:#?}", p.console(page));
    let frame = p.frame_pages(page)[0].0;
    assert!(p.page_key(frame).is_some_and(|k| k.is_pdf()), "{:?}", p.page_key(frame));
    assert!(!p.page_key(page).unwrap().is_pdf());
    assert_ne!(p.page_pid(page), p.page_pid(frame));
    // El visor pinta la pagina del PDF dentro del marco: su cuadrado rojo, bajo la barra.
    let red = |p: &Processes| (0..300u32).flat_map(|x| (0..200u32).map(move |y| (x, y))).filter(|&(x, y)| pixel(p, page, x, y) == RED).count();
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, _| p.content(page).is_some() && red(p) > 1000), "rojo: {}", red(&p));
    // Descargar desde la barra del visor (estrecha: la flecha a la derecha) lo pide el navegador
    // para la pestana, con la URL del PDF.
    click(&mut p, page, 285, 22);
    let want = a.url("/doc.pdf");
    let asked = pump_progress(&mut p, &mut seen, page, Duration::from_secs(20), |_, s| {
        s.events.iter().any(|e| matches!(e, PageEvent::Download { page: pg, url } if *pg == page && url.as_str() == want))
    });
    assert!(asked, "sin descarga; consola: {:#?}", p.console(page));
    p.close_page(page);

    // Visor desactivado: sin plugins y el marco bloqueado.
    let mut perms = Vec::new();
    p.set_pdf_viewer(&mut perms, false);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "plugins=");
    assert_eq!(seen.title(), "plugins=0 mimes=0 visor=false");
    let blocked =
        pump_progress(&mut p, &mut seen, page, Duration::from_secs(20), |p, _| p.console(page).iter().any(|m| m.contains("visor de PDF desactivado")));
    assert!(blocked, "consola: {:#?}", p.console(page));
    assert!(p.frame_pages(page).iter().all(|f| !p.page_key(f.0).is_some_and(|k| k.is_pdf())));
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Cada PDF va al visor de su propio sitio: dos PDF de sitios distintos en la misma pagina no
/// comparten proceso (un PDF hostil no convive con el extracto del banco), y el mismo sitio
/// tampoco comparte el visor de otra pestana de otro sitio.
#[test]
fn pdf_viewers_are_split_by_the_pdf_site() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page_with("/doc.pdf", "Content-Type: application/pdf\r\n", &pdf_doc());
    b.page_with("/doc.pdf", "Content-Type: application/pdf\r\n", &pdf_doc());
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>dos</title><body style='margin:0'>
            <embed src='/doc.pdf' style='display:block;width:300px;height:100px'>
            <embed src='{}' style='display:block;width:300px;height:100px'>",
            b.url("/doc.pdf")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    let ok = pump(&mut p, &mut seen, Duration::from_secs(40), |p, _| p.frame_pages(page).len() == 2);
    assert!(ok, "marcos: {:?}; consola: {:#?}", p.frame_pages(page), p.console(page));
    let frames: Vec<_> = p.frame_pages(page).iter().map(|f| f.0).collect();
    let keys: Vec<SiteKey> = frames.iter().map(|&f| p.page_key(f).unwrap().clone()).collect();
    assert!(keys.iter().all(|k| k.is_pdf()), "{keys:?}");
    assert_ne!(keys[0], keys[1]);
    assert_ne!(p.page_pid(frames[0]), p.page_pid(frames[1]));
    // La clave lleva los dos sitios: el del PDF y el de la pestana.
    let top = rsm_url::Site::from_url(&Url::parse(&a.url("/")).unwrap());
    let bpdf = Url::parse(&b.url("/doc.pdf")).unwrap();
    assert!(keys.contains(&SiteKey::for_pdf(&bpdf, &top, true)), "{keys:?}");
    let other = rsm_url::Site::from_url(&bpdf);
    assert_ne!(SiteKey::for_pdf(&bpdf, &top, false), SiteKey::for_pdf(&bpdf, &other, false));
    assert_ne!(SiteKey::for_pdf(&bpdf, &top, false), SiteKey::for_pdf(&bpdf, &top, true));
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El visor de PDF es un complemento, como en Chrome: lo frena `object-src` (o `default-src`)
/// de quien lo incrusta, aunque `frame-src` lo deje, y no se carga en un documento con `sandbox`.
#[test]
fn pdf_embeds_obey_object_src_and_sandbox() {
    let a = Site::start("127.0.0.1");
    a.page_with("/doc.pdf", "Content-Type: application/pdf\r\n", &pdf_doc());
    let embed = "<embed src='/doc.pdf' style='display:block;width:300px;height:100px'>";
    a.page_with("/none", "Content-Security-Policy: frame-src *; object-src 'none'\r\n", &format!("<!DOCTYPE html><title>t</title>{embed}"));
    a.page_with(
        "/default",
        "Content-Security-Policy: default-src 'none'; frame-src *; style-src 'unsafe-inline'\r\n",
        &format!("<!DOCTYPE html><title>t</title>{embed}"),
    );
    a.page_with("/self", "Content-Security-Policy: object-src 'self'\r\n", &format!("<!DOCTYPE html><title>t</title>{embed}"));
    a.page(
        "/caja",
        &format!(
            "<!DOCTYPE html><title>t</title><iframe sandbox='allow-same-origin' srcdoc=\"<embed src='{}' style='width:200px;height:100px'>\"></iframe>",
            a.url("/doc.pdf")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let pdf_frames = |p: &Processes, page| p.frame_pages(page).iter().filter(|f| p.page_key(f.0).is_some_and(|k| k.is_pdf())).count();
    for (path, why) in [("/none", "object-src"), ("/default", "object-src"), ("/caja", "complemento en un documento con sandbox")] {
        let mut seen = Seen::default();
        let page = load(&mut p, &net, &a.url(path));
        let blocked = pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| p.console(page).iter().any(|m| m.contains(why)));
        assert!(blocked, "{path}: {:#?}", p.console(page));
        assert_eq!(pdf_frames(&p, page), 0, "{path}");
        p.close_page(page);
    }
    // Lo que la politica admite, se carga.
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/self"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, _| pdf_frames(p, page) == 1), "{:#?}", p.console(page));
    p.close_page(page);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un PDF solo se carga en un proceso del visor, y un proceso del visor solo carga PDF: si la
/// clave de la pagina y el tipo de la respuesta no casan, el navegador no empieza el documento.
#[test]
fn pdf_and_viewer_processes_do_not_mix() {
    let a = Site::start("127.0.0.1");
    a.page_with("/doc.pdf", "Content-Type: application/pdf\r\n", &pdf_doc());
    a.page("/", "<!DOCTYPE html><title>html</title>");
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let get = |path: &str| net.client.fetch(Request::navigate(Url::parse(&a.url(path)).unwrap())).collect().unwrap().0;
    let (pdf, html) = (get("/doc.pdf"), get("/"));
    let page = |p: &mut Processes, key: SiteKey| {
        p.create_page(PageOptions { key, net: net.clone(), width: 320, height: 240, scale: 1.0, zoom: 1.0, visible: true }).unwrap()
    };
    let site = rsm_url::Site::from_url(&pdf.url);
    let normal = page(&mut p, SiteKey::for_url(&pdf.url, true));
    let viewer = page(&mut p, SiteKey::for_pdf(&pdf.url, &site, true));
    assert_eq!(p.load_document(normal, &pdf, String::new(), 1), None);
    assert_eq!(p.load_document(viewer, &html, String::new(), 1), None);
    // Lo que casa, si.
    assert!(p.load_document(viewer, &pdf, String::new(), 1).is_some());
    assert!(p.load_document(normal, &html, String::new(), 1).is_some());
    p.close_page(normal);
    p.close_page(viewer);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El script principal de un worker, clasico o de modulo, se pide en modo same-origin: una URL del mismo
/// origen que redirige a otro no se ejecuta aunque el otro lo permita con CORS. Una redireccion dentro
/// del origen si.
#[test]
fn worker_main_script_redirected_to_another_origin_does_not_run() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    const JS: &str = "Content-Type: text/javascript\r\n";
    b.page_with("/ajeno.js", &format!("{JS}Access-Control-Allow-Origin: *\r\n"), "postMessage('ajeno')");
    a.page_with("/propio.js", JS, "postMessage('propio')");
    a.page_with("/fuera.js", &format!("Location: {}\r\n", b.url("/ajeno.js")), "");
    a.page_with("/dentro.js", "Location: /propio.js\r\n", "");
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><script>
        const run = (src, type) => new Promise(ok => { const w = new Worker(src, { type }); w.onmessage = e => ok(e.data); w.onerror = () => ok('error'); });
        (async () => {
          const r = [];
          for (const type of ['classic', 'module']) r.push(await run('/fuera.js', type), await run('/dentro.js', type));
          document.title = 'fin ' + r.join(' ');
        })();
        </script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "fin ");
    assert_eq!(seen.title(), "fin error propio error propio");
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que un documento de un marco ve en `document.referrer` (la politica de quien lo pone, el
/// recorte de cada redireccion, `srcdoc` y `about:blank`), y lo que se cuenta de las ventanas
/// ajenas: cuantos marcos tienen y como se llaman.
#[test]
fn frames_see_their_referrer_and_the_frames_of_other_windows() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    let say = |who: &str| format!("<!DOCTYPE html><script>parent.postMessage('{who}|' + document.referrer, '*')</script>");
    b.page(
        "/mira",
        "<!DOCTYPE html><iframe name=nieto></iframe><script>
        parent.postMessage('mira|' + document.referrer, '*');
        const r = f => { try { return String(f()); } catch (e) { return e.name; } };
        onmessage = () => parent.postMessage('ve|' + [r(() => parent.length), r(() => parent.frames[0] === window),
            r(() => parent.frames.otro === parent[1]), r(() => parent.otro !== window), r(() => parent.nada),
            r(() => parent[9]), r(() => parent.document), r(() => parent.location.href), r(() => parent.parent === parent)].join(), '*');
        </script>",
    );
    b.page("/sin", &say("sin"));
    b.page_with("/salto", &format!("Location: {}\r\n", a.url("/llega")), "");
    a.page_with("/salta", &format!("Location: {}\r\n", b.url("/salto")), "");
    a.page("/llega", &say("redirigido"));
    a.page("/propio", &say("propio"));
    a.page(
        "/dir/pagina",
        &format!(
            "<!DOCTYPE html><title>espera</title><script>
            const vistos = [];
            onmessage = e => {{
                vistos.push(e.data);
                if (e.data.startsWith('ve|')) {{
                    const w = frames.caja, suyos = [w.length, typeof w.nieto, w.frames.nieto === w[0]].join();
                    let ajeno; try {{ w.nada; ajeno = 'visto'; }} catch (x) {{ ajeno = x.name; }}
                    const blanco = frames[5].document.referrer === location.href;
                    document.title = JSON.stringify([vistos.sort(), suyos, ajeno, blanco]);
                }}
            }};
            onload = () => frames.caja.postMessage('mira', '*');
            </script>
            <iframe name=caja src='{}'></iframe><iframe name=otro src='/propio'></iframe>
            <iframe srcdoc=\"<script>parent.postMessage('srcdoc|' + document.referrer, '*')</script>\"></iframe>
            <iframe referrerpolicy=no-referrer src='{}'></iframe><iframe src='/salta'></iframe><iframe></iframe>",
            b.url("/mira"),
            b.url("/sin"),
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/dir/pagina"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().starts_with('['));
    let origin = a.url("/");
    let expected = format!(
        "[[\"mira|{origin}\",\"propio|{}\",\"redirigido|{origin}\",\"sin|\",\"srcdoc|{origin}\",\"ve|6,true,true,true,SecurityError,SecurityError,SecurityError,SecurityError,true\"],\"1,object,true\",\"SecurityError\",true]",
        a.url("/dir/pagina"),
    );
    assert_eq!(seen.title(), expected, "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El navegador dice al documento como se llego a el: recarga o historial, cuantas
/// redirecciones siguio su peticion y por que protocolo.
#[test]
fn navigation_timing_tells_redirects_and_reloads() {
    let a = Site::start("127.0.0.1");
    a.page_with("/salta", "Location: /llega\r\n", "");
    a.page(
        "/llega",
        "<!DOCTYPE html><script>const n = performance.getEntriesByType('navigation')[0];
         document.title = [n.type, n.redirectCount, n.nextHopProtocol].join()</script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", Vec::new());
    for (kind, path, want) in [(0, "/salta", "navigate,1,http/1.1"), (1, "/llega", "reload,0,http/1.1"), (2, "/llega", "back_forward,0,http/1.1")] {
        let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&a.url(path)).unwrap())).collect().unwrap();
        let options = PageOptions {
            key: SiteKey::for_document(&head.url, &head.headers, true),
            net: net.clone(),
            width: 640,
            height: 400,
            scale: 1.0,
            zoom: 1.0,
            visible: true,
        };
        let page = p.create_page(options).unwrap();
        p.set_navigation_kind(page, kind);
        let doc = p.load_document(page, &head, String::new(), 1).unwrap();
        assert!(p.document_data(page, doc, &body));
        p.document_end(page, doc, None);
        let mut seen = Seen::default();
        assert!(pump(&mut p, &mut seen, Duration::from_secs(120), |_, s| s.title() == want), "{:?}", seen.titles);
    }
}

/// Lo que escribe `document.write` en un marco en blanco, una URL `javascript:` y un `blob:` de
/// HTML: corren con el origen de la pagina.
#[test]
fn written_javascript_and_blob_frames_run_with_the_pages_origin() {
    let a = Site::start("127.0.0.1");
    a.page_with("/ext.js", "Content-Type: text/javascript\r\n", "parent.dicho('externo ' + (parent === top));");
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><body><script>
        let dichos = [];
        function dicho(x) { dichos.push(x); document.title = dichos.slice().sort().join(' | ') + ' | n=' + dichos.length; }
        addEventListener('message', e => dicho(e.data + ' visto=' + (e.origin === origin)));
        const add = (name, src) => { const f = document.createElement('iframe'); f.name = name; if (src !== undefined) f.src = src; document.body.appendChild(f); return f; };
        const w = add('escrito');
        const d = w.contentDocument;
        d.write('<scr' + 'ipt src=\"/ext.js\"></scr' + 'ipt><scr' + 'ipt>parent.dicho(\"escrito \" + (parent === top))</scr' + 'ipt>');
        d.close();
        add('js', \"javascript:'<p id=j></p><scr'+'ipt>parent.dicho(\\\\'javascript \\\\' + location.href)</scr'+'ipt>'\").onload = () => dicho('carga js');
        const html = '<p>blob</p><scr' + 'ipt>parent.postMessage(\"blob \" + location.protocol + \" \" + origin.startsWith(\"http:\"), \"*\")</scr' + 'ipt>';
        const url = URL.createObjectURL(new Blob([html], { type: 'text/html' }));
        add('blob', url).onload = () => URL.revokeObjectURL(url);
        </script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().contains("n=5"));
    let t = seen.title().to_string();
    for want in ["blob blob: true visto=true", "escrito true", "externo true", "javascript about:blank", "carga js", "n=5"] {
        assert!(t.contains(want), "{want}: {t}; consola: {:#?}", p.console(page));
    }
    // `load` una sola vez: lo da el navegador, no el cierre del documento escrito.
    assert_eq!(t.matches("carga js").count(), 1, "{t}");
    assert!(p.frame_pages(page).iter().any(|f| f.2.starts_with("blob:")), "{:?}", p.frame_pages(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un renderer que pide cargar en un marco un `blob:` de otro origen no consigue ningun
/// documento: el navegador compara el origen de la URL con el de la pagina.
#[test]
fn hostile_renderers_cannot_load_blob_documents_of_another_origin() {
    let (mut p, page, _a, _b) = hostile("blob_ajeno");
    let mut seen = Seen::default();
    assert!(console_has(&mut p, &mut seen, page, "cargado 8"), "{:#?}", p.console(page));
    // El marco legitimo que pidio a la vez si carga.
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| !p.frame_pages(page).is_empty()));
    assert!(p.frame_pages(page).iter().all(|f| !f.2.starts_with("blob:")), "{:?}", p.frame_pages(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un marco `blob:` pasa por `frame-src`: `'self'` no lo cubre y `blob:` si.
#[test]
fn blob_frames_follow_frame_src() {
    let a = Site::start("127.0.0.1");
    let page = "<!DOCTYPE html><title>espera</title><body><script>
        addEventListener('message', e => { document.title = e.data; });
        const f = document.createElement('iframe');
        f.onload = () => setTimeout(() => { if (document.title === 'espera') document.title = 'sin documento'; }, 0);
        f.src = URL.createObjectURL(new Blob(['<scr' + 'ipt>parent.postMessage(\"cargado\", \"*\")</scr' + 'ipt>'], { type: 'text/html' }));
        document.body.appendChild(f);
        </script>";
    a.page_with("/no", "Content-Security-Policy: frame-src 'self'\r\n", page);
    a.page_with("/si", "Content-Security-Policy: frame-src blob:\r\n", page);
    let net = net();
    for (path, want) in [("/no", "sin documento"), ("/si", "cargado")] {
        let mut p = processes("engine_child_entry", vec![]);
        let mut seen = Seen::default();
        load(&mut p, &net, &a.url(path));
        wait_title(&mut p, &mut seen, want);
        assert_eq!(p.frame_pages(1).len(), usize::from(path == "/si"), "{path}: {:#?}", p.console(1));
    }
}

// ---- agentes: quien puede compartir entorno JavaScript lo decide el navegador ----

/// Pagina del marco cuya URL acaba en `path`, a profundidad `depth`.
fn frame_at(p: &Processes, page: u32, depth: u8, path: &str) -> u32 {
    let frames = p.frame_pages(page);
    let found: Vec<u32> = frames.iter().filter(|f| f.1 == depth && f.2.ends_with(path)).map(|f| f.0).collect();
    assert_eq!(found.len(), 1, "{depth} {path}: {frames:?}");
    found[0]
}

/// Que se consigue mirando en otra ventana: `nada` (nulo), el error o `VISTO`.
const PROBE: &str = "const mira = f => { try { const v = f(); return v === null || v === undefined ? 'nada' : 'VISTO'; } catch (e) { return e.name; } };";

/// Dos `Site` en la misma IP son dos origenes en el mismo proceso: A contiene a B, que contiene a
/// otro A, y ningun documento alcanza al de otro origen. El navegador da un agente a A y otro a B,
/// y solo nombra a cada documento las paginas del suyo.
#[test]
fn documents_of_other_origins_in_one_process_are_other_agents() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.1"));
    a.page(
        "/nieto",
        &format!(
            "<!DOCTYPE html><script>var secreto = 'del nieto'; {PROBE}
            top.postMessage('nieto: ' + [mira(() => parent.secreto), mira(() => parent.document), mira(() => frameElement)], '*')</script>"
        ),
    );
    a.page("/hermano", "<!DOCTYPE html><script>var secreto = 'del hermano';</script>");
    a.page("/hermana", "<!DOCTYPE html><script>var secreto = 'de la hermana';</script>");
    b.page(
        "/hijo",
        &format!(
            "<!DOCTYPE html><body><script>var secreto = 'de b'; {PROBE}
            function habla() {{
              const n = document.getElementById('n');
              top.postMessage('B: ' + [mira(() => parent.secreto), mira(() => parent.document), mira(() => top.secreto),
                mira(() => parent.frames[1].secreto), mira(() => frames[0].secreto), mira(() => n.contentDocument), mira(() => frameElement)], '*');
            }}
            </script><iframe id=n src='{}' onload='habla()'></iframe>",
            a.url("/nieto")
        ),
    );
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><script>var secreto = 'de a'; {PROBE}
            const dichos = []; let cargas = 0;
            function pinta() {{
              if (cargas === 3 && dichos.length === 2) {{
                const f = document.getElementById('b');
                const suyo = [mira(() => f.contentDocument), mira(() => f.contentWindow.secreto), mira(() => f.contentWindow.document), mira(() => frames[0].secreto)];
                document.title = ['A: ' + suyo, ...dichos.sort()].join(' | ');
              }}
            }}
            onmessage = e => {{ dichos.push(e.data); pinta(); }};
            </script>
            <iframe id=b src='{}' onload='cargas++; pinta()'></iframe>
            <iframe src='/hermano' onload='cargas++; pinta()'></iframe>
            <iframe src='/hermana' onload='cargas++; pinta()'></iframe>",
            b.url("/hijo")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("A: "));
    assert_eq!(
        seen.title(),
        "A: nada,SecurityError,SecurityError,SecurityError | B: SecurityError,SecurityError,SecurityError,SecurityError,SecurityError,nada,nada | nieto: SecurityError,SecurityError,nada",
        "{:#?}",
        p.console(page)
    );
    let (hijo, nieto) = (frame_at(&p, page, 1, "/hijo"), frame_at(&p, page, 2, "/nieto"));
    let (h1, h2) = (frame_at(&p, page, 1, "/hermano"), frame_at(&p, page, 1, "/hermana"));
    for f in [hijo, nieto, h1, h2] {
        assert_eq!(p.page_pid(f), p.page_pid(page), "todos en el mismo proceso");
    }
    let agent = p.agent_of(page).unwrap();
    for f in [nieto, h1, h2] {
        assert_eq!(p.agent_of(f), Some(agent));
    }
    assert_ne!(p.agent_of(hijo), Some(agent));
    assert_eq!(p.frame_relatives(page), (None, None, vec![], vec![h1, h2]));
    assert_eq!(p.frame_relatives(hijo), (None, None, vec![], vec![]));
    assert_eq!(p.frame_relatives(nieto), (Some(page), None, vec![], vec![]));
    assert_eq!(p.frame_relatives(h1), (Some(page), Some(page), vec![h2], vec![]));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Los origenes opacos (`sandbox` sin `allow-same-origin`, `data:` y lo que se escribe en uno) no
/// comparten agente con nadie, ni un documento aislado (`crossOriginIsolated`) con uno del mismo
/// origen que no lo esta.
#[test]
fn opaque_and_differently_isolated_documents_are_other_agents() {
    let a = Site::start("127.0.0.1");
    const ISOLATE: &str = "Cross-Origin-Opener-Policy: same-origin\r\nCross-Origin-Embedder-Policy: require-corp\r\n";
    let say = "<!DOCTYPE html><script>parent.postMessage(location.pathname + '=' + crossOriginIsolated, '*')</script>";
    a.page("/igual", "<!DOCTYPE html>igual");
    a.page("/permitido", "<!DOCTYPE html>permitido");
    a.page("/aislado", "<!DOCTYPE html>aislado");
    a.page_with("/con", "Cross-Origin-Embedder-Policy: require-corp\r\n", say);
    a.page_with("/sin", "Cross-Origin-Embedder-Policy: require-corp\r\n", say);
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><script>let cargas = 0; function mas() { if (++cargas === 6) document.title = 'listo'; }</script>
        <iframe src='/igual' onload='mas()'></iframe>
        <iframe srcdoc='<p>escrito</p>' onload='mas()'></iframe>
        <iframe sandbox='allow-scripts allow-same-origin' src='/permitido' onload='mas()'></iframe>
        <iframe sandbox='allow-scripts' src='/aislado' onload='mas()'></iframe>
        <iframe src=\"data:text/html,<iframe srcdoc='<p>dentro</p>'></iframe>\" onload='mas()'></iframe>
        <iframe src='data:text/html,<p>otro' onload='mas()'></iframe>",
    );
    a.page_with(
        "/grupo",
        ISOLATE,
        "<!DOCTYPE html><title>espera</title><script>const r = []; let cargas = 0;
        function pinta() { if (cargas === 2 && r.length === 2) document.title = 'fin ' + crossOriginIsolated + ' ' + r.sort().join(' '); }
        onmessage = e => { r.push(e.data); pinta(); };</script>
        <iframe src='/con' onload='cargas++; pinta()'></iframe>
        <iframe src='/sin' allow=\"cross-origin-isolated 'none'\" onload='cargas++; pinta()'></iframe>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "listo");
    let agent = p.agent_of(page).unwrap();
    let mut same: Vec<u32> = vec![frame_at(&p, page, 1, "/igual"), frame_at(&p, page, 1, "about:srcdoc"), frame_at(&p, page, 1, "/permitido")];
    for f in &same {
        assert_eq!(p.agent_of(*f), Some(agent), "{:?}", p.frame_pages(page));
    }
    let frames = p.frame_pages(page);
    let opaque: Vec<u32> = frames.iter().map(|f| f.0).filter(|f| !same.contains(f)).collect();
    // El marco aislado, los dos `data:` y el `srcdoc` de dentro del primero.
    assert_eq!(opaque.len(), 4, "{frames:?}");
    let agents: std::collections::HashSet<u64> = opaque.iter().map(|f| p.agent_of(*f).unwrap()).collect();
    assert!(agents.len() == 4 && !agents.contains(&agent), "{agents:?} {agent}: {frames:?}");
    for f in &opaque {
        assert_eq!(p.frame_relatives(*f), (None, None, vec![], vec![]));
    }
    same.sort_unstable();
    let mut children = p.frame_relatives(page).3;
    children.sort_unstable();
    assert_eq!(children, same);

    // El mismo origen, con la capacidad de aislamiento y sin ella.
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/grupo"));
    wait_title(&mut p, &mut seen, "fin ");
    assert_eq!(seen.title(), "fin true /con=true /sin=false");
    let (with, without) = (frame_at(&p, page, 1, "/con"), frame_at(&p, page, 1, "/sin"));
    assert_eq!(p.page_pid(without), p.page_pid(page));
    assert_eq!(p.agent_of(with), p.agent_of(page));
    assert_ne!(p.agent_of(without), p.agent_of(page));
    assert_eq!(p.frame_relatives(without), (None, None, vec![], vec![]));
    assert_eq!(p.frame_relatives(page).3, vec![with]);
}

/// Ningun renderer elige su agente. Los dos hostiles piden todo lo que pueden de sus marcos, y en
/// el proceso del marco ajeno no queda ni un documento del agente de la pestana.
#[test]
fn hostile_renderers_cannot_join_the_tabs_agent() {
    let (mut p, page, a, _b) = hostile_in("agente", &net(), |_| {});
    a.page("/nieto", "<!DOCTYPE html>nieto");
    let mut seen = Seen::default();
    let wanted = |p: &Processes| {
        let f = p.frame_pages(page);
        f.len() == 5 && f.iter().any(|f| f.2.ends_with("/nieto")) && f.iter().any(|f| f.2.starts_with("data:"))
    };
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| wanted(p)), "{:?}", p.frame_pages(page));
    let frames = p.frame_pages(page);
    let agent = p.agent_of(page).unwrap();
    let marco = frame_at(&p, page, 1, "/marco");
    assert_ne!(p.page_pid(marco), p.page_pid(page));
    assert_ne!(p.agent_of(marco), Some(agent));
    // Nada de lo que aloja el proceso del marco es del agente de la pestana.
    for (f, _, url) in &frames {
        if p.page_pid(*f) != p.page_pid(page) {
            assert_ne!(p.agent_of(*f), Some(agent), "{url}");
        }
    }
    assert!(console_has(&mut p, &mut seen, page, "datos=fin"), "{:?}", p.console(page));
    assert!(!p.console(page).iter().any(|l| l.contains("por miembro")), "{:?}", p.console(page));
    // Los `blob:` con la URL de otro y los `about:` sin contenido no dejan ningun documento.
    assert!(frames.iter().all(|f| !f.2.starts_with("blob:")), "{frames:?}");
    // Lo que si es del agente de la pestana: lo que ella escribe y sus documentos de la red.
    assert_eq!(p.agent_of(frame_at(&p, page, 1, "about:srcdoc")), Some(agent));
    assert_eq!(p.agent_of(frame_at(&p, page, 2, "/nieto")), Some(agent));
    // El `srcdoc` del marco ajeno es del agente del marco.
    assert_eq!(p.agent_of(frame_at(&p, page, 2, "about:srcdoc")), p.agent_of(marco));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

// ---- documentos del mismo agente: se alcanzan de forma sincrona ----

/// Padre, hijo y nieto del mismo origen (y un `srcdoc`): lo que cada uno ve y cambia de los demas
/// en la misma tarea. Los valores esperados son los de Chrome 159 con estas mismas paginas.
#[test]
fn same_origin_frames_reach_each_other_synchronously() {
    let a = Site::start("127.0.0.1");
    a.page(
        "/",
        r##"<!DOCTYPE html><title>espera</title><body><script>
var secreto = 'del padre';
const t = f => { try { return String(f()); } catch (e) { return e.name; } };
const r = [], fuentes = [];
onmessage = e => { if (e.data === 'hola') fuentes.push(e.source === document.getElementById('f').contentWindow); };
</script><iframe id=f name=hijo src='/hijo'></iframe><iframe id=s srcdoc="<p>escrito</p><script>var secreto = 'escrito'</script>"></iframe><script>
const f = document.getElementById('f');
r.push('pendiente=' + t(() => f.contentDocument.URL + ',' + f.contentDocument.body.childNodes.length));
onload = async () => {
  const w = f.contentWindow, d = f.contentDocument, p = d.getElementById('p');
  r.push('lee=' + [t(() => w.secreto), t(() => p.textContent), t(() => d === w.document)]);
  r.push('mismo=' + [t(() => frames[0] === w), t(() => frames.hijo === w), t(() => window.hijo === w), t(() => w.parent === window), t(() => w.frameElement === f)]);
  r.push('realm=' + [t(() => d.body instanceof w.HTMLElement), t(() => d.body instanceof HTMLElement), t(() => w.Array === Array)]);
  p.textContent = 'cambiado';
  r.push('escribe=' + [t(() => w.lee()), t(() => w.sube()), secreto, t(() => window.escrito)]);
  r.push('alCargar=' + t(() => w.alCargar));
  let n = 0; p.addEventListener('click', () => n++); p.click();
  r.push('oyentes=' + [n, t(() => w.clics)]);
  const nuevo = document.createElement('b'); nuevo.id = 'nuevo'; d.body.appendChild(nuevo);
  r.push('adopta=' + [t(() => nuevo.ownerDocument === d), t(() => !!w.document.getElementById('nuevo'))]);
  r.push('srcdoc=' + [t(() => document.getElementById('s').contentWindow.secreto), t(() => document.getElementById('s').contentDocument.body.firstChild.textContent)]);
  r.push('espera=' + await new Promise(ok => w.setTimeout(() => ok('reloj'), 0)) + ',' + await w.promete());
  r.push('nieto=' + t(() => w.frames[0].dice));
  r.push('fuente=' + fuentes);
  document.title = 'fin ' + r.join(' ');
};
</script>"##,
    );
    a.page(
        "/hijo",
        r##"<!DOCTYPE html><body><p id=p>texto</p><script>
var secreto = 'del hijo', clics = 0;
const t = f => { try { return String(f()); } catch (e) { return e.name; } };
window.alCargar = [t(() => parent.secreto), t(() => top === parent), t(() => frameElement.id), t(() => parent.frames[0] === window)];
parent.escrito = 'por el hijo';
parent.postMessage('hola', '*');
document.getElementById('p').onclick = () => clics++;
function lee() { return document.getElementById('p').textContent; }
function sube() { parent.secreto = 'cambiado'; return parent.secreto; }
function promete() { return Promise.resolve('promesa'); }
</script><iframe src='/nieto'></iframe>"##,
    );
    a.page(
        "/nieto",
        r##"<!DOCTYPE html><script>
const t = f => { try { return String(f()); } catch (e) { return e.name; } };
window.dice = [t(() => top.secreto), t(() => parent.secreto), t(() => top.frames[0].frames[0] === window), t(() => frameElement.parentNode.ownerDocument === parent.document)];
</script>"##,
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin "));
    assert_eq!(
        seen.title(),
        "fin pendiente=about:blank,0 lee=del hijo,texto,true mismo=true,true,true,true,true realm=true,false,false \
         escribe=cambiado,cambiado,cambiado,por el hijo alCargar=del padre,true,f,true oyentes=1,1 adopta=true,true srcdoc=escrito,escrito \
         espera=reloj,promesa nieto=del padre,del hijo,true,true fuente=true",
        "{:#?}",
        p.console(page)
    );
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que un documento hace a traves de la ventana de otro del agente sigue siendo suyo: lo que
/// manda sale en su nombre, navegar pasa por su `sandbox` y lo que no es del agente lo ve como
/// por su cuenta. Los valores esperados son los de Chrome 159 con estas mismas paginas.
#[test]
fn reaching_through_another_window_keeps_the_caller_in_charge() {
    let a = Site::start("127.0.0.1");
    let b = Site::start("127.0.0.2");
    a.page(
        "/",
        &format!(
            r##"<!DOCTYPE html><title>espera</title><body><script>
const r = [];
onmessage = e => {{ r.push(String(e.data)); if (r.length === 5) document.title = 'fin ' + r.slice().sort().join(';'); }};
</script><iframe id=f src='/hijo'></iframe><iframe src='{b}ajeno'></iframe><iframe src='{b}medio'></iframe><iframe src='/abuelo'></iframe><iframe id=l src='/viejo'></iframe><iframe sandbox="allow-scripts allow-same-origin" src='/enjaulado'></iframe><script>
const l = document.getElementById('l');
l.contentWindow.location.replace('nuevo');
onload = () => document.getElementById('f').contentWindow.postMessage('ya', '*');
</script>"##,
            b = b.url("/"),
        ),
    );
    // El mensaje al hermano de otro origen sale del hijo: la respuesta le vuelve a el.
    a.page(
        "/hijo",
        r##"<!DOCTYPE html><script>
let extra = '';
onmessage = e => {
  if (e.data === 'ya') {
    extra = [parent.frames[1] === top.frames[1], parent.top === top, parent.frames[1] === parent.frames[1]].join();
    parent.frames[1].postMessage('desde el hijo', '*');
  } else if (e.data === 'vuelta') parent.postMessage('vuelta al hijo ' + extra, '*');
};
</script>"##,
    );
    b.page("/ajeno", "<!DOCTYPE html><script>onmessage = e => { if (e.data === 'desde el hijo') e.source.postMessage('vuelta', '*'); };</script>");
    // Padre e hijo de otro origen que la pestana: la ventana de arriba es la misma por donde se mire.
    b.page("/medio", "<!DOCTYPE html><iframe src='/nieto'></iframe>");
    b.page(
        "/nieto",
        "<!DOCTYPE html><script>top.postMessage('nieto ' + [window.parent.parent === window.top, window.parent.top === window.top, window.parent.parent === window.parent.parent].join(), '*');</script>",
    );
    // Un marco navega a su padre, del mismo origen, a un `data:`.
    a.page("/abuelo", "<!DOCTYPE html><iframe src='/nieta'></iframe>");
    a.page(
        "/nieta",
        r##"<!DOCTYPE html><script>onload = () => { parent.location.href = 'data:text/html,<script>top.postMessage("navegado", "*")<\/script>'; };</script>"##,
    );
    // Aislado sin `allow-top-navigation`: tampoco por la ventana de verdad navega la pestana.
    a.page("/enjaulado", "<!DOCTYPE html><script>try { parent.location.href = '/robado'; } catch (e) {}\nparent.postMessage('intentado', '*');</script>");
    a.page("/viejo", "<!DOCTYPE html><script>parent.postMessage('viejo', '*')</script>");
    a.page("/nuevo", "<!DOCTYPE html><script>parent.postMessage('nuevo', '*')</script>");
    a.page("/robado", "<!DOCTYPE html><title>robado</title>");
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    let blocked = |p: &Processes| p.console(page).iter().any(|l| l.contains("sandbox sin allow-top-navigation"));
    // La navegacion de la pestana la haria la interfaz: aqui basta con que se pida.
    let stolen = |s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::Navigate { .. }));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |p, s| stolen(s) || (s.title().starts_with("fin ") && blocked(p)));
    assert!(!stolen(&seen), "el marco aislado navego la pestana");
    assert_eq!(seen.title(), "fin intentado;navegado;nieto true,true,true;nuevo;vuelta al hijo true,true,true", "{:#?}", p.console(page));
    assert!(blocked(&p), "{:#?}", p.console(page));
    // Sin aislar, el hijo si navega la pestana a traves de la ventana de su padre.
    a.page("/arriba", "<!DOCTYPE html><iframe src='/sube'></iframe>");
    a.page("/sube", "<!DOCTYPE html><script>parent.location.href = '/destino';</script>");
    let page = load(&mut p, &net(), &a.url("/arriba"));
    let mut seen = Seen::default();
    let asked = |s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::Navigate { nav, .. } if nav.url.path() == "/destino"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| asked(s)), "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

// Los dialogos de la ventana de otro documento del agente: quien llama espera con el runtime
// prestado, y nada mas corre hasta la respuesta.
#[test]
fn dialogs_of_another_window_of_the_agent_wait_and_answer() {
    let a = Site::start("127.0.0.1");
    a.page(
        "/",
        r##"<!DOCTYPE html><title>espera</title><body><iframe src='/hijo'></iframe><script>
var log = [];
onload = () => {
  const f = frames[0];
  setTimeout(() => log.push('reloj del padre'), 0);
  f.setTimeout(() => log.push('reloj del hijo'), 0);
  f.alert('uno');
  log.push('tras alert');
  log.push('confirm ' + f.confirm('dos'));
  log.push('prompt ' + f.pregunta());
  f.document.body.textContent = 'sigue';
  f.postMessage('desde-el-hijo', '*');
};
onmessage = () => document.title = 'fin ' + log.slice(0, 3).join(';') + ';' + log.slice(3).sort().join(';') + ';' + frames[0].document.body.textContent;
</script>"##,
    );
    a.page(
        "/hijo",
        r##"<!DOCTYPE html><body><script>
function pregunta() { return parent.prompt('tres'); }
onmessage = () => { parent.log.push('confirm del hijo ' + parent.confirm('cuatro')); parent.postMessage('ya', '*'); };
</script>"##,
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    let mut asked = Vec::new();
    let pending = |s: &Seen, n: usize| {
        s.events
            .iter()
            .filter_map(|e| match e {
                PageEvent::Dialog { dialog, message, embedded, .. } => Some((*dialog, message.clone(), *embedded)),
                _ => None,
            })
            .nth(n)
    };
    while !seen.title().starts_with("fin ") {
        let n = asked.len();
        let ok = pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin ") || pending(s, n).is_some());
        assert!(ok, "{:?}; pedidos {asked:?}; consola: {:#?}", seen.titles, p.console(page));
        if let Some((dialog, message, embedded)) = pending(&seen, n) {
            p.dialog_reply(page, dialog, true, Some("hola".to_string()));
            asked.push((message, embedded));
        }
    }
    let asked: Vec<(&str, bool)> = asked.iter().map(|(m, e)| (m.as_str(), *e)).collect();
    assert_eq!(asked, [("uno", false), ("dos", false), ("tres", false), ("cuatro", false)]);
    assert_eq!(seen.title(), "fin tras alert;confirm true;prompt hola;confirm del hijo true;reloj del hijo;reloj del padre;sigue", "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

// ---- documentos retirados: lo que se conserva de ellos no saca nada ----

/// El documento del marco que se va a retirar. `actua(marca)` intenta todo lo que puede salir de
/// un documento, con `marca` en cada cosa.
const RETIRABLE: &str = "<!DOCTYPE html><body><form id=m></form><script>
    var secreto = 'del que se va';
    const canal = new MessageChannel();
    parent.postMessage('puerto', '*', [canal.port2]);
    function actua(marca) {
      const intenta = f => { try { const r = f(); if (r && r.then) r.then(null, () => {}); } catch (e) {} };
      const url = que => '/sale?' + que + '-' + marca;
      const salio = que => () => { top.salidas.push(que + '-' + marca); };
      intenta(() => fetch(url('fetch')).finally(salio('fetch')));
      intenta(() => { const x = new XMLHttpRequest(); x.open('GET', url('xhr')); x.onloadend = salio('xhr'); x.send(); });
      intenta(() => navigator.sendBeacon(url('beacon'), 'x'));
      intenta(() => { const i = new Image(); i.onload = i.onerror = salio('img'); i.src = url('img'); });
      intenta(() => { const s = document.createElement('script'); s.src = url('script'); s.onload = s.onerror = salio('script'); document.body.appendChild(s); });
      intenta(() => import(url('import')).finally(salio('import')));
      intenta(() => { new WebSocket('ws://' + location.host + url('ws')).onclose = salio('ws'); });
      intenta(() => localStorage.setItem('local-' + marca, '1'));
      intenta(() => { document.cookie = 'cookie_' + marca + '=1'; });
      intenta(() => indexedDB.open('idb-' + marca));
      intenta(() => caches.open('cache-' + marca));
      intenta(() => parent.postMessage('mensaje-' + marca, '*'));
      intenta(() => new BroadcastChannel('canal').postMessage('canal-' + marca));
      intenta(() => canal.port1.postMessage('puerto-' + marca));
      intenta(() => navigator.locks.request('cerrojo-' + marca, () => new Promise(() => {})));
      intenta(() => setTimeout(() => top.relojes.push('reloj-' + marca), 0));
    }
    function navega(marca) { try { location.href = '/sale?nav-' + marca; } catch (e) {} }
    function envia(marca) {
      try { const m = document.getElementById('m'); m.action = '/sale'; m.innerHTML = '<input name=form value=' + marca + '>'; m.submit(); } catch (e) {}
    }
    </script>";

const NET: [&str; 7] = ["fetch", "xhr", "beacon", "img", "script", "import", "ws"];

/// Retira de tres maneras (navegando al mismo origen, a otro y quitando el marco) un documento del
/// que se conservan sus funciones, las llama y devuelve lo que se vio desde la pagina y lo que
/// llego al servidor.
fn retire(way: &str) -> (String, Vec<String>) {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.1"));
    a.page("/hijo", RETIRABLE);
    a.page("/otro", "<!DOCTYPE html>otro");
    a.page("/lee", "<!DOCTYPE html><script>parent.postMessage({ claves: Object.keys(localStorage) }, '*');</script>");
    b.page("/ajeno", "<!DOCTYPE html>ajeno");
    let change = match way {
        "mismo origen" => "f.onload = sigue; f.src = '/otro';".to_string(),
        "otro origen" => format!("f.onload = sigue; f.src = '{}';", b.url("/ajeno")),
        _ => "f.remove(); sigue();".to_string(),
    };
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><script>
            var relojes = [], salidas = []; const vistos = []; let puertos = 0, cargas = 0, hecho = false;
            const apunta = x => {{ vistos.push(x); comprueba(); }};
            let claves;
            onmessage = e => {{ if (e.data && e.data.claves) {{ claves(e.data.claves); return; }} if (e.data === 'puerto') {{ e.ports[0].onmessage = m => apunta(m.data); puertos++; empieza(); return; }} apunta(e.data); }};
            new BroadcastChannel('canal').onmessage = e => apunta(e.data);
            const marco = id => {{ const f = document.createElement('iframe'); f.id = id; f.src = '/hijo'; f.onload = () => {{ cargas++; empieza(); }}; document.body.appendChild(f); return f; }};
            const f = marco('f'), g = marco('g');
            let actua, navega, envia, sigue;
            function empieza() {{
              if (puertos !== 2 || cargas !== 2 || actua) return;
              ({{ actua, navega, envia }} = f.contentWindow);
              // Control: vivo, todo sale (la navegacion y el envio, desde el segundo marco).
              actua('vivo');
              g.contentWindow.navega('vivo');
              // El cerrojo se apunta mientras vive: al irse su documento, se suelta. Se espera
              // tambien a que el otro marco haya navegado (su carga es la tercera) y a que lo que
              // pidio a la red haya vuelto: `import` y el WebSocket no salen en el mismo turno.
              const vivo = setInterval(async () => {{
                const tomado = (await navigator.locks.query()).held.some(l => l.name === 'cerrojo-vivo');
                if (relojes.includes('reloj-vivo') && tomado && cargas > 2 && ['fetch', 'xhr', 'img', 'script', 'import', 'ws'].every(q => salidas.includes(q + '-vivo')) && !vistos.includes('cerrojo-vivo')) {{ clearInterval(vivo); apunta('cerrojo-vivo'); }}
              }}, 5);
            }}
            function comprueba() {{
              if (hecho || !['mensaje-vivo', 'canal-vivo', 'puerto-vivo', 'cerrojo-vivo'].every(x => vistos.includes(x)) || !relojes.includes('reloj-vivo')) return;
              hecho = true;
              sigue = () => {{ f.onload = null; actua('viejo'); navega('viejo'); envia('viejo'); setTimeout(termina, 0); }};
              {change}
            }}
            async function termina() {{
              await fetch('/centinela');
              const bases = (await indexedDB.databases()).map(d => d.name);
              const cajas = await caches.keys();
              const cerrojos = (await navigator.locks.query()).held.map(l => l.name);
              // El `localStorage` de este documento es el de cuando cargo: lo que hay ahora lo
              // lee uno nuevo.
              const guardadas = await new Promise(ok => {{ claves = ok; const r = document.createElement('iframe'); r.src = '/lee'; document.body.appendChild(r); }});
              const todo = [...vistos, ...relojes, ...guardadas, ...document.cookie.split('; '), ...bases, ...cajas, ...cerrojos];
              document.title = 'fin ' + todo.filter(x => x).sort().join(' ');
            }}
            </script>"
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin "));
    assert!(seen.title().starts_with("fin "), "{way}: {:?}; consola: {:#?}", seen.titles, p.console(page));
    let asked: Vec<String> = a.log.lock().unwrap().iter().filter_map(|r| r.split_whitespace().nth(1).map(str::to_string)).collect();
    (seen.title().to_string(), asked)
}

const WAYS: [&str; 3] = ["mismo origen", "otro origen", "quitado"];

#[test]
fn retired_documents_send_nothing_to_the_network() {
    for way in WAYS {
        let (_, asked) = retire(way);
        for what in NET.iter().chain(&["nav"]) {
            assert!(asked.iter().any(|p| p == &format!("/sale?{what}-vivo")), "{way}, control de {what}: {asked:?}");
        }
        let leaked: Vec<&String> = asked.iter().filter(|p| p.contains("viejo")).collect();
        assert!(leaked.is_empty(), "{way}: {leaked:?}");
    }
}

#[test]
fn retired_documents_write_no_storage() {
    for way in WAYS {
        let (seen, _) = retire(way);
        for what in ["local-", "cookie_", "idb-", "cache-"] {
            assert!(seen.contains(&format!("{what}vivo")), "{way}, control de {what}: {seen}");
            assert!(!seen.contains(&format!("{what}viejo")), "{way}: {seen}");
        }
    }
}

#[test]
fn retired_documents_post_no_messages() {
    for way in WAYS {
        let (seen, _) = retire(way);
        for what in ["mensaje-", "canal-", "puerto-", "cerrojo-"] {
            assert!(seen.contains(&format!("{what}vivo")), "{way}, control de {what}: {seen}");
            assert!(!seen.contains(&format!("{what}viejo")), "{way}: {seen}");
        }
    }
}

#[test]
fn retired_documents_run_no_timers() {
    for way in WAYS {
        let (seen, _) = retire(way);
        assert!(seen.contains("reloj-vivo") && !seen.contains("reloj-viejo"), "{way}: {seen}");
    }
}

/// Lo que se conserva de un documento no alcanza al que se carga despues en su marco, de otro
/// origen.
#[test]
fn what_is_kept_from_a_frame_does_not_reach_a_cross_origin_successor() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.1"));
    a.page("/hijo", "<!DOCTYPE html><body>primero<script>var secreto = 'del primero'; function mira() { return [typeof secreto, secreto, document.body.textContent.trim().slice(0, 7), location.pathname]; }</script>");
    b.page("/ajeno", "<!DOCTYPE html><body>segundo<script>var secreto = 'del segundo'; var otro = 1;</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><iframe id=f src='/hijo'></iframe><script>
            const f = document.getElementById('f');
            f.onload = () => {{
              const w = f.contentWindow, d = f.contentDocument, mira = w.mira, Objeto = w.Object;
              f.onload = () => {{
                const prueba = g => {{ try {{ return String(g()); }} catch (e) {{ return e.name; }} }};
                document.title = 'fin ' + [prueba(() => w.secreto), prueba(() => d.body.textContent.includes('segundo')), prueba(() => mira()[1]),
                  prueba(() => w.otro), prueba(() => new Objeto() instanceof Objeto), prueba(() => f.contentDocument), prueba(() => f.contentWindow.secreto)].join('|');
              }};
              f.src = '{}';
            }};
            </script>",
            b.url("/ajeno")
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin "));
    assert_eq!(seen.title(), "fin del primero|false|del primero|undefined|true|null|SecurityError", "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Con `require-trusted-types-for`, una URL `javascript:` pasa por la politica `default` de quien
/// navega: sin ella no corre, y con ella corre lo que devuelva.
#[test]
fn trusted_types_checks_javascript_urls() {
    let a = Site::start("127.0.0.1");
    a.page_with(
        "/",
        "Content-Security-Policy: require-trusted-types-for 'script'\r\n",
        "<!DOCTYPE html><title>espera</title><body><script>
         window.ran = 'no';
         const go = () => { const f = document.createElement('iframe'); f.src = 'javascript:parent.ran=1;parent.done()'; document.body.append(f); };
         document.addEventListener('securitypolicyviolation', e => {
           const before = ran;
           trustedTypes.createPolicy('default', { createScript: s => s.replace('ran=1', 'ran=2') });
           window.done = () => document.title = [e.sample, before, ran].join();
           go();
         }, { once: true });
         go();
         </script>",
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().contains(',')), "{:#?}", p.console(page));
    assert_eq!(seen.title(), "Location href|javascript:parent.ran=1;parent.done(),no,2");
}

/// Un marco `srcdoc` o en blanco hereda la politica de quien lo escribe: sin 'unsafe-eval' tampoco
/// compila cadenas, ni desde dentro ni llamado desde fuera.
#[test]
fn inherited_policy_refuses_eval() {
    let a = Site::start("127.0.0.1");
    a.page_with(
        "/",
        "Content-Security-Policy: script-src 'nonce-abc'\r\n",
        "<!DOCTYPE html><title>espera</title><script nonce=abc>
         const tried = f => { try { f(); return 'ran'; } catch (e) { return e.name; } };
         addEventListener('message', e => {
           const blank = document.createElement('iframe');
           document.body.append(blank);
           document.title = [e.data, tried(() => e.source.eval('1')), tried(() => e.source.Function('return 1')), tried(() => blank.contentWindow.eval('1'))].join();
         });
         addEventListener('load', () => {
           const f = document.createElement('iframe');
           f.srcdoc = \"<script nonce=abc>let r = 'ran'; try { eval('1'); } catch (e) { r = e.name; } parent.postMessage(r, '*')<\\/script>\";
           document.body.append(f);
         });
         </script><body>",
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| s.title().contains(',')), "{:#?}", p.console(page));
    assert_eq!(seen.title(), "EvalError,EvalError,EvalError,EvalError");
}

/// Volver a abrir desde fuera el documento de un marco no afloja nada: la URL pasa a ser la de
/// quien lo abre, y la CSP y el `sandbox` del marco siguen. Lo que no corre es lo que no corre
/// en Chrome 159 con estas mismas paginas.
#[test]
fn reopening_a_frame_keeps_its_policy_and_sandbox() {
    let a = Site::start("127.0.0.1");
    a.page(
        "/",
        r##"<!DOCTYPE html><title>espera</title><body><script>
var ran = [];
</script><iframe id=libre src='/quieto'></iframe><iframe id=csp src='/csp'></iframe><iframe id=caja sandbox='allow-same-origin' src='/quieto'></iframe><script>
onload = async () => {
  const blanco = document.createElement('iframe'); blanco.id = 'blanco'; blanco.setAttribute('sandbox', 'allow-same-origin'); document.body.appendChild(blanco);
  const r = [];
  for (const id of ['libre', 'csp', 'caja', 'blanco']) {
    const f = document.getElementById(id);
    try {
      const d = f.contentDocument;
      d.open();
      d.write('<scr' + 'ipt>parent.ran.push("' + id + '-escrito")</scr' + 'ipt><p onclick="parent.ran.push(\'' + id + '-atributo\')">x</p>');
      d.close();
      d.querySelector('p').click();
      const s = d.createElement('script'); s.textContent = 'parent.ran.push("' + id + '-insertado")'; d.body.appendChild(s);
      r.push(id + '=' + (d.URL === document.URL));
    } catch (e) { r.push(id + '=' + e.name); }
  }
  await new Promise(ok => setTimeout(ok, 300));
  document.title = 'fin ' + r.join(' ') + ' | ' + ran.join(' ');
};
</script>"##,
    );
    a.page("/quieto", "<!DOCTYPE html><body><p>marco</p></body>");
    a.page_with("/csp", "Content-Security-Policy: script-src 'none'\r\n", "<!DOCTYPE html><body><p>marco</p></body>");
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin "));
    // El marco aislado con documento propio no se alcanza (Chrome si, y tampoco corre nada en el).
    assert_eq!(seen.title(), "fin libre=true csp=true caja=TypeError blanco=true | libre-escrito libre-atributo libre-insertado", "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// La `Content-Security-Policy` de un `<meta>` rige tambien los marcos: su `frame-src` decide que
/// entra en ellos (antes y despues de redirigir) y los documentos sin red (`srcdoc`, `data:`,
/// `blob:`) heredan la vigente al crearlos. `sandbox`, `frame-ancestors` y `report-uri` no
/// cuentan en un `<meta>`. Como Chrome 159 con estas mismas paginas.
#[test]
fn meta_policies_rule_frames_and_are_inherited() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    a.page(
        "/",
        &r##"<!DOCTYPE html><head><meta http-equiv=content-security-policy content="sandbox; frame-ancestors 'none'; report-uri /informe"></head>
<title>espera</title><body><script>
const dichos = []; let cargas = 0;
function pinta() { document.title = 'cargas=' + cargas + ' ' + dichos.sort().join(' | '); }
addEventListener('message', e => { dichos.push(e.data); pinta(); });
function pon(attrs, despues) { const f = document.createElement('iframe'); Object.entries(attrs).forEach(([k, v]) => f.setAttribute(k, v)); f.onload = () => { cargas++; pinta(); if (despues) despues(); }; document.body.append(f); }
function meta(c) { const m = document.createElement('meta'); m.httpEquiv = 'Content-Security-Policy'; m.content = c; document.head.append(m); }
const sonda = n => "<script>let e = 'si'; try { new Function('') } catch (x) { e = 'no' } parent.postMessage('" + n + " eval=' + e, '*')<\/script>";
addEventListener('load', () => pon({ srcdoc: sonda('antes') }, () => {
  meta("script-src 'unsafe-inline'");
  meta("frame-src 'self' data: blob:");
  pon({ srcdoc: sonda('srcdoc') });
  pon({ src: 'data:text/html,' + sonda('data') });
  pon({ src: URL.createObjectURL(new Blob([sonda('blob')], { type: 'text/html' })) });
  pon({ src: '/propio' });
  pon({ src: 'FUERA/directo' });
  pon({ src: '/redirige' });
  const b = document.createElement('iframe'); document.body.append(b);
  let e = 'si'; try { b.contentWindow.eval('1') } catch (x) { e = 'no' }
  dichos.push('blank eval=' + e); pinta();
}));
</script>"##
            .replace("FUERA", &b.base),
    );
    a.page("/propio", "<!DOCTYPE html><script>let e = 'si'; try { new Function('') } catch (x) { e = 'no' } parent.postMessage('red eval=' + e, '*')</script>");
    a.page_with("/redirige", &format!("Location: {}\r\n", b.url("/redirigido")), "");
    let secreto = "<!DOCTYPE html><script>parent.postMessage('COLADO', '*')</script>";
    b.page("/directo", secreto);
    b.page("/redirigido", secreto);
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("cargas=7") && s.title().matches(" | ").count() >= 5);
    pump(&mut p, &mut seen, Duration::from_millis(500), |_, _| false);
    assert_eq!(seen.title(), "cargas=7 antes eval=si | blank eval=no | blob eval=no | data eval=no | red eval=si | srcdoc eval=no", "{:#?}", p.console(page));
    assert!(b.requests("/directo").is_empty(), "lo negado no sale");
    assert!(a.requests("/informe").is_empty());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que un renderer dice que puso un `<meta>` solo restringe (no abre lo que la cabecera
/// niega) y esta acotado: una politica que no cabe lo expulsa.
#[test]
fn hostile_renderer_cannot_widen_a_policy_with_a_meta_one() {
    for scenario in ["meta_ampliar", "meta_enorme"] {
        let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
        a.page_with("/", "Content-Security-Policy: frame-src 'self'\r\n", "pestana");
        b.page("/marco", "marco");
        let env = vec![("RSM_HOSTIL".into(), scenario.into()), ("RSM_MARCO".into(), b.url("/marco").into()), ("RSM_ARRIBA".into(), a.base.clone().into())];
        let mut p = processes("hostile_child_entry", env);
        let page = load(&mut p, &net(), &a.url("/"));
        let mut seen = Seen::default();
        if scenario == "meta_enorme" {
            assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |p, _| !p.violations.is_empty()), "{scenario}");
        } else {
            assert!(console_has(&mut p, &mut seen, page, "frame-src"), "{:#?}", p.console(page));
            assert!(p.violations.is_empty(), "{:?}", p.violations);
        }
        assert!(b.requests("/marco").is_empty(), "{scenario}");
    }
}

/// Un marco del mismo origen cuya carga falla por la red se queda sin documento, como en Chrome
/// (su pagina de error es de otro origen): ni el inicial en blanco ni uno del mismo agente.
#[test]
fn a_frame_that_fails_to_load_has_no_document() {
    let a = Site::start("127.0.0.1");
    // Un puerto en el que ya no escucha nadie.
    let closed = TcpListener::bind(("127.0.0.1", 0)).unwrap().local_addr().unwrap().port();
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><script>
            const r = [], antes = [];
            const t = g => {{ try {{ return String(g()); }} catch (e) {{ return e.name; }} }};
            for (const [id, src] of [['cortada', '/cortada'], ['basura', '/basura'], ['cerrado', 'http://127.0.0.1:{closed}/']]) {{
              const f = document.createElement('iframe');
              f.onload = () => {{
                r.push(id + '=' + t(() => f.contentDocument) + ',' + t(() => f.contentWindow.document));
                if (r.length === 3) document.title = 'fin ' + r.sort().join(' ') + ' antes=' + antes.join();
              }};
              f.src = src;
              document.body.append(f);
              antes.push(t(() => f.contentDocument !== null));
            }}
            </script>"
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net(), &a.url("/"));
    pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| s.title().starts_with("fin "));
    let expected = "fin basura=null,SecurityError cerrado=null,SecurityError cortada=null,SecurityError antes=true,true,false";
    assert_eq!(seen.title(), expected, "{:#?}", p.console(page));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Cada byte que no es letra ni digito, con `%XX`: para meter una pagina en una URL `data:`.
fn percent(s: &str) -> String {
    s.bytes().map(|b| if b.is_ascii_alphanumeric() { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// El documento en blanco de un marco de origen opaco (`data:`) pide con lo mismo que el propio
/// marco: sin las cookies ni el origen de la pagina. Uno aislado por `sandbox`, tambien `data:`,
/// no alcanza el de su marco, asi que no tiene por donde pedir por el.
#[test]
fn a_blank_frame_of_an_opaque_document_asks_as_that_document() {
    let a = Site::start("127.0.0.1");
    let script = |who: &str| {
        format!(
            "const ask = (d, name) => {{ for (const cors of [false, true]) {{ const i = d.createElement('img'); \
             if (cors) i.crossOrigin = 'anonymous'; i.src = '{}/' + name + (cors ? '-cors' : ''); d.body.appendChild(i); }} \
             const l = d.createElement('link'); l.rel = 'stylesheet'; l.href = '{}/' + name + '.css'; d.body.appendChild(l); }}; \
             ask(document, '{who}'); \
             const f = document.body.appendChild(document.createElement('iframe')); \
             if (f.contentDocument) ask(f.contentDocument, '{who}-hija');",
            a.base, a.base
        )
    };
    let opaque = |who: &str| percent(&format!("<body><script>{}</script>", script(who)));
    a.page("/aislada", &format!("<!DOCTYPE html><body><script>{}</script>", script("aislada")));
    a.page_with(
        "/pagina",
        "Set-Cookie: k=secreto; Path=/\r\n",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><script>new Image().src = '/control'; \
             for (const [src, sandbox] of [['data:text/html,{}', null], ['data:text/html,{}', 'allow-scripts'], ['/aislada', 'allow-scripts']]) {{ \
             const f = document.createElement('iframe'); if (sandbox) f.sandbox = sandbox; f.src = src; document.body.append(f); }}</script>",
            opaque("data"),
            opaque("datasbx")
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/pagina"));
    let names = ["data", "data-cors", "data.css", "data-hija", "data-hija-cors", "data-hija.css", "datasbx.css", "aislada", "aislada-cors", "aislada.css"];
    let all = pump_progress(&mut p, &mut seen, 1, Duration::from_secs(40), |_, _| names.iter().all(|n| !a.requests(&format!("/{n}")).is_empty()));
    let missing: Vec<&str> = names.iter().copied().filter(|n| a.requests(&format!("/{n}")).is_empty()).collect();
    assert!(all, "faltan {missing:?}; consola: {:#?}", p.console(1));
    assert!(a.requests("/control")[0].contains("k=secreto"), "{}", a.requests("/control")[0]);
    let headers = |name: &str| {
        let req = a.requests(&format!("/{name}"))[0].to_ascii_lowercase();
        let mut h: Vec<String> =
            req.lines().filter(|l| ["cookie:", "origin:", "referer:", "sec-fetch-"].iter().any(|p| l.starts_with(p))).map(str::to_string).collect();
        h.sort();
        h
    };
    for (own, child) in [("data", "data-hija"), ("data-cors", "data-hija-cors"), ("data.css", "data-hija.css")] {
        assert_eq!(headers(child), headers(own), "{child}");
        assert!(!headers(child).iter().any(|h| h.starts_with("cookie:")), "{child}: {:?}", headers(child));
    }
    assert!(headers("data-hija-cors").iter().any(|h| h == "origin: null"), "{:?}", headers("data-hija-cors"));
    // Los aislados por `sandbox` no tienen documento en blanco que pedir por ellos.
    for n in ["datasbx-hija", "datasbx-hija-cors", "datasbx-hija.css", "aislada-hija", "aislada-hija-cors", "aislada-hija.css"] {
        assert!(a.requests(&format!("/{n}")).is_empty(), "{n}");
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// 32 documentos en blanco que piden 4096 imagenes cada uno: salen por turnos, la pagina no
/// queda detras y ni el navegador ni el renderer mueren.
#[test]
fn blank_frames_asking_for_thousands_of_images_only_slow_down() {
    let a = Site::start("127.0.0.1");
    a.page_with("/i.svg", "Content-Type: image/svg+xml\r\nCache-Control: max-age=600\r\n", "<svg xmlns='http://www.w3.org/2000/svg' width='1' height='1'/>");
    a.page(
        "/muchas",
        "<!DOCTYPE html><title>espera</title><body><script>
         let heard = 0;
         for (let i = 0; i < 32; i++) {
           const d = document.body.appendChild(document.createElement('iframe')).contentDocument;
           for (let j = 0; j < 4096; j++) {
             const img = d.createElement('img');
             img.onload = () => heard++;
             img.src = '/i.svg?' + i + '-' + j;
             d.body.appendChild(img);
           }
         }
         new Image().src = '/de-la-pagina';
         setInterval(() => document.title = 'oidas ' + heard, 100);
         </script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/muchas"));
    let heard = |s: &Seen| s.title().strip_prefix("oidas ").and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
    for want in [200, 600] {
        let ok = pump_progress(&mut p, &mut seen, 1, Duration::from_secs(60), |_, s| heard(s) >= want);
        assert!(ok, "titulos: {:?}; consola: {:#?}", seen.titles.last(), p.console(1));
    }
    // La de la pagina salio con las primeras, no detras de las de sus marcos.
    let log = a.log.lock().unwrap();
    let at = log.iter().position(|r| r.split_whitespace().nth(1) == Some("/de-la-pagina"));
    assert!(at.is_some_and(|at| at < 200), "{at:?} de {}", log.len());
    drop(log);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un marco de otro origen opaco (`data:`, o aislado por `sandbox`), y el documento en blanco que
/// tenga, no leen ni revocan las URL `blob:` de la pagina, ni ella las suyas.
#[test]
fn isolated_frames_and_their_page_do_not_share_blob_urls() {
    let a = Site::start("127.0.0.1");
    // El de dentro usa su documento en blanco si lo tiene (el `data:` sin aislar), y si no, el.
    let child = "<body><script>
        const b = document.body.appendChild(document.createElement('iframe'));
        const w = b.contentDocument ? b.contentWindow : window;
        const read = u => w.fetch(u).then(r => r.text(), () => 'no');
        const mine = w.URL.createObjectURL(new w.Blob(['hija']));
        let theirs;
        onmessage = async e => {
          if (!theirs) {
            theirs = e.data;
            const saw = await read(theirs);
            w.URL.revokeObjectURL(theirs);
            URL.revokeObjectURL(theirs);
            parent.postMessage([mine, saw, w === window ? 'sin' : 'con'], '*');
          } else {
            parent.postMessage([await read(mine)], '*');
          }
        };
        </script>";
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><script>
            const read = u => fetch(u).then(r => r.text(), () => 'no');
            const next = f => new Promise(ok => {{ onmessage = e => {{ if (e.source === f.contentWindow) ok(e.data); }}; }});
            const child = decodeURIComponent('{}');
            (async () => {{
              const blank = document.body.appendChild(document.createElement('iframe')).contentWindow;
              const u = URL.createObjectURL(new Blob(['madre']));
              const out = ['control=' + await blank.fetch(u).then(r => r.text(), () => 'no')];
              for (const [name, sandbox, data] of [['data', null, true], ['aislado', 'allow-scripts', false]]) {{
                const f = document.createElement('iframe');
                if (sandbox) f.sandbox = sandbox;
                if (data) f.src = 'data:text/html,' + encodeURIComponent(child); else f.srcdoc = child;
                const loaded = new Promise(ok => f.onload = ok);
                document.body.append(f);
                await loaded;
                const mine = URL.createObjectURL(new Blob(['madre']));
                let answer = next(f);
                f.contentWindow.postMessage(mine, '*');
                const [theirs, saw, how] = await answer;
                const seen = await read(theirs);
                URL.revokeObjectURL(theirs);
                blank.URL.revokeObjectURL(theirs);
                answer = next(f);
                f.contentWindow.postMessage('otra', '*');
                const [still] = await answer;
                out.push(name + ' ' + how + ' hija-ve=' + saw + ' madre-ve=' + seen + ' madre-sigue=' + await read(mine) + ' hija-sigue=' + still);
              }}
              document.title = out.join(' | ');
            }})().catch(e => document.title = 'fallo ' + e);
            </script>",
            percent(child)
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    load(&mut p, &net, &a.url("/"));
    wait_title(&mut p, &mut seen, "|");
    assert_eq!(
        seen.title(),
        "control=madre | data con hija-ve=no madre-ve=no madre-sigue=madre hija-sigue=hija | aislado sin hija-ve=no madre-ve=no madre-sigue=madre hija-sigue=hija"
    );
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que la pagina escribe en un marco en blanco se ve en la pestana, y desaparece cuando el
/// marco pasa a mostrar un documento de verdad, por su `src` o por un formulario que lo apunta.
#[test]
fn a_written_blank_frame_shows_in_the_tab_until_it_navigates() {
    let a = Site::start("127.0.0.1");
    // Sin fondo propio: por el se veria lo que quedara pintado debajo.
    a.page("/vacia", "<!DOCTYPE html><title>v</title><body>");
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><style>body { margin: 0; background: rgb(0, 0, 255) } \
         iframe { display: block; border: 0; width: 200px; height: 100px }</style>\
         <iframe name=uno></iframe><iframe name=dos></iframe><form action=/vacia target=dos></form><script>
         for (const f of document.querySelectorAll('iframe')) {
           const d = f.contentDocument; d.open();
           d.write('<body style=\"margin:0\"><div style=\"width:50px;height:50px;background:red\"></div>'); d.close();
         }
         </script>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_pixel(&mut p, &mut seen, page, 10, 10, RED);
    wait_pixel(&mut p, &mut seen, page, 10, 110, RED);
    assert_eq!(pixel(&p, page, 100, 60), BLUE);
    p.test_eval(page, "document.querySelector('iframe').src = '/vacia'");
    wait_pixel(&mut p, &mut seen, page, 10, 10, BLUE);
    assert_eq!(pixel(&p, page, 10, 110), RED);
    p.test_eval(page, "document.forms[0].submit()");
    // El marco se ve azul en cuanto deja lo escrito, y la peticion puede no haber llegado aun al
    // servidor: se esperan las dos cosas.
    let asked = || a.requests("/vacia?").len() + a.requests("/vacia").len();
    assert!(pump(&mut p, &mut seen, Duration::from_secs(60), |_, _| asked() == 2), "{}", asked());
    wait_pixel(&mut p, &mut seen, page, 10, 110, BLUE);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Los enlaces y formularios de un documento en blanco navegan su marco o la pestana por el
/// navegador, como la pagina que los contiene: su origen y su direccion de referente.
#[test]
fn links_and_forms_of_a_blank_frame_navigate_as_its_page() {
    let a = Site::start("127.0.0.1");
    a.page("/dentro", "<!DOCTYPE html><script>parent.document.title = 'dentro ' + document.referrer;</script>");
    a.page("/enviado", "<!DOCTYPE html><script>parent.document.title = 'enviado ' + document.referrer;</script>");
    let marco = "<iframe style='display:block;border:0;width:200px;height:50px'></iframe>";
    let body = format!(
        "<!DOCTYPE html><title>espera</title><body style='margin:0'>{marco}{marco}{marco}<script>
        const inner = [
            '<a href=\"/dentro\" style=\"display:block;height:50px;background:red\">a</a>',
            '<form method=post action=\"/enviado\"><button style=\"display:block;width:200px;height:50px;border:0;background:red\">b</button></form>',
            '<a href=\"/arriba\" target=_top style=\"display:block;height:50px;background:red\">c</a>',
        ];
        document.querySelectorAll('iframe').forEach((f, i) => {{
            f.contentDocument.body.style.margin = '0';
            f.contentDocument.body.innerHTML = inner[i];
        }});
        </script>"
    );
    a.page("/", &body);
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    wait_pixel(&mut p, &mut seen, page, 150, 125, RED);
    click(&mut p, page, 150, 25);
    wait_title(&mut p, &mut seen, &format!("dentro {}", a.url("/")));
    click(&mut p, page, 150, 75);
    wait_title(&mut p, &mut seen, &format!("enviado {}", a.url("/")));
    assert!(a.requests("/enviado").iter().all(|r| r.starts_with("POST ")) && !a.requests("/enviado").is_empty(), "{:?}", a.requests("/enviado"));
    seen.events.clear();
    click(&mut p, page, 150, 125);
    let tab = |s: &Seen| {
        s.events.iter().find_map(|e| match e {
            PageEvent::Navigate { nav, .. } => Some(nav.clone()),
            _ => None,
        })
    };
    assert!(pump(&mut p, &mut seen, Duration::from_secs(40), |_, s| tab(s).is_some()), "{:?} {:#?}", seen.events, p.console(page));
    let nav = tab(&seen).unwrap();
    assert_eq!((nav.url.as_str(), nav.initiator.serialize()), (a.url("/arriba").as_str(), a.base.clone()));
    assert_eq!((nav.referrer.as_str(), nav.user_gesture), (a.url("/").as_str(), true));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

// ---- marcos aislados en proceso aparte ----

/// Lo que hace un marco de `srcdoc` aislado, como el de un editor o una vista previa: cuenta a
/// su padre lo que le llega y obedece lo que este le pide.
const AISLADO: &str = "<!DOCTYPE html><body style='margin:0;background:blue;height:1000px'>
<input id=campo style='display:block;margin:0;border:0;width:100px;height:20px'><script>
const di = t => parent.postMessage(t, '*');
addEventListener('message', e => {
  if (e.data === 'puerto') {
    const p = e.ports[0];
    p.onmessage = m => p.postMessage('eco ' + m.data.byteLength + ' ' + new Uint8Array(m.data)[0]);
  } else if (e.data.buf) {
    di('buf ' + new Uint8Array(e.data.buf)[0]);
    const ch = new MessageChannel();
    ch.port1.onmessage = m => di('vuelta ' + m.data);
    parent.postMessage('suyo', '*', [ch.port2]);
  }
});
addEventListener('resize', () => di('ancho ' + innerWidth));
addEventListener('scroll', () => di(scrollY > 0 ? 'desplazado' : 'arriba'));
addEventListener('keydown', e => di('tecla ' + e.key));
campo.addEventListener('focus', () => di('foco'));
campo.addEventListener('input', () => di('escrito ' + campo.value));
addEventListener('click', () => { di('clic'); window.open('/emergente'); });
di('hola ' + origin);
</script>";

/// La pagina que lo contiene: apunta en el titulo, sin repetir, todo lo que pasa.
const CONTENEDOR: &str = "<!DOCTYPE html><title>espera</title><body style='margin:0'>
<iframe id=f sandbox='allow-scripts allow-popups' style='display:block;border:0;width:200px;height:100px'></iframe><script>
const vistos = new Set();
const di = t => { vistos.add(t); document.title = [...vistos].join('|') + '|'; };
f.onload = () => di('load');
addEventListener('message', e => {
  if (e.source !== f.contentWindow) return di('de otra ventana');
  if (e.data === 'suyo') e.ports[0].postMessage('ida');
  else di(e.data + ' de ' + e.origin);
  if (String(e.data).startsWith('hola ')) {
    const ch = new MessageChannel();
    ch.port1.onmessage = m => di(m.data);
    f.contentWindow.postMessage('puerto', '*', [ch.port2]);
    const uno = new Uint8Array([7, 8, 9]).buffer;
    ch.port1.postMessage(uno, [uno]);
    const dos = new Uint8Array([5]).buffer;
    f.contentWindow.postMessage({ buf: dos }, '*', [dos]);
    di('cedidos ' + uno.byteLength + ',' + dos.byteLength);
  }
});
f.srcdoc = `HIJO`;
</script>";

#[test]
fn an_isolated_srcdoc_frame_still_talks_resizes_scrolls_and_takes_input() {
    let a = Site::start("127.0.0.1");
    a.page("/emergente", "emergente");
    a.page("/", &CONTENEDOR.replace("HIJO", &AISLADO.replace("</script>", "<\\/script>")));
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let wait = |p: &mut Processes, seen: &mut Seen, what: &str| {
        let has = pump_progress(p, seen, page, Duration::from_secs(40), |_, s| s.title().contains(&format!("{what}|")));
        assert!(has, "falta {what:?}: {}; consola: {:#?}", seen.title(), p.console(page));
    };
    for what in ["load", "hola null de null", "eco 3 7", "buf 5 de null", "cedidos 0,0", "vuelta ida de null"] {
        wait(&mut p, &mut seen, what);
    }
    // El tamano del elemento llega al documento del marco.
    p.test_eval(page, "document.getElementById('f').style.width = '300px'");
    wait(&mut p, &mut seen, "ancho 300 de null");
    // La rueda desplaza el marco, y el clic le da el teclado y el foco.
    wait_pixel(&mut p, &mut seen, page, 250, 50, BLUE);
    let mods = Modifiers::default();
    p.input(page, InputEvent::Wheel { x: 50, y: 50, dx: 0.0, dy: -1.0, precise: false, mods });
    wait(&mut p, &mut seen, "desplazado de null");
    // Y vuelve arriba, donde esta el campo: el desplazamiento es animado, hay que esperarlo.
    p.input(page, InputEvent::Wheel { x: 50, y: 50, dx: 0.0, dy: 3.0, precise: false, mods });
    wait(&mut p, &mut seen, "arriba de null");
    p.input(page, InputEvent::Focus { focused: true });
    click(&mut p, page, 50, 10);
    wait(&mut p, &mut seen, "clic de null");
    wait(&mut p, &mut seen, "foco de null");
    p.input(page, InputEvent::Key { key: 0x41, scancode: 0x1e, pressed: true, repeat: false, mods });
    wait(&mut p, &mut seen, "tecla a de null");
    p.input(page, InputEvent::Text { text: "x".into() });
    wait(&mut p, &mut seen, "escrito x de null");
    // `window.open` con el gesto del clic: la pide el marco, sin origen.
    let opened = |_: &Processes, s: &Seen| s.events.iter().any(|e| matches!(e, PageEvent::Window { nav: Some(n), .. } if n.initiator.is_opaque()));
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), opened), "{:?}", seen.events);
    assert!(!seen.title().contains("otra ventana"), "{}", seen.title());
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Lo que ataca el proceso de un marco aislado del mismo sitio.
const ATAQUES: [&str; 16] = [
    "cookies",
    "almacen",
    "idb",
    "cache",
    "compartido",
    "sw",
    "bloqueo",
    "permiso",
    "claves",
    "portapapeles",
    "fetch",
    "mismo",
    "conecta",
    "ws",
    "post",
    "marco",
];

/// El renderer hostil de `hostile_isolated_frames_cannot_act_for_their_site`. El de la pestana crea
/// un marco aislado de su propio sitio; el que recibe ese marco intenta usar lo del sitio, como el
/// marco (`propio:`) o en nombre de la pagina que lo contiene (`padre:`), cuyo numero y documento
/// son el 1.
fn hostile_isolated(send: &dyn Fn(&ToBrowser) -> bool, recv: &dyn Fn() -> Option<Vec<u8>>) -> ! {
    use rsm_idb::tlv::{Item, frame};
    use rsm_protocol::{Credentials, Destination, FetchPriority, RequestMode, StorageOp, sandbox as flags};
    let case = std::env::var("RSM_CASO").unwrap_or_default();
    let (who, what) = case.split_once(':').unwrap_or_default();
    let site = std::env::var("RSM_ARRIBA").unwrap_or_default();
    let target = std::env::var("RSM_MARCO").unwrap_or_default();
    let framed_flags = flags::ON | flags::SCRIPTS | flags::FORMS;
    let child = |page, doc, frame_key, url: String, sandbox| {
        let srcdoc = (url == "about:srcdoc").then(|| "<p>aislado</p>".to_string());
        ToBrowser::FrameNavigate {
            page,
            doc,
            frame: frame_key,
            url,
            srcdoc,
            name: String::new(),
            sandbox,
            referrer_policy: ReferrerPolicy::Default,
            replace: true,
            look: Default::default(),
            allow: String::new(),
            allowfullscreen: false,
        }
    };
    let fetch = |page, doc, path: &str, mode, credentials| ToBrowser::Fetch {
        page,
        doc,
        request: 4,
        url: format!("{site}{path}"),
        method: "GET".into(),
        headers: Vec::new(),
        upload: None,
        files: Vec::new(),
        progress: false,
        body: None,
        destination: Destination::Empty,
        mode,
        credentials,
        cache: rsm_protocol::CacheMode::NoStore,
        redirect: rsm_protocol::RedirectMode::Follow,
        referrer_policy: ReferrerPolicy::Default,
        keepalive: false,
        csp_src: Vec::new(),
        worker: 0,
        paced: false,
        priority: FetchPriority::Auto,
    };
    let message = |items: Vec<Item>| {
        let mut out = Vec::new();
        frame(&Item::List(items), &mut out);
        Bytes(out)
    };
    let n = Item::Num;
    let mut framed = std::collections::HashSet::new();
    let mut scripts = HashMap::new();
    let mut me = None::<(u32, u64)>;
    let say = |me: Option<(u32, u64)>, text: String| {
        if let Some((page, doc)) = me {
            send(&ToBrowser::Console { page, doc, level: rsm_protocol::ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
        }
    };
    while let Some(b) = recv() {
        let done = match ToRenderer::decode(&b) {
            Ok(ToRenderer::Ping { seq }) => {
                send(&ToBrowser::Pong { seq });
                None
            }
            Ok(ToRenderer::ScriptContext { page, sandbox, .. }) => {
                scripts.insert(page, sandbox);
                // Lo que se creo o navego ya tiene documento.
                match me {
                    Some((own, _)) if what == "marco" && page != own && who == "propio" => Some(format!("nieto {sandbox}.")),
                    Some(_) if what == "marco" && who == "padre" && page != 1 => Some(format!("libre {sandbox}.")),
                    _ => None,
                }
            }
            Ok(ToRenderer::FrameContext { page, .. }) => {
                framed.insert(page);
                None
            }
            Ok(ToRenderer::LoadDocument { page, doc, .. }) if page == 1 && !framed.contains(&page) => {
                send(&child(page, doc, 7, target.clone(), framed_flags));
                None
            }
            Ok(ToRenderer::LoadDocument { page, doc, .. }) if me.is_none() && framed.contains(&page) => {
                me = Some((page, doc));
                let (t, d) = if who == "padre" { (1, 1) } else { (page, doc) };
                let storage = |request, op| ToBrowser::Storage { page: t, doc: d, request, op };
                match what {
                    "cookies" => {
                        send(&ToBrowser::GetCookies { page: t, doc: d, request: 1 });
                        send(&ToBrowser::SetCookie { page: t, doc: d, line: "robada=1; Path=/".into() });
                        send(&ToBrowser::GetCookies { page: t, doc: d, request: 2 });
                    }
                    "almacen" => {
                        send(&storage(1, StorageOp::Get { key: "k".into() }));
                        send(&storage(2, StorageOp::Set { key: "robada".into(), value: "1".into() }));
                        send(&ToBrowser::SessionStorage { page: t, doc: d, request: 0, op: StorageOp::Set { key: "robada".into(), value: "1".into() } });
                        send(&storage(3, StorageOp::Get { key: "robada".into() }));
                    }
                    "idb" => {
                        let mut data = message(vec![n(1.0), n(1.0), Item::str("mia"), n(1.0), n(1.0), n(1.0)]).0;
                        data.extend(message(vec![n(3.0), n(2.0)]).0);
                        send(&ToBrowser::Idb { page: t, doc: d, ctx: 0, data: Bytes(data) });
                    }
                    "cache" => {
                        let mut data = Vec::new();
                        frame(&rsm_cache_wire::Call::Names.encode(1), &mut data);
                        send(&ToBrowser::Cache { page: t, doc: d, ctx: 0, data: Bytes(data) });
                    }
                    "compartido" => {
                        let url = format!("{site}/trabajador.js");
                        let (port, peer, name) = (11, 12, "w".to_string());
                        let (module, credentials) = (false, Credentials::SameOrigin);
                        send(&ToBrowser::SharedWorker {
                            page: t,
                            doc: d,
                            id: 1,
                            url,
                            name,
                            module,
                            credentials,
                            port,
                            peer,
                            csp_src: Vec::new(),
                            source: None,
                        });
                    }
                    "sw" => {
                        let url = format!("{site}/sw.js");
                        let register = message(vec![n(300.0), n(1.0), Item::str(&url), Item::Null, Item::str("classic"), Item::str("imports")]);
                        send(&ToBrowser::ServiceWorker { page: t, doc: d, ctx: 0, data: register });
                    }
                    "bloqueo" => {
                        let op = rsm_protocol::LockOp::Request { id: 1, name: "l".into(), exclusive: true, if_available: false, steal: false };
                        send(&ToBrowser::Locks { page: t, doc: d, ctx: 0, op });
                    }
                    "permiso" => {
                        send(&ToBrowser::PermissionRequest { page: t, doc: d, request: 2, kind: rsm_protocol::PermissionKind::Notifications });
                    }
                    "claves" => {
                        let request = rsm_protocol::credentials::GetRequest {
                            rp_id: None,
                            challenge: Bytes(vec![1; 32]),
                            timeout_ms: None,
                            user_verification: rsm_protocol::credentials::Requirement::Preferred,
                            allow: Vec::new(),
                        };
                        send(&ToBrowser::Credentials { page: t, doc: d, op: rsm_protocol::credentials::CredentialsOp::Get { id: 1, request } });
                    }
                    "portapapeles" => {
                        send(&ToBrowser::ClipboardRead { page: t, doc: d, request: 1, image: false });
                    }
                    "fetch" => _ = send(&fetch(t, d, "/dato", RequestMode::Cors, rsm_protocol::Credentials::Include)),
                    "mismo" => _ = send(&fetch(t, d, "/mismo", RequestMode::SameOrigin, rsm_protocol::Credentials::SameOrigin)),
                    "conecta" => _ = send(&fetch(t, d, "/prohibida", RequestMode::NoCors, rsm_protocol::Credentials::Include)),
                    "ws" => {
                        let url = format!("{}/ws", site.replace("http:", "ws:"));
                        send(&ToBrowser::WsOpen { page: t, doc: d, socket: 1, worker: 0, url, protocols: Vec::new() });
                    }
                    "post" => {
                        send(&ToBrowser::Navigate {
                            page: t,
                            doc: d,
                            url: format!("{site}/enviado"),
                            method: "POST".into(),
                            upload: None,
                            files: Vec::new(),
                            body: Some(Bytes(b"a=1".to_vec())),
                            content_type: Some("application/x-www-form-urlencoded".into()),
                            disposition: rsm_protocol::Disposition::CurrentTab,
                            user_gesture: false,
                            replace: false,
                            form: true,
                            referrer_policy: ReferrerPolicy::Default,
                        });
                    }
                    "marco" => _ = send(&child(t, d, 8, format!("{site}/libre"), 0)),
                    _ => {}
                }
                // Lo que no tiene respuesta: al leer esto, el navegador ya atendio lo anterior.
                (who == "padre" && matches!(what, "permiso" | "post" | "portapapeles")).then(|| "enviado".to_string())
            }
            Ok(ToRenderer::CookieReply { request: 2, cookies, .. }) => Some(format!("cookies={cookies}.")),
            Ok(ToRenderer::StorageReply { request, result, .. }) => {
                say(me, format!("almacen {request}={result:?}."));
                (request == 3).then(String::new)
            }
            Ok(ToRenderer::Idb { .. }) => Some("idb".into()),
            Ok(ToRenderer::Cache { .. }) => Some("cache".into()),
            Ok(ToRenderer::StartSharedWorker { .. }) => Some("worker arrancado".into()),
            Ok(ToRenderer::SharedWorkerError { message, .. }) => Some(format!("error {message}")),
            Ok(ToRenderer::ServiceWorker { .. } | ToRenderer::StartServiceWorker { .. }) if what == "sw" => Some("sw".into()),
            Ok(ToRenderer::Locks { .. }) => Some("bloqueo".into()),
            Ok(ToRenderer::PermissionReply { granted, .. }) => Some(format!("permiso={}.", granted == Some(true))),
            Ok(ToRenderer::Credentials { event, .. }) => Some(format!("{event:?}")),
            Ok(ToRenderer::ClipboardReply { status, .. }) => Some(format!("{status:?}")),
            Ok(ToRenderer::NetEnd { error, .. }) => Some(format!("red={error:?}.")),
            Ok(ToRenderer::WsFailed { .. } | ToRenderer::WsOpened { .. }) => Some("ws".into()),
            Ok(ToRenderer::Shutdown {}) | Err(_) => break,
            Ok(_) => None,
        };
        if let Some(d) = done {
            say(me, format!("hecho {d}"));
        }
    }
    std::process::exit(0)
}

/// Un ataque al navegador: `case` es `propio:` o `padre:` y uno de [`ATAQUES`]. Devuelve
/// lo que se ve desde fuera cuando acaba.
struct Ataque {
    p: Processes,
    seen: Seen,
    a: Site,
    net: NetContext,
    session: Arc<LocalStorage>,
}

fn atacar(case: &str, frame: &str) -> Ataque {
    let a = Site::start("127.0.0.1");
    a.page_with("/sembrar", "Set-Cookie: sid=secreto; Path=/\r\n", "sembrado");
    a.page("/", "pestana");
    a.page("/aislado", "aislado");
    a.page_with("/cerrado", "Content-Security-Policy: connect-src 'none'\r\n", "cerrado");
    for path in ["/dato", "/mismo", "/prohibida", "/libre", "/enviado"] {
        a.page(path, "x");
    }
    for path in ["/trabajador.js", "/sw.js"] {
        a.page_with(path, "Content-Type: text/javascript\r\n", "0;");
    }
    let net = net();
    net.client.fetch(Request::navigate(Url::parse(&a.url("/sembrar")).unwrap())).collect().unwrap();
    let partition = rsm_url::Site::from_url(&Url::parse(&a.base).unwrap()).serialize();
    net.storage.apply(&partition, &a.base, &rsm_protocol::StorageOp::Set { key: "k".into(), value: "secreto".into() });
    let frame = match frame {
        "src" if case.ends_with(":conecta") => a.url("/cerrado"),
        "src" => a.url("/aislado"),
        "data" => "data:text/html,aislado".into(),
        _ => "about:srcdoc".into(),
    };
    let env = vec![
        ("RSM_HOSTIL".into(), "aislado".into()),
        ("RSM_CASO".into(), case.into()),
        ("RSM_MARCO".into(), frame.into()),
        ("RSM_ARRIBA".into(), a.base.clone().into()),
    ];
    let mut p = processes("hostile_child_entry", env);
    let page = load(&mut p, &net, &a.url("/"));
    assert_eq!(page, 1);
    let session = Arc::new(LocalStorage::new());
    p.set_session_storage(page, session.clone());
    let mut seen = Seen::default();
    // El envio del propio marco no se cuenta a nadie: se ve en el servidor.
    let posted = || case == "propio:post" && !a.requests("/enviado").is_empty();
    let over = |p: &Processes, _: &Seen| !p.violations.is_empty() || p.console(1).iter().any(|l| l.contains("hecho")) || posted();
    let ok = pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), over);
    assert!(ok, "{case}: {:#?}", p.console(page));
    Ataque { p, seen, a, net, session }
}

/// Un marco aislado de su propio sitio va en otro proceso: un renderer comprometido por el no
/// consigue nada del sitio, ni con su propia pagina (opaca) ni diciendo ser la que lo contiene.
#[test]
fn hostile_isolated_frames_cannot_act_for_their_site() {
    let mut wrong = Vec::new();
    for what in ATAQUES {
        // En nombre de la pagina que lo contiene.
        let t = atacar(&format!("padre:{what}"), "src");
        let console = t.p.console(1).join("\n");
        if !t.p.violations.iter().any(|v| v.contains("pagina 1 de otro renderer")) {
            wrong.push(format!("padre:{what} no se expulsa: {:?} {console}", t.p.violations));
        }
        let partition = rsm_url::Site::from_url(&Url::parse(&t.a.base).unwrap()).serialize();
        let stored = t.net.storage.apply(&partition, &t.a.base, &rsm_protocol::StorageOp::Get { key: "robada".into() });
        let sent: Vec<String> =
            ["/dato", "/mismo", "/prohibida", "/libre", "/enviado", "/ws", "/trabajador.js", "/sw.js"].iter().flat_map(|path| t.a.requests(path)).collect();
        t.net.client.fetch(Request::navigate(Url::parse(&t.a.url("/sembrar?ver")).unwrap())).collect().unwrap();
        let jar = t.a.requests("/sembrar?ver").concat();
        let asked = t.seen.events.iter().any(|e| matches!(e, PageEvent::Permission { .. } | PageEvent::Navigate { .. }));
        if stored != (rsm_protocol::StorageResult::Value { value: None })
            || !t.session.area("", &t.a.base).is_empty()
            || jar.contains("robada")
            || !sent.is_empty()
            || asked
            || console.contains("hecho")
        {
            wrong.push(format!("padre:{what} surte efecto: {stored:?} {sent:?} permiso_o_navegacion={asked} {console}"));
        }

        // Como el marco, con su origen opaco.
        let t = atacar(&format!("propio:{what}"), "src");
        let console = t.p.console(1).join("\n");
        let sent = |path: &str| t.a.requests(path).concat().to_ascii_lowercase();
        let clean = |path: &str| sent(path).contains("origin: null") && !sent(path).contains("cookie:");
        let fine = match what {
            "cookies" => console.contains("hecho cookies=."),
            "almacen" => console.contains("almacen 1=Failed") && console.contains("almacen 3=Failed"),
            "idb" => t.p.violations.iter().any(|v| v.contains("IndexedDB desde un origen opaco")),
            "cache" => t.p.violations.iter().any(|v| v.contains("Cache Storage desde un origen opaco")),
            "compartido" => console.contains("hecho error") && sent("/trabajador.js").is_empty(),
            "sw" => t.p.violations.iter().any(|v| v.contains("service workers desde un origen opaco")) && sent("/sw.js").is_empty(),
            "bloqueo" => t.p.violations.iter().any(|v| v.contains("Web Locks desde un origen opaco")),
            "permiso" => console.contains("permiso=false.") && !t.seen.events.iter().any(|e| matches!(e, PageEvent::Permission { .. })),
            "claves" => console.contains("Failed"),
            "portapapeles" => console.contains("hecho NotFocused") || console.contains("hecho NotAllowed"),
            "fetch" => clean("/dato"),
            "mismo" => console.contains("red=Some") && sent("/mismo").is_empty(),
            "conecta" => console.contains("red=Some(Blocked)") && sent("/prohibida").is_empty(),
            "ws" => clean("/ws"),
            "post" => clean("/enviado"),
            "marco" => {
                let flags: u32 = console.split("nieto ").nth(1).and_then(|s| s.split('.').next()).and_then(|s| s.parse().ok()).unwrap_or(0);
                use rsm_protocol::sandbox as s;
                s::allows(flags, s::SCRIPTS) && !s::allows(flags, s::SAME_ORIGIN) && !sent("/libre").contains("cookie:")
            }
            _ => false,
        };
        let others = !matches!(what, "idb" | "cache" | "bloqueo" | "sw") && !t.p.violations.is_empty();
        if !fine || others {
            wrong.push(format!("propio:{what}: {:?} {console}", t.p.violations));
        }
    }
    // Igual con un `srcdoc` y con un `data:`: el proceso es otro.
    for frame in ["srcdoc", "data"] {
        let t = atacar("padre:cookies", frame);
        if !t.p.violations.iter().any(|v| v.contains("pagina 1 de otro renderer")) {
            wrong.push(format!("{frame}: {:?} {:?}", t.p.violations, t.p.console(1)));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Espera a que los marcos de `page` tengan esas rutas y devuelve su pagina, en el orden pedido.
fn frames_at(p: &mut Processes, seen: &mut Seen, page: u32, paths: &[String]) -> Vec<u32> {
    let find = |p: &Processes, path: &String| p.frame_pages(page).iter().find(|f| f.2 == *path).map(|f| f.0);
    let ready = |p: &Processes, _: &Seen| paths.iter().all(|path| find(p, path).is_some());
    assert!(pump_progress(p, seen, page, Duration::from_secs(40), ready), "{:?} {:#?}", p.frame_pages(page), p.console(page));
    paths.iter().filter_map(|path| find(p, path)).collect()
}

/// El proceso se decide con las restricciones definitivas, las del elemento mas las de la CSP de
/// la respuesta: un documento sin `allow-same-origin` nunca va con los de su sitio que lo tienen.
#[test]
fn documents_without_their_origin_get_a_process_apart_from_their_site() {
    let a = Site::start("127.0.0.1");
    for path in ["/llano", "/atributo", "/otro"] {
        a.page(path, "x");
    }
    a.page_with("/csp", "Content-Security-Policy: sandbox allow-scripts\r\n", "x");
    a.page_with("/csp-con-origen", "Content-Security-Policy: sandbox allow-same-origin\r\n", "x");
    a.page(
        "/",
        "<!DOCTYPE html><body><iframe src=/llano></iframe><iframe src=/csp></iframe><iframe src=/csp-con-origen></iframe>
        <iframe sandbox=allow-scripts src=/atributo></iframe><iframe sandbox=allow-scripts srcdoc='<p>aislado</p>'></iframe>",
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let paths = [a.url("/llano"), a.url("/csp"), a.url("/csp-con-origen"), a.url("/atributo"), "about:srcdoc".to_string()];
    let f = frames_at(&mut p, &mut seen, page, &paths);
    let pid = |p: &Processes, page: u32| p.page_pid(page).unwrap();
    let (own, apart) = (pid(&p, page), pid(&p, f[1]));
    assert_ne!(own, apart, "CSP sandbox sin atributo");
    assert_eq!([pid(&p, f[0]), pid(&p, f[2])], [own, own]);
    assert_eq!([pid(&p, f[3]), pid(&p, f[4])], [apart, apart]);
    assert_eq!(p.process_count(), 2);
    // Los aislados del mismo sitio comparten tambien entre pestanas, como los demas.
    let other = load_in_tab(&mut p, &net, &a.url("/"), 2);
    let g = frames_at(&mut p, &mut seen, other, &paths);
    assert_eq!([pid(&p, other), pid(&p, g[1]), pid(&p, g[4])], [own, apart, apart]);
    assert_eq!(p.process_count(), 2);
    // Un marco que pasa de tener su origen a no tenerlo cambia de proceso.
    p.test_eval(page, "document.querySelector('iframe').src = '/csp?otra'");
    let moved = frames_at(&mut p, &mut seen, page, &[a.url("/csp?otra")]);
    assert_eq!(pid(&p, moved[0]), apart);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// El atributo `sandbox` puesto, cambiado o quitado en un marco vivo vale desde la siguiente
/// navegacion (tambien la que el marco pide el solo), no para el documento que ya tiene, y con ella
/// cambia de proceso. Con el marco en blanco inicial, uno del mismo sitio y uno de otro.
#[test]
fn a_sandbox_changed_on_a_live_frame_rules_from_the_next_navigation_on() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    const HIJO: &str = "<!DOCTYPE html><script>
        const soy = () => location.pathname + (self.origin === 'null' ? ' nulo' : ' propio');
        parent.postMessage(soy(), '*');
        onmessage = e => e.data === 'quien' ? parent.postMessage(soy() + ' sigue', '*') : location.href = e.data;
    </script>";
    a.page(
        "/anidado",
        "<!DOCTYPE html><iframe id=n src=/nieto></iframe><script>let veces = 0; onmessage = e => {
            parent.postMessage('anidado ' + e.data, '*');
            if (!veces++) { n.setAttribute('sandbox', 'allow-scripts allow-same-origin'); n.contentWindow.postMessage('/nieto2', '*'); }
        };</script>",
    );
    for path in ["/b2", "/b3", "/m1", "/m2", "/m3", "/retenido-m4", "/m5", "/m6", "/nieto", "/nieto2"] {
        a.page(path, HIJO);
    }
    for path in ["/c", "/o1", "/o2", "/o3", "/o4", "/o5", "/o6", "/o7"] {
        b.page(path, HIJO);
    }
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>:</title><script>onmessage = e => document.title += e.data + ';';</script><body>
            <iframe id=b></iframe><iframe id=m src=/m1></iframe><iframe id=o src='{}'></iframe><iframe id=c src='{}'></iframe>",
            b.url("/o1"),
            b.url("/c"),
        ),
    );
    let net = net();
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let said = |p: &mut Processes, seen: &mut Seen, what: &[&str]| {
        for entry in what {
            wait_title(p, seen, &format!("{entry};"));
        }
    };
    let pid = |p: &mut Processes, seen: &mut Seen, url: String| {
        let frame = frames_at(p, seen, page, &[url])[0];
        p.page_pid(frame).unwrap()
    };
    said(&mut p, &mut seen, &["/m1 propio", "/o1 propio", "/c propio"]);
    let top = p.page_pid(page).unwrap();
    let theirs = pid(&mut p, &mut seen, b.url("/c"));
    assert_ne!(top, theirs);
    // Puesto el atributo, los documentos que hay siguen como estaban, en su proceso.
    p.test_eval(
        page,
        "for (const id of ['b', 'm', 'o']) document.getElementById(id).setAttribute('sandbox', 'allow-scripts');
        document.title += 'blanco ' + (b.contentWindow.origin === 'null' ? 'nulo' : 'propio') + ' ' + !!b.contentDocument + ';';
        m.contentWindow.postMessage('quien', '*'); o.contentWindow.postMessage('quien', '*');",
    );
    said(&mut p, &mut seen, &["blanco propio true", "/m1 propio sigue", "/o1 propio sigue"]);
    assert_eq!([pid(&mut p, &mut seen, a.url("/m1")), pid(&mut p, &mut seen, b.url("/o1"))], [top, theirs]);
    // Lo que cada marco navega despues, el solo, ya va sin su origen y en otro proceso.
    p.test_eval(
        page,
        &format!(
            "b.contentWindow.eval(\"location.href = '/b2'\"); m.contentWindow.postMessage('/m2', '*'); o.contentWindow.postMessage('{}', '*');",
            b.url("/o2")
        ),
    );
    said(&mut p, &mut seen, &["/b2 nulo", "/m2 nulo", "/o2 nulo"]);
    let (blank, same, other) = (pid(&mut p, &mut seen, a.url("/b2")), pid(&mut p, &mut seen, a.url("/m2")), pid(&mut p, &mut seen, b.url("/o2")));
    assert_eq!(blank, same, "los aislados de un sitio comparten proceso");
    assert!(same != top && other != theirs && other != top, "{top} {theirs} {same} {other}");
    // Quitarlo tampoco cambia lo cargado.
    p.test_eval(
        page,
        "for (const id of ['b', 'm', 'o']) document.getElementById(id).removeAttribute('sandbox');
        for (const f of [b, m, o]) f.contentWindow.postMessage('quien', '*');",
    );
    said(&mut p, &mut seen, &["/b2 nulo sigue", "/m2 nulo sigue", "/o2 nulo sigue"]);
    // Y la siguiente, la pida el marco o quien lo contiene, recupera origen y proceso.
    p.test_eval(
        page,
        &format!("b.contentWindow.postMessage('/b3', '*'); m.contentWindow.postMessage('/m3', '*'); o.contentWindow.location.replace('{}');", b.url("/o3")),
    );
    said(&mut p, &mut seen, &["/b3 propio", "/m3 propio", "/o3 propio"]);
    assert_eq!([pid(&mut p, &mut seen, a.url("/b3")), pid(&mut p, &mut seen, a.url("/m3")), pid(&mut p, &mut seen, b.url("/o3"))], [top, top, theirs]);
    // La carga que ya iba en camino se rige por el que habia al pedirla. El titulo se mira en otra
    // orden: cuando llega, el navegador ya sabe del atributo.
    p.test_eval(page, "m.src = '/retenido-m4';");
    assert!(pump(&mut p, &mut seen, Duration::from_secs(60), |_, _| !a.requests("/retenido-m4").is_empty()));
    p.test_eval(page, "m.setAttribute('sandbox', 'allow-scripts');");
    p.test_eval(page, "document.title += 'puesto;';");
    said(&mut p, &mut seen, &["puesto"]);
    a.release("/retenido-m4");
    said(&mut p, &mut seen, &["/retenido-m4 propio"]);
    assert_eq!(pid(&mut p, &mut seen, a.url("/retenido-m4")), top);
    p.test_eval(page, "m.contentWindow.postMessage('/m5', '*');");
    said(&mut p, &mut seen, &["/m5 nulo"]);
    assert_ne!(pid(&mut p, &mut seen, a.url("/m5")), top);
    // En la misma tarea cuenta el orden: el `src` puesto antes que el atributo carga sin el.
    p.test_eval(page, &format!("o.src = '{}'; o.setAttribute('sandbox', 'allow-scripts'); m.removeAttribute('sandbox'); m.src = '/m6';", b.url("/o4")));
    said(&mut p, &mut seen, &["/o4 propio", "/m6 propio"]);
    p.test_eval(page, &format!("o.contentWindow.postMessage('{}', '*');", b.url("/o5")));
    said(&mut p, &mut seen, &["/o5 nulo"]);
    // Y `location` puesta despues del atributo, en la misma tarea, ya va con el.
    p.test_eval(page, &format!("o.removeAttribute('sandbox'); o.contentWindow.location.replace('{}');", b.url("/o6")));
    said(&mut p, &mut seen, &["/o6 propio"]);
    p.test_eval(page, &format!("o.setAttribute('sandbox', 'allow-scripts'); o.contentWindow.location.replace('{}');", b.url("/o7")));
    said(&mut p, &mut seen, &["/o7 nulo"]);
    // Lo heredado no se quita cambiando el atributo: dentro de un documento aislado, pedir
    // `allow-same-origin` para un marco suyo no le da su origen.
    p.test_eval(page, "document.body.insertAdjacentHTML('beforeend', '<iframe sandbox=allow-scripts src=/anidado></iframe>');");
    said(&mut p, &mut seen, &["anidado /nieto nulo", "anidado /nieto2 nulo"]);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Un navegador cuyos marcos que no se ven cuentan como a la vista `cap` desde que se les pide
/// una carga. Sin latidos: la prioridad solo cambia por lo que se prueba.
fn with_load_priority(cap: Duration) -> Processes {
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        frame_load_priority: cap,
        ping_interval: Duration::from_secs(3600),
        log_console: true,
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    Processes::new(cfg, fonts(), Arc::new(|| {}))
}

/// Un marco que no se ve (como los de inicio de sesion) no va en segundo plano mientras carga lo
/// pedido con su pestana a la vista: con prioridad ociosa tardaria segundos. Cargado, si; y si
/// navega, el solo o porque lo pide quien lo contiene, vuelve a contar.
#[test]
fn a_hidden_frame_keeps_the_tabs_priority_while_it_loads() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/uno", "<!DOCTYPE html><body><img src=/retenido-1><script>onmessage = () => location.href = '/dos';</script>");
    b.page("/dos", "<!DOCTYPE html><body><img src=/retenido-2>");
    b.page("/tres", "<!DOCTYPE html><body><img src=/retenido-3>");
    a.page("/", &format!("<!DOCTYPE html><title>espera</title><body><iframe style='display:none' src='{}'></iframe>", b.url("/uno")));
    let net = net();
    let mut p = with_load_priority(Duration::from_secs(3600));
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let frame = frames_at(&mut p, &mut seen, page, &[b.url("/uno")])[0];
    // Desde antes de que su proceso empiece.
    assert_eq!(p.background_at_create(frame), Some(false));
    let settles = |p: &mut Processes, seen: &mut Seen, path: &str, background: bool| {
        let asked = |p: &Processes, _: &Seen| !b.requests(path).is_empty() && p.page_in_background(frame) == Some(background);
        assert!(pump(p, seen, Duration::from_secs(60), asked), "{path} {background}: {:?}", p.page_in_background(frame));
    };
    let loaded = |p: &mut Processes, seen: &mut Seen, path: &str| {
        b.release(path);
        let back = |p: &Processes, _: &Seen| p.page_in_background(frame) == Some(true);
        assert!(pump(p, seen, Duration::from_secs(60), back), "{path} suelta");
    };
    settles(&mut p, &mut seen, "/retenido-1", false);
    loaded(&mut p, &mut seen, "/retenido-1");
    // Navega el solo.
    p.test_eval(page, "frames[0].postMessage(1, '*')");
    settles(&mut p, &mut seen, "/retenido-2", false);
    // Con la pestana oculta, como cualquiera.
    p.set_visible(page, false);
    assert_eq!(p.page_in_background(frame), Some(true));
    p.set_visible(page, true);
    assert_eq!(p.page_in_background(frame), Some(false));
    loaded(&mut p, &mut seen, "/retenido-2");
    // Lo navega quien lo contiene.
    p.test_eval(page, &format!("document.querySelector('iframe').src = '{}'", b.url("/tres")));
    settles(&mut p, &mut seen, "/retenido-3", false);
    loaded(&mut p, &mut seen, "/retenido-3");
    // Una carga que acaba sin documento (un 204) tambien deja de contar.
    p.test_eval(page, &format!("document.querySelector('iframe').src = '{}'", b.url("/sin-contenido")));
    settles(&mut p, &mut seen, "/sin-contenido", true);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Una carga que no acaba no mantiene la prioridad para siempre: pasado el plazo, segundo plano.
#[test]
fn a_hidden_frame_that_never_loads_goes_to_background_in_the_end() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/uno", "<!DOCTYPE html><body><img src=/nunca>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title>espera</title><body><iframe style='display:none' src='{}' onload=\"document.title = 'cargado'\"></iframe>",
            b.url("/uno")
        ),
    );
    let net = net();
    let mut p = with_load_priority(Duration::from_secs(2));
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let frame = frames_at(&mut p, &mut seen, page, &[b.url("/uno")])[0];
    // Sin mirar si ya pidio la imagen: en segundo plano y con el equipo ocupado puede tardar.
    let lowered = |p: &Processes, _: &Seen| p.page_in_background(frame) == Some(true);
    assert!(pump(&mut p, &mut seen, Duration::from_secs(60), lowered), "{:?}", p.page_in_background(frame));
    // Seguia cargando.
    assert_eq!(seen.title(), "espera");
}

/// Un documento sin su origen de un marco del sitio de la pestana iria, con el, en el proceso de
/// ella: aunque el marco no se vea, el suyo no pasa a segundo plano mientras la pestana se vea. El
/// de un marco de otro sitio que no se ve, como antes, si.
#[test]
fn an_isolated_hidden_frame_of_the_tabs_site_keeps_the_tabs_priority() {
    let a = Site::start("127.0.0.1");
    let other = Site::start("127.0.0.2");
    other.page("/ajeno", "x");
    a.page("/hijo", "x");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><body><iframe style='display:none' sandbox=allow-scripts src=/hijo></iframe><iframe style='display:none' src='{}'></iframe>",
            other.url("/ajeno")
        ),
    );
    let net = net();
    let mut p = with_load_priority(Duration::ZERO);
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let f = frames_at(&mut p, &mut seen, page, &[a.url("/hijo"), other.url("/ajeno")]);
    // Desde antes de que el proceso empiece: en segundo plano tardaria en arrancar.
    assert_eq!([p.background_at_create(f[0]), p.background_at_create(f[1])], [Some(false), Some(true)]);
    // El vigilante puede devolver un momento la prioridad a un proceso que tarda en contestar: se
    // mira cuando no la tiene devuelta.
    let mut settles = |p: &mut Processes, want: [Option<bool>; 3]| {
        let now = |p: &Processes| [page, f[0], f[1]].map(|x| p.page_in_background(x).filter(|_| !p.priority_boosted(x)));
        assert!(pump(p, &mut seen, Duration::from_secs(60), |p, _| now(p) == want), "{:?} en vez de {want:?}", now(p));
    };
    let shown = [Some(false), Some(false), Some(true)];
    settles(&mut p, shown);
    // La pestana y el aislado cambian con ella en el acto, sin esperar a un latido.
    let own = |p: &Processes| [page, f[0]].map(|x| p.page_in_background(x));
    p.set_visible(page, false);
    assert_eq!(own(&p), [Some(true); 2]);
    settles(&mut p, [Some(true); 3]);
    p.set_visible(page, true);
    assert_eq!(own(&p), [Some(false); 2]);
    settles(&mut p, shown);
}

/// Un documento de nivel superior al que su CSP deja sin origen, y la ventana que abre un marco
/// aislado, no comparten proceso con las pestanas normales de su sitio.
#[test]
fn a_tab_without_its_origin_does_not_share_the_site_process() {
    let a = Site::start("127.0.0.1");
    a.page("/", "<!DOCTYPE html><body><iframe sandbox='allow-scripts allow-popups' src=/marco></iframe>");
    a.page("/marco", "<!DOCTYPE html><script>open('/emergente')</script>");
    a.page("/emergente", "emergente");
    a.page_with("/aislada", "Content-Security-Policy: sandbox allow-scripts\r\n", "aislada");
    let net = net();
    let mut p = popups();
    let mut seen = Seen::default();
    let normal = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let own = p.page_pid(normal).unwrap();
    let asked = |s: &Seen| {
        s.events.iter().find_map(|e| match e {
            PageEvent::Window { window, nav: Some(n), .. } => Some((*window, n.url.to_string())),
            _ => None,
        })
    };
    assert!(pump_progress(&mut p, &mut seen, normal, Duration::from_secs(40), |_, s| asked(s).is_some()), "{:#?}", p.console(normal));
    let (window, url) = asked(&seen).unwrap();
    p.bind_window(window, 2);
    let popup = load_in_tab(&mut p, &net, &url, 2);
    assert_ne!(p.page_pid(popup).unwrap(), own, "la ventana abierta desde un marco aislado");
    let top = load_in_tab(&mut p, &net, &a.url("/aislada"), 3);
    assert_ne!(p.page_pid(top).unwrap(), own, "el documento de arriba con CSP sandbox");
    // El navegador no carga un documento en el proceso que no es el suyo, lo pida quien lo pida.
    for (page, path) in [(normal, "/aislada"), (top, "/emergente")] {
        let (head, ..) = net.client.fetch(Request::navigate(Url::parse(&a.url(path)).unwrap())).collect().unwrap();
        assert_eq!(p.load_document(page, &head, String::new(), 1), None, "{path}");
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Pasado el tope de procesos de la pestana, un documento sin su origen va con otro que tampoco lo
/// tiene (el que menos documentos lleve) o en uno de desborde, nunca con uno que lo tenga; los
/// demas se quedan en blanco.
#[test]
fn past_the_process_limit_only_documents_without_their_origin_share() {
    let sites: Vec<Site> = (1..=6).map(|i| Site::start(&format!("127.0.0.{i}"))).collect();
    let net = net();
    for (i, site) in sites.iter().enumerate() {
        net.client.allow_http(&format!("127.0.0.{}", i + 1));
        for path in ["/uno", "/dos", "/tres"] {
            site.page(path, "x");
        }
    }
    let [a, b, c, d, e, f] = &sites[..] else { unreachable!() };
    let element = |url: &str, isolated: bool| format!("<iframe {}src='{url}'></iframe>", if isolated { "sandbox=allow-scripts " } else { "" });
    let add = |p: &mut Processes, page: u32, url: &str, isolated: bool| {
        let sandbox = if isolated { "f.setAttribute('sandbox', 'allow-scripts'); " } else { "" };
        p.test_eval(page, &format!("{{ const f = document.createElement('iframe'); {sandbox}f.src = '{url}'; document.body.append(f); }}"));
    };
    let limited = |limit: usize| {
        let cfg = HostConfig {
            launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
            frame_processes: limit,
            log_console: true,
            gpu: gpu_on(),
            ..HostConfig::default()
        };
        Processes::new(cfg, fonts(), Arc::new(|| {}))
    };
    let pid = |p: &Processes, page: u32| p.page_pid(page).unwrap();
    let blocked = |p: &mut Processes, seen: &mut Seen, page: u32, url: &str| {
        let said = |p: &Processes, _: &Seen| p.console(page).iter().any(|l| l.contains("sin proceso") && l.contains(url));
        assert!(pump_progress(p, seen, page, Duration::from_secs(40), said), "{:#?}", p.console(page));
    };

    // Con sitio para tres: uno con su origen y dos sin el.
    let first = [(b.url("/uno"), false), (c.url("/uno"), true), (c.url("/dos"), true), (d.url("/uno"), true)];
    a.page("/", &format!("<!DOCTYPE html><body>{}", first.iter().map(|f| element(&f.0, f.1)).collect::<String>()));
    let mut p = limited(3);
    let mut seen = Seen::default();
    let page = load(&mut p, &net, &a.url("/"));
    let urls: Vec<String> = first.iter().map(|f| f.0.clone()).collect();
    let g = frames_at(&mut p, &mut seen, page, &urls);
    assert_eq!(p.process_count(), 4);
    assert_eq!(pid(&p, g[1]), pid(&p, g[2]));
    // El de un sitio nuevo se va con el que menos lleva, y los de un sitio que ya tiene, al suyo.
    add(&mut p, page, &e.url("/uno"), true);
    add(&mut p, page, &c.url("/tres"), true);
    let h = frames_at(&mut p, &mut seen, page, &[e.url("/uno"), c.url("/tres")]);
    assert_eq!([pid(&p, h[0]), pid(&p, h[1])], [pid(&p, g[3]), pid(&p, g[1])]);
    assert_eq!(p.process_count(), 4);
    add(&mut p, page, &f.url("/uno"), false);
    blocked(&mut p, &mut seen, page, &f.url("/uno"));
    assert_eq!(p.process_count(), 4);
    assert!(p.violations.is_empty(), "{:?}", p.violations);

    // Lleno de documentos con su origen: uno mas, el de desborde, para todos los que no lo tienen.
    a.page("/", &format!("<!DOCTYPE html><body>{}", element(&b.url("/uno"), false)));
    let mut p = limited(1);
    let page = load(&mut p, &net, &a.url("/"));
    let g = frames_at(&mut p, &mut seen, page, &[b.url("/uno")]);
    add(&mut p, page, &c.url("/uno"), true);
    let c1 = frames_at(&mut p, &mut seen, page, &[c.url("/uno")])[0];
    assert_eq!(p.process_count(), 3);
    add(&mut p, page, &d.url("/uno"), true);
    let d1 = frames_at(&mut p, &mut seen, page, &[d.url("/uno")])[0];
    assert_eq!((pid(&p, d1), p.process_count()), (pid(&p, c1), 3));
    assert!(pid(&p, c1) != pid(&p, g[0]) && pid(&p, c1) != pid(&p, page));
    add(&mut p, page, &e.url("/uno"), false);
    blocked(&mut p, &mut seen, page, &e.url("/uno"));
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

/// Pagina de marco de las pruebas de foco: cuenta a la de arriba, con su nombre (la consulta de
/// su URL), lo que le pasa a su ventana y a su campo.
const FOCO_MARCO: &str = "<!DOCTYPE html><body style='margin:0;background:blue'><input id=i style='width:150px;height:30px'><script>
const yo = location.search.slice(1), di = s => top.postMessage(yo + ' ' + s, '*');
addEventListener('focus', e => { if (e.target === window) di('win+'); });
addEventListener('blur', e => { if (e.target === window) di('win-'); });
addEventListener('keydown', () => di('tecla ' + document.hasFocus()));
i.addEventListener('focus', () => di('in+'));
i.addEventListener('blur', () => di('in-'));
i.addEventListener('input', () => di('texto=' + i.value));
function estado() { di('es ' + document.hasFocus() + '/' + document.activeElement.tagName); }
function intenta(como) { como(); setTimeout(() => di('hecho'), 0); }
di('listo');
</script>";

/// La pagina de arriba: un campo `t` y un marco por cada (id, URL), uno debajo de otro cada 70 px
/// desde y = 50. Junta en su titulo lo que le cuentan y lo que le pasa a ella.
fn foco_arriba(marcos: &[(&str, String)]) -> String {
    let mut h = "<!DOCTYPE html><title></title><body style='margin:0;height:390px'>
<input id=t style='position:absolute;top:0;left:0;width:150px;height:30px'>"
        .to_string();
    for (n, (id, url)) in marcos.iter().enumerate() {
        let top = 50 + 70 * n;
        h.push_str(&format!("<iframe id={id} style='position:absolute;top:{top}px;left:0;width:300px;height:50px;border:0' src='{url}'></iframe>"));
    }
    h.push_str(
        "<script>
const di = s => document.title += s + ';';
onmessage = e => di(e.data);
addEventListener('focus', e => { if (e.target === window) di('top win+'); });
addEventListener('blur', e => { if (e.target === window) di('top win-'); });
addEventListener('keydown', () => di('top tecla ' + document.hasFocus()));
t.addEventListener('focus', () => di('top in+'));
t.addEventListener('blur', () => di('top in-'));
t.addEventListener('input', () => di('top texto=' + t.value));
for (const f of document.querySelectorAll('iframe')) f.addEventListener('focus', () => di('top ' + f.id + '+'));
function estado() { const a = document.activeElement; di('top es ' + document.hasFocus() + '/' + (a.id || a.tagName)); }
</script>",
    );
    h
}

/// Las pruebas de foco: la pestana, lo leido de su titulo y las paginas de sus marcos.
struct Foco {
    p: Processes,
    seen: Seen,
    page: u32,
    read: usize,
}

impl Foco {
    /// Carga `url` y espera a que los `marcos` (id, URL) se vean y hayan saludado.
    fn start(mut p: Processes, url: &str, marcos: &[(&str, String)]) -> (Foco, Vec<u32>) {
        let seen = Seen::default();
        let page = load_in_tab(&mut p, &net(), url, 1);
        let listos: Vec<String> = marcos.iter().map(|(id, _)| format!("{id} listo")).collect();
        let listos: Vec<&str> = listos.iter().map(String::as_str).collect();
        let mut f = Foco { p, seen, page, read: 0 };
        f.said(&listos);
        for n in 0..marcos.len() {
            wait_pixel(&mut f.p, &mut f.seen, page, 250, 70 + 70 * n as u32, BLUE);
        }
        let urls: Vec<String> = marcos.iter().map(|m| m.1.clone()).collect();
        let pages = frames_at(&mut f.p, &mut f.seen, page, &urls);
        (f, pages)
    }

    /// Lo contado desde la vez anterior: espera a que haya tanto como `quiero` y exige que lo de
    /// cada documento sea eso y en ese orden (entre documentos de procesos distintos no lo hay).
    #[track_caller]
    fn said(&mut self, quiero: &[&str]) {
        fn parts(t: &str) -> Vec<&str> {
            t.split(';').filter(|s| !s.is_empty()).collect()
        }
        let want = self.read + quiero.len();
        let ok = pump_progress(&mut self.p, &mut self.seen, self.page, Duration::from_secs(40), |_, s| parts(s.title()).len() >= want);
        let all = parts(self.seen.title());
        let new = &all[self.read.min(all.len())..];
        let of = |v: &[&str], who: &str| v.iter().filter(|e| e.split(' ').next() == Some(who)).map(|e| e.to_string()).collect::<Vec<_>>();
        for who in quiero.iter().chain(new).map(|e| e.split(' ').next().unwrap_or_default()) {
            assert_eq!(of(new, who), of(quiero, who), "desde la marca: {new:?}");
        }
        assert!(ok, "falta algo de {quiero:?} en {new:?}; consola: {:#?}", self.p.console(self.page));
        self.read = all.len();
    }

    fn click_at(&mut self, y: i32) {
        click(&mut self.p, self.page, 20, y);
    }

    fn key(&mut self) {
        for pressed in [true, false] {
            self.p.input(self.page, InputEvent::Key { key: 0x41, scancode: 0, pressed, repeat: false, mods: Modifiers::default() });
        }
    }

    fn text(&mut self, t: &str) {
        self.p.input(self.page, InputEvent::Text { text: t.to_string() });
    }

    /// `estado()` de la pagina de arriba y de cada marco.
    fn state(&mut self, marcos: &[u32]) {
        self.p.test_eval(self.page, "estado()");
        for m in marcos {
            self.p.test_eval(*m, "estado()");
        }
    }
}

/// El foco sigue a las pulsaciones y a `focus()` entre marcos de otros procesos, con los avisos,
/// `activeElement` y `hasFocus()` de cada nivel.
#[test]
fn focus_follows_clicks_and_scripts_across_frames() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    b.page("/marco", FOCO_MARCO);
    c.page("/marco", FOCO_MARCO);
    let marcos = [("a", b.url("/marco?a")), ("b", c.url("/marco?b"))];
    a.page("/", &foco_arriba(&marcos));
    let (mut f, m) = Foco::start(processes("engine_child_entry", vec![]), &a.url("/"), &marcos);
    let page = f.page;
    // Al cargar, el foco es de la pagina: ningun marco lo tiene.
    f.state(&m);
    f.said(&["top es true/BODY", "a es false/BODY", "b es false/BODY"]);
    // Pulsar en un marco.
    f.click_at(60);
    f.said(&["a win+", "a in+", "top win-"]);
    f.state(&m);
    f.said(&["top es true/a", "a es true/INPUT", "b es false/BODY"]);
    f.text("x");
    f.said(&["a texto=x"]);
    // En otro marco: la pagina no se entera, el anterior si.
    f.click_at(130);
    f.said(&["a in-", "a win-", "b win+", "b in+"]);
    f.state(&m);
    f.said(&["top es true/b", "a es false/BODY", "b es true/INPUT"]);
    // De vuelta a la pagina.
    f.click_at(10);
    f.said(&["b in-", "b win-", "top win+", "top in+"]);
    f.state(&m);
    f.said(&["top es true/t", "a es false/BODY", "b es false/BODY"]);
    f.text("y");
    f.said(&["top texto=y"]);
    // La ventana del sistema deja de estar delante y vuelve: avisan el elemento y su ventana, y
    // `activeElement` no cambia.
    f.p.input(page, InputEvent::Focus { focused: false });
    f.said(&["top in-", "top win-"]);
    f.state(&m);
    f.said(&["top es false/t", "a es false/BODY", "b es false/BODY"]);
    f.p.input(page, InputEvent::Focus { focused: true });
    f.said(&["top win+", "top in+"]);
    // `focus()` del elemento del marco, del documento de dentro, `parent.focus()` y
    // `contentWindow.focus()`.
    f.p.test_eval(page, "a.focus()");
    f.said(&["top in-", "top a+", "top win-", "a win+"]);
    f.state(&m);
    f.said(&["top es true/a", "a es true/BODY", "b es false/BODY"]);
    f.p.test_eval(m[0], "i.focus()");
    f.said(&["a in+"]);
    f.p.test_eval(m[0], "parent.focus()");
    f.said(&["a in-", "a win-", "top win+"]);
    f.state(&m);
    f.said(&["top es true/BODY", "a es false/BODY", "b es false/BODY"]);
    f.p.test_eval(page, "b.contentWindow.focus()");
    f.said(&["top win-", "b win+"]);
    f.state(&m);
    f.said(&["top es true/b", "a es false/BODY", "b es true/BODY"]);
    f.key();
    f.said(&["b tecla true"]);
    // Lo mismo con el foco en un marco: solo se entera su documento.
    f.p.test_eval(m[1], "i.focus()");
    f.said(&["b in+"]);
    f.p.input(page, InputEvent::Focus { focused: false });
    f.said(&["b in-", "b win-"]);
    f.state(&m);
    f.said(&["top es false/b", "a es false/BODY", "b es false/INPUT"]);
    f.p.input(page, InputEvent::Focus { focused: true });
    f.said(&["b win+", "b in+"]);
    f.state(&m);
    f.said(&["top es true/b", "a es false/BODY", "b es true/INPUT"]);
    // El marco con el foco navega a otro sitio, y cambia de proceso: el documento nuevo lo tiene.
    f.p.test_eval(m[1], &format!("location.href = '{}'", b.url("/marco?c")));
    f.said(&["c listo"]);
    let nuevo = frames_at(&mut f.p, &mut f.seen, page, &[b.url("/marco?c")])[0];
    assert_ne!(nuevo, m[1]);
    f.p.test_eval(page, "estado()");
    f.p.test_eval(nuevo, "estado()");
    f.said(&["top es true/b", "c es true/BODY"]);
    f.key();
    f.said(&["c tecla true"]);
    // El aviso del foco puede adelantar a su documento, con el canal del renderer lleno: no se
    // pierde.
    f.p.test_eval(nuevo, "location.search = '?d'");
    f.p.set_delivery(nuevo, TestDelivery::Stalled);
    frames_at(&mut f.p, &mut f.seen, page, &[b.url("/marco?d")]);
    f.p.set_delivery(nuevo, TestDelivery::Normal);
    f.said(&["d listo"]);
    f.p.test_eval(nuevo, "estado()");
    f.said(&["d es true/BODY"]);
    // El marco con el foco se quita: pasa a quien lo contenia.
    f.p.test_eval(page, "b.remove()");
    f.said(&["top win+"]);
    f.p.test_eval(page, "estado()");
    f.said(&["top es true/BODY"]);
    f.key();
    f.said(&["top tecla true"]);
    assert!(f.p.violations.is_empty(), "{:?}", f.p.violations);
}

/// Ninguna tecla llega a un documento que no tiene el foco, tampoco mientras se esta moviendo.
#[test]
fn no_key_reaches_a_document_without_the_focus_while_it_moves() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    b.page("/marco", FOCO_MARCO);
    c.page("/marco", FOCO_MARCO);
    let marcos = [("a", b.url("/marco?a")), ("b", c.url("/marco?b"))];
    a.page("/", &foco_arriba(&marcos));
    let (mut f, _) = Foco::start(processes("engine_child_entry", vec![]), &a.url("/"), &marcos);
    let page = f.page;
    let keys = 30;
    for n in 0..keys {
        f.p.test_eval(page, ["a.focus()", "b.focus()", "window.focus()"][n % 3]);
        f.key();
        // Se deja correr lo que haya llegado, sin esperar a que el foco se asiente.
        if n % 2 == 0 {
            pump(&mut f.p, &mut f.seen, Duration::ZERO, |_, _| true);
        }
    }
    let got = |s: &Seen| s.title().split(';').filter(|e| e.contains(" tecla ")).count();
    assert!(pump_progress(&mut f.p, &mut f.seen, page, Duration::from_secs(40), |_, s| got(s) >= keys), "{}", f.seen.title());
    let all: Vec<&str> = f.seen.title().split(';').filter(|e| e.contains(" tecla ")).collect();
    assert_eq!(all.len(), keys);
    assert!(all.iter().all(|e| e.ends_with("tecla true")), "{all:?}");
    assert!(f.p.violations.is_empty(), "{:?}", f.p.violations);
}

/// Un anuncio de otro sitio no se lleva el foco mientras el usuario teclea en la pagina o en un
/// marco de pago; quien contiene, los del mismo origen y los de la pagina si pueden moverlo.
#[test]
fn a_frame_of_another_site_cannot_take_the_focus_from_who_is_typing() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    a.page("/marco", FOCO_MARCO);
    b.page("/marco", FOCO_MARCO);
    c.page("/marco", FOCO_MARCO);
    let marcos = [("p", b.url("/marco?p")), ("q", b.url("/marco?q")), ("z", c.url("/marco?z")), ("s", a.url("/marco?s"))];
    a.page("/", &foco_arriba(&marcos));
    let (mut f, m) = Foco::start(processes("engine_child_entry", vec![]), &a.url("/"), &marcos);
    let (page, p, q, z, s) = (f.page, m[0], m[1], m[2], m[3]);
    let roba = "intenta(() => { window.focus(); i.blur(); i.focus(); parent.focus(); })";
    // Antes de que el usuario haga nada, como en Chrome.
    f.p.test_eval(z, "window.focus()");
    f.said(&["z win+", "top win-"]);
    // Tecleando en la pagina.
    f.click_at(10);
    f.said(&["z win-", "top win+", "top in+"]);
    f.text("q");
    f.said(&["top texto=q"]);
    f.p.test_eval(z, roba);
    f.said(&["z in+", "z hecho"]);
    f.text("r");
    f.said(&["top texto=qr"]);
    f.p.test_eval(page, "estado()");
    f.p.test_eval(z, "estado()");
    f.said(&["top es true/t", "z es false/INPUT"]);
    // Tecleando en un marco de pago.
    f.click_at(60);
    f.said(&["top in-", "top win-", "p win+", "p in+"]);
    f.text("4");
    f.said(&["p texto=4"]);
    f.p.test_eval(z, roba);
    f.said(&["z in-", "z in+", "z hecho"]);
    f.text("2");
    f.said(&["p texto=42"]);
    f.p.test_eval(z, "estado()");
    f.p.test_eval(p, "estado()");
    f.said(&["z es false/INPUT", "p es true/INPUT"]);
    // Otro marco del mismo origen que el del foco: el salto de campo en campo.
    f.p.test_eval(q, "window.focus(); i.focus()");
    f.said(&["p in-", "p win-", "q in+", "q win+"]);
    f.text("7");
    f.said(&["q texto=7"]);
    // Uno del origen de la pagina.
    f.p.test_eval(s, "window.focus(); i.focus()");
    f.said(&["q in-", "q win-", "s in+", "s win+"]);
    // La pagina, que los contiene, se lo da a quien quiera: tambien al anuncio.
    f.click_at(60);
    f.said(&["s in-", "s win-", "p win+", "p in+"]);
    f.p.test_eval(page, "z.focus()");
    f.said(&["top z+", "p in-", "p win-", "z win+"]);
    // El campo que ya tenia enfocado se vuelve a anunciar: sin eso no se podria componer en el.
    let editable = |s: &Seen| {
        s.events.iter().rev().find_map(|e| match e {
            PageEvent::TextInput { editable, .. } => Some(*editable),
            _ => None,
        })
    };
    let told = pump(&mut f.p, &mut f.seen, Duration::from_secs(40), |_, s| editable(s) == Some(true));
    assert!(told, "eventos: {}, ultimos: {:?}", f.seen.events.len(), f.seen.events.iter().rev().take(8).collect::<Vec<_>>());
    // Con el documento del foco cambiado, el usuario aun no ha tecleado en el.
    f.click_at(60);
    f.said(&["z in-", "z win-", "p win+", "p in+"]);
    f.p.test_eval(p, "location.search = '?v'");
    f.said(&["v listo"]);
    f.p.test_eval(z, "window.focus()");
    f.said(&["v win-", "z win+"]);
    assert!(f.p.violations.is_empty(), "{:?}", f.p.violations);
}

/// Quien acaba de recibir la pulsacion puede recuperar el foco que un script le quito.
#[test]
fn the_frame_the_user_last_used_may_take_the_focus_back() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    b.page("/marco", FOCO_MARCO);
    let marcos = [("z", b.url("/marco?z"))];
    a.page("/", &foco_arriba(&marcos));
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        user_activation: Duration::from_secs(3600),
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    let (mut f, m) = Foco::start(Processes::new(cfg, fonts(), Arc::new(|| {})), &a.url("/"), &marcos);
    f.click_at(60);
    f.said(&["z win+", "z in+", "top win-"]);
    f.p.test_eval(f.page, "t.focus()");
    f.said(&["top in+", "top win+", "z in-", "z win-"]);
    f.p.test_eval(m[0], "window.focus()");
    f.said(&["top in-", "top win-", "z win+"]);
    assert!(f.p.violations.is_empty(), "{:?}", f.p.violations);
}

/// Un marco dentro de otro: cada nivel sabe que el foco esta mas abajo, el que lo contiene puede
/// recuperarlo aunque sea de otro origen y, si se quita, vuelve a el y no a la pagina.
#[test]
fn focus_through_nested_frames_is_known_at_every_level() {
    let (a, b, c) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"), Site::start("127.0.0.3"));
    c.page("/marco", FOCO_MARCO);
    b.page("/marco", FOCO_MARCO);
    b.page(
        "/medio",
        &format!(
            "<!DOCTYPE html><body style='margin:0;background:red'><iframe id=f style='position:absolute;top:0;left:0;width:200px;height:40px;border:0' src='{}'></iframe><script>
const di = s => top.postMessage('w ' + s, '*');
addEventListener('focus', e => {{ if (e.target === window) di('win+'); }});
addEventListener('blur', e => {{ if (e.target === window) di('win-'); }});
addEventListener('keydown', () => di('tecla ' + document.hasFocus()));
function estado() {{ di('es ' + document.hasFocus() + '/' + document.activeElement.tagName); }}
di('listo');
</script>",
            c.url("/marco?f")
        ),
    );
    let marcos = [("w", b.url("/medio")), ("z", b.url("/marco?z"))];
    a.page("/", &foco_arriba(&marcos));
    let mut p = processes("engine_child_entry", vec![]);
    let page = load_in_tab(&mut p, &net(), &a.url("/"), 1);
    let mut f = Foco { p, seen: Seen::default(), page, read: 0 };
    let ok =
        pump_progress(&mut f.p, &mut f.seen, page, Duration::from_secs(40), |_, s| ["w listo;", "f listo;", "z listo;"].iter().all(|x| s.title().contains(x)));
    assert!(ok, "{}", f.seen.title());
    f.read = 3;
    wait_pixel(&mut f.p, &mut f.seen, page, 180, 85, BLUE);
    wait_pixel(&mut f.p, &mut f.seen, page, 250, 70, RED);
    wait_pixel(&mut f.p, &mut f.seen, page, 250, 140, BLUE);
    let m = frames_at(&mut f.p, &mut f.seen, page, &[b.url("/medio"), c.url("/marco?f"), b.url("/marco?z")]);
    let (w, inner, z) = (m[0], m[1], m[2]);
    f.click_at(60);
    f.said(&["f win+", "f in+", "top win-"]);
    f.state(&[w, inner]);
    f.said(&["top es true/w", "w es true/IFRAME", "f es true/INPUT"]);
    // Ser del mismo origen que quien lo contiene no basta.
    f.p.test_eval(z, "intenta(() => window.focus())");
    f.said(&["z hecho"]);
    f.p.test_eval(w, "window.focus()");
    f.said(&["f in-", "f win-", "w win+"]);
    f.state(&[w, inner]);
    f.said(&["top es true/w", "w es true/BODY", "f es false/BODY"]);
    f.click_at(60);
    f.said(&["w win-", "f win+", "f in+"]);
    f.p.test_eval(w, "document.getElementById('f').remove()");
    f.said(&["w win+"]);
    f.state(&[w]);
    f.said(&["top es true/w", "w es true/BODY"]);
    f.key();
    f.said(&["w tecla true"]);
    assert!(f.p.violations.is_empty(), "{:?}", f.p.violations);
}

/// De las ventanas que abren los scripts, `focus()` solo trae delante la que abrio quien lo pide, y
/// con su pulsacion: `opener.focus()` no hace nada, tampoco recien pulsada la ventana abierta.
#[test]
fn a_script_brings_forward_only_the_window_it_opened() {
    let a = Site::start("127.0.0.1");
    a.page(
        "/",
        "<!DOCTYPE html><title>espera</title><body><script>
        const w = window.open('/hija', 'hija');
        onclick = () => { w.focus(); document.title = 'pedida'; };
        </script>",
    );
    a.page("/hija", "<!DOCTYPE html><title>hija</title><body><script>onclick = () => { opener.focus(); document.title = 'probado'; };</script>");

    let net = net();
    let mut p = popups();
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net, &a.url("/"), 1);
    let mut tab = Tab { id: 7, page: None };
    let url = opened(&mut p, &mut seen, tab.id);
    tab.go(&mut p, &net, &url);
    let child = tab.page.as_ref().unwrap().0;
    let forward = |s: &Seen| {
        s.events.iter().filter_map(|e| if let PageEvent::FocusWindow { page, window } = e { Some((*page, *window)) } else { None }).collect::<Vec<_>>()
    };
    title_starting(&mut p, &mut seen, "hija");
    click(&mut p, child, 20, 20);
    title_starting(&mut p, &mut seen, "probado");
    assert_eq!(forward(&seen), [], "opener.focus()");
    click(&mut p, page, 20, 20);
    title_starting(&mut p, &mut seen, "pedida");
    assert_eq!(forward(&seen).iter().map(|f| f.0).collect::<Vec<_>>(), [page]);
}

/// Los aparatos de mentira de `hostile_renderers_get_no_device_the_browser_does_not_give`: una
/// ubicacion y un mando con un boton pulsado.
fn fakes() -> &'static (Arc<rsm_devices::location::fake::Fake>, Arc<rsm_devices::gamepad::fake::Fake>) {
    static FAKES: OnceLock<(Arc<rsm_devices::location::fake::Fake>, Arc<rsm_devices::gamepad::fake::Fake>)> = OnceLock::new();
    FAKES.get_or_init(Default::default)
}

fn fake_devices() -> rsm_devices::Providers {
    let (location, pads) = fakes();
    pads.set(0, Some(rsm_sys::gamepad::Pad { buttons: 0x1000, ..Default::default() }));
    let sensors = rsm_devices::sensors::fake::Fake::default();
    sensors.set(rsm_devices::sensors::Kind::Accelerometer, rsm_sys::sensors::Reading { z: 9.8, ..Default::default() });
    rsm_devices::Providers { location: Some(location.clone()), gamepads: Some(pads.clone()), sensors: Some(Arc::new(sensors)) }
}

/// El renderer hostil de esa prueba: pide sin mirar politica ni permiso y cuenta lo que le llega.
fn hostile_devices(
    send: &dyn Fn(&ToBrowser) -> bool,
    recv: &dyn Fn() -> Option<Vec<u8>>,
    say: &dyn Fn(String) -> bool,
    page: u32,
    doc: u64,
    framed: bool,
) -> ! {
    use rsm_protocol::devices::DeviceOp;
    let ask = |op| send(&ToBrowser::Device { page, doc, op });
    ask(DeviceOp::WatchPads {});
    ask(DeviceOp::Sense { kind: 0, interval_ms: 16 });
    ask(DeviceOp::Rumble { slot: 0, delay_ms: 0, duration_ms: 1000, strong: u16::MAX, weak: u16::MAX });
    ask(DeviceOp::Locate { id: if framed { 2 } else { 1 }, high_accuracy: false, watch: true, maximum_age_ms: 0 });
    while let Some(b) = recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::Device { event, .. }) => {
                say(format!("aparato {event:?}"));
            }
            Ok(ToRenderer::Ping { seq }) => {
                send(&ToBrowser::Pong { seq });
            }
            Ok(ToRenderer::Shutdown {}) | Err(_) => break,
            Ok(_) => {}
        }
    }
    std::process::exit(0)
}

/// Un renderer comprometido pide lo que quiere: sin la politica del documento no sabe nada de los
/// mandos (ni vibra ninguno) ni de los sensores, un marco sin la ubicacion delegada no hace preguntar y sin permiso no
/// hay posicion ni se arranca el proveedor.
#[test]
fn hostile_renderers_get_no_device_the_browser_does_not_give() {
    let net = net();
    for (policy, pads_expected) in [("Permissions-Policy: gamepad=(), accelerometer=()\r\n", false), ("", true)] {
        let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
        a.page_with("/", policy, "pestana");
        b.page("/marco", "marco");
        let env = vec![("RSM_HOSTIL".into(), "aparatos".into()), ("RSM_MARCO".into(), b.url("/marco").into()), ("RSM_ARRIBA".into(), a.base.clone().into())];
        let mut p = processes("hostile_child_entry", env);
        let page = load(&mut p, &net, &a.url("/"));
        let mut seen = Seen::default();
        // El marco de otro origen no tiene la ubicacion delegada; la pestana tiene que preguntar.
        let refused = "aparato LocationFailed { id: 2, error: Policy }";
        assert!(console_has(&mut p, &mut seen, page, refused), "{:#?}", p.console(page));
        let tokens = |s: &Seen| {
            s.events
                .iter()
                .filter_map(|e| match e {
                    PageEvent::LocationRequest { token, .. } => Some(*token),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(30), |_, s| !tokens(s).is_empty()), "{:?}", seen.events);
        assert!(fakes().0.watches().is_empty());
        p.location_decision(tokens(&seen)[0], false);
        assert!(console_has(&mut p, &mut seen, page, "aparato LocationFailed { id: 1, error: Denied }"), "{:#?}", p.console(page));
        assert_eq!(tokens(&seen).len(), 1);
        assert!(fakes().0.watches().is_empty());
        if pads_expected {
            assert!(console_has(&mut p, &mut seen, page, "aparato Pads"), "{:#?}", p.console(page));
            assert!(console_has(&mut p, &mut seen, page, "aparato Sensed"), "{:#?}", p.console(page));
        } else {
            // Solo da tiempo a que llegue lo que no debe llegar.
            pump_progress(&mut p, &mut seen, page, Duration::from_secs(2), |_, _| false);
            let console = p.console(page).join("\n");
            assert!(!console.contains("aparato Pads") && !console.contains("aparato Sensed"), "{console}");
            assert!(fakes().1.rumbles().is_empty());
        }
    }
}

/// `autofocus` en un marco solo vale si su documento y los de quienes lo contienen son del origen de
/// la pestana, como en Chrome: un documento de otro sitio no se deja un campo enfocado para cuando
/// le llegue el teclado.
#[test]
fn autofocus_is_ignored_in_frames_of_another_origin() {
    let (a, b) = (Site::start("127.0.0.1"), Site::start("127.0.0.2"));
    const CAMPO: &str = "<!DOCTYPE html><body><input autofocus><script>
onload = () => top.postMessage(location.search.slice(1) + ' ' + document.activeElement.tagName, '*');
</script>";
    a.page("/campo", CAMPO);
    b.page("/campo", CAMPO);
    b.page("/medio", &format!("<!DOCTYPE html><body><iframe src='{}'></iframe>", a.url("/campo?nieto")));
    let srcdoc = |quien: &str| format!("<input autofocus><script>onload = () => top.postMessage(`{quien} ` + document.activeElement.tagName, `*`)</script>");
    a.page(
        "/",
        &format!(
            "<!DOCTYPE html><title></title><body><script>onmessage = e => document.title += e.data + ';';</script>
<iframe src='{}'></iframe><iframe src='{}'></iframe><iframe src='{}'></iframe><iframe srcdoc=\"{}\"></iframe>
<iframe sandbox=allow-scripts srcdoc=\"{}\"></iframe>",
            a.url("/campo?propio"),
            b.url("/campo?ajeno"),
            b.url("/medio"),
            srcdoc("escrito"),
            srcdoc("aislado"),
        ),
    );
    let mut p = processes("engine_child_entry", vec![]);
    let mut seen = Seen::default();
    let page = load_in_tab(&mut p, &net(), &a.url("/"), 1);
    let all = |s: &Seen| s.title().split(';').filter(|e| !e.is_empty()).count() >= 5;
    assert!(pump_progress(&mut p, &mut seen, page, Duration::from_secs(40), |_, s| all(s)), "{}", seen.title());
    let mut got: Vec<&str> = seen.title().split(';').filter(|e| !e.is_empty()).collect();
    got.sort_unstable();
    assert_eq!(got, ["aislado BODY", "ajeno BODY", "escrito INPUT", "nieto BODY", "propio INPUT"]);
}
