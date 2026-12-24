//! Cuerpos que no caben en un mensaje: lo que una pagina envia llega entero al servidor, con
//! renderers de verdad.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageNavigation, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

const MB: usize = 1 << 20;

fn checksum(sum: u64, data: &[u8]) -> u64 {
    data.iter().fold(sum, |s, &b| s.wrapping_mul(31).wrapping_add(u64::from(b)))
}

/// Lo que dice el servidor de `n` MiB del patron de la pagina.
fn expected(n: usize) -> String {
    let piece: Vec<u8> = (0..MB).map(|i| (i * 31 + 7) as u8).collect();
    let sum = (0..n).fold(0, |s, _| checksum(s, &piece));
    format!("{} {sum}", n * MB)
}

#[derive(Default)]
struct Seen {
    /// Metodo y ruta de cada peticion al segundo origen.
    other: Mutex<Vec<String>>,
    /// La pagina ya abandono su envio.
    aborted: AtomicBool,
    /// De la subida abandonada: bytes recibidos y anunciados.
    cut: Mutex<Option<(usize, usize)>>,
}

fn head(s: &mut TcpStream) -> Option<(String, usize, Vec<u8>)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 4096];
    let end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match s.read(&mut b) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    };
    let text = String::from_utf8_lossy(&buf[..end]).into_owned();
    let length =
        text.lines().filter_map(|l| l.split_once(':')).find(|h| h.0.eq_ignore_ascii_case("content-length")).and_then(|h| h.1.trim().parse().ok()).unwrap_or(0);
    Some((text, length, buf.split_off(end)))
}

fn answer(s: &mut TcpStream, status: &str, extra: &str, body: &str) {
    let out = format!("HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n", body.len());
    let _ = s.write_all(out.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
}

/// Lee lo que quede del cuerpo (hasta `length`), sumandolo.
fn drain(s: &mut TcpStream, length: usize, first: &[u8], slow: bool) -> (usize, u64) {
    let (mut got, mut sum) = (first.len(), checksum(0, first));
    let mut b = vec![0u8; 64 << 10];
    let mut reads = 0;
    while got < length {
        match s.read(&mut b) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                sum = checksum(sum, &b[..n]);
                got += n;
            }
        }
        reads += 1;
        if slow && reads % 4 == 0 {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    (got, sum)
}

fn serve(mut s: TcpStream, page: &str, seen: &Seen, second: bool) {
    let Some((head, length, first)) = head(&mut s) else { return };
    let mut words = head.split_whitespace();
    let (method, path) = (words.next().unwrap_or(""), words.next().unwrap_or("/"));
    if second {
        seen.other.lock().unwrap().push(format!("{method} {path}"));
        // Sin CORS: ni el preflight pasa.
        return answer(&mut s, "200 OK", "", "no");
    }
    match (method, path) {
        ("POST", "/suma" | "/lento") => {
            let (got, sum) = drain(&mut s, length, &first, path == "/lento");
            answer(&mut s, "200 OK", "", &format!("{got} {sum}"));
        }
        // Redirige sin haber leido mas que el principio.
        ("POST", "/mitad") => {
            answer(&mut s, "307 Temporary Redirect", "Location: /suma\r\n", "");
            drain(&mut s, length, &first, false);
        }
        // No sigue leyendo hasta que la pagina ha abandonado el envio.
        ("POST", "/aborta") => {
            while !seen.aborted.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(10));
            }
            let (got, _) = drain(&mut s, length, &first, false);
            *seen.cut.lock().unwrap() = Some((got, length));
        }
        ("GET", "/abortado") => {
            seen.aborted.store(true, Ordering::Release);
            answer(&mut s, "200 OK", "", "ok");
        }
        _ => answer(&mut s, "200 OK", "", page),
    }
}

fn server(page: Arc<String>, seen: Arc<Seen>, second: bool) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(s) = s else { continue };
            let (page, seen) = (page.clone(), seen.clone());
            std::thread::spawn(move || serve(s, &page, &seen, second));
        }
    });
    port
}

const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8><title>subidas</title><body>
<form id=f method=post enctype=multipart/form-data action=/formulario></form>
<script>
const MB = 1 << 20;
const piece = new Uint8Array(MB);
for (let i = 0; i < MB; i++) piece[i] = (i * 31 + 7) & 255;
const body = n => new Blob(Array(n).fill(piece));
async function send(path, n) {
  // Lo que la pagina se queda parada: la llamada, y el mayor hueco entre tareas mientras sale.
  const data = body(n);
  let last = performance.now(), gap = 0;
  const beat = setInterval(() => { const now = performance.now(); gap = Math.max(gap, now - last); last = now; }, 5);
  const t = performance.now();
  const p = fetch(path, { method: 'POST', body: data });
  const call = performance.now() - t;
  const r = await p;
  console.log(`fin ${path} ${n} ${await r.text()}`);
  clearInterval(beat);
  console.log(`bloqueo de ${n} MB: llamada ${call.toFixed(0)} ms, mayor hueco ${gap.toFixed(0)} ms`);
}
const watch = (x, log) => {
  for (const type of ['loadstart', 'progress', 'load', 'error', 'abort', 'loadend']) {
    x.upload.addEventListener(type, e => log(type, e.loaded, e.total));
    if (type !== 'progress') x.addEventListener(type, () => log('xhr-' + type));
  }
};
// Los eventos, sin los `progress` intermedios, y si alguno retrocedio.
function xhr(url, n, during) {
  return new Promise(done => {
    const x = new XMLHttpRequest();
    const events = [];
    let steps = 0, last = 0, back = false;
    watch(x, (type, loaded, total) => {
      if (type === 'progress') { steps++; back ||= loaded < last; last = loaded; during && during(x, loaded, total); return; }
      events.push(total === undefined ? type : `${type}:${loaded}/${total}`);
      if (type === 'xhr-loadend') done(`${events.join(' ')} | pasos ${steps > 1} atras ${back} | ${x.status} ${x.responseText}`);
    });
    x.open('POST', url);
    x.send(body(n));
  });
}
const inWorker = `
  const piece = new Uint8Array(1 << 20);
  for (let i = 0; i < piece.length; i++) piece[i] = (i * 31 + 7) & 255;
  onmessage = e => {
    const x = new XMLHttpRequest(), events = [];
    for (const type of ['loadstart', 'load', 'loadend']) x.upload.addEventListener(type, v => events.push(type + ':' + v.loaded));
    x.onloadend = () => postMessage(events.join(' ') + ' | ' + x.responseText);
    x.open('POST', e.data);
    x.send(new Blob(Array(5).fill(piece)));
  };`;
(async () => {
  for (const n of [5, 50, 100, 200]) await send('/suma', n);
  await send('/lento', 8);
  await send('/mitad', 5);
  console.log('xhr ' + await xhr('/suma', 20));
  let aborted = false;
  console.log('abortado ' + await xhr('/aborta', 20, x => { if (!aborted) { aborted = true; x.abort(); fetch('/abortado'); } }));
  console.log('ajeno ' + await xhr('http://127.0.0.1:PUERTO2/suma', 2));
  const w = new Worker(URL.createObjectURL(new Blob([inWorker])));
  console.log('worker ' + await new Promise(r => { w.onmessage = e => r(e.data); w.postMessage(location.origin + '/suma'); }));
  f.onformdata = e => e.formData.append('g', body(5), 'g.bin');
  f.requestSubmit();
  console.log('hecho');
})().catch(e => console.log('error ' + e));
</script>"#;

#[test]
fn large_bodies_reach_the_server_whole() {
    let seen: Arc<Seen> = Arc::default();
    let other = server(Arc::new(String::new()), seen.clone(), true);
    let port = server(Arc::new(PAGE.replace("PUERTO2", &other.to_string())), seen.clone(), false);
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: ["engine_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect(),
        // Un renderer que tarda con la maquina cargada no deja de contestar.
        freeze_timeout: Duration::from_secs(120),
        media: rsmium::host::media::MediaConfig { null_audio: true, ..Default::default() },
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, Arc::new(FontShare::system()), Arc::new(|| {}));
    let url = format!("http://127.0.0.1:{port}/");
    let (head, content, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let options = PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options).unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &content));
    p.document_end(page, doc, None);

    let mut form: Option<PageNavigation> = None;
    // El tope solo corta un cuelgue.
    let end = Instant::now() + Duration::from_secs(600);
    let mut printed = 0;
    loop {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            match e {
                PageEvent::Navigate { nav, .. } => form = Some(*nav),
                PageEvent::Gone { reason, .. } => panic!("renderer perdido: {reason:?}\n{:?}", p.console(page)),
                _ => {}
            }
        }
        for line in p.console(page).iter().skip(printed) {
            println!("{line}");
            printed += 1;
        }
        if form.is_some() && p.console(page).iter().any(|l| l.contains("hecho")) && seen.cut.lock().unwrap().is_some() {
            break;
        }
        assert!(!p.console(page).iter().any(|l| l.contains("error TypeError")), "{:?}", p.console(page));
        assert!(Instant::now() < end, "{:?}", p.console(page));
    }
    assert!(p.violations.is_empty(), "{:?}", p.violations);
    let console = p.console(page).join("\n");
    let has = |text: String| assert!(console.contains(&text), "falta «{text}»:\n{console}");
    for n in [5, 50, 100, 200] {
        has(format!("fin /suma {n} {}", expected(n)));
    }
    has(format!("fin /lento 8 {}", expected(8)));
    has(format!("fin /mitad 5 {}", expected(5)));
    let n = 20 * MB;
    has(format!("xhr xhr-loadstart loadstart:0/{n} load:{n}/{n} loadend:{n}/{n} xhr-load xhr-loadend | pasos true atras false | 200 {}", expected(20)));
    has(format!("abortado xhr-loadstart loadstart:0/{n} abort:0/0 loadend:0/0 xhr-abort xhr-loadend | "));
    let (got, length) = seen.cut.lock().unwrap().unwrap();
    assert!(length == n && got < length, "{got} de {length}");
    // Quien escucha la subida obliga al preflight: sin permiso, el cuerpo no sale.
    let two = 2 * MB;
    has(format!("ajeno xhr-loadstart loadstart:0/{two} error:0/0 loadend:0/0 xhr-error xhr-loadend | pasos false atras false | 0 "));
    assert_eq!(*seen.other.lock().unwrap(), ["OPTIONS /suma"]);
    let five = 5 * MB;
    has(format!("worker loadstart:0 load:{five} loadend:{five} | {}", expected(5)));

    let form = form.unwrap();
    let body = form.body.as_ref().unwrap().in_memory().unwrap();
    let piece: Vec<u8> = (0..MB).map(|i| (i * 31 + 7) as u8).collect();
    let start = body.windows(4).position(|w| w == b"\r\n\r\n").unwrap() + 4;
    assert!(body.len() > start + five && body[start..start + five].chunks(MB).all(|c| c == piece), "el formulario no llego entero: {}", body.len());
}
