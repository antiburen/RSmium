//! El navegador entero, con el renderer real en su sandbox: los ajustes por sitio que el usuario
//! elige desde la interfaz.
//!
//! - Cookies y datos bloqueados: el documento siguiente no ve ni guarda ninguno, con los mismos
//!   errores que Chrome (tambien en sus workers), y lo que habia se queda.
//! - Web Locks, igual; `BroadcastChannel` sigue, como en Chrome.
//! - El zoom de un sitio se recuerda; el de incognito vive solo en su sesion.
//!
//! Servidor solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::profile::Profile;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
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

/// Sirve `page` en cualquier ruta y anota las cabeceras de cada peticion.
fn server(page: &'static str) -> (u16, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log = Arc::new(Mutex::new(Vec::new()));
    let seen = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let seen = seen.clone();
            std::thread::spawn(move || {
                while let Some(head) = read_head(&mut s) {
                    seen.lock().unwrap().push(head);
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\r\n", page.len());
                    if s.write_all(out.as_bytes()).and_then(|_| s.write_all(page.as_bytes())).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (port, log)
}

/// Ejecuta el guion con el perfil de `dir` y devuelve las lineas de `titulos.txt` y el registro.
fn run_in(dir: &Path, script: &str) -> (Vec<String>, String) {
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
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    (titles, log)
}

fn fresh_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rsmium-sitio-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Titulo `<consulta> ...` con lo que la pagina y un worker suyo consiguen usar.
const PROBE: &str = r#"<!doctype html><title>cargando</title><body><script>
const idb = () => new Promise(done => {
  try {
    const r = indexedDB.open('d');
    r.onsuccess = () => { r.result.close(); done('ok'); };
    r.onerror = () => done(r.error.name);
  } catch (e) { done('lanza ' + e.name); }
});
const cache = () => caches.open('c').then(() => 'ok', e => e.name);
(async () => {
  const out = [location.search.slice(1)];
  try { out.push('ls ' + localStorage.getItem('k')); localStorage.setItem('k', 'v'); } catch (e) { out.push('ls ' + e.name); }
  try { sessionStorage.setItem('k', 'v'); out.push('ss ok'); } catch (e) { out.push('ss ' + e.name); }
  document.cookie = 'c=1; max-age=600';
  out.push('ck [' + document.cookie + '] ' + navigator.cookieEnabled);
  out.push('idb ' + await idb());
  out.push('cache ' + await cache());
  const code = `const idb = ${idb}; const cache = ${cache}; (async () => postMessage((await idb()) + ' ' + (await cache())))();`;
  const w = new Worker(URL.createObjectURL(new Blob([code])));
  out.push('w ' + await new Promise(done => w.onmessage = e => done(e.data)));
  document.title = out.join(' | ');
})();
</script>"#;

#[test]
fn a_blocked_site_neither_reads_nor_stores_from_the_next_load() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, seen) = server(PROBE);
    let dir = fresh_dir("bloqueado");
    // Los plazos solo son topes contra cuelgues de la prueba.
    let go = |n: u32| format!("navegar http://127.0.0.1:{port}/?n{n}\nesperar_carga\nesperar_titulo n{n} 180\ntitulo titulos.txt\n");
    let listed = "navegar rsm://ajustes/\nesperar_carga\najustes_cookies lista.txt\n";
    let script = [
        go(1),
        // Los botones de la informacion del sitio; vale desde la carga siguiente.
        "orden bloquear_cookies_sitio\nesperar 300\n".to_string(),
        go(2),
        // Incognito hereda la regla, y lo que alli se cambie no sale de alli.
        "tecla ctrl+shift+n\nventana 1\nesperar 300\n".to_string(),
        go(3),
        "orden permitir_cookies_sitio\nesperar 300\n".to_string(),
        go(4),
        "regla_cookies privado.example bloquear\n".to_string(),
        "cerrar_ventana\nventana 0\nesperar 300\n".to_string(),
        go(5),
        listed.to_string(),
        "quitar_ajuste_cookies ck:127.0.0.1\n".to_string(),
        go(6),
        "salir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    let lists = std::fs::read_to_string(dir.join("lista.txt")).unwrap_or_default();
    let profile = Profile::open(&dir.join("perfil"));
    let rules: Vec<String> = profile.settings.permissions.iter().map(|p| p.0.clone()).filter(|k| k.starts_with("ck:")).collect();
    drop(profile);
    let _ = std::fs::remove_dir_all(&dir);
    let free = |n: u32, ls: &str| format!("n{n} | ls {ls} | ss ok | ck [c=1] true | idb ok | cache ok | w ok ok");
    let blocked =
        |n: u32| format!("n{n} | ls SecurityError | ss SecurityError | ck [] false | idb UnknownError | cache SecurityError | w UnknownError SecurityError");
    // Permitida en incognito, con su almacenamiento propio; lo del perfil seguia ahi al quitarla.
    assert_eq!(titles, [free(1, "null"), blocked(2), blocked(3), free(4, "null"), blocked(5), free(6, "v")], "{log}");
    assert_eq!(lists.lines().collect::<Vec<_>>(), ["ck:127.0.0.1"], "{log}");
    assert!(rules.is_empty(), "{rules:?}");
    // Bloqueado, a la red tampoco va la cookie que habia.
    let seen = seen.lock().unwrap();
    let cookie = |n: u32| {
        let request = seen.iter().find(|r| r.starts_with(&format!("GET /?n{n} "))).unwrap_or_else(|| panic!("sin peticion n{n}"));
        request.to_ascii_lowercase().contains("\r\ncookie:")
    };
    assert!(!cookie(2) && !cookie(3) && !cookie(5) && cookie(6), "{seen:?}");
}

/// Titulo `<consulta> ...` con lo que la pagina y un worker suyo sacan de Web Locks, y si le llega
/// un mensaje por `BroadcastChannel`.
const LOCKS: &str = r#"<!doctype html><title>cargando</title><body><script>
const lock = () => navigator.locks.request('l', () => 'ok').catch(e => e.name + ': ' + e.message);
const query = () => navigator.locks.query().then(() => 'ok', e => e.name + ': ' + e.message);
(async () => {
  const out = [location.search.slice(1), await lock(), await query()];
  const code = `const lock = ${lock}; const query = ${query}; (async () => postMessage((await lock()) + ' | ' + (await query())))();`;
  const w = new Worker(URL.createObjectURL(new Blob([code])));
  out.push(await new Promise(done => w.onmessage = e => done(e.data)));
  const a = new BroadcastChannel('c'), b = new BroadcastChannel('c');
  out.push(await new Promise(done => { a.onmessage = e => done(e.data); b.postMessage('bc'); }));
  document.title = out.join(' | ');
})();
</script>"#;

/// Web Locks se niega donde se niegan las cookies y datos, como en Chrome; `BroadcastChannel`, que
/// Chrome no mira, sigue.
#[test]
fn a_blocked_site_gets_no_locks_but_keeps_broadcast_channel() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server(LOCKS);
    let dir = fresh_dir("locks");
    let go = |n: u32| format!("navegar http://127.0.0.1:{port}/?n{n}\nesperar_carga\nesperar_titulo n{n} 180\ntitulo titulos.txt\n");
    let script = [go(1), "orden bloquear_cookies_sitio\nesperar 300\n".to_string(), go(2), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    let _ = std::fs::remove_dir_all(&dir);
    let no = "SecurityError: The request was denied.";
    assert_eq!(titles, ["n1 | ok | ok | ok | ok | bc".to_string(), format!("n2 | {no} | {no} | {no} | {no} | bc")], "{log}");
}

/// El zoom se guarda por sitio; incognito lo hereda, recuerda el suyo mientras dura y no lo pasa
/// al perfil ni a las ventanas normales.
#[test]
fn zoom_is_kept_per_site_and_incognito_keeps_its_own_in_memory() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (port, _) = server("<!doctype html><title>listo</title>");
    let dir = fresh_dir("zoom");
    let go = format!("navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 180\ninforme informe.txt\n");
    let report = "esperar 300\ninforme informe.txt\n";
    let script = [
        go.clone(),
        format!("tecla ctrl+plus\n{report}"),
        "tecla ctrl+shift+n\nventana 1\nesperar 300\n".to_string(),
        go.clone(),
        format!("tecla ctrl+plus\n{report}"),
        // Otra pagina y vuelta: sigue con el suyo.
        "navegar rsm://ajustes/\nesperar_carga\n".to_string(),
        go.clone(),
        format!("cerrar_ventana\nventana 0\n{report}"),
        "tecla ctrl+shift+n\nventana 1\nesperar 300\n".to_string(),
        go,
        "salir\n".to_string(),
    ]
    .concat();
    let (_, log) = run_in(&dir, &script);
    let informed = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let kept = Profile::open(&dir.join("perfil")).settings.zoom_for("127.0.0.1");
    let _ = std::fs::remove_dir_all(&dir);
    // La primera pestana de cada informe: es la unica de su ventana.
    let zooms: Vec<&str> = informed.lines().filter(|l| l.starts_with("pestana 0:")).filter_map(|l| l.split(" zoom=").nth(1)?.split(' ').next()).collect();
    assert_eq!(zooms, ["1.00", "1.10", "1.10", "1.25", "1.25", "1.10", "1.10"], "{informed} {log}");
    assert_eq!(kept, 1.1);
}
