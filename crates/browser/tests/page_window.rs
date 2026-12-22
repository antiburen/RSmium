//! El navegador entero, con el renderer real en su sandbox: lo que una pagina sabe de su ventana
//! y de sus permisos desde el primer script.
//!
//! - Una pestana nueva conoce su ventana antes de que corra ningun script: antes `screenX`,
//!   `outerHeight` y compania valian lo del viewport (0, 0 y sin la barra del navegador) hasta el
//!   primer repintado.
//! - `Notification.requestPermission()` pregunta en la propia pestana (la interfaz del navegador,
//!   no un dialogo del sistema), la respuesta vuelve a la pagina y se recuerda para el origen.
//!
//! Servidor solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};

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

/// Sirve `page` en cualquier ruta.
fn server(page: String) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let page = page.clone();
            std::thread::spawn(move || {
                while read_head(&mut s).is_some() {
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n", page.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

#[test]
fn new_tab_knows_its_window_and_asks_for_notifications_in_the_tab() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Lo que ve el script de la pagina al cargarse, antes de cualquier pintado.
    let page = r#"<!doctype html><title>cargando</title><body><script>
window.al_cargar = [screenX, screenY, outerWidth, outerHeight, screen.width, screen.height].join();
document.title = 'listo ' + (outerHeight - innerHeight > 40) + ' ' + Notification.permission;
</script>"#;
    let port = server(page.to_string());
    let dir = std::env::temp_dir().join(format!("rsmium-ventana-pagina-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Los plazos solo son topes contra cuelgues de la prueba.
    let compare = "document.title = 'igual ' + (al_cargar === [screenX, screenY, outerWidth, outerHeight, screen.width, screen.height].join())";
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\ntitulo titulos.txt\n\
         js {compare}\nesperar_titulo igual 120\ntitulo titulos.txt\n\
         js Notification.requestPermission().then(v => document.title = 'respuesta ' + v + ' ' + Notification.permission)\n\
         esperar_permiso 120\norden permitir\nesperar_titulo respuesta 120\ntitulo titulos.txt\n\
         navegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo listo 120\n\
         js Notification.requestPermission().then(v => document.title = 'recordado ' + v)\nesperar_titulo recordado 120\ntitulo titulos.txt\nsalir\n"
    );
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
    let titles: Vec<String> = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    // La ventana (con la barra del navegador encima del viewport) ya se conoce al cargar, y es la
    // misma que se ve despues.
    assert_eq!(titles, ["listo true default", "igual true", "respuesta granted granted", "recordado granted"].map(String::from).to_vec(), "registro: {log}");
}
