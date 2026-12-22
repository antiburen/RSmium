//! Reproduccion extremo a extremo con procesos reales: navegador, renderer y proceso de
//! medios en sus sandbox, contra un servidor local con peticiones de rango.
//!
//! Los archivos se generan aqui con los codificadores del sistema. No suena nada: el audio va
//! siempre a un sumidero nulo que mide las muestras ([`MediaConfig::null_audio`]).

use rsm_net::{Client, Config, Request};
use rsm_protocol::{InputEvent, Modifiers, MouseButton};
use rsm_sys::media::{MediaWriter, TICKS_PER_SECOND};
use rsm_sys::sandbox;
use rsm_url::Url;
use rsmium::host::fonts::FontShare;
use rsmium::host::media::MediaConfig;
use rsmium::host::{HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use rsmium::storage::LocalStorage;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

const W: u32 = 320;
const H: u32 = 180;
const FPS: u32 = 30;
const SECONDS: u32 = 3;

/// Proceso de GPU real en estas pruebas: el navegador lo lleva activado por defecto.
#[test]
fn gpu_child_entry() {
    if rsm_sys::sandbox::is_sandboxed_child() {
        rsmium::gpu::child_entry();
    }
}

fn gpu_on() -> rsmium::host::gpu::GpuConfig {
    rsmium::host::gpu::GpuConfig {
        enabled: true,
        launch_args: Some(["gpu_child_entry", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect()),
        ..Default::default()
    }
}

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

/// Video gris: oscuro el primer segundo, medio el segundo y claro el tercero. Con un tono.
fn clip() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make("clip.mp4", true))
}

/// El mismo video sin pista de audio.
fn mute_clip() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make("mudo.mp4", false))
}

/// El mismo video en MP4 fragmentado, como el que reparte DASH.
fn fragmented_clip() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make_with("frag.mp4", true, true))
}

/// Video sin audio y audio sin video, fragmentados: dos `SourceBuffer`, como YouTube.
fn fragmented_video() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make_with("fragv.mp4", false, true))
}

/// MP4 fragmentado HEVC con el codificador de hardware (gris como `clip`), o vacio si no hay.
fn fragmented_hevc() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("rsmium-medios-hevc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("fragh.mp4");
        let made = (|| -> std::io::Result<()> {
            let mut w = MediaWriter::create_fragmented_with_hardware(&path)?;
            let v = w.add_hevc(W, H, FPS, 300_000)?;
            let dur = TICKS_PER_SECOND / i64::from(FPS);
            for f in 0..FPS * SECONDS {
                let mut frame = vec![luma(f / FPS); (W * H) as usize];
                frame.resize((W * H * 3 / 2) as usize, 128);
                w.write(v, &frame, i64::from(f) * dur, dur)?;
            }
            w.finish()
        })();
        let d = made.ok().and_then(|_| std::fs::read(&path).ok()).unwrap_or_default();
        let _ = std::fs::remove_dir_all(&dir);
        d
    })
}

fn fragmented_audio() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make_audio("fraga.mp4"))
}

fn make_audio(name: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rsmium-medios-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let mut w = MediaWriter::create_fragmented(&path).unwrap();
    let a = w.add_aac(48_000, 2).unwrap();
    let dur = TICKS_PER_SECOND / i64::from(FPS);
    for f in 0..FPS * SECONDS {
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
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    d
}

fn luma(second: u32) -> u8 {
    [50, 120, 200][second.min(2) as usize]
}

fn make(name: &str, sound: bool) -> Vec<u8> {
    make_with(name, sound, false)
}

fn make_with(name: &str, sound: bool, fragmented: bool) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rsmium-medios-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    let mut w = if fragmented { MediaWriter::create_fragmented(&path).unwrap() } else { MediaWriter::create(&path).unwrap() };
    let v = w.add_h264(W, H, FPS, 300_000).unwrap();
    let a = sound.then(|| w.add_aac(48_000, 2).unwrap());
    let dur = TICKS_PER_SECOND / i64::from(FPS);
    for f in 0..FPS * SECONDS {
        let mut frame = vec![luma(f / FPS); (W * H) as usize];
        frame.resize((W * H * 3 / 2) as usize, 128);
        w.write(v, &frame, i64::from(f) * dur, dur).unwrap();
        if let Some(a) = a {
            let per = 48_000 / FPS;
            let pcm: Vec<u8> = (f * per..(f + 1) * per)
                .flat_map(|i| {
                    let s = ((f64::from(i) / 48_000.0 * 440.0 * std::f64::consts::TAU).sin() * 12_000.0) as i16;
                    let b = s.to_le_bytes();
                    [b[0], b[1], b[0], b[1]]
                })
                .collect();
            w.write(a, &pcm, i64::from(f) * dur, dur).unwrap();
        }
    }
    w.finish().unwrap();
    let d = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    d
}

/// Cambia bytes al azar con semilla fija, respetando la cabecera que identifica el formato.
fn mutate(data: &[u8], seed: u64, changes: usize) -> Vec<u8> {
    let mut d = data.to_vec();
    let mut s = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut next = || {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        s
    };
    for _ in 0..changes {
        let i = 12 + (next() as usize) % (d.len() - 12);
        d[i] = next() as u8;
    }
    d
}

const SCRIPT: &str = "<script>
const v = document.querySelector('video,audio'); const log = [];
for (const n of ['loadstart','durationchange','loadedmetadata','loadeddata','canplay','canplaythrough','play','playing','pause','seeking','seeked','ended','error','waiting','emptied','volumechange','ratechange'])
  v.addEventListener(n, () => { log.push(n); });
const say = t => console.log('R:' + t);
const when = n => new Promise(r => v.addEventListener(n, r, { once: true }));
</script>";

fn html(path: &str) -> Option<String> {
    let page = |media: &str, script: &str| {
        Some(format!(
            "<!DOCTYPE html><body style='margin:0;background:#fff'>{media}{SCRIPT}<script>(async () => {{ try {{ {script} }} catch (e) {{ say('excepcion ' + e); }} }})();</script>"
        ))
    };
    match path {
        "/eventos" => page(
            "<video id=v src=/clip.mp4 muted width=320 height=180></video>",
            "await when('canplaythrough'); say(log.join());
             say([v.duration.toFixed(1), v.videoWidth, v.videoHeight, v.readyState, v.paused, v.seekable.end(0).toFixed(1)].join());
             log.length = 0; const p = v.play(); say('promesa ' + (p instanceof Promise)); await p; say('tras play ' + log.join());
             const t0 = v.currentTime; while (v.currentTime < t0 + 0.4) await new Promise(r => setTimeout(r, 20)); say('avanza ' + (v.currentTime < 2.5) + ' ' + v.currentTime);
             v.pause(); await when('pause'); const t = v.currentTime; await new Promise(r => setTimeout(r, 300)); say('parado ' + (v.currentTime === t));
             log.length = 0; const rs = v.readyState; v.currentTime = 2.5; say('salto ' + v.seeking + ' ' + v.currentTime); await when('seeked'); say('tras salto ' + log.join() + ' ' + v.currentTime.toFixed(1) + ' ' + rs);
             v.playbackRate = 2; log.length = 0; v.play(); await when('ended'); say('fin ' + v.ended + ' ' + v.paused + ' ' + v.currentTime.toFixed(1) + ' ' + log.join());
             say('FIN');",
        ),
        "/quieto" => page(
            "<video src=/clip.mp4 preload=metadata muted width=320 height=180></video>",
            "await when('loadeddata'); say('DATOS ' + v.readyState + ' ' + v.paused);",
        ),
        "/mse-vacio" => page(
            "<video id=v muted width=320 height=180></video>",
            "const ms = new MediaSource(); v.src = URL.createObjectURL(ms); await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"'); say('ABIERTO');",
        ),
        "/retenido" => page("<video id=v src=/retenido.mp4 muted width=320 height=180></video>", "await when('loadedmetadata'); say('META ' + v.duration);"),
        "/politica" => page(
            "<video id=v src=/clip.mp4 width=320 height=180></video>",
            "await when('canplaythrough'); try { await v.play(); say('sono'); } catch (e) { say(e.name); } v.muted = true; await v.play(); say('en silencio si');
             addEventListener('mousedown', async () => { v.pause(); v.muted = false; await v.play(); say('con gesto si'); }); v.addEventListener('pause', () => say('pausa')); say('LISTO');",
        ),
        "/fuentes" => page(
            "<video muted autoplay loop width=320 height=180><source src=/a.ogv type='video/ogg'><source src=/no-existe.mp4 type='video/mp4'><source src=/mudo.mp4 type='video/mp4; codecs=\"avc1.42E01E\"'></video>",
            "for (const s of v.querySelectorAll('source')) s.addEventListener('error', () => say('error en ' + s.getAttribute('src')));
             await when('playing'); say('elegida ' + v.currentSrc.split('/').pop());
             say(['video/mp4', 'video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"', 'audio/mpeg', 'video/ogg', 'x/y'].map(t => v.canPlayType(t)).join('|'));
             await when('seeked'); say('FIN');",
        ),
        "/audio" => page("<audio></audio>", "const a = new Audio('/clip.mp4'); a.volume = 0.5; addEventListener('mousedown', async () => { await a.play(); say('SUENA'); }); say('LISTO ' + (a instanceof HTMLAudioElement));"),
        "/webm" => page(
            "<video muted src=/falso.webm width=320 height=180></video>",
            "say('tipos ' + ['video/webm', 'video/webm; codecs=\"vp9, opus\"', 'audio/webm; codecs=opus', 'video/mp4'].map(t => v.canPlayType(t)).join('|'));
             v.addEventListener('error', () => say('FIN error ' + v.error.code)); v.play().catch(() => {});",
        ),
        "/sinrango" => page("<video muted src=/sinrango.mp4 width=320 height=180></video>", "await when('canplaythrough'); v.currentTime = 2.5; await when('seeked'); say('FIN ' + v.currentTime.toFixed(1));"),
        "/ocupado" => page(
            "<video muted autoplay loop src=/mudo.mp4 width=320 height=180></video>",
            "await when('playing'); say('LISTO'); document.addEventListener('click', () => setTimeout(() => { const t = Date.now(); while (Date.now() - t < 8000); say('OCUPADA ' + t + ' ' + Date.now()); say('FIN'); }, 0), { once: true });",
        ),
        // La posicion de partida se toma antes de `play()`: con el equipo cargado la pagina puede
        // ir segundos por detras del reloj del reproductor, y tomada despues el video podia estar
        // ya al final, sin 0,5 s por delante (fallaba asi en la CI).
        "/mse" => page(
            "<video muted width=320 height=180></video>",
            "const types = ['video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"', 'video/mp4; codecs=\"avc1.640028\"', 'audio/mp4; codecs=\"mp4a.40.2\"', 'video/webm; codecs=\"vp9\"', 'video/mp4; codecs=\"hev1.1.6.L93.B0\"', 'video/mp4; codecs=\"av01.0.05M.08\"', 'audio/mp4; codecs=\"ec-3\"'];
             say('tipos ' + types.map(t => MediaSource.isTypeSupported(t)).join());
             const ms = new MediaSource(); say('estado ' + ms.readyState + ' ' + isNaN(ms.duration));
             v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             say('abierto ' + ms.readyState + ' ' + v.src.startsWith('blob:'));
             const sb = ms.addSourceBuffer(types[0]);
             say('listas ' + ms.sourceBuffers.length + ' ' + (ms.sourceBuffers[0] === sb) + ' ' + sb.mode + ' ' + sb.updating);
             const data = new Uint8Array(await (await fetch('/frag.mp4')).arrayBuffer());
             const ev = []; for (const n of ['updatestart', 'update', 'updateend', 'error']) sb.addEventListener(n, () => ev.push(n));
             // En trozos que no respetan las cajas.
             for (let i = 0; i < data.length; i += 70000) {
               sb.appendBuffer(data.subarray(i, i + 70000));
               if (!sb.updating) say('no actualiza');
               await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
             }
             say('eventos ' + ev.slice(0, 3).join() + ' ' + ev.includes('error'));
             say('anadido ' + sb.buffered.length + ' ' + sb.buffered.start(0).toFixed(1) + ' ' + sb.buffered.end(0).toFixed(1) + ' ' + v.buffered.end(0).toFixed(1));
             say('estado ' + v.readyState + ' ' + v.duration.toFixed(1));
             ms.endOfStream(); say('terminado ' + ms.readyState + ' ' + v.duration.toFixed(1));
             if (v.readyState < 1) await when('loadedmetadata');
             say('metadatos ' + v.videoWidth + 'x' + v.videoHeight + ' ' + v.duration.toFixed(1));
             const t0 = v.currentTime; await v.play(); while (v.currentTime < t0 + 0.5) await new Promise(r => setTimeout(r, 20));
             say('avanza ' + (v.currentTime > t0));
             v.pause(); v.currentTime = 2.5; await when('seeked'); say('salto ' + v.currentTime.toFixed(1));
             v.play(); await when('ended'); say('FIN ' + v.ended + ' ' + v.currentTime.toFixed(1));",
        ),
        "/msemuchos" => page(
            "<video muted></video>",
            "for (let i = 0; i < 100; i++) { const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
               await new Promise(r => ms.addEventListener('sourceopen', r, { once: true })); await new Promise(r => setTimeout(r, 20)); }
             say('FIN');",
        ),
        // HEVC por MSE: `isTypeSupported` dice lo mismo que lo que de verdad se reproduce.
        "/msehevc" => page(
            "<video muted width=320 height=180></video>",
            "say('LISTO'); await new Promise(r => addEventListener('mousedown', r, { once: true }));
             const data = await (await fetch('/fragh.mp4')).arrayBuffer();
             const types = ['hvc1', 'hev1'].map(c => 'video/mp4; codecs=\"' + c + '.1.6.L93.B0\"');
             say('TIPOS ' + data.byteLength + ' ' + types.map(t => MediaSource.isTypeSupported(t)).join());
             if (!data.byteLength || !MediaSource.isTypeSupported(types[0])) return;
             const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer(types[0]);
             sb.appendBuffer(data); await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
             ms.endOfStream();
             if (v.readyState < 2) await when('loadeddata');
             say('HEVC ' + v.videoWidth + 'x' + v.videoHeight + ' ' + v.duration.toFixed(1) + ' ' + v.buffered.end(0).toFixed(1));
             v.currentTime = 1.5; await when('seeked'); say('SALTO ' + v.currentTime.toFixed(1));",
        ),
        "/mse2" => page(
            "<video muted width=320 height=180></video>",
            "const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sv = ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"'), sa = ms.addSourceBuffer('audio/mp4; codecs=\"mp4a.40.2\"');
             const add = async (sb, url) => { sb.appendBuffer(await (await fetch(url)).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); };
             await add(sv, '/fragv.mp4'); say('solo video ' + v.readyState + ' ' + v.buffered.length);
             await add(sa, '/fraga.mp4'); say('dos ' + ms.sourceBuffers.length + ' ' + v.buffered.length + ' ' + v.buffered.end(0).toFixed(1));
             sv.remove(2, 3); await new Promise(r => sv.addEventListener('updateend', r, { once: true }));
             say('quitado ' + sv.buffered.end(0).toFixed(1) + ' ' + v.buffered.end(0).toFixed(1));
             await add(sv, '/fragv.mp4'); say('repuesto ' + sv.buffered.start(0).toFixed(1));
             ms.endOfStream();
             addEventListener('mousedown', async () => { v.muted = false; await v.play(); await when('ended'); say('FIN ' + v.currentTime.toFixed(1)); });
             say('LISTO');",
        ),
        // Medios de otro origen sin CORS (opacos): ORB en la descarga de medios.
        "/opaco" => page(
            "<video muted width=320 height=180></video>",
            "const o = 'http://localhost:' + location.port;
             v.src = o + '/salta.mp4'; v.play().catch(() => {}); await when('ended'); say('salta entero');
             v.src = o + '/corte.mp4'; v.play().catch(() => {}); await when('ended'); say('corte entero');
             v.src = o + '/disfrazado.mp4'; await when('error'); say('disfrazado ' + v.error.code + ' ' + v.error.message);
             v.src = o + '/cambia.mp4'; v.play().catch(() => {}); await Promise.race([when('error'), when('ended')]); say('cambia ' + (v.error ? 'error' : 'entero'));
             for (const n of ['sinrango-corta', 'sinrango-cambia']) {
               v.src = o + '/' + n + '.mp4'; v.play().catch(() => {}); await Promise.race([when('error'), when('ended')]); say(n + ' ' + (v.error ? 'error' : 'entero'));
             }
             say('FIN');",
        ),
        "/controles" => page("<video controls muted src=/clip.mp4 width=320 height=180></video>", "await when('canplaythrough'); for (const n of ['play', 'pause', 'seeked']) v.addEventListener(n, () => say(n + ' ' + v.currentTime.toFixed(1))); say('LISTO');"),
        "/marco" => Some("<!DOCTYPE html><body style='margin:0'><iframe id=f src=/politica style='border:0;width:320px;height:200px;display:block'></iframe><script>
            const v = { play() {} }; addEventListener('keydown', () => { f.style.display = 'none'; });</script>".to_string()),
        _ if path.starts_with("/roto") => page(
            &format!("<video muted src='{}' width=320 height=180></video>", path.replace("/roto", "/malo")),
            "v.addEventListener('error', () => { say('MOTIVO ' + v.error.message); say('FIN error ' + v.error.code); }); v.addEventListener('ended', () => say('FIN entero')); v.addEventListener('playing', () => say('REPRODUCIENDO')); v.play().catch(() => {}); ",
        ),
        _ => None,
    }
}

struct Server {
    port: u16,
    log: Arc<Mutex<Vec<String>>>,
}

/// Compuerta de `/retenido.mp4`: el servidor no contesta hasta que vale `true`.
static RETENIDO: (Mutex<bool>, std::sync::Condvar) = (Mutex::new(false), std::sync::Condvar::new());

fn server() -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let log2 = log.clone();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
            std::thread::spawn(move || {
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => return,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                let req = String::from_utf8_lossy(&buf).to_string();
                log.lock().unwrap().push(req.clone());
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_string();
                let range = req
                    .lines()
                    .find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string))
                    .and_then(|r| r.split('-').next()?.parse::<usize>().ok());
                let (ct, body, ranges): (&str, Vec<u8>, bool) = if let Some(h) = html(&path) {
                    ("text/html; charset=utf-8", h.into_bytes(), false)
                } else if path == "/clip.mp4" {
                    ("video/mp4", clip().to_vec(), true)
                } else if path == "/fragv.mp4" {
                    ("video/mp4", fragmented_video().to_vec(), true)
                } else if path == "/fragh.mp4" {
                    ("video/mp4", fragmented_hevc().to_vec(), true)
                } else if path == "/fraga.mp4" {
                    ("audio/mp4", fragmented_audio().to_vec(), true)
                } else if path == "/frag.mp4" {
                    ("video/mp4", fragmented_clip().to_vec(), true)
                } else if path == "/mudo.mp4" {
                    ("video/mp4", mute_clip().to_vec(), true)
                } else if path == "/falso.webm" {
                    // Cabecera EBML y relleno: basta para que el navegador lo tome por WebM.
                    let mut d = vec![0x1A, 0x45, 0xDF, 0xA3];
                    d.resize(4096, 0x55);
                    ("video/webm", d, true)
                } else if path == "/salta.mp4" {
                    let _ = s.write_all(b"HTTP/1.1 302 Found\r\nLocation: /corte.mp4\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                } else if path == "/disfrazado.mp4" {
                    let mut d = b"<!doctype html><title>x</title><p>SECRETO".to_vec();
                    d.resize(4096, b' ');
                    ("video/mp4", d, true)
                } else if path == "/sinrango-corta.mp4" || path == "/sinrango-cambia.mp4" {
                    // Sin rangos: la primera respuesta se corta a la mitad y hay que volver a pedir
                    // desde el byte 0. La segunda es el video entero (`corta`) o el video con un
                    // comienzo que ya no es video (`cambia`): habria que descartar justo ese comienzo.
                    static SEEN: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];
                    let i = usize::from(path == "/sinrango-cambia.mp4");
                    let n = SEEN[i].fetch_add(1, Ordering::SeqCst);
                    let c = clip();
                    let mut body = c.to_vec();
                    if n > 0 && i == 1 {
                        body[..32].copy_from_slice(b"<!doctype html><p>OTRA COSA!!!!!");
                    }
                    let send = if n == 0 { c.len() / 2 } else { c.len() };
                    let head = format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", c.len());
                    let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[..send]));
                    return;
                } else if path == "/corte.mp4" || path == "/cambia.mp4" {
                    // El primer rango llega cortado a la mitad: hace falta otro. `corte` lo da bien;
                    // `cambia` responde 200 con el video entero salvo el comienzo, que ya no es un
                    // video: lo que se usaria (desde la mitad) es valido, pero ya no se debe entregar.
                    let c = clip();
                    let head = match range {
                        Some(r) if r > 0 && path == "/cambia.mp4" => {
                            let mut body = c.to_vec();
                            body[..32].copy_from_slice(b"<!doctype html><p>OTRA COSA!!!!!");
                            format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp4\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len())
                                .into_bytes()
                                .into_iter()
                                .chain(body)
                                .collect::<Vec<u8>>()
                        }
                        Some(r) if r > 0 => {
                            let mut h = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {r}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", c.len() - 1, c.len(), c.len() - r).into_bytes();
                            h.extend_from_slice(&c[r.min(c.len())..]);
                            h
                        }
                        _ => {
                            let half = c.len() / 2;
                            let mut h = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes 0-{}/{}\r\nContent-Length: {half}\r\nConnection: close\r\n\r\n", half - 1, c.len()).into_bytes();
                            h.extend_from_slice(&c[..half]);
                            h
                        }
                    };
                    let _ = s.write_all(&head);
                    return;
                } else if path == "/retenido.mp4" {
                    // No responde hasta que la prueba lo suelta (ver `RETENIDO`).
                    let (m, cv) = &RETENIDO;
                    let mut open = m.lock().unwrap();
                    while !*open {
                        open = cv.wait(open).unwrap();
                    }
                    ("video/mp4", clip().to_vec(), true)
                } else if path == "/sinrango.mp4" {
                    ("video/mp4", clip().to_vec(), false)
                } else if let Some(n) = path.strip_prefix("/malo-corte-").and_then(|n| n.parse::<usize>().ok()) {
                    ("video/mp4", clip()[..clip().len() * n / 100].to_vec(), true)
                } else if let Some(n) = path.strip_prefix("/malo-").and_then(|n| n.parse::<u64>().ok()) {
                    ("video/mp4", mutate(clip(), n, 40 + n as usize * 60), true)
                } else {
                    let _ = s.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    return;
                };
                let head = match range.filter(|r| ranges && *r < body.len()) {
                    Some(r) => format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: {ct}\r\nContent-Range: bytes {r}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len() - 1,
                        body.len(),
                        body.len() - r
                    ),
                    None => format!("HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()),
                };
                let from = range.filter(|_| ranges).unwrap_or(0).min(body.len());
                let _ = s.write_all(head.as_bytes()).and_then(|_| s.write_all(&body[from..]));
            });
        }
    });
    Server { port, log }
}

struct Run {
    p: Processes,
    page: u32,
    server: Server,
    audible: Vec<bool>,
}

fn open(path: &str) -> Run {
    open_with(path, false)
}

fn open_with(path: &str, extensions: bool) -> Run {
    open_site(path, extensions, true)
}

/// `incognito`: el perfil de la pagina (sus formatos, su proceso de GPU y su red).
fn open_site(path: &str, extensions: bool, incognito: bool) -> Run {
    static FONTS: OnceLock<Arc<FontShare>> = OnceLock::new();
    let server = server();
    let args = |entry: &str| [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect::<Vec<_>>();
    let cfg = HostConfig {
        launch_args: args("engine_child_entry"),
        media: MediaConfig { null_audio: true, launch_args: Some(args("media_child_entry")), extensions },
        gpu: gpu_on(),
        ..HostConfig::default()
    };
    let mut p = Processes::new(cfg, FONTS.get_or_init(|| Arc::new(FontShare::system())).clone(), Arc::new(|| {}));
    // Los formatos del sistema, antes de que ningun script pregunte.
    let end = Instant::now() + Duration::from_secs(30);
    while p.media.formats().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    // La red en memoria tambien en el perfil normal: estas pruebas no dejan nada en disco.
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    let net = NetContext { client, storage: Arc::new(LocalStorage::new()), incognito };
    let url = format!("http://127.0.0.1:{}{path}", server.port);
    let (head, body, _) = net.client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let page =
        p.create_page(PageOptions { key: SiteKey::for_url(&head.url, incognito), net, width: 640, height: 400, scale: 1.0, zoom: 1.0, visible: true }).unwrap();
    let doc = p.load_document(page, &head, String::new(), 1).unwrap();
    p.document_data(page, doc, &body);
    p.document_end(page, doc, None);
    Run { p, page, server, audible: Vec::new() }
}

impl Run {
    fn pump(&mut self, time: Duration) -> bool {
        self.p.wait(time.min(Duration::from_millis(50)));
        let mut out = Vec::new();
        self.p.poll(&mut out);
        for e in &out {
            match e {
                PageEvent::Audible { audible, .. } => self.audible.push(*audible),
                PageEvent::Gone { reason, .. } => panic!("el renderer murio: {reason:?}"),
                _ => {}
            }
        }
        !out.is_empty()
    }

    fn said(&self) -> Vec<String> {
        self.p.console(self.page).iter().filter_map(|l| l.split_once("R:").map(|x| x.1.to_string())).collect()
    }

    /// Espera a que la pagina diga algo que empiece por `what`.
    fn until(&mut self, what: &str) -> Vec<String> {
        let end = Instant::now() + Duration::from_secs(60);
        while Instant::now() < end {
            self.pump(Duration::from_millis(50));
            let s = self.said();
            if s.iter().any(|l| l.starts_with(what)) {
                return s;
            }
        }
        panic!("no llego «{what}»: {:?}\n{:?}", self.said(), self.p.console(self.page));
    }

    fn run_for(&mut self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.pump(Duration::from_millis(20));
        }
    }

    /// Espera a que se cumpla algo, con margen de sobra para una maquina lenta. No lo exige:
    /// la comprobacion que sigue es la que explica que fallo.
    fn wait_for(&mut self, f: impl Fn(&Run) -> bool) {
        let end = Instant::now() + Duration::from_secs(20);
        while !f(self) && Instant::now() < end {
            self.pump(Duration::from_millis(20));
        }
    }

    /// Espera a que el mezclador haya mezclado algo despues de este momento (su reloj avanza):
    /// un cambio de ganancia se aplica en la siguiente mezcla, con una rampa corta para que no
    /// chasquee, asi que hasta entonces aun suena. Con el equipo cargado esa mezcla puede tardar
    /// mas que cualquier espera fija.
    fn mixed_since_now(&mut self, page: u32) {
        let c = self.p.media.meters(page)[0].clock;
        self.wait_for(|r| r.p.media.meters(page)[0].clock > c + 0.05);
    }

    fn click(&mut self, x: i32, y: i32) {
        let mods = Modifiers::default();
        self.p.input(self.page, InputEvent::MouseMove { x, y, buttons: 0, mods });
        self.p.input(self.page, InputEvent::MouseDown { button: MouseButton::Left, x, y, clicks: 1, mods });
        self.p.input(self.page, InputEvent::MouseUp { button: MouseButton::Left, x, y, mods });
    }

    /// Luz del pixel (x, y) de la pagina.
    fn light(&self, x: usize, y: usize) -> u8 {
        let width = self.p.content(self.page).map_or(0, |c| c.width as usize);
        self.p.snapshot(self.page).map_or(0, |d| d[(y * width + x) * 4 + 1])
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        // Nunca se abre un dispositivo de audio.
        let m = self.p.media.meters(self.page);
        if !std::thread::panicking() {
            assert!(m.iter().all(|m| !m.device_open && m.device_energy == 0.0), "{m:?}");
        }
    }
}

/// Nivel que deja en pantalla el gris `y` de rango limitado.
fn shown(y: u8) -> i32 {
    ((i32::from(y) - 16) * 298 + 128) >> 8
}

fn near(a: u8, b: i32) -> bool {
    (i32::from(a) - b).abs() <= 8
}

/// CPU acumulada del equipo, de este proceso, de este hilo y de los procesos de la pagina: con
/// dos tomas se ve quien tuvo los procesadores cuando una prueba depende de los turnos que da el
/// sistema.
fn cpu_times(r: &Run) -> Vec<(String, Duration)> {
    use rsm_sys::process::{self as sp, ProcessAccess};
    let child = |pid: u32| sp::Process::open(pid, ProcessAccess::QueryLimited).and_then(|p| sp::cpu_time(std::os::windows::io::AsHandle::as_handle(&p)));
    let mut v =
        vec![("equipo".to_string(), sp::system_busy_time()), ("prueba".into(), sp::current_cpu_time()), ("este hilo".into(), sp::current_thread_cpu_time())];
    if let Some(pid) = r.p.page_pid(r.page) {
        v.push((format!("renderer {pid}"), child(pid)));
    }
    for (pid, _, _) in r.p.media.processes() {
        v.push((format!("medios {pid}"), child(pid)));
    }
    v.into_iter().filter_map(|(k, t)| t.ok().map(|t| (k, t))).collect()
}

/// CPU gastada entre dos tomas de [`cpu_times`] por las entradas que empiezan por `prefix`.
fn cpu_used(before: &[(String, Duration)], after: &[(String, Duration)], prefix: &str) -> Duration {
    after.iter().filter(|(k, _)| k.starts_with(prefix)).filter_map(|(k, t)| before.iter().find(|(b, _)| b == k).map(|(_, b)| t.saturating_sub(*b))).sum()
}

/// Lo gastado entre dos tomas de [`cpu_times`], en nucleos ocupados durante `wall`.
fn cpu_report(before: &[(String, Duration)], after: &[(String, Duration)], wall: Duration) -> String {
    let used = |(k, t): &(String, Duration)| {
        before.iter().find(|(b, _)| b == k).map(|(_, b)| format!("{k} {:.2}", t.saturating_sub(*b).as_secs_f64() / wall.as_secs_f64().max(1e-3)))
    };
    after.iter().filter_map(used).collect::<Vec<_>>().join(", ")
}

/// Quita de una lista de eventos las paradas por falta de datos, que en una maquina lenta son
/// legitimas, solo si cada una esta completa y en el orden del estandar.
fn without_stalls(events: &str) -> String {
    let mut s = events.to_string();
    for stall in ["waiting,canplay,playing,canplaythrough,", "waiting,canplay,playing,"] {
        s = s.replace(stall, "");
    }
    s
}

#[test]
fn stalls_must_be_complete() {
    assert_eq!(without_stalls("play,playing,waiting,canplay,playing,canplaythrough,pause"), "play,playing,pause");
    assert_eq!(without_stalls("play,waiting,canplay,playing,pause"), "play,pause");
    // Reanudar sin haber avisado de la parada no se perdona.
    let bad = "play,playing,canplay,playing,canplaythrough,pause";
    assert_eq!(without_stalls(bad), bad);
}

#[test]
fn media_process_starts_while_the_first_bytes_download() {
    // El proceso de medios arranca a la vez que la descarga, no despues de los primeros bytes:
    // aqui el servidor no contesta hasta que el proceso existe.
    let mut r = open("/retenido");
    let end = Instant::now() + Duration::from_secs(60);
    while r.p.media.processes().is_empty() {
        assert!(Instant::now() < end, "sin proceso de medios mientras se espera la respuesta: {:?}", r.said());
        r.pump(Duration::from_millis(20));
    }
    let (m, cv) = &RETENIDO;
    *m.lock().unwrap() = true;
    cv.notify_all();
    let said = r.until("META");
    assert!(said.iter().any(|l| l.starts_with("META 3")), "{said:?}");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn media_source_starts_its_process_before_the_first_segment() {
    // Con Media Source Extensions el proceso arranca al adjuntar, mientras la pagina descarga
    // los segmentos: aqui no llega ninguno.
    let mut r = open("/mse-vacio");
    let said = r.until("ABIERTO");
    let end = Instant::now() + Duration::from_secs(60);
    while r.p.media.processes().is_empty() {
        assert!(Instant::now() < end, "sin proceso de medios para el MediaSource: {said:?} {:?}", r.said());
        r.pump(Duration::from_millis(20));
    }
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn hevc_through_media_source_when_the_gpu_decodes_it() {
    hevc_through_media_source(false);
}

/// Incognito decodifica en su propio proceso de GPU y anuncia lo mismo que el perfil normal:
/// desde fuera no se distingue.
#[test]
fn hevc_through_media_source_in_incognito_too() {
    hevc_through_media_source(true);
}

fn hevc_through_media_source(incognito: bool) {
    // Un fragmento HEVC propio (codificador de hardware) por Media Source Extensions: si el
    // navegador dice que lo admite, se decodifica en el proceso de GPU y se ve; si no, lo niega
    // igual que `canPlayType`. Se omite (y lo dice) sin codificador HEVC de hardware.
    let mut r = open_site("/msehevc", false, incognito);
    r.until("LISTO");
    // Como la aplicacion: cuando el proceso de GPU ya dice que decodifica, los renderers lo saben.
    let end = Instant::now() + Duration::from_secs(60);
    while !r.p.gpu.running() && Instant::now() < end {
        r.pump(Duration::from_millis(20));
    }
    // Lo mismo en los dos perfiles, este o no listo ya el proceso de GPU de incognito.
    let names = |r: &Run, incognito| r.p.media.formats_for(incognito).map(|f| f.names().to_vec());
    assert_eq!(names(&r, true), names(&r, false));
    // Sin esperar al proceso de GPU de incognito: si aun arranca cuando llega el video, el
    // decodificador espera a que termine (no se da por imposible).
    r.p.media.refresh_formats();
    r.click(500, 300);
    let said = r.until("TIPOS");
    let line = said.iter().find_map(|l| l.strip_prefix("TIPOS ")).unwrap().to_string();
    let decodes = r.p.media.formats_for(incognito).is_some_and(|f| f.can_play_type("video/mp4; codecs=\"hvc1.1.6.L93.B0\"") == "probably");
    let (bytes, kinds) = line.split_once(' ').unwrap();
    assert_eq!(kinds, if decodes { "true,true" } else { "false,false" }, "{said:?}");
    if bytes == "0" || !decodes {
        eprintln!("omitida: sin codificador HEVC de hardware ({bytes} bytes) o sin decodificador HEVC en la GPU ({kinds})");
        return;
    }
    let said = r.until("SALTO");
    assert!(said.iter().any(|l| l == "HEVC 320x180 3.0 3.0"), "{said:?}");
    assert!(said.iter().any(|l| l == "SALTO 1.5"), "{said:?}");
    r.wait_for(|r| near(r.light(160, 90), shown(luma(1))));
    assert!(near(r.light(160, 90), shown(luma(1))), "luz {} esperada {} ({said:?})", r.light(160, 90), shown(luma(1)));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn paused_video_without_poster_shows_its_first_frame() {
    // Sin `poster` ni reproducir, el video muestra su primer fotograma en cuanto lo tiene (como
    // Chrome), aunque llegue por la memoria compartida despues del ultimo repintado.
    let mut r = open("/quieto");
    let said = r.until("DATOS");
    assert!(said.iter().any(|l| l.starts_with("DATOS ") && l.ends_with(" true")), "{said:?}");
    r.wait_for(|r| near(r.light(160, 90), shown(luma(0))));
    assert!(near(r.light(160, 90), shown(luma(0))), "luz {} esperada {} ({said:?})", r.light(160, 90), shown(luma(0)));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn events_seek_and_pixels() {
    let mut r = open("/eventos");
    let said = r.until("tras salto");
    println!("{said:#?}");
    assert_eq!(said[0], "loadstart,durationchange,loadedmetadata,loadeddata,canplay,canplaythrough");
    assert_eq!(said[1], "3.0,320,180,4,true,3.0");
    assert_eq!(said[2], "promesa true");
    assert_eq!(said[3], "tras play play,playing");
    assert!(said[4].starts_with("avanza true"), "{}", said[4]);
    assert_eq!(said[5], "parado true");
    assert_eq!(said[6], "salto true 2.5");
    // Si al parar se habia quedado sin datos (readyState 2, con el equipo cargado), al llenarse en
    // el punto nuevo vuelve a HAVE_ENOUGH_DATA antes de `seeked`, y la especificacion manda avisar
    // de esa subida (`canplay`, `canplaythrough`). Con datos (4), no cambia nada.
    let jump = said[7].strip_prefix("tras salto ").unwrap_or_else(|| panic!("{}", said[7]));
    let before: u8 = jump.rsplit(' ').next().and_then(|r| r.parse().ok()).unwrap_or_else(|| panic!("{jump}"));
    let rise = match before {
        0..=2 => "canplay,canplaythrough,",
        3 => "canplaythrough,",
        _ => "",
    };
    assert_eq!(jump, format!("seeking,{rise}seeked 2.5 {before}"));
    // El fotograma del tercer segundo, en pantalla.
    r.wait_for(|r| near(r.light(160, 90), shown(luma(2))));
    assert!(near(r.light(160, 90), shown(luma(2))), "luz {} esperada {}", r.light(160, 90), shown(luma(2)));
    let said = r.until("FIN");
    let end = said.iter().find_map(|l| l.strip_prefix("fin true true 3.0 ")).unwrap_or_else(|| panic!("{said:?}"));
    assert_eq!(without_stalls(end), "ratechange,play,playing,pause,ended", "{end}");
    // Se pidio por rangos, sin cookies de mas ni tocar el archivo entero al saltar.
    let reqs = r.server.log.lock().unwrap().clone();
    assert!(reqs.iter().any(|q| q.starts_with("GET /clip.mp4") && q.to_ascii_lowercase().contains("range: bytes=0-")));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn autoplay_policy_sound_meter_and_tab_mute() {
    let mut r = open("/politica");
    let said = r.until("LISTO");
    assert_eq!(said[..2], ["NotAllowedError".to_string(), "en silencio si".to_string()]);
    r.run_for(Duration::from_millis(300));
    assert!(r.audible.is_empty(), "en silencio no suena nada");
    r.click(500, 300);
    r.until("con gesto si");
    r.wait_for(|r| r.p.media.meters(r.page)[0].mean_energy > 0.01 && !r.audible.is_empty());
    let m = r.p.media.meters(r.page)[0];
    println!("con sonido: {m:?}");
    // El tono tiene amplitud 12000/32768: energia media de 0,067 por muestra cuando suena.
    assert!(m.mean_energy > 0.01, "{m:?}");
    assert_eq!(r.audible, [true]);
    // Pestana en silencio: el reloj sigue y no sale nada mas.
    r.p.set_tab_muted(r.page, true);
    let page = r.page;
    r.mixed_since_now(page);
    let a = r.p.media.meters(r.page)[0];
    r.wait_for(|r| r.p.media.meters(r.page)[0].clock > a.clock + 0.2);
    let b = r.p.media.meters(r.page)[0];
    assert!(b.clock > a.clock + 0.2, "el reloj no avanza en silencio: {a:?} {b:?}");
    assert!((b.mean_energy * b.samples as f64 - a.mean_energy * a.samples as f64).abs() < 1.0, "{a:?} {b:?}");
}

/// Un video en un marco: el gesto que vale es el que recibe el marco, el sonido es de la
/// pestana (que lo silencia) y si la pagina deja de mostrar el marco, se para.
#[test]
fn media_in_a_frame() {
    let mut r = open("/marco");
    let said = r.until("LISTO");
    assert_eq!(said[..2], ["NotAllowedError".to_string(), "en silencio si".to_string()]);
    // Un clic en la pagina que lo contiene no autoriza al marco.
    r.click(500, 300);
    r.run_for(Duration::from_millis(300));
    assert!(r.audible.is_empty() && !r.said().iter().any(|l| l.contains("gesto")));
    r.click(20, 190);
    r.until("con gesto si");
    r.run_for(Duration::from_millis(400));
    assert_eq!(r.audible, [true], "suena la pestana");
    let frame = r.p.frame_pages(r.page)[0].0;
    r.p.set_tab_muted(r.page, true);
    r.mixed_since_now(frame);
    let a = r.p.media.meters(frame)[0];
    r.wait_for(|r| r.p.media.meters(frame)[0].clock > a.clock + 0.2);
    let b = r.p.media.meters(frame)[0];
    assert!(b.clock > a.clock && (b.mean_energy * b.samples as f64 - a.mean_energy * a.samples as f64).abs() < 1.0, "{a:?} {b:?}");
    r.p.set_tab_muted(r.page, false);
    let before = r.said().iter().filter(|l| *l == "pausa").count();
    let key = InputEvent::Key { key: 0x41, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() };
    r.click(500, 300);
    r.p.input(r.page, key);
    let end = Instant::now() + Duration::from_secs(10);
    while r.said().iter().filter(|l| *l == "pausa").count() == before {
        assert!(Instant::now() < end, "{:?}", r.said());
        r.pump(Duration::from_millis(20));
    }
    r.run_for(Duration::from_millis(400));
    assert_eq!(r.audible.last(), Some(&false), "{:?}", r.audible);
}

#[test]
fn sources_loop_and_can_play_type() {
    let mut r = open("/fuentes");
    let said = r.until("FIN");
    println!("{said:#?}");
    assert!(said.contains(&"error en /a.ogv".to_string()));
    assert!(said.contains(&"error en /no-existe.mp4".to_string()));
    assert!(said.contains(&"elegida mudo.mp4".to_string()));
    assert!(said.contains(&"maybe|probably|probably||".to_string()));
    // Oculta y muda: el reloj se para de verdad.
    r.p.set_visible(r.page, false);
    r.run_for(Duration::from_millis(700));
    let a = r.p.media.meters(r.page)[0].clock;
    r.run_for(Duration::from_millis(400));
    assert_eq!(r.p.media.meters(r.page)[0].clock, a);
    r.p.set_visible(r.page, true);
    r.wait_for(|r| r.p.media.meters(r.page)[0].clock != a);
    assert_ne!(r.p.media.meters(r.page)[0].clock, a);
}

#[test]
fn detached_audio_plays_with_its_volume() {
    let mut r = open("/audio");
    assert_eq!(r.until("LISTO")[0], "LISTO true");
    r.click(500, 300);
    r.until("SUENA");
    r.wait_for(|r| r.p.media.meters(r.page)[0].mean_energy > 0.01);
    let m = r.p.media.meters(r.page)[0];
    println!("{m:?}");
    // A medio volumen, la cuarta parte de la energia del tono (0,067).
    assert!((0.008..0.022).contains(&m.mean_energy), "{m:?}");
}

/// Medios opacos (de otro origen sin CORS): solo se decodifica lo que empieza como audio o video;
/// los rangos siguientes van a la URL final de la primera respuesta, y un 200 que llega en lugar de
/// un rango se vuelve a olfatear.
#[test]
fn opaque_media_is_sniffed() {
    let mut r = open("/opaco");
    let said = r.until("FIN");
    println!("{said:#?}");
    assert!(said.contains(&"salta entero".to_string()), "{said:?}");
    assert!(said.contains(&"corte entero".to_string()), "{said:?}");
    // El mensaje es el de ORB, no el del decodificador (que tambien daria el codigo 4).
    assert!(said.iter().any(|l| l.starts_with("disfrazado 4") && l.contains("respuesta bloqueada")), "{said:?}");
    assert!(said.contains(&"sinrango-corta entero".to_string()), "{said:?}");
    assert!(said.contains(&"sinrango-cambia error".to_string()), "{said:?}");
    assert!(said.contains(&"cambia error".to_string()), "{said:?}");
    let reqs = r.server.log.lock().unwrap().clone();
    let salta: Vec<&String> = reqs.iter().filter(|q| q.starts_with("GET /salta.mp4")).collect();
    assert_eq!(salta.len(), 1, "solo la primera peticion pasa por la redireccion: {salta:?}");
    assert!(reqs.iter().any(|q| q.starts_with("GET /cambia.mp4") && !q.to_ascii_lowercase().contains("range: bytes=0-")), "hubo un segundo rango");
}

#[test]
fn servers_without_ranges() {
    let mut r = open("/sinrango");
    assert_eq!(r.until("FIN").last().unwrap(), "FIN 2.5");
}

#[test]
fn native_controls_with_mouse_and_keyboard() {
    let mut r = open("/controles");
    r.until("LISTO");
    // Boton de reproducir, abajo a la izquierda.
    r.click(22, 160);
    r.until("play");
    r.run_for(Duration::from_millis(300));
    r.click(22, 160);
    r.until("pause");
    // Cerca del final de la barra de progreso, y despues Inicio con el teclado.
    r.click(190, 160);
    let said = r.until("seeked");
    println!("{said:?}");
    let t: f64 = said.last().unwrap().split(' ').nth(1).unwrap().parse().unwrap();
    assert!(t > 1.0, "{said:?}");
    let key = |r: &mut Run, vk: u16| r.p.input(r.page, InputEvent::Key { key: vk, scancode: 0, pressed: true, repeat: false, mods: Modifiers::default() });
    key(&mut r, 0x24);
    r.until("seeked 0.0");
    key(&mut r, 0x20);
    let end = Instant::now() + Duration::from_secs(5);
    while r.said().iter().filter(|l| l.starts_with("play")).count() < 2 && Instant::now() < end {
        r.pump(Duration::from_millis(20));
    }
    assert_eq!(r.said().iter().filter(|l| l.starts_with("play")).count(), 2, "{:?}", r.said());
}

/// Media Source Extensions con MP4 fragmentado anadido a trozos: tipos admitidos, eventos,
/// tramos, reproduccion, salto y fin. La imagen del tercer segundo llega a la pantalla.
#[test]
fn media_source_extensions() {
    let mut r = open("/mse");
    let said = r.until("terminado");
    println!("{said:#?}");
    assert_eq!(said[0], "tipos true,true,true,false,false,false,false");
    assert_eq!(said[1], "estado closed true");
    assert_eq!(said[2], "abierto open true");
    assert_eq!(said[3], "listas 1 true segments false");
    assert!(!said.iter().any(|l| l == "no actualiza"), "{said:?}");
    assert!(said.iter().any(|l| l == "eventos updatestart,update,updateend false"), "{said:?}");
    assert!(said.iter().any(|l| l == "estado 1 3.0" || l == "estado 2 3.0"), "{said:?}");
    assert!(said.iter().any(|l| l == "terminado ended 3.0"), "{said:?}");
    let added = said.iter().find(|l| l.starts_with("anadido")).unwrap();
    assert!(added.starts_with("anadido 1 0.0 3.0") || added.starts_with("anadido 1 0.0 2.9"), "{added}");
    let said = r.until("salto");
    println!("{said:#?}");
    assert!(said.iter().any(|l| l == "metadatos 320x180 3.0"), "{said:?}");
    assert!(said.iter().any(|l| l == "avanza true"), "{said:?}");
    assert_eq!(said.last().unwrap(), "salto 2.5");
    r.wait_for(|r| near(r.light(160, 90), shown(luma(2))));
    assert!(near(r.light(160, 90), shown(luma(2))), "luz {} esperada {}", r.light(160, 90), shown(luma(2)));
    let said = r.until("FIN");
    assert_eq!(said.last().unwrap(), "FIN true 3.0");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Dos `SourceBuffer` (video y audio por separado), quitar y volver a anadir.
#[test]
fn media_source_with_separate_audio_and_video() {
    let mut r = open("/mse2");
    r.until("LISTO");
    r.click(500, 300);
    let said = r.until("FIN");
    println!("{said:#?}");
    assert_eq!(said[0], "solo video 0 0", "sin las pistas de todos no hay metadatos ni tramos");
    assert_eq!(said[1], "dos 2 1 3.0");
    assert_eq!(said[2], "quitado 2.0 2.0");
    assert_eq!(said[3], "repuesto 0.0");
    assert_eq!(said[5], "FIN 3.0");
    let m = r.p.media.meters(r.page)[0];
    // Al sumidero nulo: el tono tiene energia media de 0,067 por muestra.
    assert!(m.samples > 48_000 && m.mean_energy > 0.01, "el audio no sono: {m:?}");
}

/// La imagen la compone el navegador: un script que ocupa la pagina no la congela.
#[test]
fn a_busy_page_does_not_freeze_the_video() {
    let mut r = open("/ocupado");
    r.until("LISTO");
    // Antes de ocupar la pagina, el video tiene que estar ya en pantalla: con el equipo cargado
    // `playing` puede llegar antes que el primer fotograma, y entonces no se veria nada que no
    // tiene que ver con la pagina ocupada.
    let visible = |r: &Run| (0..3).any(|s| near(r.light(160, 90), shown(luma(s))));
    r.wait_for(visible);
    assert!(visible(&r), "el video no llego a verse antes de ocupar la pagina: luz {}", r.light(160, 90));
    // El bucle empieza con el reloj en 2 s o mas: asi cruza el final del video (que vuelve al
    // principio por `loop` sin esperar a la pagina) aunque empiece tarde.
    let page = r.page;
    let late = |r: &Run| r.p.media.meters(page).first().is_some_and(|m| m.clock >= 2.0);
    r.wait_for(late);
    assert!(late(&r), "el reloj del video no llego a 2 s");
    // Ocupa la pagina: el clic arranca un bucle de 8 s en la siguiente tarea, y lo que diga la
    // pagina mientras tanto no sale hasta que acaba. Al acabar dice cuando empezo y cuando acabo
    // (`Date.now`, la hora del sistema), y solo cuentan las miradas de dentro: asi da igual cuantos
    // turnos tenga este hilo o cuanto tarde el renderer en empezar (en la CI llego a 5,5 s con el
    // equipo saturado, y con cotas calculadas desde el clic apenas quedaba 1,5 s para mirar).
    let cpu = cpu_times(&r);
    let stats = |r: &Run| r.p.media.meters(page).first().map_or([0; rsm_media::shared::STATS], |m| m.stats);
    let stats_before = stats(&r);
    let clicked = Instant::now();
    r.click(160, 90);
    let epoch_ms = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64);
    // Cada mirada: hora antes y despues de leer la imagen, y su luz.
    let mut looks: Vec<(u64, u64, u8)> = Vec::new();
    let give_up = clicked + Duration::from_secs(60);
    while !r.said().iter().any(|l| l == "FIN") {
        assert!(Instant::now() < give_up, "el script no acabo en 60 s: {:?}", r.said());
        let before = epoch_ms();
        let l = r.light(160, 90);
        looks.push((before, epoch_ms(), l));
        r.pump(Duration::from_millis(20));
    }
    let wall = clicked.elapsed();
    let busy = r.said().iter().find_map(|l| l.strip_prefix("OCUPADA ").map(str::to_string)).unwrap_or_default();
    let (from, to) = busy.split_once(' ').and_then(|(a, b)| Some((a.parse::<u64>().ok()?, b.parse::<u64>().ok()?))).unwrap_or_else(|| panic!("{:?}", r.said()));
    let after = cpu_times(&r);
    // Contadores del bucle del reproductor (ver `rsm_media::shared::STATS`).
    let loops: Vec<u32> = stats(&r).iter().zip(stats_before).map(|(a, b)| a.wrapping_sub(b)).collect();
    let report = format!(
        "{} miradas, ocupada {} ms desde {} ms tras el clic; CPU en nucleos: {}; reproductor (vueltas, sin esperar, lecturas, fotogramas, y us en leer, entregar, recoger y publicar): {loops:?}",
        looks.len(),
        to - from,
        from.saturating_sub(looks.first().map_or(from, |l| l.0)),
        cpu_report(&cpu, &after, wall)
    );
    // Un video de 320x180 se decodifica con una fraccion pequena de un nucleo (aqui, 0,05): mas es
    // girar en vacio. En la CI, con el equipo saturado, el proceso de medios llego a 1,34 nucleos
    // preguntando sin parar a un decodificador lleno. Se mide tiempo de CPU, no de reloj.
    let media = cpu_used(&cpu, &after, "medios");
    assert!(media.as_secs_f64() <= 0.5 * wall.as_secs_f64(), "el proceso de medios gasto {media:?} de CPU en {wall:?}: {report}");
    let mut seen = Vec::new();
    for (_, _, l) in looks.iter().filter(|(before, after, _)| *before >= from && *after <= to) {
        if let Some(level) = (0..3).find(|s| near(*l, shown(luma(*s))))
            && seen.last() != Some(&level)
        {
            seen.push(level);
        }
    }
    // En 8 s de pagina ocupada, un video de 3 s en bucle con un gris por segundo cambia de gris al
    // menos dos veces.
    assert!(seen.len() >= 3, "la imagen no avanzo mientras el script ocupaba la pagina: {seen:?}; {report}");
}

/// Archivos truncados y mutados: el elemento ve un error (o lo reproduce), y ni el navegador
/// ni la pestana se enteran de lo que le pase al proceso de medios.
#[test]
fn corrupt_files_end_in_an_element_error() {
    for path in ["/roto-corte-1", "/roto-corte-40", "/roto-corte-90"].into_iter().map(str::to_string).chain((0..10).map(|i| format!("/roto-{i}"))) {
        let start = Instant::now();
        let mut r = open(&path);
        let said = r.until("FIN");
        println!(
            "{path}: {} en {:.1} s; {:?}",
            said.last().unwrap(),
            start.elapsed().as_secs_f32(),
            r.p.console(r.page).iter().find(|l| l.contains("No se puede"))
        );
        assert!(r.p.has_page(r.page) && r.p.violations.is_empty());
    }
}

#[test]
fn killing_the_decoder_only_breaks_the_element() {
    let mut r = open("/roto-corte-100");
    // Lo que se prueba exige que el elemento ya este reproduciendo: con el equipo cargado el reloj
    // del navegador puede avanzar antes de que el renderer reciba los metadatos, y un error con el
    // elemento aun sin datos es, segun el estandar, «fuente no admitida» (4), no de decodificacion.
    let end = Instant::now() + Duration::from_secs(60);
    let playing = |r: &Run| r.said().iter().any(|l| l == "REPRODUCIENDO") && r.p.media.meters(r.page).first().is_some_and(|m| m.clock >= 0.3);
    while !playing(&r) && Instant::now() < end && !r.said().iter().any(|l| l.starts_with("FIN")) {
        r.pump(Duration::from_millis(20));
    }
    let before = r.said();
    assert!(!before.iter().any(|l| l.starts_with("FIN")), "el video fallo antes de matar el decodificador: {before:?}");
    assert!(playing(&r), "el video no llego a reproducirse en 60 s: {before:?}");
    r.p.media.kill_processes();
    let said = r.until("FIN");
    assert_eq!(said.last().unwrap(), "FIN error 3", "{said:?}");
    assert!(r.p.has_page(r.page));
}

/// El perfil de aislamiento menor (WebM) esta apagado por defecto: ni se anuncia ni se lanza,
/// lo pida la pagina que lo pida. Solo existe mientras el usuario lo permite.
#[test]
fn webm_profile_only_launches_when_the_user_allows_it() {
    let mut r = open("/webm");
    let said = r.until("FIN");
    println!("{said:?}");
    assert_eq!(said[0], "tipos |||maybe");
    assert_eq!(said.last().unwrap(), "FIN error 4");
    assert!(!r.p.media.extensions());
    assert_eq!(r.p.media.extension_processes(), 0);
    assert!(r.p.media.formats().is_some_and(|f| !f.has("webm") && !f.has("vp9")));
    assert!(r.p.has_page(r.page) && r.p.violations.is_empty());
    drop(r);

    // Permitido: el mismo archivo si llega a un proceso de ese perfil (que lo rechaza por roto).
    let mut r = open_with("/webm", true);
    r.until("FIN");
    assert_eq!(r.p.media.extension_processes(), 1);
    // Al retirar el permiso, el proceso muere en el acto y no vuelve a anunciarse.
    r.p.media.set_extensions(false);
    assert_eq!(r.p.media.extension_processes(), 0);
    assert!(r.p.media.formats().is_some_and(|f| !f.has("webm")));
}

/// Una pagina que abre 100 `MediaSource` seguidos en el mismo video no acumula hilos: el de
/// cada reproductor termina al cerrarlo, sin esperar a su siguiente vuelta. Los vivos quedan
/// acotados por los reproductores vivos (`MAX_PLAYERS_PER_PAGE` por pagina).
#[test]
fn closed_media_sources_leave_no_threads() {
    let mut r = open("/msemuchos");
    r.until("FIN");
    // Queda abierto el ultimo; los 99 anteriores ya se cerraron. Sus hilos no esperan ninguna
    // vuelta: sin el cierre que los despierta, los que ya esperaban (la pausa de 20 ms deja que
    // lleguen) se quedarian para siempre.
    // Solo cuenta los de este navegador: lo que hagan a la vez otras pruebas del binario no entra.
    r.wait_for(|r| r.p.media.mse_threads() <= 1);
    let most = r.p.media.mse_threads();
    assert!(most <= 1, "{most} hilos de MSE vivos");
}
