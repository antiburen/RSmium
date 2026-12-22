//! `alert`, `confirm` y `prompt` de extremo a extremo, con el navegador entero y el renderer en su
//! sandbox: el script espera la respuesta, todas las salidas la dan y los marcos que no pueden
//! abrirlos no lo hacen. Lo que cada script recibe se sabe por lo que pide despues al servidor
//! (o deja en `localStorage`, si el documento se va con la respuesta).
//!
//! Servidores solo en 127.0.0.1 y 127.0.0.2.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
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

/// Pagina principal: `preguntar(x)` pregunta y pide `/dio/x/<respuesta>`; `guardar(x)` la deja en
/// `localStorage`; `fondo()` pregunta cuando la pestana deja de verse.
const MAIN: &str = r#"<!doctype html><title>listo</title><body><script>
const dio = (...x) => fetch('/dio/' + x.map(String).join('/'), { keepalive: true });
const preguntar = x => setTimeout(() => dio(x, confirm(x)));
const guardar = x => setTimeout(() => localStorage['dio_' + x] = confirm(x));
function fondo() {
  addEventListener('visibilitychange', () => {
    if (!document.hidden || window.hecho) return;
    window.hecho = true;
    dio('fondo', confirm('x'), prompt('y'));
    alert('en segundo plano');
    dio('tras_el_alert');
  });
}
function varios() {
  alert('a');
  const c = confirm('c');
  const p = prompt('p', 'previo');
  const c2 = confirm('c2');
  const p2 = prompt('p2', 'previo');
  const p3 = prompt('p3', 'previo');
  dio('varios', c, p, c2, p2, p3);
}
</script>"#;

/// Pide al servidor lo que `guardar` dejo.
const READ: &str = r#"<!doctype html><title>cargando</title><script>
const claves = Object.keys(localStorage).filter(k => k.startsWith('dio_')).sort();
fetch('/dio/' + claves.map(k => k.slice(4) + '=' + localStorage[k]).join('/')).then(() => document.title = 'listo');
</script>"#;

/// Cuatro marcos a los que la pagina pide por turno que pregunten.
fn frames_page(port: u16) -> String {
    format!(
        r#"<!doctype html><title>cargando</title><body>
<iframe src="http://127.0.0.2:{port}/marco?otro_sitio"></iframe>
<iframe sandbox="allow-scripts allow-same-origin" src="/marco?sin_modales"></iframe>
<iframe sandbox="allow-scripts allow-same-origin allow-modals" src="/marco?con_modales"></iframe>
<iframe src="/marco?mismo_origen"></iframe>
<script>
const marcos = [...document.querySelectorAll('iframe')];
const respuestas = [];
function pedir() {{ marcos[respuestas.length].contentWindow.postMessage('pregunta', '*'); }}
onmessage = e => {{
  respuestas.push(e.data);
  if (respuestas.length < marcos.length) pedir(); else fetch('/dio/marcos/' + respuestas.join('/'));
  document.title = 'respuestas ' + respuestas.length;
}};
onload = () => document.title = 'listo';
</script>"#
    )
}

const FRAME: &str = "<!doctype html><script>onmessage = () => parent.postMessage(location.search.slice(1) + '-' + confirm('marco'), '*');</script>";

struct Sites {
    port: u16,
    /// Las rutas pedidas, por orden.
    log: Arc<Mutex<Vec<String>>>,
}

impl Sites {
    /// Lo que dieron los scripts, sin `/dio/`.
    fn answers(&self) -> Vec<String> {
        self.log.lock().unwrap().iter().filter_map(|p| p.strip_prefix("/dio/").map(str::to_string)).collect()
    }
}

/// El mismo contenido en 127.0.0.1 y 127.0.0.2 (dos sitios), en el mismo puerto.
fn sites() -> Sites {
    let first = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = first.local_addr().unwrap().port();
    let second = TcpListener::bind(("127.0.0.2", port)).unwrap();
    let log = Arc::new(Mutex::new(Vec::new()));
    for l in [first, second] {
        let log = log.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let log = log.clone();
                std::thread::spawn(move || {
                    while let Some(head) = read_head(&mut s) {
                        let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                        log.lock().unwrap().push(path.clone());
                        let page = if path.starts_with("/marcos") {
                            frames_page(port)
                        } else if path.starts_with("/marco") {
                            FRAME.to_string()
                        } else if path.starts_with("/lee") {
                            READ.to_string()
                        } else if path.starts_with("/fin") {
                            "<!doctype html><title>fin</title>".to_string()
                        } else {
                            MAIN.to_string()
                        };
                        let out = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\n\r\n",
                            page.len()
                        );
                        if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    Sites { port, log }
}

/// Ejecuta el navegador con `script` (cuyos `informe` van a `informe.txt`); devuelve, por cada
/// linea de la pestana 0 de esos informes, si tenia un dialogo, y los informes con el registro.
fn run(tag: &str, script: &str) -> (Vec<bool>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-dialogos-{tag}-{}", std::process::id()));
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
    let report = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    for missing in ["no aparecio", "no hay pregunta", "no llego"] {
        assert!(!log.contains(missing), "{log}");
    }
    let open = report.lines().filter(|l| l.starts_with("pestana 0:")).map(|l| l.contains("dialogo=true")).collect();
    (open, format!("{report}{log}"))
}

/// Espera al dialogo, deja pasar su plazo y manda `orden` (una tecla, un clic...).
fn answer(order: &str) -> String {
    format!("esperar_dialogo 120\nreloj 500\n{order}\n")
}

fn open(port: u16, path: &str) -> String {
    format!("navegar http://127.0.0.1:{port}{path}\nesperar_carga\nesperar_titulo listo 120\nreloj 0\n")
}

/// El script se queda en cada dialogo hasta que se contesta y sigue con la respuesta: aceptar,
/// escribir, Escape, el foco en «Cancelar» y el clic en los botones.
#[test]
fn scripts_wait_for_each_answer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/"),
        "js setTimeout(varios)\n".into(),
        answer("tecla enter"),
        answer("tecla enter"),
        answer("teclear Ana\ntecla enter"),
        answer("tecla escape"),
        answer("tecla escape"),
        answer("clic_pregunta permitir"),
        "js preguntar('teclado')\n".into(),
        answer("tecla tab\ntecla enter"),
        "js preguntar('boton')\n".into(),
        answer("clic_pregunta bloquear"),
        "js preguntar('fin')\n".into(),
        answer("tecla tab\ntecla shift+tab\ntecla space"),
        // La respuesta del ultimo ha salido antes de que el guion vuelva a evaluar nada.
        "js document.title = 'hecho'\nesperar_titulo hecho 120\nsalir\n".into(),
    ]
    .concat();
    run("esperan", &script);
    assert_eq!(s.answers(), ["varios/true/Ana/false/null/previo", "teclado/false", "boton/false", "fin/true"]);
}

/// Cada salida contesta: la barra de direcciones, recargar, otra pestana, otra ventana, cerrar la
/// pestana y salir del navegador. Ninguna deja el script colgado.
#[test]
fn every_way_out_answers_the_wait() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let port = s.port;
    let alive = "js document.title = 'vivo'\nesperar_titulo vivo 120\n";
    let script = [
        open(port, "/"),
        format!(
            "js guardar('barra')\nesperar_dialogo 120\ntecla ctrl+l\nteclear http://127.0.0.1:{port}/fin\ntecla enter\nesperar_carga\nesperar_titulo fin 120\n"
        ),
        open(port, "/"),
        "js guardar('recargar')\nesperar_dialogo 120\ntecla ctrl+r\nesperar_carga\nesperar_titulo listo 120\n".into(),
        // Otra pestana delante: cancelado, y al volver no esta.
        "js guardar('pestana')\nesperar_dialogo 120\ntecla ctrl+t\ntecla ctrl+w\ninforme informe.txt\n".into(),
        alive.into(),
        "js guardar('ventana')\nesperar_dialogo 120\ntecla ctrl+n\nventana 1\ncerrar_ventana\nventana 0\ninforme informe.txt\n".into(),
        alive.into(),
        // Cerrar la pestana del dialogo: la otra, del mismo sitio y proceso, sigue viva.
        format!("tecla ctrl+t\n{}js guardar('cerrar')\nesperar_dialogo 120\ntecla ctrl+w\n", open(port, "/")),
        alive.into(),
        open(port, "/lee"),
        open(port, "/"),
        "js guardar('salir')\nesperar_dialogo 120\nsalir\n".into(),
    ]
    .concat();
    let (open_after, log) = run("salidas", &script);
    assert_eq!(open_after, [false, false], "{log}");
    assert_eq!(s.answers(), ["barra=false/cerrar=false/pestana=false/recargar=false/ventana=false"], "{log}");
}

/// Pedidos desde una pestana que no esta delante: `confirm` y `prompt` salen cancelados; `alert`
/// deja seguir al script (otra pestana del mismo renderer carga) y se ensena al volver.
#[test]
fn a_background_tab_does_not_stop_to_ask() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/"),
        "js fondo()\ntecla ctrl+t\nesperar_dialogo 120 0\ninforme informe.txt\n".into(),
        format!("navegar http://127.0.0.1:{}/fin\nesperar_carga\nesperar_titulo fin 120\n", s.port),
        "tecla ctrl+shift+tab\ninforme informe.txt\nreloj 500\ntecla enter\ninforme informe.txt\n".into(),
        "js document.title = 'vivo'\nesperar_titulo vivo 120\nsalir\n".into(),
    ]
    .concat();
    let (open_after, log) = run("fondo", &script);
    assert_eq!(open_after, [true, true, false], "{log}");
    assert_eq!(s.answers(), ["fondo/false/null", "tras_el_alert"]);
}

/// Ni un marco de otro origen ni uno aislado sin `allow-modals` abren dialogo: reciben `false` al
/// momento. Los demas esperan la respuesta.
#[test]
fn frames_that_may_not_ask_get_an_answer_at_once() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/marcos"),
        "js pedir()\n".into(),
        // Los dos primeros contestan solos; los otros dos abren el suyo.
        answer("tecla enter"),
        "esperar_titulo respuestas 120\n".into(),
        answer("tecla escape"),
        "esperar 0\njs document.title = 'vivo'\nesperar_titulo vivo 120\nsalir\n".into(),
    ]
    .concat();
    run("marcos", &script);
    assert_eq!(s.answers(), ["marcos/otro_sitio-false/sin_modales-false/con_modales-true/mismo_origen-false"]);
}

/// Desde el segundo dialogo de un documento se puede no dejarle abrir mas: los siguientes salen
/// cancelados sin preguntar. Otro documento vuelve a poder.
#[test]
fn a_page_can_be_stopped_from_asking_again() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = sites();
    let script = [
        open(s.port, "/"),
        "js setTimeout(() => dio('tanda', confirm(1), confirm(2), confirm(3), prompt(4)))\n".into(),
        answer("tecla enter"),
        // Foco en la casilla (Aceptar, Cancelar, casilla) e Intro: acepta y marca.
        answer("tecla tab\ntecla tab\ntecla space\ntecla enter"),
        "js document.title = 'hecho'\nesperar_titulo hecho 120\n".into(),
        open(s.port, "/"),
        "js preguntar('otro')\n".into(),
        answer("tecla enter"),
        "js setTimeout(() => dio('raton', confirm(1), confirm(2)))\n".into(),
        answer("clic_pregunta silenciar\nclic_pregunta permitir"),
        "js document.title = 'hecho'\nesperar_titulo hecho 120\nsalir\n".into(),
    ]
    .concat();
    run("callar", &script);
    // El tercero de la primera tanda no pregunto; `preguntar` en el segundo documento, si, y ya es
    // el primero: la casilla sale en el siguiente, que aqui es el 1 de «raton».
    assert_eq!(s.answers(), ["tanda/true/true/false/null", "otro/true", "raton/true/false"]);
}
