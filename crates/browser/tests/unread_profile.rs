//! El navegador entero con `historial.bin` y `ajustes.bin` tomados por otro proceso al arrancar: la
//! sesion va sin ellos (y sin JavaScript, por no saber donde estaba apagado), no los pisa, y al
//! soltarlos se junta todo y sigue ahi al volver a abrir.
//!
//! Servidor solo en 127.0.0.1 (`localhost` es el otro sitio).
#![cfg(windows)]
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::profile::Profile;
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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

/// Sirve en cualquier ruta una pagina cuyo titulo dice si sus scripts corren. Al pedirse
/// `/soltar`, cierra antes de contestar los archivos que la prueba tiene tomados.
fn server(held: Arc<Mutex<Vec<File>>>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let held = held.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    }
                    let path = String::from_utf8_lossy(&buf).split_whitespace().nth(1).unwrap_or("/").to_string();
                    buf.clear();
                    if path == "/soltar" {
                        held.lock().unwrap().clear();
                    }
                    let page = format!("<!doctype html><title>{path} quieto</title><script>document.title='{path} corre'</script>");
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                    if s.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Variable con la carpeta de la sesion que hace otro proceso.
const DIR: &str = "RSM_PRUEBA_TOMADOS";

/// El navegador, en su propio proceso. Sin la variable no hace nada.
#[test]
fn browser_child() {
    let Some(dir) = std::env::var_os(DIR).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    let dir = PathBuf::from(dir);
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
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
}

/// Ejecuta el guion en otro proceso y devuelve las lineas de `titulos.txt` y el registro.
fn run_in(dir: &Path, script: &str) -> (Vec<String>, String) {
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let _ = std::fs::remove_file(dir.join("titulos.txt"));
    // `sandbox::launch` no sirve: el navegador tiene que poder lanzar a su vez sus renderers.
    #[allow(clippy::disallowed_methods)]
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(args("browser_child"))
        .env(DIR, dir)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    assert!(status.success(), "{log}");
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    (titles, log)
}

/// Carga `path` de `host` y anota su titulo. El plazo solo es un tope.
fn go(host: &str, port: u16, path: &str) -> String {
    format!("navegar http://{host}:{port}{path}\nesperar_carga\nesperar_titulo {path} 180\ntitulo titulos.txt\n")
}

fn history(profile: &Profile) -> Vec<String> {
    let mut paths: Vec<String> =
        profile.history.entries().iter().filter_map(|e| Some(rsm_url::Url::parse(&e.url).ok()?.path().to_string())).filter(|p| p != "/").collect();
    paths.sort();
    paths.dedup();
    paths
}

#[test]
fn what_was_held_at_start_is_still_there_after_closing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let port = server(held.clone());
    let dir = std::env::temp_dir().join(format!("rsmium-tomados-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let perfil = dir.join("perfil");
    std::fs::create_dir_all(&perfil).unwrap();
    // De antes: una visita y JavaScript apagado en `localhost` (tipo 30, sin conceder).
    let mut p = Profile::open(&perfil);
    p.history.add_visit(&format!("http://127.0.0.1:{port}/antes"), "", false);
    p.settings.permissions.push(("js:localhost".into(), 30 << 1));
    (p.dirty_history, p.dirty_settings) = (true, true);
    assert!(p.save());
    let files = ["historial.bin", "ajustes.bin"].map(|f| perfil.join(f));
    let history_before = std::fs::read(&files[0]).unwrap();

    // Cuanto cuesta abrir el perfil con y sin ellos tomados (lo que espera el arranque).
    let timed = || {
        let start = Instant::now();
        drop(Profile::open(&perfil));
        start.elapsed()
    };
    let free = timed();
    let open = |f: &PathBuf| std::fs::OpenOptions::new().read(true).share_mode(0).open(f).unwrap();
    held.lock().unwrap().extend(files.iter().map(open));
    eprintln!("abrir el perfil: {free:?} libre, {:?} con dos archivos tomados", timed());

    let script = [go("localhost", port, "/tomado"), go("127.0.0.1", port, "/soltar"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert!(held.lock().unwrap().is_empty(), "{log}");
    // Con los ajustes sin leer no corre ningun script, tampoco donde no estaba apagado.
    assert_eq!(titles, ["/tomado quieto", "/soltar quieto"], "{log}");
    assert!(std::fs::read(&files[0]).unwrap() != history_before, "el historial no se ha juntado al salir");

    let p = Profile::open(&perfil);
    assert_eq!(history(&p), ["/antes", "/soltar", "/tomado"], "{log}");
    assert_eq!(p.settings.permissions, [("js:localhost".to_string(), 30 << 1)], "{log}");
    drop(p);

    let script = [go("localhost", port, "/otra"), go("127.0.0.1", port, "/y-otra"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/otra quieto", "/y-otra corre"], "{log}");
    assert_eq!(history(&Profile::open(&perfil)), ["/antes", "/otra", "/soltar", "/tomado", "/y-otra"], "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}
