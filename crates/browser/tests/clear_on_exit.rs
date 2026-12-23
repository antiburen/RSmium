//! El navegador entero, con el renderer real en su sandbox: lo que se borra al cerrar (la regla
//! de un sitio o el ajuste general) y lo que no, con dos ventanas, incognito a la vez, renderers
//! terminados a medias y una sesion cortada antes de borrar.
//!
//! Servidor solo en 127.0.0.1 (`localhost` es el otro sitio).
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::profile::Profile;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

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

/// Pone en el titulo `<consulta> <localStorage> [<cookies>] <IndexedDB> <Cache>` con lo que habia
/// al cargar (`no`: nada), y deja de todo, con una cookie persistente y otra de sesion.
const PAGE: &str = "<!doctype html><title>cargando</title><body><script>
const idb = () => new Promise(done => {
  const r = indexedDB.open('d');
  r.onupgradeneeded = () => r.result.createObjectStore('s');
  r.onerror = () => done(r.error.name);
  r.onsuccess = () => {
    const db = r.result, t = db.transaction('s', 'readwrite'), s = t.objectStore('s'), g = s.get('k');
    g.onsuccess = () => s.put('v', 'k');
    t.oncomplete = () => { db.close(); done(g.result || 'no'); };
  };
});
const cache = async () => { const c = await caches.open('c'), had = await c.match('/x'); await c.put('/x', new Response('v')); return had ? 'v' : 'no'; };
(async () => {
  const ls = localStorage.getItem('k') || 'no';
  localStorage.setItem('k', 'v');
  const ck = document.cookie;
  document.cookie = 'p=1; max-age=600';
  document.cookie = 's=1';
  document.title = [location.search.slice(1), ls, '[' + ck + ']', await idb(), await cache()].join(' ');
})();
</script>";

/// Pone en el titulo `<consulta> <lo que dejo al irse la pagina anterior>` y escribe al irse.
const LATE: &str = "<!doctype html><title>cargando</title><body><script>
addEventListener('pagehide', () => localStorage.setItem('tarde', 'si'));
document.title = location.search.slice(1) + ' ' + (localStorage.getItem('tarde') || 'no');
</script>";

/// Sirve `page` en cualquier ruta.
fn server(page: &'static str) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                loop {
                    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                        match s.read(&mut b) {
                            Ok(0) | Err(_) => return,
                            Ok(n) => buf.extend_from_slice(&b[..n]),
                        }
                    }
                    buf.clear();
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\n\r\n{page}", page.len());
                    if s.write_all(out.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Ejecuta el guion con el perfil de `dir` y devuelve las lineas de `titulos.txt` y el registro.
fn run_in(dir: &Path, script: &str) -> (Vec<String>, String) {
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let _ = std::fs::remove_file(dir.join("titulos.txt"));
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
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    (titles, std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default())
}

fn fresh_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("rsmium-salir-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Carga la pagina de `host` con la consulta `n` y anota su titulo. El plazo solo es un tope.
fn go(host: &str, port: u16, n: &str) -> String {
    format!("navegar http://{host}:{port}/?{n}\nesperar_carga\nesperar_titulo {n} 180\ntitulo titulos.txt\n")
}

fn nothing(n: &str) -> String {
    format!("{n} no [] no no")
}

/// Hosts con `localStorage` y con cookies en el perfil guardado en disco.
fn on_disk(dir: &Path) -> (Vec<String>, Vec<String>) {
    let profile = Profile::open(&dir.join("perfil"));
    let mut storage: Vec<String> = profile.load_storage().iter().filter_map(|i| rsm_url::Url::parse(&i.1).ok()?.host_str().map(str::to_string)).collect();
    let cfg = rsm_net::Config { profile_dir: profile.net_dir(), ..rsm_net::Config::default() };
    let mut cookies: Vec<String> = rsm_net::Client::new(cfg).unwrap().cookies().all().into_iter().map(|c| c.domain).collect();
    for v in [&mut storage, &mut cookies] {
        v.sort();
        v.dedup();
    }
    (storage, cookies)
}

/// La regla de un sitio: sus datos duran mientras quede alguna ventana normal y se borran al
/// cerrar la ultima (aunque siga una de incognito) y al salir. Los del otro sitio se quedan.
#[test]
fn a_clear_on_exit_site_is_forgotten_when_the_last_normal_window_closes() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(PAGE);
    let dir = fresh_dir("ventanas");
    let a = |n: &str| go("127.0.0.1", port, n);
    let b = |n: &str| go("localhost", port, n);
    let script = [
        "regla_cookies 127.0.0.1 borrar\n".to_string(),
        a("a1"),
        b("b1"),
        "orden nueva_ventana\nventana 1\nesperar 300\n".to_string(),
        a("a2"),
        // Su renderer se termina sin despedirse.
        "orden matar_pagina\nesperar 300\n".to_string(),
        "tecla ctrl+shift+n\nventana 2\nesperar 300\n".to_string(),
        a("i1"),
        "ventana 1\ncerrar_ventana\nventana 0\nesperar 300\n".to_string(),
        // Queda una ventana normal: nada se ha borrado.
        a("a3"),
        "orden matar_pagina\nesperar 300\ncerrar_ventana\nventana 0\nesperar 300\n".to_string(),
        // La que queda es la de incognito; se abre otra normal.
        "orden nueva_ventana\nventana 1\nesperar 300\n".to_string(),
        a("a4"),
        b("b2"),
        "salir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    let kept = |n: &str| format!("{n} v [p=1; s=1] v v");
    assert_eq!(titles, [nothing("a1"), nothing("b1"), kept("a2"), nothing("i1"), kept("a3"), nothing("a4"), kept("b2")], "{log}");
    // Lo escrito despues del primer borrado se fue al salir: en disco solo queda el otro sitio.
    assert_eq!(on_disk(&dir), (vec!["localhost".to_string()], vec!["localhost".to_string()]));
    let (titles, log) = run_in(&dir, &[a("c1"), b("c2"), "salir\n".to_string()].concat());
    assert_eq!(titles, [nothing("c1"), "c2 v [p=1] v v".to_string()], "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo que la pagina de un sitio que se borra escribe al cerrarse llega despues del borrado, y no
/// vuelve a dejar nada; lo del otro sitio si se guarda.
#[test]
fn what_a_closing_page_writes_does_not_bring_the_data_back() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(LATE);
    let dir = fresh_dir("tarde");
    let script = [
        "regla_cookies 127.0.0.1 borrar\n".to_string(),
        go("127.0.0.1", port, "a1"),
        "tecla ctrl+t\nesperar 300\n".to_string(),
        go("localhost", port, "b1"),
        "tecla ctrl+shift+n\nventana 1\nesperar 300\nventana 0\ncerrar_ventana\nventana 0\n".to_string(),
        // Lo que escriben al cerrarse ya ha llegado entero.
        "esperar_retirados 300\n".to_string(),
        "orden nueva_ventana\nventana 1\nesperar 300\n".to_string(),
        go("127.0.0.1", port, "a2"),
        go("localhost", port, "b2"),
        "salir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(titles, ["a1 no", "b1 no", "a2 no", "b2 si"], "{log}");
}

/// Variable con la carpeta de la sesion que otro proceso va a cortar.
const CUT: &str = "RSM_PRUEBA_CORTE";

/// La sesion que se corta: la ejecuta [`what_a_cut_session_left_is_cleared_at_the_next_start`] en
/// su propio proceso. Sin la variable no hace nada.
#[test]
fn cut_session_child() {
    let Some(dir) = std::env::var_os(CUT).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    let script = std::fs::read_to_string(Path::new(&dir).join("corte.txt")).unwrap();
    run_in(Path::new(&dir), &script);
}

/// El ajuste general, con «continuar donde lo dejaste»: un navegador terminado antes de borrar lo
/// hace al arrancar de nuevo, salvo lo del sitio permitido.
#[test]
fn what_a_cut_session_left_is_cleared_at_the_next_start() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(PAGE);
    let dir = fresh_dir("corte");
    let script = [
        "orden borrar_al_cerrar\nregla_cookies localhost permitir\norden inicio_continuar\n".to_string(),
        go("127.0.0.1", port, "a1"),
        go("localhost", port, "b1"),
        // Todo en disco, y avisa de que ya se puede cortar.
        "guardar\ntitulo listo.txt\nesperar_titulo nunca 600\nsalir\n".to_string(),
    ]
    .concat();
    std::fs::write(dir.join("corte.txt"), script).unwrap();
    // La prueba se lanza a si misma para hacer de navegador. `sandbox::launch` no sirve: el navegador
    // tiene que poder lanzar a su vez sus renderers.
    #[allow(clippy::disallowed_methods)]
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(args("cut_session_child"))
        .env(CUT, &dir)
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let ceiling = Instant::now() + Duration::from_secs(600);
    let ready = loop {
        if std::fs::read_to_string(dir.join("listo.txt")).is_ok_and(|t| t.contains("b1")) {
            break true;
        }
        if !matches!(child.try_wait(), Ok(None)) || Instant::now() > ceiling {
            break false;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let _ = child.kill();
    let _ = child.wait();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    assert!(ready, "{log}");
    let both = vec!["127.0.0.1".to_string(), "localhost".to_string()];
    assert_eq!(on_disk(&dir), (both.clone(), both), "el corte lo dejo todo en disco");
    let (titles, log) = run_in(&dir, &[go("127.0.0.1", port, "a2"), go("localhost", port, "b2"), "salir\n".to_string()].concat());
    assert_eq!(titles, [nothing("a2"), "b2 v [p=1] v v".to_string()], "{log}");
    assert_eq!(on_disk(&dir), (vec!["localhost".to_string()], vec!["localhost".to_string()]));
    let _ = std::fs::remove_dir_all(&dir);
}
