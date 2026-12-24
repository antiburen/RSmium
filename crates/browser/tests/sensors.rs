//! Los sensores con el navegador entero y el renderer real en su sandbox, y los sensores de mentira
//! del modo de prueba (orden `sensor`): lecturas redondeadas, solo con la pagina a la vista, y la
//! politica de permisos. Servidores solo en 127.0.0.1.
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

/// Sirve `PAGE` en cualquier ruta; las que empiezan por `/sin` llevan una politica que quita el
/// acelerometro.
fn server() -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                while let Some(path) = read_path(&mut s) {
                    let policy = if path.starts_with("/sin") { "Permissions-Policy: accelerometer=()\r\n" } else { "" };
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

/// El titulo es lo ultimo que ha visto la pagina y, detras, todo lo que ha visto.
const PAGE: &str = r#"<!doctype html><title>cargando</title><body><script>
const seen = [];
const note = what => { if (seen[seen.length - 1] !== what) { seen.push(what); document.title = what + ' / ' + seen.join(', '); } };
window.read = () => {
  try {
    const a = new Accelerometer({ frequency: 60 });
    a.onreading = () => note('lee=' + [a.x, a.y, a.z].join() + '=' + document.visibilityState);
    a.onerror = e => note(e.error.name);
    a.start();
  } catch (e) {
    note(e.name);
  }
};
window.absent = () => {
  const g = new Gyroscope();
  g.onerror = e => note('giro=' + e.error.name);
  g.start();
};
window.motion = () => addEventListener('devicemotion', e => note('mov=' + e.accelerationIncludingGravity.z + '=' + e.rotationRate.alpha));
note('listo');
</script>"#;

/// Ejecuta el navegador con `script`; devuelve los titulos anotados y el registro.
fn run(script: &str) -> (Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-sensores-{}", std::process::id()));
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
fn a_page_reads_rounded_sensors_only_while_it_is_on_screen() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server();
    let at = |path: &str| format!("navegar http://127.0.0.1:{port}/{path}\nesperar_titulo listo 120\n");
    // Las esperas con reloj solo dan tiempo a que llegue algo que no debe llegar: con la maquina
    // cargada la prueba no puede fallar por ellas.
    // El prefijo que se espera no puede llevar espacios: la pagina no los pone en lo que importa.
    let script = [
        "sensor 0 0.04 0.06 9.83
"
        .to_string(),
        at("juego"),
        "js read()
esperar_titulo lee= 120
titulo titulos.txt
"
        .into(),
        "sensor 0 1 2 3
esperar_titulo lee=1,2,3 120
"
        .into(),
        // Oculta no lee: de lo que pasa mientras, solo ve lo ultimo al volver.
        "tecla ctrl+t
esperar 500
sensor 0 5 5 5
esperar 500
sensor 0 6 6 6
esperar 500
tecla ctrl+w
"
        .into(),
        "esperar_titulo lee=6,6,6 120
titulo titulos.txt
"
        .into(),
        "js absent()
esperar_titulo giro= 120
titulo titulos.txt
"
        .into(),
        at("evento"),
        "js motion()
esperar_titulo mov= 120
titulo titulos.txt
"
        .into(),
        at("sin"),
        "js read()
esperar_titulo SecurityError 120
titulo titulos.txt
salir
"
        .into(),
    ]
    .concat();
    let (titles, log) = run(&script);
    let first = "listo, lee=0,0.1,9.8=visible";
    let back = format!("{first}, lee=1,2,3=visible, lee=6,6,6=visible");
    assert_eq!(
        titles,
        [
            format!("lee=0,0.1,9.8=visible / {first}"),
            format!("lee=6,6,6=visible / {back}"),
            format!("giro=NotReadableError / {back}, giro=NotReadableError"),
            "mov=6=null / listo, mov=6=null".into(),
            "SecurityError / listo, SecurityError".into(),
        ],
        "{log}"
    );
}
