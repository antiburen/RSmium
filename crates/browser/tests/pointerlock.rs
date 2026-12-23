//! Bloqueo del puntero con el navegador entero y el renderer real en su sandbox: entra solo con un
//! clic, ensena el origen, el raton va entero al elemento bloqueado, y Escape, otra pestana, un
//! dialogo, una pregunta, la barra de direcciones, otra ventana o una navegacion lo sueltan. En
//! marcos aislados, solo con `allow-pointer-lock`.
//!
//! El modo de prueba no toca el cursor del sistema: el movimiento relativo lo da el guion.
//! Servidores solo en 127.0.0.1 y 127.0.0.2.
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

fn read_head(s: &mut TcpStream) -> Option<()> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) if buf.len() < 65536 => buf.push(b[0]),
            _ => return None,
        }
    }
    Some(())
}

/// Sirve `page` en cualquier ruta de `host`.
fn server(host: &str, page: String) -> u16 {
    let l = TcpListener::bind((host, 0)).unwrap();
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

/// Ejecuta el navegador con `script`; devuelve los titulos, lo anotado por `pantalla` y el
/// registro del guion.
fn run(tag: &str, script: &str) -> (Vec<String>, Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-raton-{tag}-{}", std::process::id()));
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
    let lines = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().lines().map(str::to_string).collect();
    let out = (lines("titulos.txt"), lines("pantalla.txt"), std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default());
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Un lienzo que llena la pagina y bloquea el puntero al pulsarlo, con un boton encima en una
/// esquina. El movimiento se da en pixeles fisicos, y `quieto` dice que las coordenadas siguen
/// siendo las del clic que lo bloqueo.
const PAGE: &str = r#"<!doctype html><title>cargando</title>
<style>body{margin:0} #c{position:fixed;left:0;top:0;width:100%;height:100%} #o{position:fixed;left:0;top:0;width:80px;height:80px}</style>
<canvas id=c></canvas><button id=o>otro</button>
<script>
let keys = [], at = '';
const escape = e => { if (e.key === 'Escape') keys.push(e.type); };
addEventListener('keydown', escape);
addEventListener('keyup', escape);
const say = t => document.title = t;
const where = e => (e.clientX + ',' + e.clientY) === at ? 'quieto' : 'movido';
const physical = v => Math.round(v * devicePixelRatio);
const lock = () => c.requestPointerLock().catch(x => say('rechazo ' + x.name));
c.onclick = e => {
  if (document.pointerLockElement) return say('clic ' + e.button + ' ' + where(e));
  at = e.clientX + ',' + e.clientY;
  lock();
};
o.onclick = () => say('otro');
c.oncontextmenu = e => {
  e.preventDefault();
  if (!document.pointerLockElement) { c.requestFullscreen(); lock(); }
};
c.onmousemove = e => {
  if (document.pointerLockElement) say('raton ' + physical(e.movementX) + ',' + physical(e.movementY) + ' ' + where(e));
};
document.onpointerlockchange = () => {
  say(document.pointerLockElement ? 'bloqueado ' + document.pointerLockElement.id : 'libre ' + keys.join());
  keys = [];
};
say('listo' + location.pathname);
</script>"#;

#[test]
fn a_click_locks_the_pointer_and_the_user_always_gets_it_back() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", PAGE.to_string());
    let read = |title: &str| format!("esperar_titulo {title} 120\ntitulo titulos.txt\npantalla pantalla.txt\n");
    let lock = format!("clic 300 300\n{}", read("bloqueado"));
    let script = [
        &format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\n"),
        // Sin un gesto del usuario no.
        "js lock()\n",
        &read("rechazo"),
        // Con un clic, si. El aviso se quita solo.
        &lock,
        "reloj 6000\nesperar 200\npantalla pantalla.txt\n",
        // El movimiento llega relativo, sin cambiar las coordenadas.
        "mover_relativo 12 -7\n",
        &read("raton"),
        // Un clic donde esta el boton va al elemento bloqueado.
        "clic 10 130\n",
        &read("clic"),
        // Escape lo suelta, la pagina no ve la tecla y ya no vale el clic de antes.
        "tecla esc\n",
        &read("libre"),
        "js lock()\n",
        &read("rechazo"),
        // Ni con un gesto, hasta pasado un momento (el reloj de las pruebas esta parado).
        "js say('x')\nclic 300 300\n",
        &read("rechazo"),
        "reloj 1300\n",
        // Lo que suelta la pagina lo puede volver a pedir sin gesto.
        &lock,
        "js document.exitPointerLock()\n",
        &read("libre"),
        "js lock()\n",
        &read("bloqueado"),
        // Soltar y pedir de una vez lo deja bloqueado.
        "js say('x'); document.exitPointerLock(); lock()\n",
        &read("bloqueado"),
        "mover_relativo 12 -7\n",
        &read("raton"),
        // Con el aviso ya caducado, volver a pedirlo no lo ensena otra vez.
        "js document.exitPointerLock()\n",
        &read("libre"),
        "reloj 6000\nesperar 200\njs lock()\n",
        &read("bloqueado"),
        // Otra pestana.
        "tecla ctrl+t\nesperar 200\npantalla pantalla.txt\ntecla ctrl+w\n",
        &read("libre"),
        // Un dialogo de la pagina.
        &lock,
        "js alert('hola')\nesperar_dialogo 120\nesperar 200\npantalla pantalla.txt\nreloj 1000\ntecla enter\n",
        &read("libre"),
        // Una pregunta de permiso.
        &lock,
        "js Notification.requestPermission()\nesperar_permiso 120\nesperar 200\npantalla pantalla.txt\norden bloquear\n",
        &read("libre"),
        // La barra de direcciones.
        &lock,
        "tecla ctrl+l\n",
        &read("libre"),
        // Otra ventana delante.
        &lock,
        "desenfocar\n",
        &read("libre"),
        // A pantalla completa y bloqueado a la vez: un Escape deja las dos.
        "clic 300 300 derecho\n",
        &read("bloqueado"),
        "tecla esc\n",
        &read("libre"),
        // Quitar el elemento lo suelta.
        "reloj 1300\n",
        &lock,
        "js c.remove()\n",
        &read("libre"),
        // Una navegacion.
        &format!("navegar http://127.0.0.1:{port}/dos\nesperar_carga\nesperar_titulo listo/dos 120\n"),
        &lock,
        &format!(
            "js location.href = 'http://127.0.0.1:{port}/otra'\nesperar_titulo listo/otra 120\nesperar 200\ntitulo titulos.txt\npantalla pantalla.txt\nsalir\n"
        ),
    ]
    .concat();
    let (titles, screen, log) = run("salidas", &script);
    let origin = format!("http://127.0.0.1:{port}");
    let normal = "normal con_barras".to_string();
    let locked = format!("normal con_barras raton {origin} con_aviso");
    let quiet = format!("normal con_barras raton {origin} sin_aviso");
    let both = format!("pagina {origin} con_aviso sin_barras raton {origin} con_aviso");
    let (normal, locked, quiet, both) = (normal.as_str(), locked.as_str(), quiet.as_str(), both.as_str());
    // Cada paso: el titulo anotado (no lo hay si solo se anoto la pantalla) y la pantalla.
    let steps: &[(&str, &str)] = &[
        ("rechazo NotAllowedError", normal),
        ("bloqueado c", locked),
        ("", quiet),
        ("raton 12,-7 quieto", quiet),
        ("clic 0 quieto", quiet),
        ("libre", normal),
        ("rechazo NotAllowedError", normal),
        ("rechazo SecurityError", normal),
        ("bloqueado c", locked),
        ("libre", normal),
        ("bloqueado c", locked),
        ("bloqueado c", locked),
        ("raton 12,-7 quieto", locked),
        ("libre", normal),
        ("bloqueado c", quiet),
        // Otra pestana, dialogo y permiso: con la pestana o la pregunta a la vista, y despues.
        ("", normal),
        ("libre", normal),
        ("bloqueado c", locked),
        ("", normal),
        ("libre", normal),
        ("bloqueado c", locked),
        ("", normal),
        ("libre", normal),
        // La barra de direcciones y otra ventana.
        ("bloqueado c", locked),
        ("libre", normal),
        ("bloqueado c", locked),
        ("libre", normal),
        // Las dos cosas a la vez.
        ("bloqueado c", both),
        ("libre", normal),
        // Quitar el elemento y navegar.
        ("bloqueado c", locked),
        ("libre", normal),
        ("bloqueado c", locked),
        ("listo/otra", normal),
    ];
    let titles_want: Vec<&str> = steps.iter().map(|s| s.0).filter(|t| !t.is_empty()).collect();
    let screen_want: Vec<&str> = steps.iter().map(|s| s.1).collect();
    assert_eq!(titles, titles_want, "registro: {log}");
    assert_eq!(screen, screen_want, "registro: {log}");
}

/// Un marco de otro sitio con un lienzo que pide el puntero; cuenta a quien lo contiene lo que le
/// pasa.
const CHILD: &str = r#"<!doctype html><body style='margin:0'>
<canvas id=c style='position:fixed;left:0;top:0;width:100%;height:100%'></canvas>
<script>
const tell = t => parent.postMessage(t, '*');
c.onclick = () => {
  if (document.pointerLockElement) return tell('clic dentro');
  c.requestPointerLock().catch(e => tell('rechazo ' + e.name));
};
c.onmousemove = e => { if (document.pointerLockElement) tell('raton ' + (e.movementX !== 0)); };
document.onpointerlockchange = () => tell(document.pointerLockElement ? 'bloqueado' : 'libre');
</script>"#;

fn parent_page(child: &str, sandbox: &str) -> String {
    format!(
        r#"<!doctype html><title>cargando</title><body style='margin:0'>
<iframe id=f src='{child}' sandbox='{sandbox}' style='position:absolute;left:100px;top:100px;width:300px;height:200px;border:0'></iframe>
<script>
onmessage = e => document.title = e.data + ' propio=' + (document.pointerLockElement ? 'si' : 'no');
onclick = () => document.title = 'clic en el padre';
f.onload = () => document.title = 'listo';
</script>"#
    )
}

#[test]
fn frames_lock_the_pointer_only_when_their_sandbox_allows_it() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let child = server("127.0.0.2", CHILD.to_string());
    let child = format!("http://127.0.0.2:{child}/");
    let allowed = server("127.0.0.1", parent_page(&child, "allow-scripts allow-same-origin allow-pointer-lock"));
    let denied = server("127.0.0.1", parent_page(&child, "allow-scripts allow-same-origin"));
    let go = |port: u16| format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nesperar 300\n");
    let read = |title: &str| format!("esperar_titulo {title} 120\ntitulo titulos.txt\npantalla pantalla.txt\n");
    let script = [
        &go(denied),
        "clic 250 288\n",
        &read("rechazo"),
        &go(allowed),
        "clic 250 288\n",
        &read("bloqueado"),
        // El movimiento y los clics de cualquier parte son del marco.
        "mover_relativo 9 0\n",
        &read("raton"),
        "clic 700 500\n",
        &read("clic"),
        "tecla esc\n",
        &read("libre"),
        // Quitar el marco lo suelta.
        "reloj 1300\nclic 250 288\nesperar_titulo bloqueado 120\njs f.remove()\nesperar 500\ntitulo titulos.txt\npantalla pantalla.txt\nsalir\n",
    ]
    .concat();
    let (titles, screen, log) = run("marcos", &script);
    assert_eq!(
        titles,
        ["rechazo SecurityError propio=no", "bloqueado propio=no", "raton true propio=no", "clic dentro propio=no", "libre propio=no", "bloqueado propio=no"]
            .map(String::from),
        "registro: {log}"
    );
    let normal = "normal con_barras".to_string();
    // El aviso nombra la pestana, no el marco (como en Chrome).
    let locked = format!("normal con_barras raton http://127.0.0.1:{allowed} con_aviso");
    assert_eq!(screen, [normal.clone(), locked.clone(), locked.clone(), locked, normal.clone(), normal], "registro: {log}");
}
