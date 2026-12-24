//! Lo que llega al servidor cuando una pagina envia un `FormData` o un formulario `multipart`,
//! byte a byte, con renderers de verdad.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{InputEvent, Modifiers};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageNavigation, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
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

/// Peticion recibida: ruta, `Content-Type` y cuerpo.
type Posts = Arc<Mutex<Vec<(String, String, Vec<u8>)>>>;

fn server(page: String) -> (u16, Posts) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let posts: Posts = Arc::default();
    let kept = posts.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (posts, page) = (kept.clone(), page.clone());
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                let head_end = loop {
                    if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break at + 4;
                    }
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
                let header =
                    |name: &str| head.lines().filter_map(|l| l.split_once(':')).find(|h| h.0.eq_ignore_ascii_case(name)).map(|h| h.1.trim().to_string());
                let length: usize = header("content-length").and_then(|v| v.parse().ok()).unwrap_or(0);
                while buf.len() < head_end + length {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                let body = if head.starts_with("POST ") {
                    posts.lock().unwrap().push((path, header("content-type").unwrap_or_default(), buf[head_end..].to_vec()));
                    "ok"
                } else {
                    &page
                };
                let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
                let _ = s.write_all(out.as_bytes()).and_then(|_| s.write_all(body.as_bytes()));
            });
        }
    });
    (port, posts)
}

/// Todos los valores de byte, tres veces.
fn todos() -> Vec<u8> {
    (0..768).map(|i| i as u8).collect()
}

enum Part<'a> {
    Text(&'a str, &'a str),
    File(&'a str, &'a str, &'a str, Vec<u8>),
}

fn multipart(content_type: &str, parts: &[Part]) -> Vec<u8> {
    let boundary = content_type.strip_prefix("multipart/form-data; boundary=").unwrap_or_else(|| panic!("tipo: {content_type}"));
    let mut out = Vec::new();
    for p in parts {
        match p {
            Part::Text(name, value) => out.extend(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}").bytes()),
            Part::File(name, file, ty, bytes) => {
                out.extend(
                    format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"; filename=\"{file}\"\r\nContent-Type: {ty}\r\n\r\n").bytes(),
                );
                out.extend(bytes);
            }
        }
        out.extend(b"\r\n");
    }
    out.extend(format!("--{boundary}--\r\n").bytes());
    out
}

fn check(what: &str, content_type: &str, body: &[u8], parts: &[Part]) {
    let want = multipart(content_type, parts);
    assert!(body == want, "{what}:\n{}\n--- se esperaba ---\n{}", String::from_utf8_lossy(body), String::from_utf8_lossy(&want));
}

/// Lo que lleva `forma()` de la pagina.
fn forma() -> Vec<Part<'static>> {
    vec![
        // Un `Blob` sin nombre se llama `blob`.
        Part::File("foto", "blob", "image/png", todos()),
        Part::File("voz", "nota %221%22.webm", "audio/webm", todos()),
        // El nombre de un archivo se escapa sin tocar sus saltos; sin tipo, `octet-stream`.
        Part::File("doc", "a\u{f1}%0D%0Ab.txt", "application/octet-stream", todos()),
        // Vacio solo lo que de verdad lo esta.
        Part::File("vacio", "blob", "application/octet-stream", Vec::new()),
        // El nombre y el valor de un campo llevan los saltos como CRLF.
        Part::Text("texto%0D%0Alargo", "a\r\nb"),
    ]
}

const PAGE: &str = r#"<!DOCTYPE html><meta charset=utf-8><title>espera</title><body>
<form id=f method=post enctype=multipart/form-data action=/formulario><input name=a value=1><input type=file name=f><button id=b>ok</button></form>
<form id=g method=post enctype=multipart/form-data action=/grande><input name=a value=1></form>
<form id=e method=post enctype=multipart/form-data action=/intro><input id=t name=t value=x></form>
<script>
const todos = new Uint8Array(768);
for (let i = 0; i < 768; i++) todos[i] = i & 255;
const forma = () => {
  const fd = new FormData();
  fd.append('foto', new Blob([todos], { type: 'image/png' }));
  fd.append('voz', new Blob([todos], { type: 'audio/webm' }), 'nota "1".webm');
  fd.append('doc', new File([todos], 'a\u00f1\r\nb.txt'));
  fd.append('vacio', new Blob([]));
  fd.append('texto\nlargo', 'a\nb');
  return fd;
};
f.addEventListener('formdata', e => {
  let again;
  try { new FormData(f); again = 'sin error'; } catch (x) { again = x.name; }
  console.log([e.constructor.name, e.bubbles, e.cancelable, e.formData.get('a'), e.formData.get('f').name === '', e.formData.get('f').size, again].join());
  e.formData.set('a', '2');
  e.formData.append('g', new Blob([todos], { type: 'image/png' }), 'g.png');
});
g.onformdata = e => e.formData.append('g', new Blob([new Uint8Array(5 << 20)]), 'g.bin');
document.getElementById('e').onformdata = e => e.formData.append('h', new Blob(['intro'], { type: 'text/plain' }), 'h.txt');
(async () => {
  await fetch('/fetch', { method: 'POST', body: forma() });
  await new Promise(r => { const x = new XMLHttpRequest(); x.open('POST', '/xhr'); x.onload = r; x.send(forma()); });
  await fetch(new Request('/request', { method: 'POST', body: forma() }));
  const res = new Response(forma());
  await fetch('/response', { method: 'POST', body: await res.arrayBuffer(), headers: { 'Content-Type': res.headers.get('content-type') } });
  console.log('beacon ' + navigator.sendBeacon('/beacon', forma()));
  g.requestSubmit();
  f.requestSubmit(b);
  t.focus();
  document.title = 'listo';
})().catch(e => console.log('error ' + e));
</script>"#;

#[test]
fn form_data_and_multipart_forms_send_every_byte() {
    let (port, posts) = server(PAGE.to_string());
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
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let options = PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true };
    let page = p.create_page(options).unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);

    let mut sent: Vec<PageNavigation> = Vec::new();
    let mut enter = false;
    let end = Instant::now() + Duration::from_secs(60);
    loop {
        p.wait(Duration::from_millis(20));
        let mut out = Vec::new();
        p.poll(&mut out);
        for e in out {
            match e {
                PageEvent::Navigate { nav, .. } => sent.push(*nav),
                // La pagina ya enfoco el campo: Intro envia su formulario.
                PageEvent::Title { title, .. } if title == "listo" && !enter => {
                    enter = true;
                    for pressed in [true, false] {
                        p.input(page, InputEvent::Key { key: 13, scancode: 28, pressed, repeat: false, mods: Modifiers::default() });
                    }
                }
                _ => {}
            }
        }
        // El aviso del `beacon` no espera a su respuesta: tambien se le espera aqui.
        if sent.len() >= 2 && posts.lock().unwrap().len() >= 5 {
            break;
        }
        assert!(Instant::now() < end, "{:?}\n{:?}", p.console(page), posts.lock().unwrap().iter().map(|x| &x.0).collect::<Vec<_>>());
    }
    let console = p.console(page).join("\n");

    let posts = posts.lock().unwrap();
    for path in ["/fetch", "/xhr", "/request", "/response", "/beacon"] {
        let (_, content_type, body) = posts.iter().find(|x| x.0 == path).unwrap_or_else(|| panic!("{path} no llego: {console}"));
        check(path, content_type, body, &forma());
    }
    assert!(console.contains("beacon true"), "{console}");
    assert!(console.contains("FormDataEvent,true,false,1,true,0,InvalidStateError"), "{console}");
    // El envio que no cabe en el canal no sale a medias ni vacio.
    let paths: Vec<&str> = sent.iter().map(|n| n.url.path()).collect();
    assert_eq!(paths, ["/formulario", "/intro"], "{console}");
    let form = &sent[0];
    check(
        "formulario",
        form.content_type.as_deref().unwrap(),
        form.body.as_ref().unwrap().in_memory().unwrap(),
        &[Part::Text("a", "2"), Part::File("f", "", "application/octet-stream", Vec::new()), Part::File("g", "g.png", "image/png", todos())],
    );
    let implicit = &sent[1];
    assert!(implicit.user_gesture, "Intro es un gesto del usuario");
    check(
        "Intro",
        implicit.content_type.as_deref().unwrap(),
        implicit.body.as_ref().unwrap().in_memory().unwrap(),
        &[Part::Text("t", "x"), Part::File("h", "h.txt", "text/plain", b"intro".to_vec())],
    );
}
