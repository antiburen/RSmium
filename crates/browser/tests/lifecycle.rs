//! Eventos de salida de extremo a extremo: el navegador entero, con el renderer real en su sandbox
//! y dos sitios (127.0.0.1 y 127.0.0.2). Cada documento anota en orden lo que recibe y lo envia
//! con `sendBeacon` desde `unload`: las pruebas esperan a que lleguen esas balizas (no a un
//! plazo) y comparan su contenido.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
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

/// Cabecera (y cuerpo, que se descarta) de una peticion.
fn read_request(s: &mut TcpStream) -> Option<String> {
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
    let head = String::from_utf8_lossy(&buf).into_owned();
    let len = head
        .lines()
        .find_map(|l| l.split_once(':').filter(|(n, _)| n.eq_ignore_ascii_case("content-length")).and_then(|(_, v)| v.trim().parse::<usize>().ok()));
    if let Some(n) = len {
        let mut body = vec![0u8; n.min(1 << 20)];
        s.read_exact(&mut body).ok()?;
    }
    Some(head)
}

/// Lo que anota cada documento y envia al irse. `hostil`: un oyente de `pagehide` que no termina.
const RECORDER: &str = r#"<script>
const who = new URLSearchParams(location.search).get('who') || 'top';
const s = [];
const note = e => s.push(e.type + '-' + e.persisted + '-' + document.visibilityState);
addEventListener('pagehide', note);
addEventListener('beforeunload', note);
document.addEventListener('visibilitychange', note);
addEventListener('pageshow', e => { if (e.persisted) document.title = 'vuelta ' + s.join(','); });
</script>"#;

const UNLOAD: &str = r#"<script>
addEventListener('unload', e => { note(e); navigator.sendBeacon('/log?who=' + who + '&seq=' + s.join(','), 'x'); });
</script>"#;

/// Dos servidores (uno por sitio) con un registro comun de las balizas, en orden de llegada.
struct Sites {
    a: u16,
    b: u16,
    log: Arc<Mutex<Vec<String>>>,
}

fn sites() -> Sites {
    let log = Arc::new(Mutex::new(Vec::new()));
    let la = TcpListener::bind("127.0.0.1:0").unwrap();
    let lb = TcpListener::bind("127.0.0.2:0").unwrap();
    let (a, b) = (la.local_addr().unwrap().port(), lb.local_addr().unwrap().port());
    for l in [la, lb] {
        let log = log.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let log = log.clone();
                std::thread::spawn(move || serve(&mut s, b, &log));
            }
        });
    }
    Sites { a, b, log }
}

fn serve(s: &mut TcpStream, b: u16, log: &Mutex<Vec<String>>) {
    while let Some(head) = read_request(s) {
        let path = head.split(' ').nth(1).unwrap_or("/").to_string();
        let (route, query) = path.split_once('?').unwrap_or((&path, ""));
        let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
        let body = match route {
            "/log" => {
                log.lock().unwrap().push(format!("{} {}", param("who"), param("seq")));
                String::new()
            }
            "/cuenta" => log.lock().unwrap().len().to_string(),
            // `marcos=1`: uno del mismo sitio y otro del otro; `hostil=1`: `pagehide` no termina.
            "/top" => {
                let frames = if param("marcos") == "1" {
                    format!("<iframe src='/hijo?who=mismo'></iframe><iframe src='http://127.0.0.2:{b}/hijo?who=otro'></iframe>")
                } else {
                    String::new()
                };
                let hostile = if param("hostil") == "1" { "<script>addEventListener('pagehide', () => { for (;;) {} });</script>" } else { "" };
                let unload = if param("unload") == "0" { "" } else { UNLOAD };
                format!("<!doctype html><title>cargando</title>{RECORDER}{unload}{hostile}{frames}<script>onload = () => document.title = 'listo';</script>")
            }
            // Al dejar de verse arma un temporizador.
            "/oculta" => "<!doctype html><script>document.addEventListener('visibilitychange', () => { if (document.hidden) setTimeout(() => fetch('/log?who=oculta&seq=temporizador'), 0); }); onload = () => document.title = 'listo';</script>".into(),
            "/tema" => "<!doctype html><script>matchMedia('(prefers-color-scheme: dark)').addEventListener('change', () => setTimeout(() => document.title = 'oscura', 0)); onload = () => document.title = 'listo';</script>".into(),
            "/hijo" => format!("<!doctype html>{RECORDER}{UNLOAD}"),
            // Espera a que lleguen `n` balizas en total.
            "/fin" => format!(
                "<!doctype html><title>fin</title><script>(async () => {{ for (;;) {{ const n = await (await fetch('/cuenta')).text(); if (+n >= {}) break; await new Promise(r => setTimeout(r, 20)); }} document.title = 'hecho'; }})();</script>",
                param("n").parse::<u32>().unwrap_or(0)
            ),
            _ => String::new(),
        };
        let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if s.write_all(out.as_bytes()).is_err() {
            return;
        }
    }
}

/// Ejecuta el guion en un perfil nuevo y devuelve los titulos que anoto.
fn run(name: &str, script: &str) -> Vec<String> {
    let (code, titles, log) = run_to_the_end(name, script);
    assert_eq!(code, 0, "{log}");
    titles
}

/// Como [`run`], pero devuelve tambien con lo que sale la aplicacion y su `prueba.log`.
fn run_to_the_end(name: &str, script: &str) -> (i32, Vec<String>, String) {
    let dir: PathBuf = std::env::temp_dir().join(format!("rsmium-ciclo-{name}-{}", std::process::id()));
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
    let code = rsmium::app::run(opts, std::time::Instant::now());
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    (code, titles, log)
}

/// Un paso del guion que agota su espera es un fallo y no se ejecuta nada de lo que viene
/// despues; con `quiza` delante se anota y se sigue.
#[test]
fn an_exhausted_wait_fails_the_script_unless_it_was_expected() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Nadie abre un dialogo ni pone ese titulo: las esperas se agotan con cualquier carga.
    for wait in ["esperar_dialogo 1", "esperar_titulo nunca 1", "esperar_descargas 1 1"] {
        let (code, titles, log) = run_to_the_end("agotada", &format!("{wait}\ntitulo titulos.txt\nsalir\n"));
        assert_eq!(code, rsmium::testmode::EXIT_WAIT_EXHAUSTED, "{wait}: {log}");
        assert!(titles.is_empty(), "{wait}: el guion siguio: {titles:?}");
        assert!(log.starts_with(&format!("plazo agotado: {wait}: ")), "{log}");
        let (code, titles, log) = run_to_the_end("esperada", &format!("quiza {wait}\ntitulo titulos.txt\nsalir\n"));
        assert_eq!(code, 0, "{wait}: {log}");
        assert_eq!(titles.len(), 1, "{wait}: el guion no siguio: {log}");
        assert!(log.starts_with(&format!("plazo agotado (esperado): quiza {wait}: ")), "{log}");
    }
}

/// Una navegacion que deja la pagina y sus marcos: cada documento recibe `beforeunload` (sin
/// dialogo, porque no hubo activacion; como Chrome, que lo envia a todo documento con oyente),
/// `pagehide` (sin `persisted`), `visibilitychange` a `hidden` y `unload`, en ese orden. Sus balizas de `unload` llegan aunque su renderer ya no tenga
/// paginas. `cross`: el destino es del otro sitio (otro proceso para el documento de arriba).
fn leave_with_frames(cross: bool) {
    let s = sites();
    let (a, b) = (s.a, s.b);
    let dest = if cross { format!("http://127.0.0.2:{b}/fin?n=3") } else { format!("http://127.0.0.1:{a}/fin?n=3") };
    // Los plazos solo son topes contra cuelgues de la prueba.
    let script = format!(
        "navegar http://127.0.0.1:{a}/top?marcos=1\nesperar_carga\nesperar_titulo listo 120\n\
         navegar {dest}\nesperar_carga\nesperar_titulo hecho 120\ntitulo titulos.txt\nsalir\n"
    );
    let titles = run(if cross { "otro" } else { "mismo" }, &script);
    assert_eq!(titles, ["hecho"], "balizas: {:?}", s.log.lock().unwrap());
    let mut log = s.log.lock().unwrap().clone();
    log.sort();
    let seq = "beforeunload-undefined-visible,pagehide-false-visible,visibilitychange-undefined-hidden,unload-undefined-hidden";
    assert_eq!(log, [format!("mismo {seq}"), format!("otro {seq}"), format!("top {seq}")]);
}

#[test]
fn leaving_for_another_site_unloads_the_page_and_its_frames_in_order() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    leave_with_frames(true);
}

#[test]
fn leaving_within_the_site_unloads_the_page_and_its_frames_in_order() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    leave_with_frames(false);
}

/// Cache de ida y vuelta: `beforeunload`, `pagehide` con `persisted` y despues `visibilitychange`; al volver,
/// el mismo documento (con lo que anoto) vuelve a ser visible y recibe `pageshow` con
/// `persisted`.
#[test]
fn back_forward_cache_hides_in_order() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let (a, b) = (s.a, s.b);
    let script = format!(
        "navegar http://127.0.0.1:{a}/top?unload=0\nesperar_carga\nesperar_titulo listo 120\n\
         navegar http://127.0.0.2:{b}/fin?n=0\nesperar_carga\nesperar_titulo hecho 120\nesperar_cache 1 120\n\
         orden volver\nesperar_titulo vuelta 120\ntitulo titulos.txt\nsalir\n"
    );
    let titles = run("cache", &script);
    assert_eq!(titles, ["vuelta beforeunload-undefined-visible,pagehide-true-visible,visibilitychange-undefined-hidden,visibilitychange-undefined-visible"]);
}

/// Un oyente de salida que no termina no retiene al usuario: la pagina siguiente (del mismo
/// sitio, asi que del mismo renderer) carga, y los marcos reciben lo suyo.
#[test]
fn an_endless_unload_handler_does_not_hold_the_navigation() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let script = format!(
        "navegar http://127.0.0.1:{a}/top?marcos=1&hostil=1\nesperar_carga\nesperar_titulo listo 120\n\
         navegar http://127.0.0.1:{a}/fin?n=2\nesperar_carga\nesperar_titulo hecho 120\ntitulo titulos.txt\nsalir\n"
    );
    let titles = run("hostil", &script);
    assert_eq!(titles, ["hecho"]);
    let mut log = s.log.lock().unwrap().clone();
    log.sort();
    let seq = "beforeunload-undefined-visible,pagehide-false-visible,visibilitychange-undefined-hidden,unload-undefined-hidden";
    assert_eq!(log, [format!("mismo {seq}"), format!("otro {seq}")]);
}

/// Un temporizador que pide un suceso que llega sin mas compania (la pagina deja de verse,
/// cambia el tema) se cumple: el renderer no se queda dormido
/// hasta que le llegue otra cosa.
#[test]
fn a_hidden_page_runs_the_timer_its_visibility_listener_sets() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let (a, b) = (s.a, s.b);
    // La pagina que espera la baliza es del otro sitio: otro proceso, que no despierta a este.
    let script = format!(
        "navegar http://127.0.0.1:{a}/oculta\nesperar_carga\nesperar_titulo listo 120\n\
         tecla ctrl+t\nnavegar http://127.0.0.2:{b}/fin?n=1\nesperar_carga\nesperar_titulo hecho 60\ntitulo titulos.txt\nsalir\n"
    );
    let titles = run("oculta", &script);
    assert_eq!(titles, ["hecho"]);
    assert_eq!(*s.log.lock().unwrap(), ["oculta temporizador"]);
}

#[test]
fn a_theme_change_runs_the_timer_its_listener_sets() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let script = format!(
        "tema claro\nnavegar http://127.0.0.1:{a}/tema\nesperar_carga\nesperar_titulo listo 120\n\
         tema oscuro\nesperar_titulo oscura 60\ntitulo titulos.txt\nsalir\n"
    );
    assert_eq!(run("tema", &script), ["oscura"]);
}
