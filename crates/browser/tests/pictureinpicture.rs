//! Picture in Picture con el navegador entero y el renderer real en su sandbox: la ventana
//! flotante se abre solo con un gesto, ensena el video aunque la pestana este oculta, sus botones
//! paran, vuelven a la pestana y cierran, y se va con su pagina. En marcos, segun la politica.
//!
//! En modo de prueba la ventana no se pone encima de las demas ni activa nada, y el raton del
//! usuario no le llega. Servidores solo en 127.0.0.1 y 127.0.0.2.
#![forbid(unsafe_code)]

use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
use rsm_sys::sandbox;
use rsmium::app::{ChildLaunch, Options};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::OnceLock;

const W: u32 = 320;
const H: u32 = 180;
const FPS: u32 = 30;
const SECONDS: u32 = 3;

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

/// Video sin sonido: un gris distinto en cada segundo.
fn clip() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("rsmium-flotante-clip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.mp4");
        let mut w = MediaWriter::create(&path).unwrap();
        let v = w.add_h264(W, H, FPS, 300_000).unwrap();
        let dur = TICKS_PER_SECOND / i64::from(FPS);
        for f in 0..FPS * SECONDS {
            let mut frame = vec![[70, 130, 200][(f / FPS) as usize]; (W * H) as usize];
            frame.resize((W * H * 3 / 2) as usize, 128);
            w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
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
fn server(host: &str, pages: impl Fn(&str) -> String + Send + Sync + 'static) -> u16 {
    let l = TcpListener::bind((host, 0)).unwrap();
    let port = l.local_addr().unwrap().port();
    let pages = std::sync::Arc::new(pages);
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let pages = pages.clone();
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
    floating: Vec<String>,
    log: String,
    /// Menus volcados: (archivo, entradas).
    menus: Vec<(String, Vec<String>)>,
    /// Capturas de la ventana flotante: (nombre, ancho, alto, RGBA).
    shots: Vec<(String, u32, u32, Vec<u8>)>,
}

impl Out {
    fn gray(&self, name: &str, x: f32, y: f32) -> u8 {
        let (_, w, h, px) = self.shots.iter().find(|s| s.0 == name).unwrap_or_else(|| panic!("falta la captura {name}\n{}", self.log));
        let at = ((y * (*h - 1) as f32) as usize * *w as usize + (x * (*w - 1) as f32) as usize) * 4;
        let (r, g, b) = (px[at], px[at + 1], px[at + 2]);
        assert!(r.abs_diff(g) < 12 && g.abs_diff(b) < 12, "{name}: no es gris {r} {g} {b}");
        g
    }
}

fn run(tag: &str, url: String, script: &str, no_gpu: bool) -> Out {
    let dir = std::env::temp_dir().join(format!("rsmium-flotante-{tag}-{}", std::process::id()));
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
        no_gpu,
        urls: vec![url],
        ..Options::default()
    };
    assert_eq!(rsmium::app::run(opts, std::time::Instant::now()), 0);
    let lines = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default().lines().map(str::to_string).collect();
    let mut shots = Vec::new();
    let mut menus = Vec::new();
    for e in std::fs::read_dir(&dir).unwrap().flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if name.ends_with(".txt") && !matches!(name.as_str(), "guion.txt" | "titulos.txt" | "flotante.txt") {
            menus.push((name.clone(), lines(&name)));
        }
        if name.ends_with(".png") {
            let img = rsm_image::decode(&std::fs::read(e.path()).unwrap(), &Default::default()).unwrap();
            shots.push((name, img.width, img.height, img.rgba));
        }
    }
    let out = Out {
        titles: lines("titulos.txt"),
        floating: lines("flotante.txt"),
        menus,
        log: std::fs::read_to_string(dir.join("prueba.log")).unwrap_or_default(),
        shots,
    };
    let _ = std::fs::remove_dir_all(&dir);
    out
}

/// Ningun paso del guion se quedo esperando hasta agotar su plazo.
fn no_timeouts(o: &Out) {
    assert!(!o.log.contains("plazo agotado"), "{}", o.log);
}

/// Dos videos y un boton que pide la ventana para el primero. El titulo va diciendo lo que pasa.
const PAGE: &str = r#"<!doctype html><title>cargando</title>
<style>body{margin:0} video{display:inline-block;width:320px;height:180px} #b{position:fixed;left:0;top:300px;width:200px;height:100px}</style>
<video id=v src=/clip.mp4 muted loop autoplay></video><video id=w src=/clip.mp4 muted></video><button id=b>flotar</button>
<script>
const say = t => document.title = t;
const state = x => x.paused ? 'parado' : 'reproduciendo';
let log = [];
b.onclick = async () => {
  try {
    const win = await v.requestPictureInPicture();
    say('dentro ' + log.join() + ' ' + (win.width > 0 && win.height > 0) + ' ' + (document.pictureInPictureElement === v) + ' ' + v.matches(':picture-in-picture'));
    win.onresize = () => say('tamano ' + win.width + 'x' + win.height);
  } catch (e) { say('rechazo ' + e.name); }
};
for (const x of [v, w]) {
  x.addEventListener('enterpictureinpicture', () => log.push('entra-' + x.id));
  x.addEventListener('leavepictureinpicture', () => {
    log.push('sale-' + x.id);
    // Al pasar de un video a otro no se dice nada: lo cuenta quien lo pidio.
    setTimeout(() => document.pictureInPictureElement || say('fuera ' + x.id + ' ' + state(x) + ' ' + x.matches(':picture-in-picture')), 0);
  });
}
const other = () => w.requestPictureInPicture().then(() => say('cambiado ' + log.join() + ' ' + document.pictureInPictureElement.id), e => say('rechazo ' + e.name));
v.onpause = () => say('pausado');
v.addEventListener('playing', () => say('listo'), { once: true });
v.addEventListener('play', () => say('sonando'));
</script>"#;

fn pages(path: &str) -> String {
    match path {
        "/otra" => "<!doctype html><title>otra</title>".into(),
        _ => PAGE.into(),
    }
}

/// Lo que se anota en cada paso: el titulo y la ventana flotante.
const NOTE: &str = "titulo titulos.txt\nflotante flotante.txt\n";

#[test]
fn a_gesture_opens_one_floating_window_and_its_buttons_work() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    for no_gpu in [true, false] {
        let port = server("127.0.0.1", pages);
        let script = format!(
            "esperar_titulo listo 120\n\
             js v.requestPictureInPicture().catch(e => say('rechazo ' + e.name))\nesperar_titulo rechazo 60\n{NOTE}\
             clic 100 440\nesperar_titulo dentro 60\n{NOTE}\
             esperar_flotante_cuadros 3\nflotante_capturar video.png\n\
             flotante_clic play\nesperar_titulo pausado 60\nflotante_capturar parado.png\n{NOTE}\
             flotante_clic play\nesperar_titulo sonando 60\n{NOTE}\
             flotante_tamano 480 200\nesperar_titulo tamano 60\nflotante_capturar ancho.png\n{NOTE}\
             js other()\nesperar_titulo cambiado 60\n{NOTE}\
             js document.exitPictureInPicture()\nesperar_titulo fuera 60\n{NOTE}\
             clic 100 440\nesperar_titulo dentro 60\nflotante_clic cerrar\nesperar_titulo fuera 60\n{NOTE}salir\n"
        );
        let o = run(&format!("botones-{no_gpu}"), format!("http://127.0.0.1:{port}/"), &script, no_gpu);
        no_timeouts(&o);
        let titles: Vec<&str> = o.titles.iter().map(String::as_str).collect();
        assert_eq!(
            titles,
            [
                "rechazo NotAllowedError",
                "dentro entra-v true true true",
                "pausado",
                "sonando",
                "tamano 480x200",
                "cambiado entra-v,sale-v,entra-w w",
                "fuera w parado false",
                "fuera v parado false",
            ],
            "{}",
            o.log
        );
        assert_eq!(o.floating[0], "sin_flotante", "{}", o.log);
        let opened = &o.floating[1];
        assert!(opened.starts_with("flotante 320x180 video 320x180 reproduciendo sin_botones"), "{opened}");
        assert!(o.floating[2].ends_with("parado con_botones"), "{:?}", o.floating);
        assert!(o.floating[3].ends_with("reproduciendo con_botones"), "{:?}", o.floating);
        assert!(o.floating[4].starts_with("flotante 480x200 "), "{:?}", o.floating);
        // El segundo video es el que ensena despues.
        assert!(o.floating[5].contains(" video 320x180 "), "{:?}", o.floating);
        assert_eq!(o.floating[6], "sin_flotante", "{:?}", o.floating);
        assert_eq!(o.floating[7], "sin_flotante", "{:?}", o.floating);
        // El video llena la ventana; mas ancha que el, quedan franjas negras.
        for x in [0.05, 0.5, 0.95] {
            let g = o.gray("video.png", x, 0.5);
            assert!(g > 40, "sin imagen en {x}: {g} (gpu apagada: {no_gpu})");
        }
        assert!(o.gray("ancho.png", 0.5, 0.5) > 40, "gpu apagada: {no_gpu}");
        assert!(o.gray("parado.png", 0.5, 0.5) > 40, "con los botones, parado, gpu apagada: {no_gpu}");
        assert_eq!(o.gray("ancho.png", 0.02, 0.5), 0, "franja izquierda, gpu apagada: {no_gpu}");
        assert_eq!(o.gray("ancho.png", 0.98, 0.5), 0, "franja derecha, gpu apagada: {no_gpu}");
    }
}

#[test]
fn the_window_outlives_the_tab_switch_and_goes_with_its_page() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let port = server("127.0.0.1", pages);
    let script = format!(
        "esperar_titulo listo 120\nclic 100 440\nesperar_titulo dentro 60\n\
         tecla ctrl+t\nesperar_flotante_cuadros 45\nflotante_capturar oculta.png\nflotante flotante.txt\n\
         flotante_clic volver\nesperar_titulo fuera 60\n{NOTE}\
         clic 100 440\nesperar_titulo dentro 60\n\
         navegar http://127.0.0.1:{port}/otra\nesperar_titulo otra 60\n{NOTE}\
         navegar http://127.0.0.1:{port}/\nesperar_titulo listo 60\nclic 100 440\nesperar_titulo dentro 60\n\
         tecla ctrl+w\nesperar_flotante_fin\nflotante flotante.txt\nsalir\n"
    );
    let o = run("pestanas", format!("http://127.0.0.1:{port}/"), &script, true);
    no_timeouts(&o);
    let titles: Vec<&str> = o.titles.iter().map(String::as_str).collect();
    assert_eq!(titles, ["fuera v reproduciendo false", "otra"], "{}", o.log);
    assert!(o.floating[0].starts_with("flotante "), "{:?}", o.floating);
    assert_eq!(&o.floating[1..], ["sin_flotante", "sin_flotante", "sin_flotante"], "{}", o.log);
    assert!(o.gray("oculta.png", 0.5, 0.5) > 40, "{}", o.log);
}

#[test]
fn frames_use_it_as_their_permissions_policy_says_and_losing_them_closes_it() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let inner = server("127.0.0.2", |_| {
        r#"<!doctype html><style>body{margin:0} video{display:block;width:160px;height:90px} button{display:block;width:300px;height:80px}</style>
<video id=v src=/clip.mp4 muted loop autoplay></video><button id=b>flotar</button>
<script>
const say = t => parent.postMessage(t, '*');
b.onclick = () => v.requestPictureInPicture().then(() => say('dentro ' + document.pictureInPictureEnabled), e => say('rechazo ' + e.name + ' ' + document.pictureInPictureEnabled));
v.addEventListener('playing', () => say('listo'), { once: true });
</script>"#
            .into()
    });
    let outer = server("127.0.0.1", move |_| {
        format!(
            r#"<!doctype html><title>cargando</title><style>body{{margin:0}} iframe{{display:block;border:0;width:300px;height:180px}}</style>
<iframe id=no allow="picture-in-picture 'none'" src="http://127.0.0.2:{inner}/"></iframe><iframe id=si src="http://127.0.0.2:{inner}/"></iframe>
<script>
let ready = 0;
onmessage = e => {{ if (e.data !== 'listo') document.title = e.data; else if (++ready >= 2) document.title = ready === 2 ? 'listo' : 'vuelto'; }};
</script>"#
        )
    });
    // El boton de cada marco queda debajo de su video (la pagina empieza en la fila 88).
    let script = format!(
        "esperar_titulo listo 120\nclic 100 220\nesperar_titulo rechazo 60\n{NOTE}\
         clic 100 400\nesperar_titulo dentro 60\n{NOTE}\
         js si.src = 'about:blank'; document.title = 'navegado'\nesperar_titulo navegado 60\nesperar_flotante_fin\nflotante flotante.txt\n\
         js si.src = no.src\nesperar_titulo vuelto 60\nclic 100 400\nesperar_titulo dentro 60\n\
         js si.remove(); document.title = 'quitado'\nesperar_titulo quitado 60\nesperar_flotante_fin\nflotante flotante.txt\nsalir\n"
    );
    let o = run("marcos", format!("http://127.0.0.1:{outer}/"), &script, true);
    no_timeouts(&o);
    let titles: Vec<&str> = o.titles.iter().map(String::as_str).collect();
    assert_eq!(titles, ["rechazo SecurityError false", "dentro true"], "{}", o.log);
    assert_eq!(o.floating[0], "sin_flotante", "{:?}", o.floating);
    assert!(o.floating[1].starts_with("flotante "), "{:?}", o.floating);
    // Ni al navegar el marco ni al quitarlo queda la ventana.
    assert_eq!(&o.floating[2..], ["sin_flotante", "sin_flotante"], "{:?}", o.floating);
}

/// Un video y lo que la pagina ve de lo que se elige en su menu contextual.
const MENU: &str = r#"<!doctype html><title>cargando</title><style>body{margin:0} video{width:320px;height:180px}</style>
<video id=v src=/clip.mp4 muted autoplay></video>
<script>
const say = t => document.title = t;
v.addEventListener('playing', () => say('listo'), { once: true });
v.addEventListener('enterpictureinpicture', e => say('dentro ' + (document.pictureInPictureElement === v) + ' ' + e.isTrusted + ' ' + v.matches(':picture-in-picture')));
v.addEventListener('leavepictureinpicture', () => say('fuera ' + v.matches(':picture-in-picture')));
new MutationObserver(() => say('bucle ' + v.loop)).observe(v, { attributeFilter: ['loop'] });
</script>"#;

#[test]
fn the_menu_opens_the_window_for_a_video_that_already_ended() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    // Terminado, nada mas despierta la pagina: lo elegido en el menu tiene que salir solo.
    let port = server("127.0.0.1", |_| MENU.replace("</script>", "v.addEventListener('ended', () => say('fin'), { once: true });</script>"));
    let script = "esperar_titulo fin 60\nclic 100 150 derecho\nesperar_menu\nclic_menu PictureInPicture))\n\
                  esperar_titulo dentro\ntitulo titulos.txt\nsalir\n";
    let o = run("menu-fin", format!("http://127.0.0.1:{port}/"), script, false);
    no_timeouts(&o);
    assert_eq!(o.titles, ["dentro true true true"], "{}", o.log);
}

#[test]
fn the_video_context_menu_opens_and_closes_the_floating_window() {
    let port = server("127.0.0.1", |_| MENU.to_string());
    let open = "clic 100 150 derecho\nesperar_menu\n";
    let script = format!(
        "esperar_titulo listo\n{open}menu antes.txt\nclic_menu Loop))\nesperar_titulo bucle\ntitulo titulos.txt\n\
         {open}menu bucle.txt\nclic_menu PictureInPicture))\nesperar_titulo dentro\ntitulo titulos.txt\n\
         esperar_flotante_cuadros 3\nflotante flotante.txt\n\
         {open}menu dentro.txt\nclic_menu PictureInPicture))\nesperar_titulo fuera\ntitulo titulos.txt\nesperar_flotante_fin\n\
         {open}clic_menu Controls))\n{open}menu controles.txt\nsalir\n"
    );
    let o = run("menu", format!("http://127.0.0.1:{port}/"), &script, false);
    no_timeouts(&o);
    assert_eq!(o.titles, ["bucle true", "dentro true true true", "fuera false"], "{}", o.log);
    let menu = |name: &str, entry: &str| {
        let found = o.menus.iter().find(|m| m.0 == name).and_then(|m| m.1.iter().find(|l| l.contains(entry)));
        found.cloned().unwrap_or_else(|| panic!("falta {entry} en {name}\n{}", o.log))
    };
    // El orden y las marcas de Chrome.
    assert!(menu("antes.txt", "Loop))").ends_with("marcada=false activa=true"));
    assert!(menu("antes.txt", "Controls))").ends_with("marcada=false activa=true"));
    assert!(menu("antes.txt", "PictureInPicture))").ends_with("marcada=false activa=true"));
    assert!(menu("antes.txt", "OpenInNewTab").ends_with("activa=true"));
    assert!(menu("antes.txt", "CopyText").contains("/clip.mp4"));
    assert!(menu("bucle.txt", "Loop))").ends_with("marcada=true activa=true"));
    assert!(menu("dentro.txt", "PictureInPicture))").ends_with("marcada=true activa=true"));
    assert!(menu("controles.txt", "Controls))").ends_with("marcada=true activa=true"));
    assert!(!o.floating.is_empty(), "{}", o.log);
}
