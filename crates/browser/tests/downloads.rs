//! Descargas automaticas de extremo a extremo: el navegador entero, con el renderer real en su
//! sandbox, y un servidor propio en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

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

/// La pagina navega 50 veces, sin gesto del usuario, a archivos adjuntos. Cada navegacion empieza
/// cuando el navegador ya ha decidido la anterior (que el servidor la haya escrito no basta: otra
/// navegacion cancela la que aun no se ha decidido): en las dos primeras lo dice el guion (la
/// primera descargada, la segunda preguntando); las demas (`/dlsin<i>`) no acaban nunca de
/// llegar, y su conexion solo se corta cuando el navegador las rechaza.
const PAGE: &str = r#"<!doctype html><title>lista</title><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
(async () => {
  for (let i = 0; i < 50; i++) {
    location.href = (i < 2 ? '/dl' : '/dlsin') + i;
    if (i < 2) await new Promise(r => window.sigue = r);
    else while (await n('cortadas') < i - 1) await pause();
  }
  document.title = 'hecho';
})();
</script>"#;

/// Con permiso para descargar varios archivos: `pedir(i)` baja `/cola<i>`, alternando dos
/// servidores (127.0.0.1 y localhost, para no topar con el limite de conexiones por servidor).
/// Ninguna acaba hasta que se abre la compuerta (`/abrir`). La llama el guion (`pedir_cola`).
const PAGE_QUEUE: &str = r#"<!doctype html><title>lista</title><script>
window.pedir = i => { location.href = (i % 2 ? 'http://localhost:' + location.port : '') + '/cola' + i; };
document.title = 'preparada';
</script>"#;

/// Otro sitio (sin permiso ni gesto): `pedir(i)` baja `/cola<i>`.
const PAGE_AUTO: &str = r#"<!doctype html><title>cargando</title><script>
window.pedir = i => { location.href = '/cola' + i; };
document.title = 'auto';
</script>"#;

/// `pedir(i)` baja `/cola<i>` por GET de los dos primeros servidores de la busqueda
/// (`?p0,p1,...`); `enviar(j)` manda un formulario POST que acaba en descarga a uno de los
/// siguientes, cada uno al suyo.
const PAGE_POST: &str = r#"<!doctype html><title>lista</title><script>
const ports = location.search.slice(1).split(',');
window.pedir = i => { location.href = 'http://127.0.0.1:' + ports[i % 2] + '/cola' + i; };
window.enviar = j => {
  const f = document.createElement('form');
  f.method = 'post';
  f.action = 'http://127.0.0.1:' + ports[2 + j] + '/post' + j;
  const v = document.createElement('input');
  v.name = 'a';
  v.value = String(j);
  f.appendChild(v);
  document.body.appendChild(f);
  f.submit();
};
document.title = 'preparada';
</script>"#;

/// Contenido de la descarga `/cola<i>` o `/post<i>` (`file` es `cola<i>` o `post<i>`).
fn queue_body(file: &str) -> Vec<u8> {
    format!("pieza {file}\n").repeat(1000).into_bytes()
}

#[derive(Default)]
struct Counters {
    written: AtomicUsize,
    closed: AtomicUsize,
    /// Respuestas `/dlsin<i>` que el cliente corto.
    cut: AtomicUsize,
    /// Peticiones de `/cola<i>` (contando las que se piden de nuevo) y de `/post<i>`.
    queue: AtomicUsize,
    posts: AtomicUsize,
    gate: std::sync::atomic::AtomicBool,
    popups: AtomicUsize,
    /// Si esta puesto, `/dl0` no contesta hasta que exista este archivo.
    hold_dl0: OnceLock<std::path::PathBuf>,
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

fn reply(s: &mut TcpStream, ty: &str, extra: &str, body: &[u8]) -> bool {
    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: {ty}\r\n{extra}Content-Length: {}\r\n\r\n", body.len());
    s.write_all(head.as_bytes()).and_then(|_| s.write_all(body)).is_ok()
}

fn server(page: &'static str) -> (u16, Arc<Counters>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    (port, server_on(l, page.to_string()))
}

fn server_on(l: TcpListener, page: String) -> Arc<Counters> {
    let c = Arc::new(Counters::default());
    serve(l, page, c.clone());
    c
}

/// Sirve en `l` con los contadores `c` (varios servidores pueden compartirlos).
fn serve(l: TcpListener, page: String, c2: Arc<Counters>) {
    let page = Arc::new(page);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let (c, page) = (c2.clone(), page.clone());
            std::thread::spawn(move || {
                while let Some(head) = read_head(&mut s) {
                    let path = head.split(' ').nth(1).unwrap_or("/").to_string();
                    if path == "/dl0"
                        && let Some(f) = c.hold_dl0.get()
                    {
                        while !f.exists() {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                        }
                    }
                    if path.starts_with("/dlsin") {
                        // Anuncia un cuerpo que no acaba: un byte cada poco hasta que el cliente
                        // corta.
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"archivo.bin\"\r\nContent-Length: 1000000\r\nConnection: close\r\n\r\n";
                        let mut ok = s.write_all(head.as_bytes()).is_ok();
                        c.written.fetch_add(1, Ordering::SeqCst);
                        while ok {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            ok = s.write_all(b"x").is_ok();
                        }
                        c.cut.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    if path.starts_with("/dl") {
                        // La que llega tarde: no contesta hasta que se abre la compuerta.
                        if path == "/dltarde" {
                            c.queue.fetch_add(1, Ordering::SeqCst);
                            while !c.gate.load(Ordering::SeqCst) {
                                std::thread::sleep(std::time::Duration::from_millis(5));
                            }
                        }
                        let ok = reply(
                            &mut s,
                            "application/octet-stream",
                            "Content-Disposition: attachment; filename=\"archivo.bin\"\r\nConnection: close\r\n",
                            b"contenido",
                        );
                        c.written.fetch_add(1, Ordering::SeqCst);
                        if ok {
                            // El cliente cierra cuando la descarga termina o se cancela.
                            let _ = s.shutdown(Shutdown::Write);
                            let mut sink = [0u8; 256];
                            while matches!(s.read(&mut sink), Ok(n) if n > 0) {}
                        }
                        c.closed.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    if path.starts_with("/cola") || path.starts_with("/post") {
                        // El cuerpo del formulario se lee entero (cerrar sin leerlo cortaria la respuesta).
                        let len = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse().unwrap_or(0)));
                        let mut form = vec![0u8; len.unwrap_or(0)];
                        let _ = s.read_exact(&mut form);
                        // Cabecera enseguida; el cuerpo, al abrirse la compuerta.
                        let file = &path[1..];
                        let body = queue_body(file);
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"{file}.bin\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let ok = s.write_all(head.as_bytes()).is_ok();
                        let counter = if path.starts_with("/post") { &c.posts } else { &c.queue };
                        counter.fetch_add(1, Ordering::SeqCst);
                        // Mientras, un byte cada medio segundo: la conexion no pasa el plazo de lectura
                        // del cliente aunque el equipo vaya lento.
                        let (mut sent, mut ticks, mut ok) = (0, 0, ok);
                        while ok && !c.gate.load(Ordering::SeqCst) {
                            std::thread::sleep(std::time::Duration::from_millis(5));
                            ticks += 1;
                            if ticks % 100 == 0 && sent + 1 < body.len() {
                                ok = s.write_all(&body[sent..sent + 1]).is_ok();
                                sent += 1;
                            }
                        }
                        let _ = s.write_all(&body[sent..]);
                        return;
                    }
                    if path == "/abrir" {
                        c.gate.store(true, Ordering::SeqCst);
                    }
                    if path.starts_with("/emergente") {
                        c.popups.fetch_add(1, Ordering::SeqCst);
                    }
                    let ok = match path.as_str() {
                        "/estado?cortadas" => reply(&mut s, "text/plain", "", c.cut.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?cerradas" => reply(&mut s, "text/plain", "", c.closed.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?escritas" => reply(&mut s, "text/plain", "", c.written.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?cola" => reply(&mut s, "text/plain", "", c.queue.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/abrir" => reply(&mut s, "text/plain", "", b"ok"),
                        "/auto" => reply(&mut s, "text/html; charset=utf-8", "", PAGE_AUTO.as_bytes()),
                        "/aislada" => {
                            let csp = "Content-Security-Policy: sandbox allow-scripts allow-same-origin allow-popups\r\n";
                            reply(&mut s, "text/html; charset=utf-8", csp, page.as_bytes())
                        }
                        "/otra" => reply(&mut s, "text/html; charset=utf-8", "", b"<!doctype html><title>otra</title>"),
                        _ => reply(&mut s, "text/html; charset=utf-8", "", page.as_bytes()),
                    };
                    if !ok {
                        return;
                    }
                }
            });
        }
    });
}

/// Ejecuta el navegador con `script` y un perfil propio; devuelve su carpeta y los titulos.
fn run(tag: &str, script: &str, setup: impl FnOnce(&mut rsmium::profile::Profile)) -> (std::path::PathBuf, Vec<String>) {
    let dir = std::env::temp_dir().join(format!("rsmium-descargas-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut profile = rsmium::profile::Profile::open(&dir.join("perfil"));
    setup(&mut profile);
    profile.dirty_settings = true;
    profile.save();
    drop(profile);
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
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    (dir, titles)
}

fn downloaded(dir: &std::path::Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir.join("perfil").join("Descargas"))
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

/// Una pulsacion vale para una sola navegacion con gesto: la pagina que, en un clic, abre una
/// pestana que descarga y ademas descarga en la suya solo consigue la primera descarga (antes,
/// todas las navegaciones de los segundos siguientes al clic contaban como del usuario). La
/// pestana abierta para la descarga se cierra y la de la pagina vuelve a estar activa.
const PAGE_CLICK: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh"><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
document.addEventListener('mousedown', async () => {
  window.open('/dl0');
  location.href = '/dl1';
  while (await n('escritas') < 2) await pause();
  while (await n('cerradas') < 1) await pause();
  document.title = 'hecho';
});
document.title = 'cargada';
</script>"#;

/// Las dos descargas de un clic, con la del usuario (pedida primero) llegando la ultima.
const PAGE_LATE_CLICK: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh"><script>
document.addEventListener('mousedown', () => {
  window.open('/dltarde');
  location.href = '/dl1';
});
document.title = 'cargada';
</script>"#;

/// Se decide por el orden en que se pidieron: la de la pagina llega antes, pero espera a la del
/// clic, que se pidio primero y se lleva la gratis; despues pregunta.
#[test]
fn downloads_are_decided_in_the_order_they_were_asked() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_LATE_CLICK);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_retenida 120\n\
         tecla ctrl+1\njs fetch('/abrir')\nesperar_pregunta_descarga 120\nreloj 0\nreloj 500\nclic_pregunta bloquear\nesperar_descargas 1 120\nsalir\n"
    );
    let (dir, _) = run("orden", &script, |_| {});
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    assert!(!log.contains("no hay pregunta"), "la de la pagina pregunta: {log}");
    assert_eq!(downloaded(&dir), ["archivo.bin"], "un clic, una descarga");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Al reves: la pagina pide su descarga antes del clic y su respuesta llega despues. La del clic
/// no le quita la gratis, que era suya por orden.
const PAGE_EARLIER: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh"><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
document.addEventListener('mousedown', () => window.open('/dl0'));
(async () => {
  location.href = '/dltarde';
  while (await n('cola') < 1) await pause();
  document.title = 'cargada';
})();
</script>"#;

#[test]
fn a_click_does_not_take_the_download_asked_before_it() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_EARLIER);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_titulo cargada 120\nclic 450 400\nesperar_descargas 1 120\n\
         js fetch('/abrir')\nesperar_descargas 2 120\ninforme informe.txt\nsalir\n"
    );
    let (dir, _) = run("antes", &script, |_| {});
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(c.written.load(Ordering::SeqCst), 2, "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(downloaded(&dir).len(), 2, "las dos se descargan: {}{}", diag("prueba.log"), diag("informe.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Una pulsacion abre como mucho una ventana emergente (como el bloqueador de Chrome): de tres
/// `window.open` en un clic solo llega la primera.
const PAGE_POPUPS: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh"><script>
if (location.pathname.startsWith('/emergente')) {
  document.title = 'emergente';
} else {
  document.addEventListener('mousedown', () => {
    // Con `#nombres`, cada una con un nombre de ventana distinto (otro camino del navegador).
    for (let i = 0; i < 3; i++) location.hash === '#nombres' ? window.open('/emergente' + i, 'ventana' + i) : window.open('/emergente' + i);
  });
  document.title = 'cargada';
}
</script>"#;

#[test]
fn a_click_opens_one_popup() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_POPUPS);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_titulo emergente 120\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("emergentes", &script, |_| {});
    assert_eq!(titles, ["emergente"]);
    assert_eq!(c.popups.load(Ordering::SeqCst), 1, "una pulsacion, una ventana");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo mismo con `window.open(url, nombre)` y nombres que no existen: una sola.
#[test]
fn a_click_opens_one_named_popup() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_POPUPS);
    let script = format!(
        "navegar http://127.0.0.1:{port}/#nombres\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_titulo emergente 120\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("emergentes-nombres", &script, |_| {});
    assert_eq!(titles, ["emergente"]);
    assert_eq!(c.popups.load(Ordering::SeqCst), 1, "una pulsacion, una ventana");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_click_is_one_gesture() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_CLICK);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_titulo hecho 300\nesperar_descargas 1 120\nesperar_pregunta_descarga 120\ntitulo titulos.txt\norden bloquear\nsalir\n"
    );
    let (dir, titles) = run("clic", &script, |_| {});
    assert_eq!(titles, ["hecho"]);
    assert_eq!(downloaded(&dir), ["archivo.bin"], "un clic, una descarga");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo mismo con las respuestas en el orden contrario al pedido: la de `location.href` (sin gesto)
/// llega antes que la de `window.open` (la del gesto) y espera a que se decida: la descarga es la
/// del gesto, y despues la de la pagina pregunta.
#[test]
fn a_click_is_one_gesture_in_either_order() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_CLICK);
    // `/dl0` (la ventana nueva) no contesta hasta que la respuesta de `/dl1` esta retenida.
    let held = std::env::temp_dir().join(format!("rsmium-descargas-contrario-{}", std::process::id())).join("retenida.txt");
    c.hold_dl0.set(held).unwrap();
    // Sin cambiar de pestana a mano: «hecho» solo se ve si la de la descarga se cerro y la de la
    // pagina volvio a estar activa.
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_retenida 120\n\
         descargas retenida.txt\nesperar_descargas 1 120\nesperar_titulo hecho 120\nesperar_pregunta_descarga 120\n\
         titulo titulos.txt\ninforme informe.txt\norden bloquear\nsalir\n"
    );
    let (dir, titles) = run("contrario", &script, |_| {});
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert!(diag("retenida.txt").starts_with("lista 0 "), "la de la pagina espera: {}", diag("retenida.txt"));
    assert_eq!(downloaded(&dir), ["archivo.bin"], "un clic, una descarga: {titles:?} {}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert!(!diag("informe.txt").contains("pestana 1:"), "{}", diag("informe.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Como `PAGE_CLICK`, pero la pagina pide su descarga antes de abrir la ventana: el gesto es de la
/// suya, y la de la ventana nueva es la que tiene que preguntar.
const PAGE_CLICK_REVERSED: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh"><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
document.addEventListener('mousedown', async () => {
  location.href = '/dl1';
  window.open('/dl0');
  while (await n('escritas') < 2) await pause();
  while (await n('cerradas') < 1) await pause();
  document.title = 'hecho';
});
document.title = 'cargada';
</script>"#;

/// La pregunta de la pestana que se cerro sin descargar sigue en la de la pagina: al permitirla,
/// la descarga empieza.
#[test]
fn the_question_of_a_closed_popup_moves_to_its_opener() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_CLICK_REVERSED);
    let first = std::env::temp_dir().join(format!("rsmium-descargas-permitir-{}", std::process::id())).join("perfil").join("Descargas").join("archivo.bin");
    c.hold_dl0.set(first).unwrap();
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_descargas 1 120\n\
         esperar_titulo hecho 120\nesperar_pregunta_descarga 120\norden permitir\nesperar_descargas 2 120\ntitulo titulos.txt\n\
         informe informe.txt\nsalir\n"
    );
    let (dir, titles) = run("permitir", &script, |_| {});
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(downloaded(&dir).len(), 2, "{titles:?} {}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert!(!diag("informe.txt").contains("pestana 1:"), "{}", diag("informe.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Pagina cuya unica superficie es un marco de otro sitio (`MARCO`); cuando este le avisa, baja
/// `PROPIA` sin haber recibido ella ningun gesto.
const PAGE_WITH_FRAME: &str = r#"<!doctype html><title>lista</title><body style="margin:0;height:100vh">
<iframe src="MARCO" style="position:fixed;left:0;top:0;width:100%;height:100%;border:0"></iframe><script>
addEventListener('message', e => {
  if (e.data === 'listo') document.title = 'cargada';
  else location.href = 'PROPIA';
});
</script>"#;

/// El marco: en el clic abre la ventana de su consulta (gasta el gesto) y avisa a la pagina. Se
/// dice listo cuando ya ha pintado.
const PAGE_FRAME: &str = r#"<!doctype html><title>marco</title><body style="margin:0;height:100vh;background:#eee"><script>
addEventListener('mousedown', () => {
  window.open(location.search.slice(1));
  parent.postMessage('clic', '*');
});
requestAnimationFrame(() => requestAnimationFrame(() => parent.postMessage('listo', '*')));
</script>"#;

/// Una pagina (`127.0.0.1`) con un marco de otro sitio (`localhost`) en el que un clic baja
/// `window` desde el marco y `own` desde la pagina. Devuelve el puerto de la pagina.
fn frame_server(window: &str, own: &str) -> (u16, Arc<Counters>) {
    let top = TcpListener::bind("127.0.0.1:0").unwrap();
    let frame = TcpListener::bind("127.0.0.1:0").unwrap();
    let (port, other) = (top.local_addr().unwrap().port(), frame.local_addr().unwrap().port());
    let page = PAGE_WITH_FRAME.replace("MARCO", &format!("http://localhost:{other}/?{window}")).replace("PROPIA", own);
    let c = server_on(top, page);
    serve(frame, PAGE_FRAME.to_string(), c.clone());
    (port, c)
}

/// Una pulsacion, una descarga, tambien si el gesto lo gasta un marco de otro sitio y la pagina
/// baja lo suyo, que no comparte sitio con el marco ni su descarga gratis. En los dos ordenes de
/// llegada.
#[test]
fn a_click_in_a_cross_site_frame_is_one_download() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    for (tag, window, own) in [("marco-antes", "/dl1", "/dl0"), ("marco-despues", "/dl0", "/dl1")] {
        let (port, c) = frame_server(window, own);
        let dir = std::env::temp_dir().join(format!("rsmium-descargas-{tag}-{}", std::process::id()));
        // Con `/dl0` para la pagina, llega antes la del marco; si es la del marco, la de la pagina.
        let (release, wait) = match own {
            "/dl0" => (dir.join("perfil").join("Descargas").join("archivo.bin"), "esperar_descargas 1 120"),
            _ => (dir.join("retenida.txt"), "esperar_retenida 120\ndescargas retenida.txt"),
        };
        c.hold_dl0.set(release).unwrap();
        let script = format!(
            "navegar http://127.0.0.1:{port}/\nesperar_titulo cargada 120\nclic 450 400\n{wait}\n\
             esperar_pregunta_descarga 120\ndescargas estado.txt\norden bloquear\nsalir\n"
        );
        let (dir, _) = run(tag, &script, |_| {});
        let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
        assert_eq!(downloaded(&dir), ["archivo.bin"], "{tag}: {}", diag("prueba.log"));
        assert!(diag("estado.txt").starts_with("lista 1 "), "{tag}: {}{}", diag("estado.txt"), diag("prueba.log"));
        if own == "/dl1" {
            assert!(diag("retenida.txt").starts_with("lista 0 "), "la de la pagina espera: {}", diag("retenida.txt"));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Con la lista de sitios de la pestana llena (64), un sitio nuevo ya no tiene descarga gratis:
/// pregunta. La pestana pasa por 65 sitios (un servidor por puerto) y cada uno hace una
/// descarga automatica: solo se guardan las 64 primeras.
///
/// El guion lleva la pestana de un sitio al siguiente solo cuando el navegador ya no tiene
/// ninguna descarga en curso (`esperar_descargas`): que el servidor vea la conexion cerrada no
/// quiere decir que el archivo este escrito, y con el equipo cargado las descargas anteriores
/// aun ocupaban plaza (el tope de descargas a la vez cancelaba las nuevas) o quedaban a medias al
/// salir.
#[test]
fn full_site_list_asks() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let listeners: Vec<TcpListener> = (0..65).map(|_| TcpListener::bind("127.0.0.1:0").unwrap()).collect();
    let ports: Vec<u16> = listeners.iter().map(|l| l.local_addr().unwrap().port()).collect();
    for (i, l) in listeners.into_iter().enumerate() {
        // Cada pagina descarga sin gesto. La ultima no espera a que se decida (su descarga queda
        // en la pregunta): avisa en cuanto la respuesta esta escrita.
        let after = if i + 1 < ports.len() { "" } else { "while (await n('escritas') < 1) await pause(); document.title = 'hecho';" };
        let page = format!(
            "<!doctype html><title>sitio {i}</title><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
(async () => {{ location.href = '/dl'; {after} }})();
</script>"
        );
        server_on(l, page);
    }
    let mut script = String::new();
    for (i, p) in ports.iter().enumerate() {
        script.push_str(&format!("navegar http://127.0.0.1:{p}/\n"));
        if i + 1 < ports.len() {
            script.push_str(&format!("esperar_descargas {} 600\n", i + 1));
        }
    }
    // Tambien antes de salir: ninguna descarga a medias.
    script.push_str(
        "esperar_titulo hecho 600\nesperar_pregunta_descarga 600\nesperar_descargas 64 600\ntitulo titulos.txt\ninforme informe.txt\norden bloquear\nsalir\n",
    );
    let (dir, titles) = run("sitios", &script, |_| {});
    // Si falla, que diga que espera se agoto y en que estado quedo la pestana.
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(downloaded(&dir).len(), 64, "el sitio 65 pregunta");
    assert!(!diag("prueba.log").contains("plazo agotado"), "{}", diag("prueba.log"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Una pagina que lanza 50 descargas automaticas (sin gesto) solo consigue la primera: las
/// siguientes piden permiso, que nadie da, y no escriben nada. La pestana sigue navegando.
#[test]
fn automatic_downloads_need_permission_after_the_first() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, counters) = server(PAGE);
    let dir = std::env::temp_dir().join(format!("rsmium-descargas-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Los plazos solo son topes contra cuelgues de la prueba: se espera a lo que pone la pagina.
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_descargas 1 300\njs sigue()\nesperar_pregunta_descarga 300\njs sigue()\nesperar_titulo hecho 300\ntitulo titulos.txt\nnavegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo otra 120\ntitulo titulos.txt\nsalir\n"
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
    let code = rsmium::app::run(opts, std::time::Instant::now());
    assert_eq!(code, 0);
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default();
    assert_eq!(titles.lines().collect::<Vec<_>>(), ["hecho", "otra"], "la pestana sigue viva");
    assert_eq!(counters.written.load(Ordering::SeqCst), 50, "las 50 navegaciones llegaron al servidor");
    assert_eq!(counters.cut.load(Ordering::SeqCst), 48, "las 48 ultimas, rechazadas una a una");
    let files: Vec<String> = std::fs::read_dir(dir.join("perfil").join("Descargas"))
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    assert_eq!(files, ["archivo.bin"], "solo la primera descarga automatica");
    assert_eq!(std::fs::read(dir.join("perfil").join("Descargas").join("archivo.bin")).unwrap(), b"contenido");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Los archivos descargados (`cola<i>` o `post<i>`), cada uno con su contenido.
fn queue_files(dir: &std::path::Path, files: impl Iterator<Item = String>) {
    let mut want: Vec<String> = files.map(|f| format!("{f}.bin")).collect();
    want.sort();
    assert_eq!(downloaded(dir), want);
    for f in &want {
        assert_eq!(std::fs::read(dir.join("perfil").join("Descargas").join(f)).unwrap(), queue_body(&f[..f.len() - ".bin".len()]), "{f}");
    }
}

/// Pide `/cola<i>` a `PAGE_QUEUE` o `PAGE_POST` de una en una: la siguiente solo cuando el
/// navegador ya ha decidido la anterior (empezada o en cola, con 8 a la vez).
fn pedir_cola(ids: std::ops::Range<usize>) -> String {
    ids.map(|i| format!("js pedir({i})\nesperar_cola {} {}\n", (i + 1).min(8), (i + 1).saturating_sub(8))).collect()
}

fn cola(ids: impl Iterator<Item = usize>) -> impl Iterator<Item = String> {
    ids.map(|i| format!("cola{i}"))
}

/// Aun con permiso, las descargas a la vez tienen tope (una fraccion de los hilos de red, 8 con
/// los 32 por defecto). Las que pasan de el esperan turno sin salir en la lista, como en Chrome,
/// y empiezan al quedar plaza, pidiendose de nuevo. Sustituye a `simultaneous_downloads_are_capped`,
/// que fijaba el fallo de antes: de 12 seguidas, las 4 ultimas se cancelaban sin avisar.
#[test]
fn downloads_beyond_the_cap_wait_their_turn() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, counters) = server(PAGE_QUEUE);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_titulo preparada 300\n{}descargas estado.txt\njs fetch('/abrir')\nesperar_descargas 20 600\ndescargas estado.txt\nsalir\n",
        pedir_cola(0..20)
    );
    let (dir, _) = run("cola", &script, |p| {
        p.settings.set_permission(&format!("http://127.0.0.1:{port}"), rsmium::profile::PERMISSION_AUTO_DOWNLOADS, Some(true));
    });
    let state = std::fs::read_to_string(dir.join("estado.txt")).unwrap_or_default();
    assert_eq!(
        state.lines().collect::<Vec<_>>(),
        ["lista 8 en_curso 8 completas 0 fallidas 0 en_cola 12", "lista 20 en_curso 0 completas 20 fallidas 0 en_cola 0"],
        "8 a la vez; las demas esperan sin salir en la lista y acaban todas: {}",
        std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default()
    );
    queue_files(&dir, cola(0..20));
    assert_eq!(counters.queue.load(Ordering::SeqCst), 32, "las 12 que esperaron se pidieron de nuevo");
    let _ = std::fs::remove_dir_all(&dir);
}

/// La descarga automatica gratis de un sitio que tiene que esperar turno no se pierde: empieza al
/// quedar plaza, sin preguntar (antes se cancelaba y el sitio ya la habia gastado). Mientras
/// espera la tiene apartada: otra del mismo sitio pregunta.
#[test]
fn free_automatic_download_waits_its_turn() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_QUEUE);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_titulo preparada 300\n{}navegar http://localhost:{port}/auto\nesperar_titulo auto 300\n\
         js pedir(99)\nesperar_cola 8 1\njs pedir(98)\nesperar_pregunta_descarga\nesperar_cola 8 1\ndescargas estado.txt\njs fetch('/abrir')\nesperar_descargas 9 600\ndescargas estado.txt\nsalir\n",
        pedir_cola(0..8)
    );
    let (dir, _) = run("cola-gratis", &script, |p| {
        p.settings.set_permission(&format!("http://127.0.0.1:{port}"), rsmium::profile::PERMISSION_AUTO_DOWNLOADS, Some(true));
    });
    let state = std::fs::read_to_string(dir.join("estado.txt")).unwrap_or_default();
    assert_eq!(
        state.lines().collect::<Vec<_>>(),
        ["lista 8 en_curso 8 completas 0 fallidas 0 en_cola 1", "lista 9 en_curso 0 completas 9 fallidas 0 en_cola 0"]
    );
    queue_files(&dir, cola((0..8).chain([99])));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Un formulario POST que acaba en descarga no se puede pedir de nuevo: si tiene que esperar
/// turno, su respuesta queda en pausa y empieza despues sin repetir la peticion. Solo caben 8 en
/// pausa; la novena falla a la vista, con su motivo, en vez de perderse.
#[test]
fn posted_downloads_wait_paused() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Cada formulario a su propio servidor: las respuestas en pausa tienen su conexion.
    let (port, counters) = server(PAGE_POST);
    let ports: Vec<String> = (0..11)
        .map(|_| {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            let p = l.local_addr().unwrap().port();
            serve(l, PAGE_POST.to_string(), counters.clone());
            p.to_string()
        })
        .collect();
    // Los 8 primeros formularios esperan en pausa; el noveno falla.
    let forms: String = (0..8).map(|j| format!("js enviar({j})\nesperar_cola 8 {}\n", j + 1)).collect();
    let script = format!(
        "navegar http://127.0.0.1:{port}/?{}\nesperar_titulo preparada 300\n{}{forms}js enviar(8)\nesperar_fallidas 1\nesperar_cola 8 8\ndescargas estado.txt\njs fetch('/abrir')\nesperar_descargas 17 600\ndescargas estado.txt\nsalir\n",
        ports.join(","),
        pedir_cola(0..8)
    );
    let (dir, _) = run("cola-post", &script, |p| {
        p.settings.set_permission(&format!("http://127.0.0.1:{port}"), rsmium::profile::PERMISSION_AUTO_DOWNLOADS, Some(true));
    });
    let state = std::fs::read_to_string(dir.join("estado.txt")).unwrap_or_default();
    let lines: Vec<&str> = state.lines().collect();
    assert_eq!(lines.len(), 4, "{state}");
    assert_eq!(lines[0], "lista 9 en_curso 8 completas 0 fallidas 1 en_cola 8");
    assert_eq!(lines[2], "lista 17 en_curso 0 completas 16 fallidas 1 en_cola 0");
    for l in [lines[1], lines[3]] {
        assert!(l.strip_prefix("post8.bin: ").is_some_and(|r| r.len() > 20), "la novena falla con su motivo: {l}");
    }
    queue_files(&dir, cola(0..8).chain((0..8).map(|j| format!("post{j}"))));
    assert_eq!(counters.posts.load(Ordering::SeqCst), 9, "ningun POST se repite");
    assert_eq!(counters.queue.load(Ordering::SeqCst), 8);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Sin plaza libre, el clic sigue dando una sola descarga: la del gesto se queda con ella y espera
/// turno, y la de la pagina, que habia llegado antes, ya no usa la suya gratis. El gesto lo gasta un
/// marco de otro sitio: la que espera tiene apartada la gratis del marco, no la de la pagina.
#[test]
fn a_click_is_one_download_while_it_waits_its_turn() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, counters) = server(PAGE_QUEUE);
    let (top, frame) = (TcpListener::bind("127.0.0.1:0").unwrap(), TcpListener::bind("127.0.0.1:0").unwrap());
    let (click, other) = (top.local_addr().unwrap().port(), frame.local_addr().unwrap().port());
    serve(top, PAGE_WITH_FRAME.replace("MARCO", &format!("http://localhost:{other}/?/dl0")).replace("PROPIA", "/dl1"), counters.clone());
    serve(frame, PAGE_FRAME.to_string(), counters.clone());
    // `/dl0` (la del marco) no contesta hasta que la respuesta de `/dl1` esta retenida.
    let held = std::env::temp_dir().join(format!("rsmium-descargas-turno-{}", std::process::id())).join("retenida.txt");
    counters.hold_dl0.set(held).unwrap();
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_titulo preparada 300\n{}\
         navegar http://127.0.0.1:{click}/\nesperar_titulo cargada 120\nclic 450 400\nesperar_retenida 120\n\
         descargas retenida.txt\nesperar_pregunta_descarga 120\ndescargas estado.txt\norden bloquear\njs fetch('/abrir')\n\
         esperar_descargas 9 600\ndescargas estado.txt\nsalir\n",
        pedir_cola(0..8)
    );
    let (dir, _) = run("turno", &script, |p| {
        p.settings.set_permission(&format!("http://127.0.0.1:{port}"), rsmium::profile::PERMISSION_AUTO_DOWNLOADS, Some(true));
    });
    let state = std::fs::read_to_string(dir.join("estado.txt")).unwrap_or_default();
    assert_eq!(
        state.lines().collect::<Vec<_>>(),
        ["lista 8 en_curso 8 completas 0 fallidas 0 en_cola 1", "lista 9 en_curso 0 completas 9 fallidas 0 en_cola 0"],
        "{}",
        std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default()
    );
    let mut want: Vec<String> = cola(0..8).map(|f| format!("{f}.bin")).chain(["archivo.bin".into()]).collect();
    want.sort();
    assert_eq!(downloaded(&dir), want);
    let _ = std::fs::remove_dir_all(&dir);
}

/// La descarga automatica gratis de cada sitio se cuenta aparte en incognito: lo que hizo el
/// perfil normal no se nota alli (ni al reves).
const PAGE_ONE: &str = r#"<!doctype html><title>lista</title><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
(async () => {
  const base = await n('cerradas');
  location.href = '/dl';
  while (await n('cerradas') <= base) await pause();
  document.title = 'hecho';
})();
</script>"#;

#[test]
fn incognito_counts_automatic_downloads_apart() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_ONE);
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\nesperar_descargas 1 120\ntitulo titulos.txt\ntecla ctrl+shift+n\nventana 1\nnavegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\nesperar_descargas 2 120\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("incognito", &script, |_| {});
    assert_eq!(titles, ["hecho", "hecho"]);
    assert_eq!(downloaded(&dir).len(), 2, "una en cada perfil");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Cerrar la ultima ventana de incognito olvida que sitios hicieron ya su descarga automatica: en
/// la sesion siguiente, la primera vuelve a ir sin preguntar.
#[test]
fn a_new_incognito_session_starts_its_automatic_downloads_over() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_ONE);
    let visit = format!("tecla ctrl+shift+n\nventana 1\nnavegar http://127.0.0.1:{port}/\nesperar_carga\n");
    let script = format!(
        "{visit}esperar_titulo hecho 300\nesperar_descargas 1 120\ntitulo titulos.txt\ncerrar_ventana\nventana 0\n\
         {visit}esperar_titulo hecho 60\nesperar_descargas 1 60\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("sesiones", &script, |_| {});
    assert_eq!(titles, ["hecho", "hecho"]);
    assert_eq!(downloaded(&dir).len(), 2, "una en cada sesion de incognito");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Una pagina que descarga dos archivos seguidos sin gesto: el segundo pregunta.
const PAGE_TWO: &str = r#"<!doctype html><title>dos</title><script>
(async () => {
  location.href = '/dl';
  // La segunda, cuando el guion ha visto la primera descargada.
  await new Promise(r => window.sigue = r);
  location.href = '/dl';
})();
</script>"#;

/// La pregunta de descargar varios archivos tampoco se contesta con el raton recien aparecida. Con
/// la primera descarga ya escrita, la primera pulsacion cierra su burbuja si esta abierta y la
/// segunda ya cae en el boton.
#[test]
fn a_downloads_prompt_just_shown_ignores_clicks() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_TWO);
    let script = format!(
        "reloj 0\nnavegar http://127.0.0.1:{port}/\nesperar_descargas 1 60\njs sigue()\nesperar_pregunta_descarga 120\n\
         clic_pregunta bloquear\nclic_pregunta bloquear\nreloj 500\nclic_pregunta permitir\nesperar_descargas 2 60\nsalir\n"
    );
    let (dir, _) = run("pregunta", &script, |_| {});
    assert_eq!(downloaded(&dir).len(), 2, "el clic temprano no la bloqueo");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Un documento con `sandbox` en su CSP y sin `allow-downloads` no descarga nada, tambien el de la
/// pestana.
const PAGE_SANDBOXED: &str = r#"<!doctype html><title>lista</title><script>
const n = async () => +(await (await fetch('/estado?cerradas')).text());
document.addEventListener('mousedown', async () => {
  window.open('/dl2');
  location.href = '/dl1';
  while (await n() < 2) await new Promise(r => setTimeout(r, 20));
  document.title = 'hecho';
});
document.title = 'cargada';
</script>"#;

#[test]
fn a_sandboxed_document_downloads_nothing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_SANDBOXED);
    let script = format!(
        "navegar http://127.0.0.1:{port}/aislada\nesperar_titulo cargada 120\nclic 450 400\nesperar_pestanas 120 127.0.0.1\ntecla ctrl+1\n\
         esperar_titulo hecho 120\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("aislada", &script, |_| {});
    assert_eq!(titles, ["hecho"]);
    assert_eq!(downloaded(&dir), Vec::<String>::new());
    let _ = std::fs::remove_dir_all(&dir);
}
