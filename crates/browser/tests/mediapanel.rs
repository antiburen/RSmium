//! El panel multimedia de Windows con el navegador entero y el renderer real en su sandbox. En
//! modo de prueba no se toca el panel del sistema ni suena nada: se anota lo que ensenaria y se
//! pulsan sus botones como si vinieran de el. Servidores solo en 127.0.0.1.
#![forbid(unsafe_code)]

use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::OnceLock;

const W: u32 = 160;
const H: u32 = 90;
const FPS: u32 = 30;
/// Mas de cinco segundos: uno mas corto es un aviso y no pide controles.
const SECONDS: u32 = 12;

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

/// Video con un tono (que en las pruebas va a un sumidero nulo).
fn clip() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("rsmium-panel-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let mut w = MediaWriter::create(&path).unwrap();
        let v = w.add_h264(W, H, FPS, 100_000).unwrap();
        let a = w.add_aac(48_000, 2).unwrap();
        let dur = TICKS_PER_SECOND / i64::from(FPS);
        for f in 0..FPS * SECONDS {
            let mut frame = vec![100u8; (W * H) as usize];
            frame.resize((W * H * 3 / 2) as usize, 128);
            w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
            let per = 48_000 / FPS;
            let pcm: Vec<u8> = (f * per..(f + 1) * per)
                .flat_map(|i| {
                    let b = (((f64::from(i) / 48_000.0 * 440.0 * std::f64::consts::TAU).sin() * 12_000.0) as i16).to_le_bytes();
                    [b[0], b[1], b[0], b[1]]
                })
                .collect();
            w.write(a, &pcm, i64::from(f) * dur, dur).unwrap();
        }
        w.finish().unwrap();
        let d = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        d
    })
}

/// La linea de la peticion y, si pide un rango, desde donde.
fn read_head(s: &mut TcpStream) -> Option<(String, Option<usize>)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(1) if buf.len() < 65536 => buf.push(b[0]),
            _ => return None,
        }
    }
    let head = String::from_utf8_lossy(&buf).into_owned();
    let path = head.split_whitespace().nth(1)?.to_string();
    let from = head.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=")?.split('-').next()?.parse().ok());
    Some((path, from))
}

/// Sirve el video en `/clip.mp4` y, en las demas rutas, lo que diga `pages`.
fn server(host: &str, pages: fn(&str) -> String) -> u16 {
    let l = TcpListener::bind((host, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            std::thread::spawn(move || {
                while let Some((path, from)) = read_head(&mut s) {
                    let (kind, body) = match path.as_str() {
                        "/clip.mp4" => ("video/mp4", clip().to_vec()),
                        p => ("text/html; charset=utf-8", pages(p).into_bytes()),
                    };
                    let from = from.filter(|&f| f < body.len());
                    let status = match from {
                        Some(f) => format!("206 Partial Content\r\nContent-Range: bytes {f}-{}/{}", body.len() - 1, body.len()),
                        None => "200 OK\r\nAccept-Ranges: bytes".into(),
                    };
                    let rest = &body[from.unwrap_or(0)..];
                    let head = format!("HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n\r\n", rest.len());
                    if s.write_all(head.as_bytes()).and_then(|_| s.write_all(rest)).is_err() {
                        return;
                    }
                }
            });
        }
    });
    port
}

struct Out {
    titles: Vec<String>,
    panel: Vec<String>,
    log: String,
}

fn run(tag: &str, url: String, script: &str) -> Out {
    let dir = std::env::temp_dir().join(format!("rsmium-panel-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("guion.txt"), script).unwrap();
    let opts = Options {
        profile_dir: Some(dir.join("perfil")),
        custom_profile: true,
        test_script: Some(dir.join("guion.txt")),
        window_size: Some((900, 600)),
        scale: Some(1.0),
        child_launch: Some(ChildLaunch { renderer: args("engine_child_entry"), media: args("media_child_entry"), gpu: args("gpu_child_entry") }),
        no_gpu: true,
        urls: vec![url],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let lines = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().lines().map(str::to_string).collect();
    let out = Out { titles: lines("titulos.txt"), panel: lines("panel.txt"), log: std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default() };
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!out.log.contains("plazo agotado"), "{}", out.log);
    out
}

/// Un video con sonido, un boton que lo pone y `mediaSession`. El titulo dice lo que pasa.
const PAGE: &str = r#"<!doctype html><title>cargando</title>
<style>body{margin:0} #b{position:fixed;left:0;top:300px;width:200px;height:100px}</style>
<video id=v src=/clip.mp4 width=320 height=180></video><button id=b>sonar</button>
<script>
const say = t => document.title = t;
navigator.mediaSession.metadata = new MediaMetadata({ title: 'T\tu\u202e\u0007no', artist: 'A', album: 'B' });
navigator.mediaSession.setActionHandler('nexttrack', () => say('siguiente ' + navigator.userActivation.isActive));
b.onclick = () => v.play();
v.onplaying = () => say('sonando');
v.onpause = () => say('pausado');
v.onseeked = () => say('salto ' + Math.round(v.currentTime));
v.onloadedmetadata = () => say('listo');
</script>"#;

fn pages(path: &str) -> String {
    match path {
        "/otra" => "<!doctype html><title>otra</title>".into(),
        _ => PAGE.into(),
    }
}

const NOTE: &str = "titulo titulos.txt\npanel_medios panel.txt\n";

fn has(line: &str, parts: &[&str]) {
    for p in parts {
        assert!(line.contains(p), "falta {p} en {line}");
    }
}

#[test]
fn what_plays_is_shown_and_its_buttons_reach_the_page() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", pages);
    let script = format!(
        "esperar_titulo listo 120\npanel_medios panel.txt\n\
         clic 100 440\nesperar_titulo sonando 60\nesperar_panel reproduciendo=true\n{NOTE}\
         boton_medios siguiente\nesperar_titulo siguiente 60\n{NOTE}\
         boton_medios pause\nesperar_titulo pausado 60\nesperar_panel reproduciendo=false\n{NOTE}\
         boton_medios ir:4000\nesperar_titulo salto 60\nesperar_panel posicion=4000\n{NOTE}\
         boton_medios play\nesperar_titulo sonando 60\nesperar_panel reproduciendo=true\n\
         silenciar 0\nesperar_panel sin_panel\n{NOTE}\
         silenciar 0\nesperar_panel reproduciendo=true\n{NOTE}\
         navegar http://127.0.0.1:{port}/otra\nesperar_titulo otra 60\nesperar_panel sin_panel\n{NOTE}salir\n"
    );
    let o = run("botones", format!("http://127.0.0.1:{port}/"), &script);
    // Los botones llegan a la pagina y, menos pausar, son un gesto suyo.
    assert_eq!(o.titles, ["sonando", "siguiente true", "pausado", "salto 4", "sonando", "sonando", "otra"], "{}", o.log);
    assert_eq!(o.panel[0], "sin_panel", "{:?}", o.panel);
    has(
        &o.panel[1],
        &["ventana=0", "titulo=\"T uno\"", "artista=\"A\"", "album=\"B\"", "siguiente=true", "anterior=false", "saltar=true", "duracion=120", "velocidad=1000"],
    );
    has(&o.panel[3], &["reproduciendo=false"]);
    has(&o.panel[4], &["posicion=4000"]);
    assert_eq!([&o.panel[5], &o.panel[7]], ["sin_panel", "sin_panel"], "{:?}", o.panel);
}

#[test]
fn a_private_window_does_not_say_what_plays() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", pages);
    let script = format!(
        "tecla ctrl+shift+n\nventana 1\nnavegar http://127.0.0.1:{port}/\nesperar_titulo listo 120\n\
         clic 100 440\nesperar_titulo sonando 60\nesperar_panel reproduciendo=true\npanel_medios panel.txt\n\
         cerrar_ventana\nesperar_panel sin_panel\npanel_medios panel.txt\nsalir\n"
    );
    let o = run("incognito", "about:blank".into(), &script);
    let line = &o.panel[0];
    has(line, &["ventana=1", "artista=\"\"", "album=\"\""]);
    assert!(!line.contains("T uno") && (line.contains("A site is playing media") || line.contains("Un sitio web")), "{line}");
    assert_eq!(o.panel[1], "sin_panel", "{:?}", o.panel);
}

/// Los mismos textos en un marco de otro origen, que se los cuenta a la pestana; y otra pagina
/// que suena, para una segunda pestana.
fn framed(path: &str) -> String {
    match path {
        "/dentro" => PAGE.replace("const say = t => document.title = t;", "const say = t => parent.postMessage(t, '*');"),
        "/segunda" => PAGE.replace("'T\\tu\\u202e\\u0007no'", "'Segunda'"),
        _ => "<!doctype html><title>cargando</title><style>body{margin:0} iframe{border:0;width:600px;height:420px}</style>\
              <script>onmessage = e => document.title = e.data</script><iframe id=f allow=autoplay></iframe>\
              <script>f.src = 'http://127.0.0.2:' + location.hash.slice(1) + '/dentro'</script>"
            .into(),
    }
}

#[test]
fn the_last_tab_that_sounded_is_shown_and_frames_get_their_buttons() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", framed);
    let inner = server("127.0.0.2", framed);
    let script = format!(
        "esperar_titulo listo 120\nclic 100 440\nesperar_titulo sonando 60\nesperar_panel reproduciendo=true\n{NOTE}\
         boton_medios siguiente\nesperar_titulo siguiente 60\n{NOTE}\
         tecla ctrl+t\nnavegar http://127.0.0.1:{port}/segunda\nesperar_titulo listo 60\nclic 100 440\n\
         esperar_panel titulo=\"Segunda\"\n{NOTE}\
         tecla ctrl+w\nesperar_panel titulo=\"T uno\"\n\
         boton_medios pause\nesperar_titulo pausado 60\n{NOTE}salir\n"
    );
    let o = run("marcos", format!("http://127.0.0.1:{port}/#{inner}"), &script);
    assert_eq!(o.titles, ["sonando", "siguiente true", "sonando", "pausado"], "{}", o.log);
    has(&o.panel[0], &["titulo=\"T uno\"", "reproduciendo=true"]);
    has(&o.panel[2], &["titulo=\"Segunda\""]);
}

#[test]
fn a_media_key_on_the_focused_window_does_not_act_twice() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", |_| PAGE.replace("</script>", "addEventListener('keydown', e => say('tecla ' + e.key));</script>"));
    // Con el panel puesto, Windows entrega la tecla tambien a la ventana: la pagina la ve, pero
    // solo el boton del panel actua.
    let script = format!(
        "esperar_titulo listo 120\nclic 100 440\nesperar_titulo sonando 60\nesperar_panel reproduciendo=true\n\
         tecla medios_play\nesperar_titulo tecla 60\n{NOTE}\
         js say('parado ' + v.paused)\nesperar_titulo parado 60\n{NOTE}\
         boton_medios pause\nesperar_titulo pausado 60\n{NOTE}salir\n"
    );
    let o = run("tecla", format!("http://127.0.0.1:{port}/"), &script);
    assert_eq!(o.titles, ["tecla MediaPlayPause", "parado false", "pausado"], "{}", o.log);
}
