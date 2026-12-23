//! Pantalla completa con el navegador entero y el renderer real en su sandbox: entra solo con un
//! clic, ensena el origen, y Escape, otra pestana, un dialogo, una pregunta o una navegacion
//! salen de ella. En marcos, solo con `allow="fullscreen"`.
//!
//! El modo de prueba no pone la ventana del sistema a pantalla completa: la pagina ocupa la
//! ventana de prueba, sin las barras. Servidores solo en 127.0.0.1 y 127.0.0.2.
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
    let dir = std::env::temp_dir().join(format!("rsmium-pantalla-{tag}-{}", std::process::id()));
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

/// Una pagina con un boton que la llena entera. Titulos: `listo<ruta>` al cargar, `dentro`
/// con el tamano del viewport, `fuera` con las teclas que llego a ver.
const PAGE: &str = r#"<!doctype html><title>cargando</title>
<style>#b{position:fixed;left:0;top:0;width:100%;height:100%}</style>
<div id=caja><button id=b>pantalla</button></div>
<script>
let keys = [];
addEventListener('keydown', e => keys.push(e.key));
addEventListener('keyup', e => keys.push(e.key));
b.onclick = () => caja.requestFullscreen().catch(e => document.title = 'rechazo ' + e.name);
document.onfullscreenchange = () => {
  const full = document.fullscreenElement;
  document.title = full ? 'dentro ' + full.id + ' ' + (innerWidth === 900) + ' ' + (innerHeight > 520) + ' ' + caja.matches(':fullscreen')
                        : 'fuera ' + keys.join();
  keys = [];
};
document.title = 'listo' + location.pathname;
</script>"#;

#[test]
fn a_click_fills_the_window_and_the_user_always_gets_out() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", PAGE.to_string());
    let enter = "clic 450 300\nesperar_titulo dentro 120\ntitulo titulos.txt\npantalla pantalla.txt\n";
    let left = "esperar_titulo fuera 120\ntitulo titulos.txt\npantalla pantalla.txt\n";
    let script = [
        &format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\n"),
        // Sin gesto del usuario no hay pantalla completa.
        "js caja.requestFullscreen().catch(e => document.title = 'sin gesto ' + e.name + ' ' + document.fullscreenEnabled)\n",
        "esperar_titulo sin 120\ntitulo titulos.txt\npantalla pantalla.txt\n",
        // Con un clic, si. El aviso se quita solo y vuelve al llevar el raton arriba.
        enter,
        "reloj 6000\nesperar 500\npantalla pantalla.txt\nmover 450 1\nesperar 500\npantalla pantalla.txt\n",
        // Escape sale y la pagina no ve la tecla.
        "tecla esc\n",
        left,
        // Otra pestana.
        enter,
        "tecla ctrl+t\nesperar 200\npantalla pantalla.txt\ntecla ctrl+w\n",
        left,
        // Un dialogo de la pagina.
        enter,
        "js alert('hola')\nesperar_dialogo 120\nesperar 200\npantalla pantalla.txt\nreloj 1000\ntecla enter\n",
        left,
        // Una pregunta de permiso.
        enter,
        "js Notification.requestPermission()\nesperar_permiso 120\nesperar 200\npantalla pantalla.txt\norden bloquear\n",
        left,
        // La barra de direcciones.
        enter,
        "tecla ctrl+l\n",
        left,
        // El propio documento.
        enter,
        "js document.exitFullscreen()\n",
        left,
        // Una navegacion.
        enter,
        &format!("js location.href = 'http://127.0.0.1:{port}/otra'\nesperar_titulo listo/otra 120\nesperar 200\npantalla pantalla.txt\n"),
        "salir\n",
    ]
    .concat();
    let (titles, screen, log) = run("salidas", &script);
    let origin = format!("http://127.0.0.1:{port}");
    let full = format!("pagina {origin} con_aviso sin_barras");
    let quiet = format!("pagina {origin} sin_aviso sin_barras");
    let normal = "normal con_barras".to_string();
    let inside = "dentro caja true true true".to_string();
    let mut titles_want = vec!["sin gesto TypeError true".to_string()];
    // Escape, otra pestana, dialogo, permiso, barra de direcciones y el documento.
    for out in ["fuera ", "fuera ", "fuera ", "fuera ", "fuera ", "fuera "] {
        titles_want.extend([inside.clone(), out.to_string()]);
    }
    titles_want.push(inside.clone());
    let got: Vec<String> = titles.iter().map(|t| if t.starts_with("fuera") && !t.contains("Escape") { "fuera ".into() } else { t.clone() }).collect();
    assert_eq!(got, titles_want, "registro: {log}");
    let mut want = vec![normal.clone(), full.clone(), quiet, full.clone(), normal.clone()];
    for asked in [true, true, true, false, false] {
        want.push(full.clone());
        // Los que dejan una pregunta o una pestana a la vista se anotan antes de cerrarla.
        if asked {
            want.push(normal.clone());
        }
        want.push(normal.clone());
    }
    want.extend([full, normal]);
    assert_eq!(screen, want, "registro: {log}");
}

/// Un marco de otro sitio con un boton que lo llena y lo vuelve a soltar; cuenta a quien lo
/// contiene lo que le pasa.
const CHILD: &str = r#"<!doctype html><body style='margin:0'>
<button id=b style='position:fixed;left:0;top:0;width:100%;height:100%'>pantalla</button>
<script>
const tell = t => parent.postMessage(t, '*');
b.onclick = () => document.fullscreenElement
  ? document.exitFullscreen()
  : b.requestFullscreen().catch(e => tell('rechazo ' + e.name + ' ' + document.fullscreenEnabled));
document.onfullscreenchange = () => tell(document.fullscreenElement ? 'dentro ' + (innerWidth === 900) + ' ' + (innerHeight > 520) : 'fuera');
</script>"#;

fn parent_page(child: &str, allow: &str) -> String {
    format!(
        r#"<!doctype html><title>cargando</title><body style='margin:0'>
<iframe id=f src='{child}' {allow} style='position:absolute;left:100px;top:100px;width:300px;height:200px;border:0'></iframe>
<script>
let own = '';
document.onfullscreenchange = () => own = document.fullscreenElement ? document.fullscreenElement.id : '-';
// El cambio propio, si lo hay, ya esta en camino: sus eventos salen antes que este fotograma.
onmessage = e => requestAnimationFrame(() => document.title = e.data + ' padre=' + own);
f.onload = () => document.title = 'listo';
</script>"#
    )
}

#[test]
fn frames_get_the_screen_only_when_allowed() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let child = server("127.0.0.2", CHILD.to_string());
    let child = format!("http://127.0.0.2:{child}/");
    let allowed = server("127.0.0.1", parent_page(&child, "allow=fullscreen"));
    let denied = server("127.0.0.1", parent_page(&child, ""));
    let go = |port: u16| format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nesperar 300\n");
    let script = [
        &go(denied),
        "clic 250 288\nesperar_titulo rechazo 120\ntitulo titulos.txt\npantalla pantalla.txt\n",
        &go(allowed),
        "clic 250 288\nesperar_titulo dentro 120\ntitulo titulos.txt\npantalla pantalla.txt\n",
        // El marco sale por su cuenta: quien lo contiene tambien.
        "clic 450 300\nesperar_titulo fuera 120\nesperar 300\ntitulo titulos.txt\npantalla pantalla.txt\n",
        // Escape sale de los dos.
        "clic 250 288\nesperar_titulo dentro 120\ntecla esc\nesperar_titulo fuera 120\nesperar 300\ntitulo titulos.txt\npantalla pantalla.txt\n",
        // Quitar el marco tambien sale.
        "clic 250 288\nesperar_titulo dentro 120\njs f.remove()\nesperar 1000\njs document.title = 'quitado ' + document.fullscreenElement\n",
        "esperar_titulo quitado 120\ntitulo titulos.txt\npantalla pantalla.txt\nsalir\n",
    ]
    .concat();
    let (titles, screen, log) = run("marcos", &script);
    assert_eq!(
        titles,
        ["rechazo TypeError false padre=", "dentro true true padre=f", "fuera padre=-", "fuera padre=-", "quitado null"].map(String::from),
        "registro: {log}"
    );
    // El aviso nombra la pestana, no el marco (como en Chrome).
    let shown = format!("pagina http://127.0.0.1:{allowed} con_aviso sin_barras");
    let normal = "normal con_barras";
    assert_eq!(screen, [normal, &shown, normal, normal, normal], "registro: {log}");
}
