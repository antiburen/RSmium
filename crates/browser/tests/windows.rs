//! Lo que una pagina hace con sus marcos y con las ventanas que abre, de extremo a extremo con el
//! navegador entero y el renderer en su sandbox. Lo que ven los scripts se sabe por lo que piden
//! despues al servidor.
//!
//! Servidores solo en 127.0.0.1 y 127.0.0.2.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};

#[test]
fn engine_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::renderer::child_main(rsmium::renderer::ENGINE);
    }
}

#[test]
fn media_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::media::child_entry();
    }
}

#[test]
fn gpu_child_entry() {
    if sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn args(entry: &str) -> Vec<std::ffi::OsString> {
    [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()
}

fn read_head(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) => buf.push(b[0]),
            _ => return None,
        }
        if buf.len() > 65536 {
            return None;
        }
    }
    Some(String::from_utf8_lossy(&buf).into_owned())
}

/// `dio(...)` deja en el registro del servidor `/dio/a/b/...`.
const DIO: &str = "const dio = (...x) => fetch('/dio/' + x.map(v => encodeURIComponent(String(v))).join('/'), { keepalive: true });";

struct Sites {
    port: u16,
    /// Las rutas pedidas, por orden, con su `Referer` en `/ref`.
    log: Arc<Mutex<Vec<String>>>,
}

impl Sites {
    /// Lo que dieron los scripts, sin `/dio/`, sin `%xx`.
    fn answers(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().filter_map(|p| p.strip_prefix("/dio/").map(decode)).collect()
    }

    fn requests(&self, path: &str) -> Vec<String> {
        self.log.lock().unwrap().iter().filter(|p| p.split(' ').next() == Some(path)).cloned().collect()
    }
}

fn decode(s: &str) -> String {
    let b = s.as_bytes();
    let (mut out, mut i) = (Vec::new(), 0);
    while i < b.len() {
        let hex = (b[i] == b'%').then(|| b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())).flatten();
        out.push(hex.unwrap_or(b[i]));
        i += if hex.is_some() { 3 } else { 1 };
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Un enlace o boton que llena la ventana, para pulsarlo en cualquier sitio.
const BIG: &str = "<style>#go{position:fixed;left:0;top:0;width:100%;height:100%}</style>";

/// El documento de cada ruta y sus cabeceras de mas. `a` y `b` son los dos origenes.
fn page(path: &str, a: &str, b: &str) -> (String, &'static str) {
    let (name, query) = path.split_once('?').unwrap_or((path, ""));
    let body = match name {
        // Marcos: `src = src`, `location.assign` en el del mismo origen y la `location` ajena.
        "/marcos" => format!(
            r#"<!doctype html><title>cargando</title><body>
<iframe id=f src="/hijo"></iframe><iframe id=g src="{b}/hijo?ajeno"></iframe>
<script>{DIO}
const f = document.getElementById('f'), g = document.getElementById('g');
onload = () => {{
  let n = 0;
  f.onload = () => {{
    n++;
    if (n === 1) {{ f.contentWindow.location.assign('/hijo?asignado'); return; }}
    if (n === 2) {{ f.contentWindow.location.replace('/hijo?sustituido'); return; }}
    let texto, llamada;
    try {{ texto = String(g.contentWindow.location); }} catch (e) {{ texto = e.name; }}
    try {{ llamada = location.toString.call(g.contentWindow.location); }} catch (e) {{ llamada = e.name; }}
    dio('ajena', texto, llamada).then(() => document.title = 'listo');
  }};
  f.src = f.src;
}};
</script>"#
        ),
        "/hijo" => format!("<!doctype html><script>{DIO} dio('hijo', location.search.slice(1));</script>"),
        // Una navegacion de la pagina lleva el referente que diga su politica.
        "/politica" => r#"<!doctype html><title>politica</title><meta name=referrer content=origin><script>location = '/ref?1';</script>"#.into(),
        "/ref" => format!(
            r#"<!doctype html><title>cargando</title>{BIG}<a id=go rel=noreferrer href="/ref?2">seguir</a>
<script>{DIO} dio('referente', location.search.slice(1), document.referrer).then(() => document.title = 'ref' + location.search.slice(1));</script>"#
        ),
        _ => "<!doctype html><title>nada</title>".into(),
    };
    let _ = (a, query);
    (body, "")
}

/// El mismo contenido en 127.0.0.1 y 127.0.0.2 (dos sitios), en el mismo puerto.
fn sites() -> Sites {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = first.local_addr().unwrap().port();
    let second = TcpListener::bind(("127.0.0.2", port)).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    let (a, b) = (format!("http://127.0.0.1:{port}"), format!("http://127.0.0.2:{port}"));
    for l in [first, second] {
        let (log, a, b) = (log.clone(), a.clone(), b.clone());
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let (log, a, b) = (log.clone(), a.clone(), b.clone());
                std::thread::spawn(move || {
                    while let Some(head) = read_head(&mut s) {
                        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let referrer = head.lines().filter_map(|l| l.split_once(':')).find(|h| h.0.eq_ignore_ascii_case("referer"));
                        let entry = if path.starts_with("/ref") { format!("{path} {}", referrer.map_or("-", |h| h.1.trim())) } else { path.clone() };
                        log.lock().unwrap().push(entry);
                        let (page, more) = page(&path, &a, &b);
                        let out = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\n{more}Content-Length: {}\r\n\r\n",
                            page.len()
                        );
                        if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    Sites { port, log }
}

/// Ejecuta el navegador con `script`; devuelve sus informes y el registro.
fn run(tag: &str, script: &str) -> String {
    let dir = std::env::temp_dir().join(format!("rsmium-ventanas-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        urls: vec!["rsm://ajustes/".into()],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let report = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!log.contains("no aparecio") && !log.contains("no llego"), "{log}");
    format!("{report}{log}")
}

fn open(port: u16, path: &str, title: &str) -> String {
    format!("navegar http://127.0.0.1:{port}{path}\nesperar_carga\nesperar_titulo {title} 120\n")
}

/// `iframe.src = iframe.src` vuelve a cargar, `location.assign` y `replace` siguen en un marco del
/// mismo origen, la `location` de uno ajeno no se deja convertir a texto y una navegacion de la
/// pagina manda el referente que diga su politica (o la del enlace).
#[test]
fn frames_reload_and_navigations_carry_their_referrer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/marcos", "listo"),
        format!("navegar http://127.0.0.1:{}/politica\nesperar_titulo ref1 120\n", s.port),
        "clic 200 300\nesperar_titulo ref2 120\nsalir\n".into(),
    ]
    .concat();
    let log = run("marcos", &script);
    let origin = format!("http://127.0.0.1:{}", s.port);
    assert_eq!(s.requests("/hijo").len(), 2, "{log}");
    assert_eq!(s.requests("/hijo?asignado").len(), 1, "{log}");
    assert_eq!(s.requests("/hijo?sustituido").len(), 1, "{log}");
    assert_eq!(s.requests("/ref?1"), [format!("/ref?1 {origin}/")], "{log}");
    assert_eq!(s.requests("/ref?2"), ["/ref?2 -"], "{log}");
    let answers: Vec<String> = s.answers().into_iter().filter(|a| !a.starts_with("hijo/")).collect();
    assert_eq!(answers, ["ajena/SecurityError/SecurityError".to_string(), format!("referente/1/{origin}/"), "referente/2/".to_string()], "{log}");
}
