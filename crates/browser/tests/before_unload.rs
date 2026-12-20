//! `beforeunload` de lo que hace el usuario (barra de direcciones, atras, recargar, cerrar), de
//! extremo a extremo con el navegador entero y dos sitios (127.0.0.1 y 127.0.0.2). El dialogo de
//! salida no se pinta en el modo de prueba: lo contesta el guion (`salida`), que anota cuantos
//! hubo (`salidas`). Todo se espera por llegada (titulos, dialogos), no por plazos.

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

/// Oyentes de `beforeunload` de cada pagina de prueba. Todos avisan con una baliza.
fn handler(mode: &str) -> &'static str {
    match mode {
        // Pide confirmar.
        "pd" => "addEventListener('beforeunload', e => { b(); e.preventDefault(); });",
        // Escucha sin pedir nada.
        "nada" => "addEventListener('beforeunload', e => { b(); });",
        // Pide confirmar y no termina nunca.
        "bucle" => "addEventListener('beforeunload', e => { b(); e.preventDefault(); for (;;) {} });",
        // Pide confirmar e intenta lo que no puede: dialogos, ventanas y navegar.
        "hostil" => "addEventListener('beforeunload', e => { b(); e.preventDefault(); alert('x'); window.open('/abierta'); location.href = '/desvio'; });",
        _ => "",
    }
}

/// Dos servidores (uno por sitio) con un registro comun de lo que se pide.
struct Sites {
    a: u16,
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
    Sites { a, log }
}

fn serve(s: &mut TcpStream, b: u16, log: &Mutex<Vec<String>>) {
    while let Some(head) = read_request(s) {
        let path = head.split(' ').nth(1).unwrap_or("/").to_string();
        let (route, query) = path.split_once('?').unwrap_or((&path, ""));
        let param = |k: &str| query.split('&').find_map(|kv| kv.strip_prefix(k)?.strip_prefix('=')).unwrap_or("").to_string();
        if route != "/favicon.ico" && route != "/cuenta" {
            log.lock().unwrap().push(path.clone());
        }
        let body = match route {
            // `mode`: su oyente; `marco`: el de un marco debajo (`otro=1`: de otro sitio;
            // `aislado=1`: con `sandbox` sin `allow-modals`).
            "/bu" => {
                let who = if param("who").is_empty() { "top".to_string() } else { param("who") };
                let frame = match param("marco").as_str() {
                    "" => String::new(),
                    m => {
                        let host = if param("otro") == "1" { format!("http://127.0.0.2:{b}") } else { String::new() };
                        let sandbox = if param("aislado") == "1" { " sandbox='allow-scripts'" } else { "" };
                        format!(
                            "<iframe{sandbox} src='{host}/bu?mode={m}&who=marco' style='position:absolute;left:0;top:150px;width:900px;height:300px;border:0'></iframe>"
                        )
                    }
                };
                format!(
                    "<!doctype html><title>cargando</title><body style='margin:0'><div style='height:150px'>arriba</div>{frame}<script>\
                     function b() {{ navigator.sendBeacon('/log?who={who}', 'x'); }}\n{}\nonload = () => document.title = 'listo';</script>",
                    handler(&param("mode"))
                )
            }
            // `n`: el titulo `fin` espera a que hayan llegado `n` balizas (sin plazos).
            "/fin" => match param("n").parse::<u32>().unwrap_or(0) {
                0 => "<!doctype html><title>fin</title><p>fin".to_string(),
                n => format!(
                    "<!doctype html><title>esperando</title><script>(async () => {{ for (;;) {{ const c = await (await fetch('/cuenta')).text(); if (+c >= {n}) break; await new Promise(r => setTimeout(r, 20)); }} document.title = 'fin'; }})();</script>"
                ),
            },
            "/cuenta" => log.lock().unwrap().iter().filter(|l| l.starts_with("/log")).count().to_string(),
            _ => String::new(),
        };
        let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        if s.write_all(out.as_bytes()).is_err() {
            return;
        }
    }
}

/// Ejecuta el guion en un perfil nuevo; devuelve las lineas que anoto en `res.txt`.
fn run(name: &str, script: &str) -> Vec<String> {
    let dir: PathBuf = std::env::temp_dir().join(format!("rsmium-salida-{name}-{}", std::process::id()));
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
    let out = std::fs::read_to_string(dir.join("res.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let _ = std::fs::remove_dir_all(&dir);
    out
}

// Un clic arriba (en la pagina) y otro abajo (en su marco), en DIP de la ventana.
const CLICK_TOP: &str = "clic 450 150";
const CLICK_FRAME: &str = "clic 450 400";

/// Sin activacion del usuario, la pagina no consigue el dialogo (aunque su oyente corre).
#[test]
fn without_activation_there_is_no_dialog() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let script = format!(
        "navegar http://127.0.0.1:{a}/bu?mode=pd\nesperar_carga\nesperar_titulo listo 120\n\
         navegar http://127.0.0.1:{a}/fin?n=1\nesperar_carga\nesperar_titulo fin 120\nsalidas res.txt\ntitulo res.txt\nsalir\n"
    );
    assert_eq!(run("sin", &script), ["0", "fin"]);
    assert!(s.log.lock().unwrap().iter().any(|l| l == "/log?who=top"), "{:?}", s.log.lock().unwrap());
}

/// Con activacion: un dialogo por intento (de la barra, de recargar, de atras y de cerrar la
/// pestana); cancelar deja la pagina, salir sigue. La activacion de un documento no vale para el
/// siguiente de la misma pestana (tras recargar, no hay dialogo).
#[test]
fn with_activation_the_browser_asks_and_obeys() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let bu = format!("http://127.0.0.1:{a}/bu?mode=pd");
    let script = format!(
        "navegar http://127.0.0.1:{a}/fin?antes\nesperar_carga\nesperar_titulo fin 120\n\
         navegar {bu}\nesperar_carga\nesperar_titulo listo 120\n{CLICK_TOP}\n\
         salida cancelar\nnavegar http://127.0.0.1:{a}/fin?barra\nesperar_salida 1 120\ntitulo res.txt\n\
         tecla ctrl+w\nesperar_salida 2 120\ntitulo res.txt\n\
         salida salir\norden recargar\nesperar_salida 3 120\nesperar_carga\nesperar_titulo listo 120\n\
         navegar http://127.0.0.1:{a}/fin?recargada\nesperar_carga\nesperar_titulo fin 120\nsalidas res.txt\n\
         orden volver\nesperar_carga\nesperar_titulo listo 120\n{CLICK_TOP}\n\
         orden volver\nesperar_salida 4 120\nesperar_carga\nesperar_titulo fin 120\nsalidas res.txt\ntitulo res.txt\nsalir\n"
    );
    assert_eq!(run("con", &script), ["listo", "listo", "3", "4", "fin"]);
    let log = s.log.lock().unwrap();
    assert!(!log.iter().any(|l| l == "/fin?barra"), "{log:?}");
}

/// Marcos, como Chrome: el clic en la pagina activa a un marco del mismo origen pero no a uno de
/// otro sitio; el clic en un marco activa a la pagina que lo contiene; un marco aislado sin
/// `allow-modals` no consigue el dialogo. Uno por intento aunque pidan varios.
#[test]
fn frames_follow_chromes_activation() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let step = |query: &str, click: &str| {
        format!(
            "navegar http://127.0.0.1:{a}/bu?{query}\nesperar_carga\nesperar_titulo listo 120\n{click}\n\
             navegar http://127.0.0.1:{a}/fin\nesperar_carga\nesperar_titulo fin 120\nsalidas res.txt\n"
        )
    };
    let script = [
        step("mode=nada&marco=pd", CLICK_TOP),
        step("mode=nada&marco=pd&otro=1", CLICK_TOP),
        step("mode=pd&marco=nada&otro=1", CLICK_FRAME),
        step("mode=pd&marco=pd&otro=1", CLICK_FRAME),
        step("mode=nada&marco=pd&aislado=1", CLICK_FRAME),
        "salir\n".to_string(),
    ]
    .concat();
    assert_eq!(run("marcos", &script), ["1", "1", "2", "3", "3"]);
}

/// Una pagina hostil: lo que intenta en su oyente (dialogos, ventanas, navegar) no sale, y un
/// oyente que no termina no retiene la navegacion (sin dialogo).
#[test]
fn a_hostile_page_cannot_escape_or_hold_the_user() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let a = s.a;
    let script = format!(
        "navegar http://127.0.0.1:{a}/bu?mode=hostil\nesperar_carga\nesperar_titulo listo 120\n{CLICK_TOP}\n\
         salida cancelar\nnavegar http://127.0.0.1:{a}/fin?1\nesperar_salida 1 120\ntitulo res.txt\n\
         salida salir\nnavegar http://127.0.0.1:{a}/fin?2\nesperar_salida 2 120\nesperar_carga\nesperar_titulo fin 120\n\
         navegar http://127.0.0.1:{a}/bu?mode=bucle\nesperar_carga\nesperar_titulo listo 120\n{CLICK_TOP}\n\
         navegar http://127.0.0.1:{a}/fin?3\nesperar_carga\nesperar_titulo fin 120\nsalidas res.txt\ntitulo res.txt\nsalir\n"
    );
    assert_eq!(run("hostil", &script), ["listo", "2", "fin"]);
    let log = s.log.lock().unwrap();
    assert!(!log.iter().any(|l| l == "/abierta" || l == "/desvio" || l == "/fin?1"), "{log:?}");
}
