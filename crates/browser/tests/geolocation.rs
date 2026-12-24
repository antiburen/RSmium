//! `navigator.geolocation` con el navegador entero y el renderer real en su sandbox, y el proveedor
//! de ubicacion de mentira del modo de prueba (nunca el de Windows): preguntar antes de dar nada,
//! recordar, denegar, la politica de permisos, los marcos, vigilar y retirar el permiso. Servidores
//! solo en 127.0.0.1.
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

/// Sirve `page` en cualquier ruta; las que empiezan por `/sin` llevan una politica que quita la
/// ubicacion.
fn server(page: String) -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let page = page.clone();
            std::thread::spawn(move || {
                while let Some(path) = read_path(&mut s) {
                    let policy = if path.starts_with("/sin") { "Permissions-Policy: geolocation=()\r\n" } else { "" };
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\n{policy}Content-Length: {}\r\n\r\n", page.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Ejecuta el navegador con `script`; devuelve los titulos anotados, el informe y el registro.
fn run(tag: &str, script: &str) -> (Vec<String>, String, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-ubicacion-{tag}-{}", std::process::id()));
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
    let (report, log) = (read("informe.txt"), read("prueba.log"));
    let _ = std::fs::remove_dir_all(&dir);
    (titles, report, log)
}

/// La ruta dice que hace la pagina; el titulo, como acabo. `?otro=` da el puerto del otro origen.
const PAGE: &str = r#"<!doctype html><title>cargando</title><body><script>
const geo = navigator.geolocation;
const ask = (options) => new Promise(done => geo.getCurrentPosition(
  p => done('pos ' + [p.coords.latitude, p.coords.longitude, p.coords.accuracy, p.coords.altitude, p.coords.speed, p.timestamp].join(' ')),
  e => done('error ' + e.code + ' ' + e.message), options));
const what = location.pathname.split('/')[1];
const other = new URLSearchParams(location.search).get('otro');
const frame = (allow, sandbox, port = other) => new Promise(done => {
  const f = document.createElement('iframe');
  if (allow) f.allow = 'geolocation';
  if (sandbox) f.sandbox = 'allow-scripts';
  addEventListener('message', e => { if (e.source === f.contentWindow) done(e.data); });
  f.src = 'http://127.0.0.1:' + port + '/marco';
  document.body.appendChild(f);
});
(async () => {
  if (what === 'marco') return parent.postMessage(await ask(), '*');
  if (what === 'marcos') return document.title = 'marcos ' + [await frame(false), await frame(true), await frame(true, true)].join(' | ');
  if (what === 'dos') {
    const third = new URLSearchParams(location.search).get('tercero');
    const both = await Promise.all([frame(true), frame(false, false, third)]);
    return document.title = 'dos ' + [...both, await frame(false, false, third)].join(' | ');
  }
  if (what === 'vigilar') {
    let n = 0;
    const id = geo.watchPosition(() => { n++; document.title = 'vigilando ' + id + ' ' + n; },
      e => document.title = 'vigilancia ' + e.code + ' ' + e.message);
    window.stop_watching = () => { geo.clearWatch(id); setTimeout(() => document.title = 'parada', 50); };
    return;
  }
  const query = await ask(what === 'precisa' ? { enableHighAccuracy: true } : {});
  document.title = what + ' ' + query;
})();
</script>"#;

#[test]
fn a_position_needs_permission_and_the_policy() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (a, b) = (server(PAGE.to_string()), server(PAGE.to_string()));
    let at = |port: u16, path: &str| format!("navegar http://127.0.0.1:{port}/{path}\n");
    let title = |what: &str| format!("esperar_titulo {what} 120\ntitulo titulos.txt\n");
    let script = [
        // Nada antes de contestar.
        at(a, "una"),
        "esperar_permiso 120\ntitulo titulos.txt\norden permitir\n".into(),
        title("una"),
        // Recordado: la siguiente no pregunta. Con alta precision el proveedor de mentira falla.
        at(a, "precisa"),
        title("precisa"),
        at(a, "sin"),
        title("sin"),
        // Otro origen: pregunta otra vez y se puede negar.
        at(b, "denegada"),
        "esperar_permiso 120\norden bloquear\n".into(),
        title("denegada"),
        // Un marco de otro origen solo con `allow`, y el permiso es el de la pestana; aislado, nunca.
        at(a, &format!("marcos?otro={b}")),
        title("marcos"),
        "salir\n".into(),
    ]
    .concat();
    let (titles, _, log) = run("permiso", &script);
    // El titulo junta los espacios: entre la altitud y la hora va la velocidad, que no hay.
    let fix = "40.5 -3.25 25 600 1700000000000";
    let denied = "error 1 User denied Geolocation";
    let policy = "error 1 Geolocation has been disabled in this document by permissions policy.";
    assert_eq!(
        titles,
        [
            "cargando".to_string(),
            format!("una pos {fix}"),
            "precisa error 2 Position update is unavailable".into(),
            format!("sin {policy}"),
            format!("denegada {denied}"),
            format!("marcos {policy} | pos {fix} | {denied}"),
        ],
        "{log}"
    );
}

#[test]
fn a_watch_is_shown_and_ends_with_the_permission() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let a = server(PAGE.to_string());
    let at = format!("navegar http://127.0.0.1:{a}/vigilar\n");
    let script = [
        at.clone(),
        "esperar_permiso 120\norden permitir\nesperar_titulo vigilando 120\ntitulo titulos.txt\ninforme informe.txt\n".into(),
        "js stop_watching()\nesperar_titulo parada 120\ninforme informe.txt\n".into(),
        // Retirar el permiso corta la vigilancia en marcha.
        at,
        "esperar_titulo vigilando 120\norden restablecer_permisos\nesperar_titulo vigilancia 120\ntitulo titulos.txt\ninforme informe.txt\nsalir\n".into(),
    ]
    .concat();
    let (titles, report, log) = run("vigilar", &script);
    assert_eq!(titles, ["vigilando 1 1", "vigilancia 1 User denied Geolocation"], "{log}");
    let shown: Vec<&str> = report.lines().filter_map(|l| l.split(" ubicacion=").nth(1)?.split(' ').next()).collect();
    assert_eq!(shown, ["true", "false", "false"], "{report}");
}

/// Dos marcos de origenes distintos piden a la vez: el permiso que se le da a la pestana para uno no
/// vale al que no tiene la politica delegada, ni mientras se pregunta ni despues.
#[test]
fn a_frame_without_the_policy_gets_nothing_from_the_permission_of_another() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (a, b, c) = (server(PAGE.to_string()), server(PAGE.to_string()), server(PAGE.to_string()));
    let script = format!(
        "navegar http://127.0.0.1:{a}/dos?otro={b}&tercero={c}\nesperar_permiso 120\norden permitir\nesperar_titulo dos 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, _, log) = run("dos", &script);
    let fix = "40.5 -3.25 25 600 1700000000000";
    let policy = "error 1 Geolocation has been disabled in this document by permissions policy.";
    assert_eq!(titles, [format!("dos pos {fix} | {policy} | {policy}")], "{log}");
}
