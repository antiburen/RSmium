//! Descargas automaticas de extremo a extremo: el navegador entero, con el renderer real en su
//! sandbox, y un servidor propio en 127.0.0.1.

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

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
    let c = Arc::new(Counters::default());
    let c2 = c.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let c = c2.clone();
            std::thread::spawn(move || {
                while let Some(head) = read_head(&mut s) {
                    let path = head.split(' ').nth(1).unwrap_or("/").to_string();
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
    (port, c)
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
