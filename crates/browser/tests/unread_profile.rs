//! El navegador entero con archivos del perfil tomados por otro proceso al arrancar: la sesion va
//! sin ellos, no los pisa, y al soltarlos se junta todo y sigue ahi al volver a abrir. Los ajustes
//! tomados se sustituyen por su copia; sin ninguna de las dos no corre JavaScript y se avisa.
//! Y en un perfil copiado a otro equipo, donde lo de antes no se descifra, lo nuevo no se olvida.
//!
//! Servidor solo en 127.0.0.1 (`localhost` es el otro sitio).
#![cfg(windows)]
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::passwords::store::PasswordStore;
use rsmium::profile::Profile;
use std::fs::File;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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

/// Apunta en el titulo las cookies (`c`, `d`) y lo de `localStorage` (`s`, `t`) que se ven.
const REPORT: &str = "const v=['c=1','d=2'].filter(x=>document.cookie.includes(x)).map(x=>x[0]).join('')\
    +['s','t'].filter(k=>localStorage.getItem(k)).join('');";

fn script(path: &str) -> String {
    let report = format!("{REPORT}document.title='{path}-'+v;");
    match path {
        "/pon" => "document.cookie='c=1; max-age=3600';localStorage.setItem('s','1');document.title='/pon-corre'".into(),
        "/apunta" => format!("document.cookie='d=2; max-age=3600';localStorage.setItem('t','2');{report}"),
        "/mira" => report,
        // Se vuelve a pedir hasta que aparece lo que estaba guardado.
        "/soltar-espera" => format!("{report}if(!(v.includes('c')&&v.includes('s')))setTimeout(()=>location.reload(),300)"),
        "/galletas" => "document.title='galletas-'+['kv','k1','k2','k3'].filter(k=>document.cookie.includes(k+'=1')).join('')".into(),
        // Cada `/v...` deja su cookie.
        p if p.starts_with("/v") => format!("document.cookie='k{}=1; max-age=3600';document.title='{p}-corre'", &p[2..]),
        _ => format!("document.title='{path}-corre'"),
    }
}

/// Lo que lleva la pagina ademas del script: un campo, o un marco con un campo, que la ocupan entera.
fn body(path: &str) -> &'static str {
    match path {
        "/escribe" | "/campo" => "<input style='position:fixed;left:0;top:0;width:100%;height:100%'>",
        "/marco" => "<iframe src=/campo style='position:fixed;left:0;top:0;width:100%;height:100%;border:0'></iframe>",
        "/login" => {
            "<form action=/dentro method=post><input name=u style='position:fixed;left:0;top:0;width:100%;height:40%'>\
             <input type=password name=p style='position:fixed;left:0;top:50%;width:100%;height:40%'><button></button></form>"
        }
        _ => "",
    }
}

/// Sirve en cualquier ruta una pagina cuyo titulo dice si sus scripts corren. Al pedirse una que
/// empieza por `/soltar`, cierra antes de contestar los archivos que la prueba tiene tomados.
fn server(held: Arc<Mutex<Vec<File>>>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let held = held.clone();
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
                    let head = String::from_utf8_lossy(&buf);
                    let path = head.split_whitespace().nth(1).unwrap_or("/").to_string();
                    // El cuerpo de un envio no se lee: la conexion se cierra tras contestar.
                    let posted = head.starts_with("POST");
                    buf.clear();
                    if path.starts_with("/soltar") {
                        held.lock().unwrap().clear();
                    }
                    let page = format!("<!doctype html><title>{path}-quieto</title><script>{}</script>{}", script(&path), body(&path));
                    let close = if posted { "Connection: close\r\n" } else { "" };
                    let out = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\n{close}Content-Length: {}\r\n\r\n{page}", page.len());
                    if s.write_all(out.as_bytes()).is_err() || posted {
                        return;
                    }
                }
            });
        }
    });
    port
}

/// Variable con la carpeta de la sesion que hace otro proceso.
const DIR: &str = "RSM_PRUEBA_TOMADOS";

/// El navegador, en su propio proceso. Sin la variable no hace nada.
#[test]
fn browser_child() {
    let Some(dir) = std::env::var_os(DIR).filter(|_| !sandbox::is_sandboxed_child()) else { return };
    let dir = PathBuf::from(dir);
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
}

/// Ejecuta el guion en otro proceso y devuelve las lineas de `titulos.txt` y el registro.
fn run_in(dir: &Path, script: &str) -> (Vec<String>, String) {
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let _ = std::fs::remove_file(dir.join("titulos.txt"));
    // `sandbox::launch` no sirve: el navegador tiene que poder lanzar a su vez sus renderers.
    #[allow(clippy::disallowed_methods)]
    let status = std::process::Command::new(std::env::current_exe().unwrap())
        .args(args("browser_child"))
        .env(DIR, dir)
        .stdout(std::process::Stdio::null())
        .status()
        .unwrap();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    assert!(status.success(), "{log}");
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    (titles, log)
}

/// Carga `path` de `host` y anota su titulo. El plazo solo es un tope.
fn go(host: &str, port: u16, path: &str) -> String {
    format!("navegar http://{host}:{port}{path}\nesperar_carga\nesperar_titulo {path} 180\ntitulo titulos.txt\n")
}

/// Carga `path` y espera a que su titulo sea `title`: lo que tarde en leerse lo tomado.
fn go_until(port: u16, path: &str, title: &str) -> String {
    format!("navegar http://127.0.0.1:{port}{path}\nesperar_titulo {title} 180\ntitulo titulos.txt\n")
}

fn history(profile: &Profile) -> Vec<String> {
    let mut paths: Vec<String> =
        profile.history.entries().iter().filter_map(|e| Some(rsm_url::Url::parse(&e.url).ok()?.path().to_string())).filter(|p| p != "/").collect();
    paths.sort();
    paths.dedup();
    paths
}

/// La carpeta de una prueba, con su perfil.
fn folder(name: &str) -> (PathBuf, PathBuf) {
    let dir = std::env::temp_dir().join(format!("rsmium-tomados-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let perfil = dir.join("perfil");
    std::fs::create_dir_all(&perfil).unwrap();
    (dir, perfil)
}

/// Toma `files` del perfil sin dejar ni leerlos.
fn hold(held: &Mutex<Vec<File>>, perfil: &Path, files: &[&str]) {
    let open = |f: &&str| std::fs::OpenOptions::new().read(true).share_mode(0).open(perfil.join(f)).unwrap();
    held.lock().unwrap().extend(files.iter().map(open));
}

/// De antes: una visita y JavaScript apagado en `localhost` (tipo 30, sin conceder).
fn earlier(perfil: &Path, port: u16) {
    let mut p = Profile::open(perfil);
    p.history.add_visit(&format!("http://127.0.0.1:{port}/antes"), "", false);
    p.settings.permissions.push(("js:localhost".into(), 30 << 1));
    (p.dirty_history, p.dirty_settings) = (true, true);
    assert!(p.save());
}

fn blocked_on_localhost() -> [(String, u32); 1] {
    [("js:localhost".to_string(), 30 << 1)]
}

#[test]
fn what_was_held_at_start_is_still_there_after_closing() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let port = server(held.clone());
    let (dir, perfil) = folder("historial");
    earlier(&perfil, port);
    let history_file = perfil.join("historial.bin");
    let history_before = std::fs::read(&history_file).unwrap();

    hold(&held, &perfil, &["historial.bin", "ajustes.bin"]);
    let script = [go("localhost", port, "/tomado"), go("127.0.0.1", port, "/soltar"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert!(held.lock().unwrap().is_empty(), "{log}");
    // La copia dice donde estaba apagado: alli no corre, y en el resto si.
    assert_eq!(titles, ["/tomado-quieto", "/soltar-corre"], "{log}");
    assert!(std::fs::read(&history_file).unwrap() != history_before, "el historial no se ha juntado al salir");

    let p = Profile::open(&perfil);
    assert_eq!(history(&p), ["/antes", "/soltar", "/tomado"], "{log}");
    assert_eq!(p.settings.permissions, blocked_on_localhost(), "{log}");
    drop(p);

    let script = [go("localhost", port, "/otra"), go("127.0.0.1", port, "/y-otra"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/otra-quieto", "/y-otra-corre"], "{log}");
    assert_eq!(history(&Profile::open(&perfil)), ["/antes", "/otra", "/soltar", "/tomado", "/y-otra"], "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_settings_nor_copy_scripts_wait_until_they_can_be_read() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let port = server(held.clone());
    let (dir, perfil) = folder("ajustes");
    earlier(&perfil, port);

    hold(&held, &perfil, &["ajustes.bin", "ajustes-copia.bin"]);
    // El boton de la barra esta mientras tanto. Al soltarlos, la pagina se vuelve a pedir sola.
    let script = [
        go("127.0.0.1", port, "/tomado"),
        "clic_pregunta reintentar\n".to_string(),
        go("127.0.0.1", port, "/sigue"),
        go_until(port, "/soltar", "/soltar-corre"),
        go("localhost", port, "/otra"),
        "salir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/tomado-quieto", "/sigue-quieto", "/soltar-corre", "/otra-quieto"], "{log}");
    assert!(!log.contains("no hay pregunta"), "{log}");
    assert_eq!(Profile::open(&perfil).settings.permissions, blocked_on_localhost(), "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pages_with_typed_text_are_not_reloaded_when_the_settings_arrive() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let port = server(held.clone());
    let (dir, perfil) = folder("escrito");
    earlier(&perfil, port);

    hold(&held, &perfil, &["ajustes.bin", "ajustes-copia.bin"]);
    let typed = |path: &str, text: &str| {
        format!(
            "navegar http://127.0.0.1:{port}{path}\nesperar_carga\nesperar_titulo {path} 180\nclic 200 300\nteclear {text}\nesperar_formulario {text} 180\n"
        )
    };
    // Una pestana con algo escrito, otra con algo escrito en un marco y una sin nada, que al
    // pedirse suelta los archivos y es la que se vuelve a pedir.
    let script = [
        typed("/escribe", "hola"),
        "tecla ctrl+t\n".to_string(),
        typed("/marco", "adios"),
        "tecla ctrl+t\n".to_string(),
        go_until(port, "/soltar", "/soltar-corre"),
        "tecla ctrl+1\nesperar_carga\ntitulo titulos.txt\nesperar_formulario hola 1\n".to_string(),
        "tecla ctrl+2\nesperar_carga\ntitulo titulos.txt\nesperar_formulario adios 1\nsalir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/soltar-corre", "/escribe-quieto", "/marco-quieto"], "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn held_cookies_and_local_storage_come_back_in_the_middle_of_the_session() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let held = Arc::new(Mutex::new(Vec::new()));
    let port = server(held.clone());
    let (dir, perfil) = folder("cookies");
    let script = [go("127.0.0.1", port, "/pon"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/pon-corre"], "{log}");

    hold(&held, &perfil, &["red/cookies.bin", "almacenamiento.bin"]);
    let script = [go("127.0.0.1", port, "/apunta"), go_until(port, "/soltar-espera", "/soltar-espera-cdst"), "salir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    // Sin leerlos solo se ve lo de ahora.
    assert_eq!(titles, ["/apunta-dt", "/soltar-espera-cdst"], "{log}");

    let script = [go("127.0.0.1", port, "/mira"), "informe informe.txt\nsalir\n".to_string()].concat();
    let (titles, log) = run_in(&dir, &script);
    assert_eq!(titles, ["/mira-cdst"], "{log}");

    // Cuanto retrasa el primer fotograma tenerlo todo tomado (solo se anota).
    let first_paint = |dir: &Path| std::fs::read_to_string(dir.join("informe.txt")).unwrap().lines().next().unwrap_or_default().to_string();
    let free = first_paint(&dir);
    // Con ajustes guardados, para que esten los dos archivos.
    earlier(&perfil, port);
    std::fs::remove_file(dir.join("informe.txt")).unwrap();
    let all = ["ajustes.bin", "ajustes-copia.bin", "historial.bin", "sesion.bin", "red/cookies.bin", "almacenamiento.bin"];
    hold(&held, &perfil, &all);
    let script = [go("127.0.0.1", port, "/tomado"), "informe informe.txt\n".to_string(), go("127.0.0.1", port, "/soltar"), "salir\n".to_string()].concat();
    let (_, log) = run_in(&dir, &script);
    eprintln!("libre: {free}; con {} archivos tomados: {}", all.len(), first_paint(&dir));
    assert!(held.lock().unwrap().is_empty(), "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Lo que se cifra en el perfil y se comprueba aqui.
const SEALED: [&str; 4] = ["historial.bin", "marcadores.bin", "contrasenas.bin", "red/cookies.bin"];

/// Deja los archivos como los de otra cuenta: estan y no se descifran. Devuelve lo que tenian.
fn seal_away(perfil: &Path) -> Vec<(PathBuf, Vec<u8>, Vec<u8>)> {
    SEALED
        .iter()
        .map(|name| {
            let path = perfil.join(name);
            let own = std::fs::read(&path).unwrap();
            let mut other = own.clone();
            *other.last_mut().unwrap() ^= 1;
            std::fs::write(&path, &other).unwrap();
            (path, own, other)
        })
        .collect()
}

/// Un arranque en el que se visita `/v{n}` (que deja la cookie `k{n}`), se marca y se guarda la
/// contrasena de `u{n}`.
fn used(dir: &Path, port: u16, n: &str, then: &str) -> (Vec<String>, String) {
    let script = [
        go("127.0.0.1", port, &format!("/v{n}")),
        "orden marcador\n".into(),
        format!("navegar http://127.0.0.1:{port}/login\nesperar_titulo /login-corre 180\n"),
        format!("clic 100 200\nteclear u{n}\nclic 100 480\nteclear secreto\ntecla intro\nesperar_titulo /dentro-corre 180\n"),
        format!("contrasenas burbuja guardar\n{then}salir\n"),
    ]
    .concat();
    run_in(dir, &script)
}

/// Estan la visita, el marcador y la contrasena de cada uno de `all`.
fn all_there(perfil: &Path, all: &[&str], log: &str) {
    let p = Profile::open(perfil);
    let paths = history(&p);
    let passwords = PasswordStore::open(Some(perfil));
    for n in all {
        let page = format!("/v{n}");
        assert!(paths.contains(&page), "falta la visita {n}: {paths:?}\n{log}");
        assert!(p.bookmarks.iter().any(|b| b.url.ends_with(&page)), "falta el marcador {n}\n{log}");
        assert!(passwords.all().iter().any(|c| c.username == format!("u{n}")), "falta la contrasena {n}\n{log}");
    }
}

/// Como si desde el primer fallo hubieran pasado dos dias.
fn two_days_later(files: &[(PathBuf, Vec<u8>, Vec<u8>)]) {
    for (path, ..) in files {
        let mut name = path.clone().into_os_string();
        name.push(".fallos");
        let text = std::fs::read_to_string(&name).unwrap();
        let f: Vec<u64> = text.split_whitespace().map(|x| x.parse().unwrap()).collect();
        std::fs::write(&name, format!("{} {} {} {}", f[0], f[1], f[2] - 2 * 86_400, f[3])).unwrap();
    }
}

fn beside(path: &Path) -> PathBuf {
    rsm_sys::replace::beside(path)
}

#[test]
fn in_a_copied_profile_what_is_new_is_not_forgotten_at_each_exit() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(Arc::default());
    let (dir, perfil) = folder("otro-equipo");
    used(&dir, port, "v", "");
    let old = seal_away(&perfil);

    used(&dir, port, "1", "");
    used(&dir, port, "2", "");
    let (titles, log) = used(&dir, port, "3", &go("127.0.0.1", port, "/galletas").replace("esperar_titulo /galletas", "esperar_titulo galletas-"));
    assert_eq!(titles.last().map(String::as_str), Some("galletas-k1k2k3"), "{titles:?}\n{log}");
    all_there(&perfil, &["1", "2", "3"], &log);
    for (path, _, other) in &old {
        assert_eq!(&std::fs::read(path).unwrap(), other, "pisado: {path:?}");
    }

    // Dados por perdidos: lo de antes se aparta y lo nuevo queda en su sitio.
    two_days_later(&old);
    let (titles, log) = run_in(&dir, &format!("navegar http://127.0.0.1:{port}/galletas\nesperar_titulo galletas- 180\ntitulo titulos.txt\nsalir\n"));
    assert_eq!(titles, ["galletas-k1k2k3"], "{log}");
    all_there(&perfil, &["1", "2", "3"], &log);
    for (path, _, other) in &old {
        let mut aside = path.clone().into_os_string();
        aside.push(".apartado");
        assert_eq!(&std::fs::read(aside).unwrap(), other, "{path:?}\n{log}");
        assert!(path.exists() && !beside(path).exists(), "{path:?}\n{log}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn when_the_old_files_can_be_read_again_they_are_joined_with_what_is_new() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(Arc::default());
    let (dir, perfil) = folder("vuelve");
    used(&dir, port, "v", "");
    let old = seal_away(&perfil);
    used(&dir, port, "1", "");
    for (path, own, _) in &old {
        assert!(beside(path).exists(), "{path:?}");
        std::fs::write(path, own).unwrap();
    }
    let (titles, log) = used(&dir, port, "2", &go("127.0.0.1", port, "/galletas").replace("esperar_titulo /galletas", "esperar_titulo galletas-"));
    assert_eq!(titles.last().map(String::as_str), Some("galletas-kvk1k2"), "{titles:?}\n{log}");
    all_there(&perfil, &["v", "1", "2"], &log);
    for (path, ..) in &old {
        assert!(!beside(path).exists(), "{path:?}\n{log}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
