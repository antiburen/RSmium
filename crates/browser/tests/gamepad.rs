//! Los mandos de juego con el navegador entero y el renderer real en su sandbox, y los mandos de
//! mentira del modo de prueba (orden `mando`): nada hasta que se pulsa un boton con la pagina a la
//! vista, nada mientras esta oculta, y la politica de permisos. Servidores solo en 127.0.0.1.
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

fn read_path(s: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) if buf.len() < 65536 => buf.push(b[0]),
            _ => return None,
        }
    }
    String::from_utf8_lossy(&buf).split_whitespace().nth(1).map(str::to_string)
}

/// Sirve `PAGE` en cualquier ruta; las que empiezan por `/sin` llevan una politica que quita los
/// mandos.
fn server() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                while let Some(path) = read_path(&mut s) {
                    let policy = if path.starts_with("/sin") { "Permissions-Policy: gamepad=()\r\n" } else { "" };
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{policy}Content-Length: {}\r\n\r\n", PAGE.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(PAGE.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// El titulo es lo ultimo que ha visto la pagina y, detras, todo lo que ha visto, con que visibilidad.
const PAGE: &str = r#"<!doctype html><title>cargando</title><body><script>
const seen = [];
const note = what => { seen.push(what); document.title = what + ' / ' + seen.join(', '); };
const buttons = p => p.buttons.map(b => +b.pressed).join('');
addEventListener('gamepadconnected', e => note('mas ' + e.gamepad.index + ' ' + buttons(e.gamepad) + ' ' + document.visibilityState));
addEventListener('gamepaddisconnected', e => note('menos ' + e.gamepad.index + ' ' + document.visibilityState));
window.look = () => {
  try {
    note('hay ' + (navigator.getGamepads().map((p, i) => p ? i + ':' + buttons(p) : '').filter(s => s).join(' ') || 'nada'));
  } catch (e) {
    note(e.name);
  }
};
note('listo');
</script>"#;

/// Ejecuta el navegador con `script`; devuelve los titulos anotados y el registro.
fn run(script: &str) -> (Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-mandos-{}", std::process::id()));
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
    let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
    let titles = read("titulos.txt").lines().map(str::to_string).collect();
    let log = read("prueba.log");
    let _ = std::fs::remove_dir_all(&dir);
    (titles, log)
}

#[test]
fn a_page_sees_a_pad_only_after_a_press_while_it_is_on_screen() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server();
    let at = |path: &str| format!("navegar http://127.0.0.1:{port}/{path}\nesperar_titulo listo 120\n");
    // Las esperas con reloj solo dan tiempo a que llegue algo que no debe llegar: con la maquina
    // cargada la prueba no puede fallar por ellas.
    let script = [
        at("juego"),
        // Enchufado y sin tocar: nada.
        "mando 0 0\nesperar 500\njs look()\nesperar_titulo hay 120\ntitulo titulos.txt\n".into(),
        "mando 0 1000\nesperar_titulo mas 120\ntitulo titulos.txt\nmando 0 quitar\nesperar_titulo menos 120\ntitulo titulos.txt\n".into(),
        // Con la pagina oculta se pulsa y se suelta otro: no llega a saber de el. Uno que sigue
        // enchufado aparece al volver.
        "tecla ctrl+t\nesperar 500\nmando 1 2000\nesperar 500\nmando 1 quitar\nmando 2 0\nesperar 500\n".into(),
        "tecla ctrl+w\nesperar_titulo mas 120\njs look()\nesperar_titulo hay 120\ntitulo titulos.txt\n".into(),
        // Otro documento empieza de cero.
        at("otro"),
        "js look()\nesperar 500\njs look()\nesperar_titulo hay 120\ntitulo titulos.txt\n".into(),
        "mando 2 1000\nesperar_titulo mas 120\ntitulo titulos.txt\n".into(),
        // La politica de permisos lo quita.
        at("sin"),
        "js look()\nesperar_titulo SecurityError 120\ntitulo titulos.txt\nsalir\n".into(),
    ]
    .concat();
    let (titles, log) = run(&script);
    let first = "listo, hay nada, mas 0 1000000000000000 visible";
    let back = format!("{first}, menos 0 visible, mas 2 0000000000000000 visible, hay 2:0000000000000000");
    assert_eq!(
        titles,
        [
            "hay nada / listo, hay nada".to_string(),
            format!("mas 0 1000000000000000 visible / {first}"),
            format!("menos 0 visible / {first}, menos 0 visible"),
            format!("hay 2:0000000000000000 / {back}"),
            "hay nada / listo, hay nada, hay nada".into(),
            "mas 2 1000000000000000 visible / listo, hay nada, hay nada, mas 2 1000000000000000 visible".into(),
            "SecurityError / listo, SecurityError".into(),
        ],
        "{log}"
    );
}
