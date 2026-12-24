//! Camara y microfono con el navegador entero y el renderer real en su sandbox, y los
//! dispositivos de mentira del modo de prueba (nunca se enumeran ni se abren los reales): lo que
//! ve una pagina sin permiso y con el, `permissions.query` y su `change`, `devicechange`, marcos
//! de otro origen e identificadores. Servidores solo en 127.0.0.1; las paginas se piden como
//! `localhost`.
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

/// Sirve `page` en cualquier ruta.
fn server(page: String) -> u16 {
    let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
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

/// Ejecuta el navegador con `script`; devuelve los titulos anotados y el registro del guion.
fn run(tag: &str, script: &str) -> (Vec<String>, String) {
    let dir = std::env::temp_dir().join(format!("rsmium-captura-{tag}-{}", std::process::id()));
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
    let titles = std::fs::read_to_string(dir.join("titulos.txt")).unwrap_or_default().lines().map(str::to_string).collect();
    let log = std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default();
    let _ = std::fs::remove_dir_all(&dir);
    (titles, log)
}

/// Resume la lista: clase, nombre y si trae identificadores.
const COMMON: &str = r#"<!doctype html><title>cargando</title><script>
const media = () => navigator.mediaDevices;
const show = list => list.map(d => d.kind + ':' + d.label + (d.deviceId ? ':' + d.deviceId.length : '')).join(',');
const camera = list => list.filter(d => d.kind === 'videoinput').map(d => d.deviceId.slice(0, 16));
const state = name => navigator.permissions.query({ name }).then(s => s.state);
</script>"#;

const TOP: &str = r#"<script>
let changes = 0;
async function flow() {
  media().ondevicechange = async () => { changes++; document.title = 'aparatos ' + changes + ' ' + camera(await media().enumerateDevices()).length; };
  const status = await navigator.permissions.query({ name: 'camera' });
  status.onchange = async () => {
    const list = await media().enumerateDevices();
    document.title = 'cambio ' + status.state + ' ' + await state('microphone') + ' ' + show(list);
  };
  const list = await media().enumerateDevices();
  document.title = 'antes ' + status.state + ' ' + await state('microphone') + ' ' + show(list);
}
if (location.pathname === '/') flow().catch(e => document.title = 'fallo ' + e.name + ' ' + e.message);
if (location.pathname === '/otra') media().enumerateDevices().then(async list => {
  document.title = 'vuelta' + (location.search ? 2 : 1) + ' ' + await state('camera') + ' ' + camera(list).join();
});
</script>"#;

#[test]
fn a_page_sees_devices_only_as_far_as_it_was_granted() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(format!("{COMMON}{TOP}"));
    let script = [
        format!("navegar http://localhost:{port}/\nesperar_titulo antes 120\ntitulo titulos.txt\n"),
        // Sin permiso, una camara mas no cambia lo que la pagina ve: no hay aviso.
        "camaras 2\npermiso_sitio camara permitir\nesperar_titulo cambio 120\ntitulo titulos.txt\n".into(),
        "camaras 3\nesperar_titulo aparatos 120\ntitulo titulos.txt\n".into(),
        format!("navegar http://localhost:{port}/otra\nesperar_titulo vuelta1 120\ntitulo titulos.txt\n"),
        format!("navegar http://localhost:{port}/otra?2\nesperar_titulo vuelta2 120\ntitulo titulos.txt\nsalir\n"),
    ]
    .concat();
    let (titles, log) = run("permiso", &script);
    assert_eq!(titles.len(), 5, "{titles:?}\n{log}");
    assert_eq!(titles[0], "antes prompt prompt audioinput:,videoinput:,audiooutput:", "{log}");
    assert_eq!(titles[1], "cambio granted prompt audioinput:,videoinput:Camara de prueba 1:64,videoinput:Camara de prueba 2:64,audiooutput:", "{log}");
    assert_eq!(titles[2], "aparatos 1 3", "{log}");
    // Los identificadores de un sitio no cambian de una pagina a otra.
    let seen = titles[3].strip_prefix("vuelta1 granted ").unwrap_or_default();
    assert_eq!(seen.split(',').count(), 3, "{titles:?}");
    assert_eq!(titles[4], format!("vuelta2 granted {seen}"));
}

#[test]
fn incognito_identifiers_last_as_long_as_its_cookies() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(format!("{COMMON}{TOP}"));
    let page = format!("http://localhost:{port}/otra");
    let see = |n: u8, query: &str| format!("navegar {page}{query}\nesperar_titulo vuelta{n} 120\ntitulo titulos.txt\n");
    let open = "ventana 0\norden nueva_incognito\nventana 1\n";
    let grant = "permiso_sitio camara permitir\n";
    let script = [
        open.to_string(),
        see(1, ""),
        grant.into(),
        see(2, "?2"),
        see(1, ""),
        "orden borrar_datos\n".into(),
        see(2, "?2"),
        // La ultima ventana de incognito: la siguiente sesion empieza de cero.
        "cerrar_ventana\n".into(),
        open.to_string(),
        see(1, ""),
        grant.into(),
        see(2, "?2"),
        "salir\n".into(),
    ]
    .concat();
    let (titles, log) = run("incognito", &script);
    assert_eq!(titles.len(), 6, "{titles:?}\n{log}");
    let ids = |i: usize| {
        let ids = titles[i].split_once(" granted ").map(|(_, ids)| ids).unwrap_or_default();
        assert_eq!(ids.len(), 16, "{titles:?}\n{log}");
        ids.to_string()
    };
    assert_eq!(titles[0], "vuelta1 prompt", "{log}");
    assert_eq!(ids(1), ids(2), "{titles:?}");
    // Borrar las cookies de la sesion los cambia.
    assert_ne!(ids(3), ids(2), "{titles:?}");
    assert_eq!(titles[4], "vuelta1 prompt", "{titles:?}");
    assert!(ids(5) != ids(3) && ids(5) != ids(2), "{titles:?}");
}

#[test]
fn nothing_is_remembered_of_a_site_without_documents() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let ports: Vec<u16> = (0..4).map(|_| server(format!("{COMMON}{TOP}"))).collect();
    let mut script: String = ports[1..]
        .iter()
        .map(|port| {
            format!(
                "orden nueva_ventana\nventana 1\nnavegar http://localhost:{port}/otra\nesperar_titulo vuelta1 120\n\
                 permiso_sitio camara permitir\nsitios_decididos titulos.txt\ncerrar_ventana\nventana 0\n"
            )
        })
        .collect();
    script += &format!("navegar http://localhost:{}/otra\nesperar_titulo vuelta1 120\nsitios_decididos titulos.txt\nsalir\n", ports[0]);
    let (counts, log) = run("sitios", &script);
    assert_eq!(counts, ["1", "1", "1", "0"], "{log}");
}

/// El marco cuenta a quien lo contiene lo que ve.
const CHILD: &str = r#"<script>
(async () => {
  const list = 'mediaDevices' in navigator ? await media().enumerateDevices() : [];
  parent.postMessage([location.hash.slice(1), await state('camera'), await state('microphone'), show(list), camera(list).join() || '-'].join(' '), '*');
})();
</script>"#;

#[test]
fn a_cross_origin_frame_needs_allow_and_gets_other_identifiers() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let child = server(format!("{COMMON}{CHILD}"));
    let top = format!(
        r#"<script>
const got = [];
const steps = [['sin', ''], ['con', 'camera'], ['solo_micro', 'microphone']];
function next() {{
  const s = steps.shift();
  if (!s) return;
  const f = document.createElement('iframe');
  f.src = 'http://localhost:{child}/#' + s[0];
  if (s[1]) f.allow = s[1];
  document.documentElement.appendChild(f);
}}
onmessage = async e => {{
  got.push(e.data);
  if (got.length < 3) return next();
  got.push(camera(await media().enumerateDevices()).join());
  document.title = 'marcos ' + got.join(' | ');
}};
if (location.hash === '#ir') media().enumerateDevices().then(next);
else document.title = 'listo';
</script>"#
    );
    let port = server(format!("{COMMON}{top}"));
    let script = format!(
        "navegar http://localhost:{port}/\nesperar_titulo listo 120\npermiso_sitio camara permitir\npermiso_sitio microfono permitir\n\
         navegar http://localhost:{port}/?m#ir\nesperar_titulo marcos 120\ntitulo titulos.txt\nsalir\n"
    );
    let (titles, log) = run("marcos", &script);
    let line = titles.first().cloned().unwrap_or_default();
    let got: Vec<&str> = line.trim_start_matches("marcos ").split(" | ").collect();
    assert_eq!(got.len(), 4, "{titles:?}\n{log}");
    // Sin `allow`: todo denegado y la lista en blanco, aunque el sitio tenga permiso.
    assert_eq!(got[0], "sin denied denied audioinput:,videoinput:,audiooutput: -", "{log}");
    assert!(got[1].starts_with("con granted denied audioinput:,videoinput:Camara de prueba 1:64,audiooutput: "), "{log}");
    assert!(got[2].starts_with("solo_micro denied granted audioinput:Default - Microfono de prueba:7,"), "{log}");
    // El marco no ve los mismos identificadores que la pestana.
    let framed = got[1].rsplit(' ').next().unwrap_or_default();
    assert!(framed.len() == 16 && got[3].len() == 16 && framed != got[3], "{line}");
}

/// Pide el microfono segun la orden de su direccion y lo cuenta en el titulo.
const STREAM: &str = r#"<!doctype html><title>lista</title><script>
let tracks = [], last;
async function ask() {
  try {
    const stream = await navigator.mediaDevices.getUserMedia({ audio: true });
    const track = stream.getTracks()[0];
    tracks.push(track);
    track.onended = () => document.title = 'acabada ' + track.readyState;
    const s = track.getSettings();
    last = stream;
    return ['abierto', track.kind, track.label, s.deviceId.length, s.sampleRate, track.readyState, stream.active].join();
  } catch (e) { return 'fallo ' + e.name; }
}
const say = async () => document.title = await ask();
const order = location.search.slice(1);
if (order === 'pedir') say();
// Lo hace sonar en un `<audio>` (en silencio), y para la pista cuando el tiempo avanza.
if (order === 'sonar') say().then(() => {
  const a = new Audio(), seen = [];
  for (const n of ['loadedmetadata', 'canplay', 'playing', 'ended', 'error']) a.addEventListener(n, () => seen.push(n));
  a.muted = true;
  a.srcObject = last;
  a.play().catch(e => document.title = 'sin sonar ' + e.name);
  const wait = () => {
    if (!(a.currentTime > 0.3)) return setTimeout(wait, 50);
    const playing = [a.duration, a.readyState, a.paused, a.currentSrc === '', a.srcObject === last].join();
    // No hay a donde saltar: ni eventos ni cambio de tiempo.
    a.currentTime = 0;
    const jumped = [a.seeking, a.currentTime > 0.3].join();
    a.onended = () => document.title = 'terminado ' + seen.join() + ' ' + playing + ' ' + [a.ended, jumped].join();
    tracks[0].stop();
  };
  wait();
});
// Dos a la vez y, contestadas, otra.
if (order === 'dos') Promise.all([ask(), ask()]).then(async r => { document.title = 'dos ' + r.join(' ') + ' tres ' + await ask(); });
// Con cada clic suelta la ultima pista que tuvo y vuelve a pedir.
if (order === 'soltar') say().then(() => onclick = async () => {
  const track = tracks.at(-1);
  track.stop();
  document.title = 'suelta ' + track.readyState + ' ' + await ask();
});
</script>"#;

const OPEN: &str = "abierto,audio,Microfono de prueba,64,48000,live,true";

/// Anota dos veces las posiciones de los anillos guardados.
const LOOK: &str = "esperar 700\nanillos titulos.txt\nesperar 700\nanillos titulos.txt\n";

/// Pide el microfono en la pestana y lo permite.
fn open(port: u16, order: &str) -> String {
    format!("navegar http://localhost:{port}/?{order}\nesperar_permiso 120\norden permitir\nesperar_titulo abierto 120\n")
}

/// Las tramas de cada anillo en una linea de `anillos`.
fn frames(line: &str) -> Vec<u64> {
    line.split_whitespace().skip(1).map(|n| n.parse().unwrap()).collect()
}

/// Antes de `action` se escribe en el anillo; despues, ya no.
fn stops_capturing(before: &[String], after: &[String], log: &str) {
    let (a, b) = (frames(&before[0]), frames(&before[1]));
    assert!(a.len() == 1 && b[0] > a[0], "no capturaba: {before:?}\n{log}");
    assert!(before[0].starts_with("indicador "), "{before:?}");
    let (c, d) = (frames(&after[0]), frames(&after[1]));
    assert_eq!(c, d, "sigue capturando: {after:?}\n{log}");
}

#[test]
fn nothing_is_opened_before_the_permission_and_the_indicator() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let script = [
        format!("navegar http://localhost:{port}/?pedir\nesperar_permiso 120\nesperar 700\nanillos_seguir\nanillos titulos.txt\n"),
        "orden permitir\nesperar_titulo abierto 120\ntitulo titulos.txt\nanillos_seguir\n".into(),
        LOOK.into(),
        // Sin donde ensenar el indicador no se abre: minimizada y a pantalla completa.
        format!("navegar http://localhost:{port}/?pedir\nesperar_permiso 120\nminimizar\nesperar 300\norden permitir\n"),
        "esperar_titulo fallo 120\nrestaurar\nesperar 300\ntitulo titulos.txt\nanillos_seguir\nanillos titulos.txt\n".into(),
        format!("tecla f11\nnavegar http://localhost:{port}/?nada\nesperar_titulo lista 120\n"),
        format!("navegar http://localhost:{port}/?pedir\nesperar_permiso 120\norden permitir\nesperar_titulo fallo 120\ntitulo titulos.txt\nsalir\n"),
    ]
    .concat();
    let (lines, log) = run("orden", &script);
    assert_eq!(lines.len(), 7, "{lines:?}\n{log}");
    // Con la pregunta a la vista no hay nada abierto ni indicador.
    assert_eq!(lines[0], "nada ", "{log}");
    assert_eq!(lines[1], OPEN, "{log}");
    let (a, b) = (frames(&lines[2]), frames(&lines[3]));
    assert!(lines[2].starts_with("indicador ") && a.len() == 1 && b[0] > a[0], "{lines:?}\n{log}");
    assert_eq!(lines[4], "fallo NotAllowedError", "{log}");
    assert!(frames(&lines[5]).is_empty(), "{lines:?}");
    assert_eq!(lines[6], "fallo NotAllowedError", "{log}");
}

#[test]
fn revoking_the_permission_closes_the_stream() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let script = [
        open(port, "pedir"),
        "anillos_seguir\n".into(),
        LOOK.into(),
        "permiso_sitio microfono bloquear\nesperar_titulo acabada 120\ntitulo titulos.txt\n".into(),
        LOOK.into(),
        "salir\n".into(),
    ]
    .concat();
    let (lines, log) = run("revocar", &script);
    assert_eq!(lines.len(), 5, "{lines:?}\n{log}");
    stops_capturing(&lines[0..2], &lines[3..5], &log);
    assert_eq!(lines[2], "acabada ended", "{log}");
}

#[test]
fn leaving_the_page_closing_it_or_losing_its_process_closes_the_stream() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let watch = format!("anillos_seguir\n{LOOK}");
    let window = |order: &str| format!("orden nueva_ventana\nventana 1\n{}{watch}{order}", open(port, "pedir"));
    let script = [
        open(port, "pedir"),
        watch.clone(),
        format!("navegar http://localhost:{port}/?nada\nesperar_titulo lista 120\n"),
        LOOK.into(),
        window("cerrar_ventana\nventana 0\n"),
        LOOK.into(),
        open(port, "pedir"),
        watch.clone(),
        "orden matar_pagina\n".into(),
        LOOK.into(),
        "salir\n".into(),
    ]
    .concat();
    let (lines, log) = run("cerrar", &script);
    assert_eq!(lines.len(), 12, "{lines:?}\n{log}");
    for case in lines.chunks(4) {
        stops_capturing(&case[0..2], &case[2..4], &log);
    }
}

#[test]
fn the_indicator_stops_or_blocks_and_the_script_lets_go() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let menu = |entry: &str| format!("clic_pregunta grabacion\nesperar_menu\nclic_menu {entry}\nesperar_titulo acabada 120\ntitulo titulos.txt\n");
    let click = "clic 450 400\n";
    let released = "esperar_titulo suelta 120\ntitulo titulos.txt\n";
    let script = [
        // El script para su pista y vuelve a pedir: el documento ya lo tenia permitido.
        open(port, "soltar"),
        format!("anillos_seguir\n{click}{released}"),
        LOOK.into(),
        // «Dejar de usar»: hay que volver a preguntar.
        "anillos_seguir\n".into(),
        LOOK.into(),
        menu("StopCapture"),
        LOOK.into(),
        format!("{click}esperar_permiso 120\norden permitir\n{released}"),
        // «Bloquear en este sitio»: no se vuelve a preguntar, tampoco en otro documento.
        "anillos_seguir\n".into(),
        LOOK.into(),
        menu("BlockCapture"),
        LOOK.into(),
        format!("{click}{released}"),
        format!("navegar http://localhost:{port}/?pedir\nesperar_titulo fallo 120\ntitulo titulos.txt\nsalir\n"),
    ]
    .concat();
    let (lines, log) = run("indicador", &script);
    assert_eq!(lines.len(), 16, "{lines:?}\n{log}");
    assert_eq!(lines[0], format!("suelta ended {OPEN}"), "{log}");
    // El anillo del flujo que solto ya no avanza.
    assert_eq!(frames(&lines[1]), frames(&lines[2]), "{lines:?}");
    stops_capturing(&lines[3..5], &lines[6..8], &log);
    assert_eq!(lines[5], "acabada ended", "{log}");
    assert_eq!(lines[8], format!("suelta ended {OPEN}"), "{log}");
    stops_capturing(&lines[9..11], &lines[12..14], &log);
    assert_eq!(lines[14], "suelta ended fallo NotAllowedError", "{log}");
    assert_eq!(lines[15], "fallo NotAllowedError", "{log}");
}

#[test]
fn one_question_for_simultaneous_requests_and_none_after_blocking() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let script = format!(
        "navegar http://localhost:{port}/?dos\nesperar_permiso 120\norden bloquear\nesperar_titulo dos 120\ntitulo titulos.txt\n\
         anillos_seguir\nanillos titulos.txt\nsalir\n"
    );
    let (lines, log) = run("bloquear", &script);
    let refused = "fallo NotAllowedError";
    assert_eq!(lines.len(), 2, "{lines:?}\n{log}");
    // Una sola pregunta contesta a las dos, y la tercera no llega a preguntar.
    assert_eq!(lines[0], format!("dos {refused} {refused} tres {refused}"), "{log}");
    assert_eq!(lines[1], "nada ", "{log}");
}

#[test]
fn an_audio_element_plays_a_stream_until_its_tracks_end() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server(STREAM.into());
    let script = [open(port, "sonar"), "esperar_titulo terminado 60\ntitulo titulos.txt\nsalir\n".into()].concat();
    let (lines, log) = run("sonar", &script);
    assert_eq!(lines, ["terminado loadedmetadata,canplay,playing,ended Infinity,4,false,true,true true,false,true"], "{log}");
}
