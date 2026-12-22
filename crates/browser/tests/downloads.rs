//! Descargas automaticas de extremo a extremo: el navegador entero, con el renderer real en su
//! sandbox, y un servidor propio en 127.0.0.1.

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

/// La pagina navega 50 veces, sin gesto del usuario, a archivos adjuntos. Cada navegacion
/// empieza cuando la anterior ya se decidio: la primera cuando su conexion se cerro (descarga
/// terminada o cancelada), las demas cuando su respuesta ya esta escrita.
const PAGE: &str = r#"<!doctype html><title>lista</title><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
(async () => {
  for (let i = 0; i < 50; i++) {
    location.href = '/dl' + i;
    if (i === 0) { while (await n('cerradas') < 1) await pause(); }
    else { while (await n('escritas') < i + 1) await pause(); }
  }
  document.title = 'hecho';
})();
</script>"#;

/// Con permiso para descargar varios archivos: 12 descargas lentas seguidas, alternando dos
/// servidores (127.0.0.1 y localhost, para no topar con el limite de conexiones por servidor).
/// Al final, cuantas siguen descargandose.
const PAGE_MANY: &str = r#"<!doctype html><title>lista</title><script>
const n = async (q) => +(await (await fetch('/estado?' + q)).text());
const pause = () => new Promise(r => setTimeout(r, 20));
(async () => {
  for (let i = 0; i < 12; i++) {
    location.href = (i % 2 ? 'http://localhost:' + location.port : '') + '/lento' + i;
    while (await n('lentas') < i + 1) await pause();
  }
  while (await n('lentas_cerradas') < 4) await pause();
  document.title = 'hecho ' + (await n('lentas') - await n('lentas_cerradas'));
})();
</script>"#;

#[derive(Default)]
struct Counters {
    written: AtomicUsize,
    closed: AtomicUsize,
    slow: AtomicUsize,
    slow_closed: AtomicUsize,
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
    let page = Arc::new(page);
    let c = Arc::new(Counters::default());
    let c2 = c.clone();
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
                    if path.starts_with("/dl") {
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
                    if path.starts_with("/lento") {
                        // Descarga larga: sigue mientras el cliente la lea.
                        let head = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=\"lento.bin\"\r\nContent-Length: 1000000000\r\n\r\n";
                        let mut ok = s.write_all(head.as_bytes()).is_ok();
                        c.slow.fetch_add(1, Ordering::SeqCst);
                        let chunk = [b'a'; 512];
                        while ok {
                            std::thread::sleep(std::time::Duration::from_millis(20));
                            ok = s.write_all(&chunk).is_ok();
                        }
                        c.slow_closed.fetch_add(1, Ordering::SeqCst);
                        return;
                    }
                    if path.starts_with("/emergente") {
                        c.popups.fetch_add(1, Ordering::SeqCst);
                    }
                    let ok = match path.as_str() {
                        "/estado?cerradas" => reply(&mut s, "text/plain", "", c.closed.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?escritas" => reply(&mut s, "text/plain", "", c.written.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?lentas" => reply(&mut s, "text/plain", "", c.slow.load(Ordering::SeqCst).to_string().as_bytes()),
                        "/estado?lentas_cerradas" => reply(&mut s, "text/plain", "", c.slow_closed.load(Ordering::SeqCst).to_string().as_bytes()),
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
    c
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
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_titulo hecho 300\ntitulo titulos.txt\norden bloquear\nsalir\n"
    );
    let (dir, titles) = run("clic", &script, |_| {});
    assert_eq!(titles, ["hecho"]);
    assert_eq!(downloaded(&dir), ["archivo.bin"], "un clic, una descarga");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo mismo con las respuestas en el orden contrario al pedido: la de `location.href` (sin gesto,
/// la descarga gratis del sitio) llega antes que la de `window.open` (la del gesto), que ya no
/// pasa sin preguntar.
#[test]
fn a_click_is_one_gesture_in_either_order() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_CLICK);
    // `/dl0` (la ventana nueva) no contesta hasta que la descarga de `/dl1` esta en disco.
    let first = std::env::temp_dir().join(format!("rsmium-descargas-orden-{}", std::process::id())).join("perfil").join("Descargas").join("archivo.bin");
    c.hold_dl0.set(first).unwrap();
    // Sin cambiar de pestana a mano: «hecho» solo se ve si la de la descarga se cerro y la de la
    // pagina volvio a estar activa.
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_descargas 1 120\n\
         esperar_titulo hecho 120\ntitulo titulos.txt\ninforme informe.txt\norden bloquear\nsalir\n"
    );
    let (dir, titles) = run("orden", &script, |_| {});
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(downloaded(&dir), ["archivo.bin"], "un clic, una descarga: {titles:?} {}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert!(!diag("informe.txt").contains("pestana 1:"), "{}", diag("informe.txt"));
    let _ = std::fs::remove_dir_all(&dir);
}

/// La pregunta de la pestana que se cerro sin descargar sigue en la de la pagina: al permitirla,
/// la descarga empieza.
#[test]
fn the_question_of_a_closed_popup_moves_to_its_opener() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, c) = server(PAGE_CLICK);
    let first = std::env::temp_dir().join(format!("rsmium-descargas-permitir-{}", std::process::id())).join("perfil").join("Descargas").join("archivo.bin");
    c.hold_dl0.set(first).unwrap();
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo cargada 120\nclic 450 400\nesperar_descargas 1 120\n\
         esperar_titulo hecho 120\norden permitir\nesperar_descargas 2 120\ntitulo titulos.txt\ninforme informe.txt\nsalir\n"
    );
    let (dir, titles) = run("permitir", &script, |_| {});
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(downloaded(&dir).len(), 2, "{titles:?} {}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    let _ = std::fs::remove_dir_all(&dir);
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
    script.push_str("esperar_titulo hecho 600\nesperar_descargas 64 600\ntitulo titulos.txt\ninforme informe.txt\norden bloquear\nsalir\n");
    let (dir, titles) = run("sitios", &script, |_| {});
    // Si falla, que diga que espera se agoto y en que estado quedo la pestana.
    let diag = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
    assert_eq!(titles, ["hecho"], "{}{}", diag("prueba.log"), diag("informe.txt"));
    assert_eq!(downloaded(&dir).len(), 64, "el sitio 65 pregunta");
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
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\ntitulo titulos.txt\nnavegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo otra 120\ntitulo titulos.txt\nsalir\n"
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
    let files: Vec<String> = std::fs::read_dir(dir.join("perfil").join("Descargas"))
        .map(|r| r.filter_map(|e| e.ok()).map(|e| e.file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    assert_eq!(files, ["archivo.bin"], "solo la primera descarga automatica");
    assert_eq!(std::fs::read(dir.join("perfil").join("Descargas").join("archivo.bin")).unwrap(), b"contenido");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Aun con permiso, las descargas a la vez tienen tope (una fraccion de los hilos de red, 8 con
/// los 32 por defecto): de 12 seguidas, 8 siguen descargandose y las otras 4 no empiezan.
#[test]
fn simultaneous_downloads_are_capped() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(PAGE_MANY);
    let dir = std::env::temp_dir().join(format!("rsmium-descargas-tope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // El sitio ya tiene permiso para descargar varios archivos.
    let mut profile = rsmium::profile::Profile::open(&dir.join("perfil"));
    profile.settings.set_permission(&format!("http://127.0.0.1:{port}"), rsmium::profile::PERMISSION_AUTO_DOWNLOADS, Some(true));
    profile.dirty_settings = true;
    profile.save();
    drop(profile);
    let script = format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\ntitulo titulos.txt\nsalir\n");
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
    assert_eq!(titles.trim(), "hecho 8", "8 descargas a la vez como mucho");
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
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\ntitulo titulos.txt\ntecla ctrl+shift+n\nventana 1\nnavegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo hecho 300\ntitulo titulos.txt\nsalir\n"
    );
    let (dir, titles) = run("incognito", &script, |_| {});
    assert_eq!(titles, ["hecho", "hecho"]);
    assert_eq!(downloaded(&dir).len(), 2, "una en cada perfil");
    let _ = std::fs::remove_dir_all(&dir);
}
