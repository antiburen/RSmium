//! Idioma de extremo a extremo: con `--lang` el renderer recibe el idioma de la interfaz (sus
//! mensajes de validacion lo usan) y las paginas reciben los idiomas elegidos en
//! `navigator.languages` y en `Accept-Language`. El navegador entero, con el renderer real en su
//! sandbox y un servidor propio en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_strings::Lang;
use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::TcpListener;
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

/// El titulo junta el mensaje de un campo obligatorio vacio y el primer idioma de la pagina.
const PAGE: &str = "<!doctype html><title>espera</title><input id=i required><script>
document.title = 'hecho|' + document.getElementById('i').validationMessage + '|' + navigator.languages[0];
</script>";

/// Servidor en 127.0.0.1 que sirve [`PAGE`] y apunta el `Accept-Language` de cada peticion.
fn server() -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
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
                let lang =
                    req.lines().find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("accept-language")).map(|(_, v)| v.trim().to_string()));
                log.lock().unwrap().push(lang.unwrap_or_default());
                let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", PAGE.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(PAGE.as_bytes()));
            });
        }
    });
    (port, log)
}

/// Ejecuta el navegador con `--lang` y un perfil nuevo; devuelve el titulo de la pagina y los
/// `Accept-Language` que llegaron.
fn run(lang: Lang) -> (String, Vec<String>) {
    let (port, log) = server();
    let dir = std::env::temp_dir().join(format!("rsmium-idioma-{}-{}", lang.code(), std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 120\ntitulo titulos.txt\nsalir\n");
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        lang: Some(lang),
        urls: vec!["about:blank".into()],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let title = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().trim().to_string();
    let _ = std::fs::remove_dir_all(&dir);
    let seen = log.lock().unwrap().clone();
    (title, seen)
}

#[test]
fn lang_option_reaches_the_renderer_and_the_sites() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    for (lang, message, prefix) in [(Lang::Es, "Rellena este campo.", "es"), (Lang::En, "Please fill out this field.", "en")] {
        let (title, seen) = run(lang);
        let parts: Vec<&str> = title.split('|').collect();
        assert_eq!(parts.len(), 3, "{title}");
        assert_eq!(parts[1], message, "mensaje del renderer con --lang={}", lang.code());
        assert!(parts[2].starts_with(prefix), "navigator.languages[0] = {}", parts[2]);
        assert!(!seen.is_empty() && seen.iter().all(|a| a.starts_with(prefix)), "Accept-Language: {seen:?}");
    }
}
