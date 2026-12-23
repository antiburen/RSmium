//! El navegador entero, con el renderer real en su sandbox: lo que una pagina sabe de su ventana
//! y de sus permisos desde el primer script.
//!
//! - Una pestana nueva conoce su ventana antes de que corra ningun script: antes `screenX`,
//!   `outerHeight` y compania valian lo del viewport (0, 0 y sin la barra del navegador) hasta el
//!   primer repintado.
//! - `Notification.requestPermission()` pregunta en la propia pestana (la interfaz del navegador,
//!   no un dialogo del sistema), la respuesta vuelve a la pagina y se recuerda para el origen.
//!
//! Servidor solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use rsmium::host::scripts::ScriptPolicy;
use rsmium::profile::Profile;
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

/// Sirve `page` en cualquier ruta.
fn server(page: String) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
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

#[test]
fn new_tab_knows_its_window_and_asks_for_notifications_in_the_tab() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Lo que ve el script de la pagina al cargarse, antes de cualquier pintado.
    let page = r#"<!doctype html><title>cargando</title><body><script>
window.al_cargar = [screenX, screenY, outerWidth, outerHeight, screen.width, screen.height].join();
document.title = 'listo ' + (outerHeight - innerHeight > 40) + ' ' + Notification.permission;
</script>"#;
    let port = server(page.to_string());
    let dir = std::env::temp_dir().join(format!("rsmium-ventana-pagina-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // Los plazos solo son topes contra cuelgues de la prueba.
    let compare = "document.title = 'igual ' + (al_cargar === [screenX, screenY, outerWidth, outerHeight, screen.width, screen.height].join())";
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\ntitulo titulos.txt\n\
         js {compare}\nesperar_titulo igual 120\ntitulo titulos.txt\n\
         js Notification.requestPermission().then(v => document.title = 'respuesta ' + v + ' ' + Notification.permission)\n\
         esperar_permiso 120\norden permitir\nesperar_titulo respuesta 120\ntitulo titulos.txt\n\
         navegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo listo 120\n\
         js Notification.requestPermission().then(v => document.title = 'recordado ' + v)\nesperar_titulo recordado 120\ntitulo titulos.txt\nsalir\n"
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
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let titles: Vec<String> = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    // La ventana (con la barra del navegador encima del viewport) ya se conoce al cargar, y es la
    // misma que se ve despues.
    assert_eq!(titles, ["listo true default", "igual true", "respuesta granted granted", "recordado granted"].map(String::from).to_vec(), "registro: {log}");
}

/// Ejecuta el navegador con `script` y un perfil propio; devuelve los titulos anotados en
/// `titulos.txt` y el registro del guion.
fn run(tag: &str, script: &str) -> (Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-permisos-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let out = run_in(&dir, script);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Como [`run`] en `dir` (cuyo perfil puede estar ya preparado), sin borrarlo.
fn run_in(dir: &std::path::Path, script: &str) -> (Vec<String>, String) {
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

/// Titulo `listo<ruta> <Notification.permission> <permissions.query>` al cargar; `pedir()` deja
/// `respuesta <valor> <Notification.permission> <permissions.query>`.
const ASKING: &str = r#"<!doctype html><title>cargando</title><body><script>
const state = async () => (await navigator.permissions.query({name: 'notifications'})).state;
state().then(s => document.title = 'listo' + location.pathname + ' ' + Notification.permission + ' ' + s);
window.pedir = () => Notification.requestPermission().then(async v => document.title = 'respuesta ' + v + ' ' + Notification.permission + ' ' + await state());
</script>"#;

/// Como Chrome: lo decidido en el perfil normal se ve desde el primer script; en incognito lo
/// concedido no vale (y la peticion se deniega sola, sin preguntar), lo bloqueado si, y lo de
/// incognito se olvida al cerrar su ultima ventana.
#[test]
fn incognito_does_not_inherit_granted_notifications() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (a, b) = (server(ASKING.to_string()), server(ASKING.to_string()));
    let go = |port: u16, path: u32| format!("navegar http://127.0.0.1:{port}/{path}\nesperar_carga\nesperar_titulo listo/{path} 120\ntitulo titulos.txt\n");
    let ask = "js pedir()\nesperar_titulo respuesta 120\ntitulo titulos.txt\n";
    let answer = |how: &str| format!("js pedir()\nesperar_permiso 120\norden {how}\nesperar_titulo respuesta 120\ntitulo titulos.txt\n");
    let script = [
        go(a, 1),
        answer("permitir"),
        go(b, 2),
        answer("bloquear"),
        go(a, 3),
        "tecla ctrl+shift+n\nventana 1\n".into(),
        go(a, 4),
        ask.into(),
        go(a, 5),
        go(b, 6),
        "cerrar_ventana\nventana 0\n".into(),
        go(a, 7),
        "tecla ctrl+shift+n\nventana 1\n".into(),
        go(a, 8),
        "salir\n".into(),
    ]
    .concat();
    let (titles, log) = run("incognito", &script);
    let want = [
        "listo/1 default prompt",
        "respuesta granted granted granted",
        "listo/2 default prompt",
        "respuesta denied denied denied",
        "listo/3 granted granted",
        "listo/4 default prompt",
        "respuesta denied denied denied",
        "listo/5 denied denied",
        "listo/6 denied denied",
        "listo/7 granted granted",
        "listo/8 default prompt",
    ];
    assert_eq!(titles, want.map(String::from).to_vec(), "registro: {log}");
}

/// Una pregunta recien aparecida no se contesta con el raton (un doble clic, o un clic que iba a
/// otra cosa): hasta que no lleva medio segundo a la vista. El reloj lo mueve el guion.
#[test]
fn a_prompt_just_shown_ignores_clicks() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(ASKING.to_string());
    let script = format!(
        "navegar http://127.0.0.1:{port}/1\nesperar_carga\nesperar_titulo listo/1 120\nreloj 0\n\
         js pedir()\nesperar_permiso 120\n\
         clic_pregunta bloquear\nreloj 499\nclic_pregunta bloquear\nreloj 1\nclic_pregunta permitir\n\
         esperar_titulo respuesta 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("recien", &script);
    assert_eq!(titles, ["respuesta granted granted granted"].map(String::from).to_vec(), "registro: {log}");
    assert!(!log.contains("no hay pregunta"), "{log}");
}

/// La denegacion sin preguntar de incognito solo cuenta el tiempo con la pestana a la vista: con
/// otra delante no llega, por mucho que pase.
#[test]
fn an_incognito_denial_waits_for_the_tab_to_be_seen() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(ASKING.to_string());
    let script = format!(
        "reloj 0\ntecla ctrl+shift+n\nventana 1\nnavegar http://127.0.0.1:{port}/1\nesperar_carga\nesperar_titulo listo/1 120\n\
         js pedir(), document.title = 'pedido'\nesperar_titulo pedido 120\n\
         tecla ctrl+t\nreloj 10000\ntecla ctrl+w\nreloj 0\n\
         js document.title = 'pendiente ' + Notification.permission\nesperar_titulo pendiente 120\ntitulo titulos.txt\n\
         reloj 2000\nesperar_titulo respuesta 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("oculta", &script);
    assert_eq!(titles, ["pendiente default", "respuesta denied denied denied"].map(String::from).to_vec(), "registro: {log}");
}

/// Irse de la pagina con una pregunta abierta: su documento no va a la cache de ida y vuelta con
/// la promesa sin contestar, y al volver se puede pedir de nuevo.
#[test]
fn a_document_left_with_an_open_prompt_does_not_wait_forever() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(ASKING.to_string());
    let script = format!(
        "navegar http://127.0.0.1:{port}/1\nesperar_carga\nesperar_titulo listo/1 120\n\
         js pedir()\nesperar_permiso 120\n\
         navegar http://127.0.0.1:{port}/2\nesperar_carga\nesperar_titulo listo/2 120\n\
         orden volver\nesperar_carga\nesperar_titulo listo/1 120\n\
         js pedir()\nesperar_permiso 120\norden permitir\nesperar_titulo respuesta 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("volver", &script);
    assert_eq!(titles, ["respuesta granted granted granted"].map(String::from).to_vec(), "registro: {log}");
    assert!(!log.contains("no llego"), "{log}");
}

/// Dos preguntas distintas en la misma pestana (acceso al almacenamiento de un marco y
/// notificaciones de la pagina): la segunda no pisa a la primera, salen una tras otra y cada una
/// recibe su respuesta.
#[test]
fn a_second_prompt_waits_for_the_first() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // La misma pagina hace de principal (127.0.0.1) y de marco de otro sitio (localhost).
    let page = r#"<!doctype html><title>cargando</title><style>body{margin:0}iframe,button{display:block;border:0;width:100%;height:100vh}</style><body><script>
if (location.hostname === 'localhost') {
  const b = document.body.appendChild(document.createElement('button'));
  b.textContent = 'pedir';
  b.onclick = () => document.requestStorageAccess().then(() => parent.postMessage('si', '*'), () => parent.postMessage('no', '*'));
  onload = () => parent.postMessage('marco', '*');
} else {
  let saa, notif;
  const show = () => { if (saa && notif) document.title = 'fin ' + saa + ' ' + notif; };
  onmessage = e => { if (e.data === 'marco') document.title = 'listo'; else { saa = e.data; show(); } };
  window.pedir = () => Notification.requestPermission().then(v => { notif = v; show(); });
  const f = document.body.appendChild(document.createElement('iframe'));
  f.src = 'http://localhost:' + location.port + '/marco';
}
</script>"#;
    let port = server(page.to_string());
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\n\
         clic 450 400\nesperar_permiso 120\njs pedir()\nesperar_permiso 120 2\n\
         orden permitir\nesperar_permiso 120\norden bloquear\nesperar_titulo fin 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("cola", &script);
    assert_eq!(titles, ["fin si denied"].map(String::from).to_vec(), "registro: {log}");
    assert!(!log.contains("no llego"), "{log}");
}

/// Lo que se cambia en incognito (scripts de un sitio, excepciones de cookies, zoom) no llega al
/// perfil ni a las ventanas normales y se olvida al cerrar la ultima; lo del perfil se hereda.
#[test]
fn incognito_leaves_no_site_settings_on_disk() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("<!doctype html><title>sin js</title><script>document.title = 'js ' + innerWidth</script>".to_string());
    let dir = std::env::temp_dir().join(format!("rsmium-permisos-disco-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // El perfil trae una excepcion de cookies y los scripts de `localhost` bloqueados.
    let mut profile = Profile::open(&dir.join("perfil"));
    let example = rsm_url::Site::from_url(&rsm_url::Url::parse("http://example.com/").unwrap());
    rsmium::host::storage_access::remember_exception(&mut profile.settings.permissions, &example, true);
    let exception = profile.settings.permissions[0].0.clone();
    ScriptPolicy::default().set_site(&mut profile.settings.permissions, "localhost", false);
    let before = profile.settings.permissions.clone();
    profile.dirty_settings = true;
    profile.save();
    drop(profile);

    let normal = format!("http://127.0.0.1:{port}/normal");
    let inherited = format!("http://localhost:{port}/privado-heredado");
    let own = format!("http://127.0.0.1:{port}/privado");
    let go = |url: &str| format!("navegar {url}\nesperar_carga\nesperar 300\ntitulo titulos.txt\n");
    let toggle = "orden scripts_sitio\nesperar 300\nesperar_carga\nesperar 300\ntitulo titulos.txt\n";
    let listed = "navegar rsm://ajustes/\nesperar_carga\najustes_cookies lista.txt\n";
    let script = [
        go(&normal),
        listed.to_string(),
        go(&normal),
        // Incognito: hereda el bloqueo; lo que cambia vale solo ahi.
        "tecla ctrl+shift+n\nventana 1\nesperar 300\n".to_string(),
        go(&inherited),
        toggle.to_string(),
        go(&own),
        "tecla ctrl+plus\nesperar 500\njs document.title = 'js ' + innerWidth\nesperar 300\ntitulo titulos.txt\n".to_string(),
        toggle.to_string(),
        listed.to_string(),
        format!("quitar_ajuste_cookies {exception}\n"),
        go(&own),
        "orden cookies_terceros\nesperar 300\nesperar_carga\n".to_string(),
        listed.to_string(),
        "quitar_ajuste_cookies 3pc:http://127.0.0.1\najustes_cookies lista.txt\n".to_string(),
        // La ventana normal sigue igual.
        "ventana 0\nesperar 300\njs document.title = 'js ' + innerWidth\nesperar 300\ntitulo titulos.txt\n".to_string(),
        go(&normal),
        // Cerrado incognito, el siguiente empieza de cero.
        "ventana 1\ncerrar_ventana\nventana 0\nesperar 300\ntecla ctrl+shift+n\nventana 1\nesperar 300\n".to_string(),
        go(&inherited),
        go(&own),
        "salir\n".to_string(),
    ]
    .concat();
    let (titles, log) = run_in(&dir, &script);
    let lists = std::fs::read_to_string(dir.join("lista.txt")).unwrap_or_default();
    let full = titles.first().cloned().unwrap_or_default();
    let zoomed = titles.get(5).cloned().unwrap_or_default();
    assert!(full.starts_with("js ") && zoomed.starts_with("js ") && zoomed != full, "{titles:?} {log}");
    let (full, zoomed, off) = (full.as_str(), zoomed.as_str(), "sin js");
    // normal, normal, heredado, heredado cambiado, propio, con zoom, propio sin js, propio (sigue
    // sin js), la normal (dos veces), heredado olvidado y propio olvidado.
    assert_eq!(titles, [full, full, off, full, full, zoomed, off, off, full, full, off, full], "{log}");
    let tp = "3pc:http://127.0.0.1";
    assert_eq!(lists.lines().collect::<Vec<_>>(), [exception.as_str(), "", tp, ""], "{log}");

    let profile = Profile::open(&dir.join("perfil"));
    assert_eq!(profile.settings.permissions, before);
    assert_eq!(profile.settings.zoom_for("127.0.0.1"), 1.0);
    drop(profile);
    let mut files = vec![dir.join("perfil")];
    while let Some(p) = files.pop() {
        match std::fs::read_dir(&p) {
            Ok(entries) => files.extend(entries.map(|e| e.unwrap().path())),
            Err(_) => {
                let data = std::fs::read(&p).unwrap();
                assert!(!data.windows(7).any(|w| w == b"privado"), "{} guarda algo de incognito", p.display());
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Un dialogo recien aparecido no se contesta: ni con clic, ni con Escape o Intro, ni con la tecla
/// que se venia manteniendo pulsada. Ni el siguiente, aunque sea como el que se acaba de cerrar.
#[test]
fn a_page_dialog_just_shown_ignores_keys_and_clicks() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("<!doctype html><title>listo</title>".to_string());
    let dir = std::env::temp_dir().join(format!("rsmium-dialogo-pagina-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // `informe` anota si el dialogo sigue abierto.
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nreloj 0\njs setTimeout(() => alert('uno'))\nesperar_dialogo\n\
         tecla escape\ntecla enter\nclic_pregunta permitir\nreloj 499\ntecla enter\nclic_pregunta permitir\nreloj 1\ntecla enter repetida\n\
         tecla escape repetida\ninforme informe.txt\ntecla enter\ninforme informe.txt\n\
         js setTimeout(() => confirm('dos'))\nesperar_dialogo\ntecla enter\nclic_pregunta bloquear\ninforme informe.txt\nreloj 500\nclic_pregunta bloquear\ninforme informe.txt\nsalir\n"
    );
    let (_, log) = run_in(&dir, &script);
    let report = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let open: Vec<bool> = report.lines().filter(|l| l.starts_with("pestana 0:")).map(|l| l.contains("dialogo=true")).collect();
    assert_eq!(open, [true, false, true, false], "{report} {log}");
    assert!(!log.contains("no aparecio") && !log.contains("no hay pregunta"), "{log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Como Chrome: cerrar tres veces la pregunta sin contestarla bloquea el origen; las siguientes
/// peticiones se deniegan sin preguntar, tambien en otro documento.
#[test]
fn closing_a_question_three_times_blocks_the_origin() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let a = server(ASKING.to_string());
    let ask = "js pedir()\nesperar_permiso 120\nreloj 500\ntecla alt+shift+a\ntecla escape\nesperar_titulo respuesta 120\ntitulo titulos.txt\njs document.title = 'otra'\nesperar_titulo otra 120\n";
    let script = format!(
        "reloj 0\nnavegar http://127.0.0.1:{a}/1\nesperar_carga\nesperar_titulo listo/1 120\n{ask}{ask}{ask}\
         js pedir()\nesperar_titulo respuesta 120\ntitulo titulos.txt\n\
         navegar http://127.0.0.1:{a}/2\nesperar_carga\nesperar_titulo listo/2 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("embargo", &script);
    let dismissed = "respuesta default default prompt";
    let expected = [dismissed, dismissed, dismissed, "respuesta denied denied denied", "listo/2 denied denied"];
    assert_eq!(titles, expected.map(String::from).to_vec(), "registro: {log}");
}

/// El globo con el enlace bajo el raton no sigue puesto en la pagina de error a la que lleva.
#[test]
fn an_error_page_shows_no_link_from_the_page_before() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // El puerto 1 no tiene quien escuche.
    let port = server("<!doctype html><title>listo</title><a href='http://127.0.0.1:1/' style='position:fixed;inset:0'>x</a>".to_string());
    let dir = std::env::temp_dir().join(format!("rsmium-globo-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nmover 450 300\nesperar_enlace 120\ninforme informe.txt\n\
         clic 450 300\nesperar_titulo 127.0.0.1 120\ninforme informe.txt\nsalir\n"
    );
    let (_, log) = run_in(&dir, &script);
    let report = std::fs::read_to_string(dir.join("informe.txt")).unwrap_or_default();
    let link: Vec<bool> = report.lines().filter(|l| l.starts_with("pestana 0:")).map(|l| l.contains("enlace=Some")).collect();
    assert_eq!(link, [true, false], "{report} {log}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Las preguntas se contestan con el teclado: Alt+Mayus+A o Tab desde el omnibox llevan a sus
/// botones, Intro o Espacio contestan y Escape la cierra sin decidir (la pagina puede volver a
/// pedir). Con el mismo plazo que el raton, y Escape sin el foco en la pregunta no la toca.
#[test]
fn a_question_is_answered_with_the_keyboard() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (a, b) = (server(ASKING.to_string()), server(ASKING.to_string()));
    let script = format!(
        "reloj 0\nnavegar http://127.0.0.1:{a}/1\nesperar_carga\nesperar_titulo listo/1 120\njs pedir()\nesperar_permiso 120\nreloj 0\n\
         tecla alt+shift+a\ntecla tab\ntecla enter\nreloj 500\ntecla enter repetida\ntecla space\n\
         esperar_titulo respuesta 120\ntitulo titulos.txt\n\
         navegar http://127.0.0.1:{b}/2\nesperar_carga\nesperar_titulo listo/2 120\njs pedir()\nesperar_permiso 120\nreloj 0\n\
         tecla ctrl+l\ntecla tab\ntecla shift+tab\ntecla tab\ntecla escape\nreloj 500\ntecla escape\n\
         esperar_titulo respuesta 120\ntitulo titulos.txt\n\
         js document.title = 'otra'\nesperar_titulo otra 120\njs pedir()\nesperar_permiso 120\nreloj 500\ntecla escape\ntecla alt+shift+a\nreloj 0\ntecla enter\n\
         esperar_titulo respuesta 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("teclado", &script);
    let expected = ["respuesta granted granted granted", "respuesta default default prompt", "respuesta denied denied denied"];
    assert_eq!(titles, expected.map(String::from).to_vec(), "registro: {log}");
    assert!(!log.contains("no llego"), "{log}");
}

/// Tras volver atras dentro del mismo documento, el titulo que ponga la pagina se ve aunque sea el
/// mismo que puso por ultima vez: la entrada a la que se vuelve muestra el suyo hasta entonces.
#[test]
fn a_title_set_after_going_back_in_the_document_is_shown() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let page = r#"<!doctype html><title>primera</title><body><script>
onpopstate = () => { document.title = 'segunda' };
onload = () => document.title = 'lista';
// Con un gesto: sin el, atras se saltaria la entrada que se deja.
onclick = () => {
  history.pushState(null, '', '/dos');
  setTimeout(() => { document.title = 'segunda' }, 0);
};
</script>"#;
    let port = server(page.to_string());
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_titulo lista 120\nclic 450 200\nesperar_titulo segunda 120\norden volver\nesperar_titulo segunda 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("atras", &script);
    assert_eq!(titles, ["segunda"], "registro: {log}");
}
