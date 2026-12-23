//! El portapapeles de las paginas, con procesos reales en sandbox: el navegador entero en modo de
//! prueba (con su portapapeles en memoria, nunca el del usuario) y el navegador frente a un
//! renderer hostil, que se salta todo lo que el de verdad comprueba.
//!
//! El mismo binario de prueba hace de renderer. Servidores solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_net::{Client, Config, Request};
use rsm_protocol::{ClipboardData, ClipboardStatus, ConsoleLevel, InputEvent, Modifiers, MouseButton, PermissionKind, ToBrowser, ToRenderer};
use rsm_sys::sandbox;
use rsm_sys::window::Image;
use rsm_sys::window::clipboard::Contents;
use rsm_url::Url;
use rsmium::app::{ChildLaunch, Options};
use rsmium::host::fonts::FontShare;
use rsmium::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::ffi::OsString;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, OnceLock};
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

#[test]
fn hostile_child_entry() {
    if sandbox::is_sandboxed_child() {
        hostile_main();
    }
}

fn args(entry: &str) -> Vec<OsString> {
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

/// Ejecuta el navegador con `script` y un perfil propio; devuelve los titulos anotados en
/// `titulos.txt`, lo anotado en `clip.txt` y el registro del guion.
fn run(tag: &str, script: &str) -> (Vec<String>, Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-portapapeles-{tag}-{}", std::process::id()));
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
    assert_eq!(rsmium::app::run(opts, Instant::now()), 0);
    // Un paso que agota su plazo no detiene el guion: sin esto solo lo alargaria.
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    assert!(!log.contains("plazo agotado"), "{log}");
    let lines = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().lines().map(str::to_string).collect();
    let out = (lines("titulos.txt"), lines("clip.txt"), log);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Un boton grande que escribe y un campo; cada resultado queda en el titulo.
const PAGE: &str = r#"<!doctype html><title>cargando</title><body style="margin:0">
<button id=w style="display:block;width:100%;height:600px">escribir</button><textarea id=t></textarea>
<script>
w.onclick = () => navigator.clipboard.writeText('de la pagina').then(() => document.title = 'escrito', e => document.title = 'fallo ' + e.name);
window.leer = () => navigator.clipboard.readText().then(v => document.title = 'leido ' + v, e => document.title = 'fallo ' + e.name);
window.estado = () => navigator.permissions.query({name: 'clipboard-read'}).then(s => document.title = 'estado ' + s.state);
t.addEventListener('paste', e => document.title = 'pegado ' + e.clipboardData.getData('text'));
document.title = 'listo';
</script>"#;

/// Escribir con una pulsacion, leer tras preguntar (y recordarlo), pegar y copiar con el teclado.
#[test]
fn write_read_with_a_prompt_and_keyboard() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(PAGE.to_string());
    let t = "titulo titulos.txt\n";
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\n\
         clic 200 400\nesperar_titulo escrito 120\n{t}portapapeles_ver clip.txt\n\
         portapapeles texto copiado\njs leer()\nesperar_permiso 120\norden permitir\nesperar_titulo leido 120\n{t}\
         js estado()\nesperar_titulo estado 120\n{t}\
         js t.focus()\ntecla ctrl+v\nesperar_titulo pegado 120\n{t}\
         js document.title = 'valor ' + t.value\nesperar_titulo valor 120\n{t}\
         portapapeles otra cosa\ntecla ctrl+a\ntecla ctrl+c\n\
         js document.title = 'copiado'\nesperar_titulo copiado 120\nportapapeles_ver clip.txt\n\
         navegar http://127.0.0.1:{port}/otra\nesperar_carga\nesperar_titulo listo 120\n\
         js estado()\nesperar_titulo estado 120\n{t}\
         js leer()\nesperar_titulo leido 120\n{t}salir\n"
    );
    let (titles, clip, log) = run("uso", &script);
    let want = ["escrito", "leido texto copiado", "estado granted", "pegado texto copiado", "valor texto copiado", "estado granted", "leido texto copiado"];
    // La ultima lectura sale de lo copiado del campo, sin volver a preguntar.
    assert_eq!(titles, want.map(String::from).to_vec(), "registro: {log}");
    let want = [r#"Some("de la pagina") None None"#, r#"Some("texto copiado") None None"#];
    assert_eq!(clip, want.map(String::from).to_vec(), "registro: {log}");
}

/// Sin pulsacion no se escribe; bloquear la lectura se recuerda; un marco de otro origen sin
/// `allow` no puede leer ni preguntar.
#[test]
fn refusals_and_frames_without_allow() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let child = server(
        "<!doctype html><script>navigator.clipboard.readText().then(() => parent.postMessage('leyo', '*'), e => parent.postMessage(e.name, '*'));</script>"
            .to_string(),
    );
    let port = server(PAGE.to_string());
    let t = "titulo titulos.txt\n";
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\n\
         portapapeles previo\njs w.onclick()\nesperar_titulo fallo 120\n{t}portapapeles_ver clip.txt\n\
         js leer()\nesperar_permiso 120\norden bloquear\njs estado()\nesperar_titulo estado 120\n{t}\
         js leer()\nesperar_titulo fallo 120\n{t}\
         js addEventListener('message', e => document.title = 'marco ' + e.data); const f = document.createElement('iframe'); f.src = 'http://localhost:{child}/'; document.body.prepend(f);\n\
         esperar_titulo marco 120\n{t}salir\n"
    );
    let (titles, clip, log) = run("negado", &script);
    let want = ["fallo NotAllowedError", "estado denied", "fallo NotAllowedError", "marco NotAllowedError"];
    assert_eq!(titles, want.map(String::from).to_vec(), "registro: {log}");
    assert_eq!(clip, [r#"Some("previo") None None"#.to_string()], "registro: {log}");
}

/// Un editable que ocupa la ventana.
const EDITOR: &str = r#"<!doctype html><meta charset=utf-8><title>cargando</title><body style="margin:0">
<div id=h contenteditable style="height:600px"></div>
<script>
window.ver = n => document.title = n + ' ' + h.innerHTML.replaceAll('&nbsp;', '_') + ' [' + String(getSelection()) + ']';
document.title = 'listo';
</script>"#;

/// Escribir en un `contenteditable` con las teclas y el raton tal como la ventana los entrega, a traves
/// del navegador y de un renderer en su sandbox: texto, Intro, borrar, deshacer, seleccionar con
/// el teclado, formato y el portapapeles (el de la prueba).
#[test]
fn typing_in_an_editable_through_the_browser() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(EDITOR.to_string());
    let see = |n: u32| format!("js ver('v{n}')\nesperar_titulo v{n} 120\ntitulo titulos.txt\n");
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nclic 100 100\n\
         teclear h\nteclear o\nteclear x\ntecla retroceso\nteclear l\nteclear a\ntecla intro\nteclear mundo\n{}\
         tecla ctrl+z\n{}tecla ctrl+y\n{}tecla ctrl+z\ntecla ctrl+shift+z\n{}\
         tecla inicio\ntecla shift+derecha\ntecla shift+derecha\ntecla ctrl+b\n{}\
         tecla ctrl+a\ntecla ctrl+x\n{}tecla ctrl+v\n{}portapapeles_ver clip.txt\nsalir\n",
        see(1),
        see(2),
        see(3),
        see(4),
        see(5),
        see(6),
        see(7),
    );
    let (titles, clip, log) = run("escribir", &script);
    let want = [
        "v1 hola<div>mundo</div> []",
        "v2 hola<div><br></div> []",
        "v3 hola<div>mundo</div> []",
        "v4 hola<div>mundo</div> []",
        "v5 hola<div><b>mu</b>ndo</div> [mu]",
        "v6 <br> []",
    ];
    assert_eq!(titles[..6], want.map(String::from), "registro: {log}");
    assert!(titles[6].contains("hola") && titles[6].contains("mu"), "{titles:?}");
    assert_eq!(clip.len(), 1, "{clip:?}");
    assert!(clip[0].starts_with("Some(\"hola\\nmundo\")"), "{clip:?}");
}

/// Dos ordenes de Copiar o Cortar seguidas, sin esperar a que el renderer conteste a la primera,
/// llegan las dos al portapapeles; otra orden entre medias tampoco anula la que esta en camino.
#[test]
fn copies_in_a_row_all_reach_the_clipboard() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(EDITOR.to_string());
    let see = |n: u32| format!("js ver('v{n}')\nesperar_titulo v{n} 120\nportapapeles_ver clip.txt\nportapapeles viejo\n");
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nclic 100 100\n\
         teclear hola\ntecla ctrl+a\ntecla ctrl+c\ntecla ctrl+c\n{}\
         tecla ctrl+c\ntecla ctrl+a\n{}\
         tecla ctrl+c\ntecla ctrl+x\n{}salir\n",
        see(1),
        see(2),
        see(3),
    );
    let (_, clip, log) = run("dos-copias", &script);
    assert_eq!(clip.len(), 3, "{clip:?}");
    assert!(clip.iter().all(|c| c.starts_with("Some(\"hola\")")), "{clip:?} registro: {log}");
}

/// Un editable que anota las teclas con Ctrl que ve y cancela las que diga la prueba.
const SHORTCUTS: &str = r#"<!doctype html><meta charset=utf-8><title>cargando</title><body style="margin:0">
<div id=h contenteditable style="height:600px">hola</div>
<script>
const seen = [];
let cancel = '';
addEventListener('keydown', e => { if (e.ctrlKey && e.key !== 'Control') { seen.push(e.key); if (cancel.includes(e.key)) e.preventDefault(); } });
addEventListener('keyup', e => { if (e.ctrlKey && e.key !== 'Control') seen.push('^' + e.key); });
window.block = k => { cancel = k; document.title = 'b' + k; };
window.ver = n => document.title = n + ' ' + seen.splice(0).join() + ' [' + h.textContent + ']';
document.title = 'listo';
</script>"#;

/// Como en Chrome, la pagina ve `keydown` y `keyup` de Ctrl+A, C, X, V y Z, y cancelar el
/// `keydown` deja la orden sin hacer.
#[test]
fn a_page_sees_and_cancels_the_editing_shortcuts() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(SHORTCUTS.to_string());
    let see = |n: u32| format!("js ver('v{n}')\nesperar_titulo v{n} 120\ntitulo titulos.txt\nportapapeles_ver clip.txt\n");
    let script = format!(
        "navegar http://127.0.0.1:{port}/\nesperar_carga\nesperar_titulo listo 120\nclic 100 100\n\
         portapapeles previo\njs block('acxv')\nesperar_titulo bacxv 120\ntecla ctrl+a\ntecla ctrl+c\ntecla ctrl+x\ntecla ctrl+v\n{}\
         js block('')\nesperar_titulo b 120\ntecla ctrl+a\ntecla ctrl+x\n{}tecla ctrl+z\n{}\
         js block('z')\nesperar_titulo bz 120\ntecla ctrl+a\ntecla ctrl+x\ntecla ctrl+z\n{}salir\n",
        see(1),
        see(2),
        see(3),
        see(4),
    );
    let (titles, clip, log) = run("atajos", &script);
    let want = ["v1 a,^a,c,^c,x,^x,v,^v [hola]", "v2 a,^a,x,^x []", "v3 z,^z [hola]", "v4 a,^a,x,^x,z,^z []"];
    assert_eq!(titles, want.map(String::from), "registro: {log}");
    let texts: Vec<&str> = clip.iter().map(|c| c.split(' ').next().unwrap_or("")).collect();
    assert_eq!(texts, ["Some(\"previo\")", "Some(\"hola\")", "Some(\"hola\")", "Some(\"hola\")"], "{clip:?}");
}

fn fonts() -> Arc<FontShare> {
    static F: OnceLock<Arc<FontShare>> = OnceLock::new();
    F.get_or_init(|| Arc::new(FontShare::system())).clone()
}

fn start(scenario: &str) -> (Processes, u32) {
    let port = server("<!doctype html><title>x</title>".to_string());
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    client.allow_http("127.0.0.1");
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito: true };
    let cfg = HostConfig {
        launch_args: args("hostile_child_entry"),
        launch_env: vec![(OsString::from("RSM_HOSTIL_PORTAPAPELES"), OsString::from(scenario))],
        ping_interval: Duration::from_millis(300),
        hang_timeout: Duration::from_secs(20),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, fonts(), Arc::new(|| {}));
    let url = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
    let (head, body, _) = net.client.fetch(Request::navigate(url)).collect().unwrap();
    let page = p
        .create_page(PageOptions { key: SiteKey::for_url(&head.url, true), net: net.clone(), width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true })
        .unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    assert!(p.document_data(page, doc, &body));
    p.document_end(page, doc, None);
    (p, page)
}

/// Atiende hasta que `done` o el tope (solo contra cuelgues).
fn pump(p: &mut Processes, mut done: impl FnMut(&Processes, &[PageEvent]) -> bool) -> Vec<PageEvent> {
    let end = Instant::now() + Duration::from_secs(120);
    let mut all = Vec::new();
    while Instant::now() < end {
        p.wait(Duration::from_millis(50));
        p.poll(&mut all);
        if done(p, &all) {
            break;
        }
    }
    all
}

fn said(p: &Processes, page: u32, what: &str) -> bool {
    p.console(page).iter().any(|l| l.ends_with(what))
}

fn writes(evs: &[PageEvent]) -> Vec<(Contents, bool)> {
    evs.iter()
        .filter_map(|e| match e {
            PageEvent::Clipboard { data, reply, .. } => Some((data.clone(), reply.is_some())),
            _ => None,
        })
        .collect()
}

fn questions(evs: &[PageEvent]) -> Vec<u32> {
    evs.iter()
        .filter_map(|e| match e {
            PageEvent::Permission { request, kind: PermissionKind::ClipboardRead, .. } => Some(*request),
            PageEvent::Permission { kind, .. } => panic!("pregunta inesperada: {kind:?}"),
            _ => None,
        })
        .collect()
}

/// Lo que un renderer comprometido intenta: escribir sin pulsacion o sin la orden, leer sin
/// preguntar, y pasarse de lo que da una pulsacion.
#[test]
fn the_browser_decides_for_a_hostile_renderer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let (mut p, page) = start("normal");
    let evs = pump(&mut p, |p, _| said(p, page, "esperando") && said(p, page, "permiso 3 Some(false)"));
    assert!(writes(&evs).is_empty(), "sin pulsacion ni orden no se escribe nada");
    assert!(said(&p, page, "resp 1 NotAllowed None 0"), "{:?}", p.console(page));
    // Leer solo llega como pregunta; hasta que se contesta no sale nada.
    let [first, second] = questions(&evs)[..] else { panic!("{evs:?}") };
    let image = Image { width: 2, height: 1, pixels: vec![0xff00_00ff, 0x8000_ff00] };
    let secret = Contents { text: Some("secreto".into()), html: None, image: Some(image.clone()) };
    p.clipboard_read_reply(page, first, Ok(secret.clone()));
    p.clipboard_read_reply(page, second, Ok(secret));
    // Contestada una vez, no vale otra.
    p.clipboard_read_reply(page, first, Ok(Contents { text: Some("otra".into()), ..Contents::default() }));
    pump(&mut p, |p, _| said(p, page, "resp 8 Ok Some(\"secreto\") 0"));
    assert!(said(&p, page, "resp 2 Ok Some(\"secreto\") 8"), "{:?}", p.console(page));
    assert!(!p.console(page).iter().any(|l| l.contains("otra")), "{:?}", p.console(page));

    // Con una pulsacion: una escritura con imagen entera, otra a la que le faltan pixeles y, en
    // total, no mas de las que da una pulsacion.
    p.input(page, InputEvent::MouseDown { button: MouseButton::Left, x: 10, y: 10, clicks: 1, mods: Modifiers::default() });
    let evs = pump(&mut p, |p, _| said(p, page, "resp 129 NotAllowed None 0"));
    let got = writes(&evs);
    assert_eq!(got.len(), 16, "{}", got.len());
    assert_eq!(got[0], (Contents { text: Some("con gesto".into()), html: None, image: Some(image) }, true));
    assert_eq!(got[1].0.image, None);
    assert!(p.violations.is_empty(), "{:?}", p.violations);
}

#[test]
fn oversized_pixels_and_foreign_documents_kill_the_renderer() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    for scenario in ["trozo_enorme", "doc_ajeno"] {
        let (mut p, page) = start(scenario);
        let evs = pump(&mut p, |_, e| e.iter().any(|e| matches!(e, PageEvent::Gone { .. })));
        let gone = evs.iter().find_map(|e| match e {
            PageEvent::Gone { page: x, reason } if *x == page => Some(reason.clone()),
            _ => None,
        });
        assert!(matches!(gone, Some(GoneReason::Killed(_))), "{scenario}: {gone:?}");
        assert!(writes(&evs).is_empty() && questions(&evs).is_empty(), "{scenario}");
    }
}

fn hostile_main() -> ! {
    if sandbox::verify_current().is_err() {
        std::process::exit(2);
    }
    let chan = sandbox::child_channel(rsmium::renderer::channel_limits()).unwrap();
    let scenario = std::env::var("RSM_HOSTIL_PORTAPAPELES").unwrap_or_default();
    let send = |m: &ToBrowser| chan.send(&m.encode()).is_ok();
    send(&ToBrowser::Hello { version: rsm_protocol::PROTOCOL_VERSION });
    let (mut page, mut doc) = (0, 0);
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::CreatePage { page: p, .. }) => page = p,
            Ok(ToRenderer::LoadDocument { doc: d, .. }) => {
                doc = d;
                break;
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    let say = |text: String| {
        send(&ToBrowser::Console { page, doc, level: ConsoleLevel::Log, message: text, source: String::new(), line: 0 });
    };
    let text = |s: &str| ClipboardData { text: Some(s.into()), ..ClipboardData::default() };
    let write = |command_id, request, data| {
        send(&ToBrowser::ClipboardWrite { page, doc, command_id, request, data });
    };
    let pixels = |data: Vec<u8>| {
        send(&ToBrowser::ClipboardPixels { page, data: rsm_protocol::Bytes(data) });
    };
    match scenario.as_str() {
        // `encode` no valida: el navegador debe rechazarlo al decodificar.
        "trozo_enorme" => pixels(vec![0; rsm_protocol::limits::MAX_CLIPBOARD_CHUNK + 1]),
        "doc_ajeno" => {
            send(&ToBrowser::ClipboardRead { page, doc: doc + 5, request: 1, image: false });
        }
        _ => {
            write(0, 1, text("sin gesto"));
            write(99, 0, text("sin orden"));
            send(&ToBrowser::ClipboardRead { page, doc, request: 2, image: true });
            send(&ToBrowser::ClipboardRead { page, doc, request: 8, image: false });
            send(&ToBrowser::PermissionRequest { page, doc, request: 3, kind: PermissionKind::ClipboardRead });
            say("esperando".into());
        }
    }
    let mut got = 0;
    while let Ok(b) = chan.recv() {
        match ToRenderer::decode(&b) {
            Ok(ToRenderer::Input { .. }) => {
                let image = ClipboardData { width: 2, height: 1, ..text("con gesto") };
                pixels(vec![0xff, 0, 0, 0xff, 0, 0xff, 0, 0x80]);
                write(0, 100, image.clone());
                pixels(vec![0; 4]);
                write(0, 101, image);
                for request in 102..130 {
                    write(0, request, text("mas"));
                }
            }
            Ok(ToRenderer::ClipboardPixels { data, .. }) => got += data.0.len(),
            Ok(ToRenderer::ClipboardReply { request, status, data, .. }) => {
                let n = std::mem::take(&mut got);
                if status != ClipboardStatus::Ok || request < 100 {
                    say(format!("resp {request} {status:?} {:?} {n}", data.text));
                }
            }
            Ok(ToRenderer::PermissionReply { request, granted, .. }) => say(format!("permiso {request} {granted:?}")),
            Ok(ToRenderer::Ping { seq }) => {
                send(&ToBrowser::Pong { seq });
            }
            Ok(_) => {}
            Err(_) => std::process::exit(7),
        }
    }
    std::process::exit(0)
}
