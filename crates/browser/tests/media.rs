//! Reproduccion extremo a extremo con procesos reales: navegador, renderer y proceso de
//! medios en sus sandbox, contra un servidor local con peticiones de rango.
//!
//! Los archivos se generan aqui con los codificadores del sistema. No suena nada: el audio va
//! siempre a un sumidero nulo que mide las muestras ([`MediaConfig::null_audio`]).
#![forbid(unsafe_code)]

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

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// Los tipos que se preguntan a `MediaSource.isTypeSupported`, sin GPU y con ella.
macro_rules! mse_types {
    () => {
        "const types = ['video/mp4; codecs=\"avc1.42E01E, mp4a.40.2\"', 'video/mp4; codecs=\"avc1.640028\"', 'audio/mp4; codecs=\"mp4a.40.2\"', 'video/webm; codecs=\"vp9\"', 'video/mp4; codecs=\"hev1.1.6.L93.B0\"', 'video/mp4; codecs=\"av01.0.05M.08\"', 'audio/mp4; codecs=\"ec-3\"'];"
    };
}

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

/// Sin proceso de GPU. Cada uno crea un dispositivo D3D y, con decenas a la vez y el equipo
/// cargado, tardan minutos y las pruebas caducan: solo arranca en las que miran por donde se
/// decodifica un video ([`open_gpu`] y las de HEVC).
fn gpu_off() -> rsmium::host::gpu::GpuConfig {
    rsmium::host::gpu::GpuConfig { enabled: false, ..gpu_on() }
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

/// Arranque lento pero trabajando (como con el equipo saturado): 6 s de reloj gastando CPU antes
/// de ser un proceso de medios.
#[test]
fn media_child_slow() {
    if sandbox::is_sandboxed_child() {
        burn(Some(Duration::from_secs(6)));
        rsmium::media::child_entry();
    }
}

/// Arranque dormido (como uno colgado): no avanza.
#[test]
fn media_child_asleep() {
    if sandbox::is_sandboxed_child() {
        std::thread::sleep(Duration::from_secs(120));
        rsmium::media::child_entry();
    }
}

/// Arranque perdido en un bucle: trabaja sin terminar nunca.
#[test]
fn media_child_spinning() {
    if sandbox::is_sandboxed_child() {
        burn(None);
    }
}

fn burn(time: Option<Duration>) {
    let t = Instant::now();
    let mut x = 0u64;
    while time.is_none_or(|d| t.elapsed() < d) {
        x = std::hint::black_box(x.wrapping_mul(6364136223846793005).wrapping_add(1));
    }
}

/// El arranque del proceso de medios no tiene tope de reloj: uno lento que avanza (gasta CPU)
/// arranca aunque pase de sobra el plazo sin avanzar; uno dormido no avanza y falla por eso; uno
/// que trabaja sin terminar falla al gastar su tope de CPU (aqui 1 s en vez de 60 s).
#[test]
fn media_start_is_limited_by_progress_and_cpu_not_wall_clock() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let hub = |entry: &str, stall: u64, cpu: u64| {
        let args = [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect();
        let cfg = MediaConfig {
            null_audio: true,
            launch_args: Some(args),
            start_stall: Some(Duration::from_secs(stall)),
            start_cpu_limit: Some(Duration::from_secs(cpu)),
            ..MediaConfig::default()
        };
        rsmium::host::media::MediaHub::new(cfg, Arc::new(|_| {}))
    };
    let t = Instant::now();
    let slow = hub("media_child_slow", 3, 3600).check_start();
    assert!(slow.is_ok(), "lento pero avanzando: {slow:?}");
    assert!(t.elapsed() >= Duration::from_secs(6), "saludo antes de acabar de trabajar: {:?}", t.elapsed());
    let asleep = hub("media_child_asleep", 2, 3600).check_start().unwrap_err();
    assert!(asleep.contains("no arranco") && asleep.ends_with("sin avanzar)"), "{asleep}");
    let spinning = hub("media_child_spinning", 3600, 1).check_start().unwrap_err();
    assert!(spinning.contains("no arranco") && spinning.ends_with("tope de CPU)"), "{spinning}");
}

/// Mientras arranca el proceso de medios de un renderer, cerrar ese renderer (lo hace el hilo de
/// la interfaz) vuelve en el acto, sin esperar al arranque; y el proceso que acaba arrancando se
/// termina en vez de quedarse sin dueno.
#[test]
fn closing_a_renderer_does_not_wait_for_its_media_start() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let args = ["media_child_slow", "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect();
    let cfg = MediaConfig {
        null_audio: true,
        launch_args: Some(args),
        start_stall: Some(Duration::from_secs(3)),
        start_cpu_limit: Some(Duration::from_secs(3600)),
        ..MediaConfig::default()
    };
    let hub = rsmium::host::media::MediaHub::new(cfg, Arc::new(|_| {}));
    std::thread::scope(|s| {
        let start = s.spawn(|| hub.check_host_start(7));
        let t = Instant::now();
        while hub.launches() == 0 {
            assert!(!start.is_finished() && t.elapsed() < Duration::from_secs(60), "el lanzamiento no empezo");
            std::thread::yield_now();
        }
        hub.close_host(7);
        // Vuelve con el arranque aun en curso (el proceso de medios tarda al menos 6 s): se mira
        // eso y no cuanto ha tardado el cierre, que en un equipo cargado puede ser mucho.
        assert_eq!(hub.launches(), 1, "cerrar el renderer espero al arranque");
        let r = start.join().unwrap();
        assert!(r.as_ref().is_err_and(|e| e.contains("se cerro")), "{r:?}");
    });
    assert!(hub.processes().is_empty(), "quedo un proceso de medios sin renderer");
    assert_eq!(hub.launches(), 0);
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

/// MP4 fragmentado HEVC, gris como `clip`, guardado en el arbol: el escritor fragmentado del sistema
/// no admite HEVC, y con el clip hecho las pruebas no dependen de que haya codificador. Se hizo con
/// el codificador HEVC del sistema (`MediaWriter`, 320x180, 30 fps, 3 s, un nivel de gris por
/// segundo: 50, 120, 200) y se fragmento despues, sin fechas ni nombres.
const FRAGMENTED_HEVC: &[u8] = include_bytes!("data/hevc-gris-frag.mp4");

fn fragmented_audio() -> &'static [u8] {
    static V: OnceLock<Vec<u8>> = OnceLock::new();
    V.get_or_init(|| make_audio("fraga.mp4"))
}

fn make_audio(name: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rsmium-medios-{}-{name}", std::process::id()));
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
    let dir = std::env::temp_dir().join(format!("rsmium-medios-{}-{name}", std::process::id()));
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

/// Deja pasar a la red lo de `/clip.mp4?...`, sirve a trozos `/troceado.mp4` desde lo que se bajo
/// entero y apunta como le llega cada peticion de un medio.
const MEDIOS_SW: &str = "
const seen = new Set();
let file;
addEventListener('activate', e => e.waitUntil(clients.claim()));
addEventListener('fetch', e => {
  const r = e.request, url = new URL(r.url), range = r.headers.get('range');
  if (url.pathname === '/visto') return e.respondWith(new Response([...seen].sort().join(' ')));
  if (url.pathname.endsWith('.mp4') && r.destination === 'video') seen.add([url.pathname + url.search, r.mode, /^bytes=[0-9]+-$/.test(range)].join(','));
  if (url.pathname === '/clip.mp4' && url.search) e.respondWith(fetch(r));
  else if (url.pathname === '/troceado.mp4') e.respondWith((async () => {
    file = file || await (await fetch('/clip.mp4')).arrayBuffer();
    const from = Number(range.slice(6, -1)), all = file.byteLength;
    const headers = { 'content-type': 'video/mp4', 'content-range': 'bytes ' + from + '-' + (all - 1) + '/' + all };
    return new Response(file.slice(from), { status: 206, headers });
  })());
});";

/// Un `MediaSource` en un worker con el audio de [`opus_webm`]. `entero` termina el flujo,
/// `abierto` no, y `bucle` quita y vuelve a anadir sin parar.
const TRABAJADOR: &str = "onmessage = m => {
  const modo = m.data;
  if (modo === 'cierra') return close();
  const ms = new MediaSource();
  if (modo === 'video') {
    ms.addEventListener('sourceopen', async () => {
      const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.640028\"');
      sb.addEventListener('updateend', () => ms.endOfStream(), { once: true });
      sb.appendBuffer(await (await fetch('/fragv.mp4')).arrayBuffer());
    }, { once: true });
    const h = ms.handle;
    return postMessage({ handle: h }, [h]);
  }
  ms.addEventListener('sourceclose', () => postMessage('sourceclose ' + ms.sourceBuffers.length));
  ms.addEventListener('sourceopen', async () => {
    const datos = await (await fetch('/opus.webm')).arrayBuffer();
    const sb = ms.addSourceBuffer('audio/webm; codecs=\"opus\"');
    const op = f => new Promise(r => { sb.addEventListener('updateend', r, { once: true }); f(); });
    await op(() => sb.appendBuffer(datos));
    if (modo === 'entero') ms.endOfStream();
    while (modo === 'bucle') {
      await op(() => sb.remove(0, 10)); await op(() => sb.appendBuffer(datos));
      await new Promise(r => setTimeout(r, 20));
    }
  }, { once: true });
  const h = ms.handle;
  if (modo === 'entero') { try { postMessage({ handle: h }); } catch (x) { postMessage('sin-transferir ' + x.name); } }
  postMessage({ handle: h }, [h]);
  if (modo === 'entero') { try { postMessage(1, [h]); } catch (x) { postMessage('otra-vez ' + x.name); } }
};";

/// WebM de 2 s con una pista Opus estereo: 100 paquetes CELT de 20 ms con bytes cualesquiera
/// (se decodifican a ruido; no hay codificador), sin `BlockDuration`, en clusters de 1 s, y un
/// `pre_skip` de 312 muestras como el de YouTube.
fn opus_webm() -> Vec<u8> {
    fn size(n: usize) -> Vec<u8> {
        let mut v = (n as u64 | (1 << 56)).to_be_bytes().to_vec();
        v[0] = 0x01;
        v
    }
    fn el(id: &[u8], body: &[u8]) -> Vec<u8> {
        [id, &size(body.len()), body].concat()
    }
    let head = [b"OpusHead".as_slice(), &[1, 2], &312u16.to_le_bytes(), &48_000u32.to_le_bytes(), &[0, 0, 0]].concat();
    let audio = el(&[0xE1], &[el(&[0x9F], &[2]), el(&[0xB5], &48_000f64.to_be_bytes())].concat());
    let track = el(&[0xAE], &[el(&[0xD7], &[1]), el(&[0x83], &[2]), el(&[0x86], b"A_OPUS"), el(&[0x63, 0xA2], &head), audio].concat());
    let info = el(&[0x15, 0x49, 0xA9, 0x66], &[el(&[0x2A, 0xD7, 0xB1], &1_000_000u32.to_be_bytes()), el(&[0x44, 0x89], &2000f64.to_be_bytes())].concat());
    let mut body = [info, el(&[0x16, 0x54, 0xAE, 0x6B], &track)].concat();
    let mut x = 0x9E37_79B9_u32;
    for second in 0..2u16 {
        let mut c = el(&[0xE7], &(u32::from(second) * 1000).to_be_bytes());
        for i in 0..50u16 {
            let mut b = vec![0x81];
            b.extend_from_slice(&((i * 20) as i16).to_be_bytes());
            b.extend_from_slice(&[0x80, 0xFC]);
            b.extend((0..80).map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                x as u8
            }));
            if second == 1 && i == 49 {
                // El ultimo, en un BlockGroup con 10 ms de DiscardPadding (en ns).
                c.extend(el(&[0xA0], &[el(&[0xA1], &b), el(&[0x75, 0xA2], &10_000_000i64.to_be_bytes())].concat()));
            } else {
                c.extend(el(&[0xA3], &b));
            }
        }
        body.extend(el(&[0x1F, 0x43, 0xB6, 0x75], &c));
    }
    [el(&[0x1A, 0x45, 0xDF, 0xA3], &el(&[0x42, 0x82], b"webm")), el(&[0x18, 0x53, 0x80, 0x67], &body)].concat()
}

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
             log.length = 0; v.currentTime = 2.5; say('salto ' + v.seeking + ' ' + v.currentTime + ' ' + v.readyState); await when('seeked'); const rs = v.readyState; if (!log.includes('canplaythrough')) await when('canplaythrough'); say('tras salto ' + log.join() + ' ' + v.currentTime.toFixed(1) + ' ' + rs);
             v.playbackRate = 2; log.length = 0; v.play(); await when('ended'); say('fin ' + v.ended + ' ' + v.paused + ' ' + v.currentTime.toFixed(1) + ' ' + log.join());
             say('FIN');",
        ),
        // Como la miniatura del centro de ayuda de WhatsApp: un video fuera del documento, con
        // `preload=metadata`, que salta y dibuja en un lienzo al llegar `seeked`.
        "/miniatura" => page(
            "<video width=2 height=2></video>",
            "const w = document.createElement('video'); w.preload = 'metadata'; w.muted = true; const ev = [];
             for (const n of ['loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough', 'seeking', 'seeked', 'waiting']) w.addEventListener(n, () => ev.push(n + ':' + w.readyState));
             w.src = '/miniatura.mp4';
             await new Promise(r => w.addEventListener('loadedmetadata', r, { once: true }));
             w.currentTime = 1.5; fetch('/miniatura.suelta'); await new Promise(r => w.addEventListener('seeked', r, { once: true }));
             const c = document.createElement('canvas'); c.width = 320; c.height = 180; const x = c.getContext('2d'); x.drawImage(w, 0, 0);
             const light = x.getImageData(160, 90, 1, 1).data[1];
             if (!ev.some(e => e.startsWith('canplaythrough'))) await new Promise(r => w.addEventListener('canplaythrough', r, { once: true }));
             say('MINIATURA ' + ev.join() + ' ' + light);",
        ),
        // Saltos con MSE, dentro y fuera de lo anadido, reproduciendo y en pausa. Se apunta cada
        // evento con `readyState`, desde la asignacion hasta `canplaythrough` despues de `seeked`.
        "/saltos" => page(
            "<video muted width=320 height=180></video>",
            "const once = (t, n) => new Promise(r => t.addEventListener(n, r, { once: true }));
             const sleep = ms => new Promise(r => setTimeout(r, ms));
             const vd = await (await fetch('/fragv.mp4')).arrayBuffer(), ad = await (await fetch('/fraga.mp4')).arrayBuffer();
             const caso = async (name, playing, inside) => {
               const v = document.createElement('video'); v.muted = true; document.body.append(v);
               const ms = new MediaSource(); v.src = URL.createObjectURL(ms); await once(ms, 'sourceopen');
               const sv = ms.addSourceBuffer('video/mp4; codecs=\"avc1.42E01E\"'), sa = ms.addSourceBuffer('audio/mp4; codecs=\"mp4a.40.2\"');
               const add = async () => { sv.appendBuffer(vd); await once(sv, 'updateend'); sa.appendBuffer(ad); await once(sa, 'updateend'); };
               await add();
               if (!inside) { sv.remove(1.5, 100); await once(sv, 'updateend'); sa.remove(1.5, 100); await once(sa, 'updateend'); }
               if (v.readyState < 4) await once(v, 'canplaythrough');
               if (playing) { await v.play(); await sleep(200); }
               const ev = [];
               for (const n of ['canplay', 'canplaythrough', 'playing', 'waiting', 'seeking', 'seeked', 'pause', 'ended']) v.addEventListener(n, () => ev.push(n + ':' + v.readyState));
               const done = new Promise(r => v.addEventListener('seeked', () => v.addEventListener('canplaythrough', r, { once: true }), { once: true }));
               v.currentTime = 2.2; const from = performance.now(); ev.push('set:' + v.readyState);
               if (!inside) { await sleep(500); ev.push('antes:' + v.readyState); await add(); }
               await done; const at = v.currentTime; say('SALTO ' + name + ' ' + ev.join() + ' ' + at + ' ' + (performance.now() - from) / 1000); v.remove();
             };
             await caso('play-dentro', true, true); await caso('pausa-dentro', false, true);
             await caso('play-fuera', true, false); await caso('pausa-fuera', false, false);
             say('FIN');",
        ),
        "/sw-video" => page(
            "<video></video>",
            "const sw = navigator.serviceWorker;
             await sw.register('/medios-sw.js');
             if (!sw.controller) await new Promise(r => sw.addEventListener('controllerchange', r));
             const play = async src => {
               const v = document.createElement('video'); v.muted = true; document.body.append(v);
               const got = new Promise(r => { v.addEventListener('canplaythrough', () => r('ok'), { once: true }); v.addEventListener('error', () => r('error ' + v.error.code), { once: true }); });
               v.src = src;
               if (await got !== 'ok') return await got;
               const seeked = new Promise(r => v.addEventListener('seeked', r, { once: true })); v.currentTime = 2.5; await seeked;
               const out = v.videoWidth + ' ' + v.duration.toFixed(1); v.remove(); return out;
             };
             say('directo ' + await play('/clip.mp4?directo'));
             say('ajeno ' + await play('http://localhost:' + location.port + '/clip.mp4?ajeno'));
             say('troceado ' + await play('/troceado.mp4'));
             say('visto ' + await (await fetch('/visto')).text());
             say('FIN');",
        ),
        "/calidad" => page(
            "<video id=v src=/clip.mp4 muted width=320 height=180></video>",
            "const q = () => { const x = v.getVideoPlaybackQuality(); return [x.totalVideoFrames, x.droppedVideoFrames, x.corruptedVideoFrames, v.webkitDecodedFrameCount, v.webkitDroppedFrameCount].join('/'); };
             say('forma ' + Object.getOwnPropertyNames(VideoPlaybackQuality.prototype).sort().join() + ' ' + (v.getVideoPlaybackQuality() !== v.getVideoPlaybackQuality()) + ' ' + (() => { try { new VideoPlaybackQuality(); return 'si'; } catch (e) { return e.name; } })() + ' ' + Object.keys(v.getVideoPlaybackQuality()).length);
             const t0 = performance.now(); const c = v.getVideoPlaybackQuality().creationTime; say('creada ' + (c >= t0 && c <= performance.now()));
             await when('canplaythrough'); await v.play(); await when('ended'); say('CALIDAD ' + q());",
        ),
        // Lo que usan las paginas con video: pistas de texto, `requestVideoFrameCallback`,
        // `preservesPitch`, `srcObject` y `mediaSession`.
        "/pistas" => page(
            "<video id=v src=/clip.mp4 muted width=320 height=180><track default src=/s.vtt></video>",
            "const t = v.querySelector('track'), k = t.track; if (t.readyState !== 2) await new Promise(r => t.addEventListener('load', r, { once: true }));
             const seen = []; for (const c of k.cues) { c.onenter = () => seen.push('entra ' + c.id); c.onexit = () => seen.push('sale ' + c.id); }
             say('cargada ' + t.readyState + ' ' + k.mode + ' ' + k.cues.length);
             k.cues[1].pauseOnExit = true; await when('canplaythrough'); v.play(); await when('pause');
             say('PARADA ' + seen.join() + ' ' + (v.currentTime >= 1.5) + ' ' + Array.from(k.activeCues, c => c.id).join());",
        ),
        "/pintada" => page(
            "<video id=v src=/clip.mp4 muted width=320 height=180><track default src=/s.vtt></video>",
            "const t = v.querySelector('track'), k = t.track; if (t.readyState !== 2) await new Promise(r => t.addEventListener('load', r, { once: true }));
             await when('canplaythrough'); const active = new Promise(r => k.addEventListener('cuechange', r, { once: true }));
             v.currentTime = 1.2; await when('seeked'); await active; say('ACTIVA ' + Array.from(k.activeCues, c => c.id).join());
             addEventListener('mousedown', () => { k.mode = 'disabled'; say('QUITADA'); });",
        ),
        "/estilos" => page(
            "<style>video::cue { background-color: rgb(0, 0, 255); color: rgb(255, 0, 0) }</style><video id=v src=/clip.mp4 muted width=320 height=180><track default src=/s.vtt></video>",
            "const t = v.querySelector('track'), k = t.track; if (t.readyState !== 2) await new Promise(r => t.addEventListener('load', r, { once: true }));
             await when('canplaythrough'); const active = new Promise(r => k.addEventListener('cuechange', r, { once: true }));
             v.currentTime = 1.2; await when('seeked'); await active; say('ACTIVA ' + CSS.supports('selector(video::cue(b))'));
             addEventListener('mousedown', () => { document.querySelector('style').textContent = '::cue { background-color: rgb(0, 255, 0); color: rgb(0, 255, 0) }'; say('CAMBIADA'); });",
        ),
        "/elegir" => page(
            "<style>body{margin:0}</style><video id=v src=/clip.mp4 controls muted width=320 height=180><track src=/s.vtt label=Uno><track src=/s.vtt srclang=en></video>",
            "const modes = () => Array.from(v.textTracks, t => t.mode).join(); v.textTracks.addEventListener('change', () => say('MODOS ' + modes()));
             await when('canplaythrough'); v.addEventListener('play', () => say('SUENA')); addEventListener('keydown', e => say('TECLA ' + e.key));
             requestAnimationFrame(() => requestAnimationFrame(() => say('LISTO ' + modes())));",
        ),
        "/pistas-nuevas" => page(
            "<video id=v src=/clip.mp4 muted width=320 height=180></video>",
            "const seen = []; v.textTracks.addEventListener('addtrack', e => seen.push('add ' + e.track.mode));
             const t = document.createElement('track'); t.default = true; t.src = '/s.vtt'; v.append(t);
             seen.push('ya ' + t.track.mode); await Promise.resolve(); seen.push('micro ' + t.track.mode);
             const mine = document.createElement('track'); mine.default = true; v.append(mine); mine.track.mode = 'hidden'; mine.track.mode = 'disabled';
             setTimeout(() => setTimeout(() => say('PISTAS ' + seen.join() + ' luego ' + t.track.mode + ' ' + mine.track.mode), 0), 0);",
        ),
        "/fotogramas" => page(
            "<video id=v src=/clip.mp4 muted loop width=320 height=180></video>",
            "const got = []; const each = (now, m) => { got.push(m); if (got.length < 5) v.requestVideoFrameCallback(each); else say('CINCO ' + [got.every(x => x.width === 320 && x.height === 180), got.every((x, i) => !i || x.presentedFrames > got[i - 1].presentedFrames), got.every(x => x.mediaTime >= 0 && x.mediaTime <= v.duration), got.every(x => Math.abs(x.mediaTime * 30 - Math.round(x.mediaTime * 30)) < 0.001)].join()); };
             v.requestVideoFrameCallback(each); await when('canplaythrough'); v.play();",
        ),
        "/tono" => page(
            "<video id=v src=/clip.mp4 width=320 height=180></video>",
            "v.playbackRate = 2; say('tono ' + v.preservesPitch); await when('canplaythrough'); addEventListener('mousedown', async () => { await v.play(); await when('ended'); say('FIN ' + v.currentTime.toFixed(1)); }, { once: true }); say('LISTO');",
        ),
        "/sesion" => page(
            "<video id=v src=/clip.mp4 muted loop width=320 height=180></video>",
            "try { v.srcObject = new MediaSource(); say('MAL'); } catch (e) { say('objeto ' + e.name); }
             await when('canplaythrough'); await v.play(); v.addEventListener('pause', () => say('pausado')); v.addEventListener('play', () => say('sigue')); say('LISTO');
             addEventListener('mousedown', () => { navigator.mediaSession.metadata = new MediaMetadata({ title: 'x' }); navigator.mediaSession.setActionHandler('pause', d => say('accion ' + d.action + ' ' + v.paused)); say('PUESTA'); });",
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
        // Clic a la derecha: empieza; a la izquierda, segun la franja: para, sigue, abre veinte
        // contextos mas o cierra el primero.
        "/webaudio" => page(
            "<audio></audio>",
            "let c; addEventListener('mousedown', async e => {
               const x = e.clientX;
               if (!c) { c = new AudioContext(); const o = c.createOscillator(), g = c.createGain(); g.gain.value = 0.5; o.connect(g).connect(c.destination); o.start(); await c.resume(); say('SUENA ' + c.state); }
               else if (x < 100) { await c.suspend(); say('PARADO ' + c.state); }
               else if (x < 200) { await c.resume(); say('SIGUE ' + c.state); }
               else if (x < 300) { const all = []; for (let i = 0; i < 20; i++) all.push(new AudioContext()); say('MUCHOS ' + all.filter(a => a.state === 'running').length); }
               else if (x < 400) { await c.close(); say('CERRADO ' + c.state); }
             }); say('LISTO');",
        ),
        // El primer clic arranca un tono; los siguientes paran los scripts: a la izquierda con un
        // `alert`, a la derecha con dos segundos de bucle. El reloj se mira en una tarea posterior.
        "/webaudio-parado" => page(
            "<audio></audio>",
            "let c; addEventListener('mousedown', async e => {
               if (!c) { c = new AudioContext(); const o = c.createOscillator(), g = c.createGain(); g.gain.value = 0.5; o.connect(g).connect(c.destination); o.start(); const stop = performance.now() + 20000; while (c.currentTime < 0.3 && performance.now() < stop); say('NUEVO ' + c.currentTime); await c.resume(); say('SUENA ' + c.state); return; }
               const t = c.currentTime;
               if (e.clientX < 320) { alert('x'); }
               else { const end = performance.now() + 2000; while (performance.now() < end); say('EN-TAREA ' + (c.currentTime - t)); }
               setTimeout(() => say((e.clientX < 320 ? 'TRAS-ALERTA ' : 'TRAS-BUCLE ') + (c.currentTime - t)), 0);
             }); say('LISTO');",
        ),
        "/dialogo" => page(
            "<video muted loop src=/clip.mp4 width=320 height=180></video>",
            // Dos fotogramas antes del aviso: el primero ya pinto la caja del video. Sin ellos, con el
            // equipo cargado el script se paraba antes de que la pagina dijera donde va el video.
            "await when('canplaythrough'); await v.play(); for (let i = 0; i < 2; i++) await new Promise(requestAnimationFrame); alert('x'); say('SIGUE');",
        ),
        "/webm" => page(
            "<video muted src=/falso.webm width=320 height=180></video>",
            "say('tipos ' + ['video/webm', 'video/webm; codecs=\"vp9, opus\"', 'audio/webm; codecs=opus', 'video/mp4'].map(t => v.canPlayType(t)).join('|'));
             v.addEventListener('error', () => say('FIN error ' + v.error.code)); v.play().catch(() => {});",
        ),
        "/sinrango" => page("<video muted src=/sinrango.mp4 width=320 height=180></video>", "await when('canplaythrough'); v.currentTime = 2.5; await when('seeked'); say('FIN ' + v.currentTime.toFixed(1));"),
        "/ocupado" => page(
            "<video muted autoplay loop src=/mudo.mp4 width=320 height=180></video>",
            // El bucle no tiene fin propio: no se mide con el reloj de pared (RULES, regla 9). Lo corta
            // el motor a los 10 s de CPU por tarea, y la prueba solo mira antes.
            "await when('playing'); say('LISTO'); document.addEventListener('click', () => setTimeout(() => { for (;;) v.currentTime; }, 0), { once: true });",
        ),
        // La posicion de partida se toma antes de `play()`: con el equipo cargado la pagina puede
        // ir segundos por detras del reloj del reproductor, y tomada despues el video podia estar
        // ya al final, sin 0,5 s por delante (fallaba asi en la CI).
        // Cambio de calidad con Media Source Extensions, como una retransmision: 4 s a 360p y 4 s a
        // 720p, con otro segmento de inicializacion o (`-banda`) solo con los SPS/PPS de dentro.
        // Lo nuevo se anade cuando ya se ha visto lo anterior (una retransmision que llega justa):
        // el reloj tiene que llegar al final de lo que hay y seguir al llegar mas. Despues, en pausa, se mira la imagen de varios instantes pixel a pixel: la franja de
        // arriba dice que fotograma es (ver `scene`).
        "/cambio" | "/cambio-banda" => page(
            "<video muted width=640 height=360></video>",
            "say('LISTO'); await new Promise(r => document.addEventListener('click', r, { once: true }));
             const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.64001f\"');
             const get = async u => new Uint8Array(await (await fetch(u)).arrayBuffer());
             const add = async d => { sb.appendBuffer(d); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); };
             const sizes = []; v.addEventListener('resize', () => sizes.push(v.videoWidth + 'x' + v.videoHeight));
             const inBand = location.pathname.endsWith('-banda');
             await add(await get('/seg/360-init'));
             for (const k of [0, 1]) await add(await get('/seg/360-' + k));
             v.playbackRate = 2; await v.play();
             while (v.currentTime < v.buffered.end(0) - 0.05) await new Promise(r => setTimeout(r, 20));
             if (!inBand) await add(await get('/seg/720-init'));
             for (const k of [2, 3]) await add(await get((inBand ? '/seg/banda-' : '/seg/720-') + k));
             const buffered = v.buffered.length + ' ' + v.buffered.end(0).toFixed(2);
             ms.endOfStream(); await when('ended');
             say('TAMANOS ' + sizes.join() + ' ' + v.videoWidth + 'x' + v.videoHeight + ' ' + buffered);
             const c = document.createElement('canvas'); c.width = 640; c.height = 360; const x2 = c.getContext('2d', { willReadFrequently: true });
             const scene = (x, y, n) => y < 40 ? (n >> Math.min(Math.floor(x / 80), 7) & 1 ? 220 : 30) : (Math.floor((x + y + n * 6) / 48) % 2 ? 190 : 60);
             const look = () => {
               x2.drawImage(v, 0, 0, 640, 360); const d = x2.getImageData(0, 0, 640, 360).data;
               let n = 0; for (let i = 0; i < 8; i++) if (d[(20 * 640 + i * 80 + 40) * 4 + 1] > 128) n |= 1 << i;
               let bad = 0;
               for (let y = 60; y < 340; y += 20) for (let x = 10; x < 630; x += 20) {
                 const want = scene(x, y, n);
                 if ([[-6, 0], [6, 0], [0, -6], [0, 6]].some(o => scene(x + o[0], y + o[1], n) !== want)) continue;
                 if (Math.abs(d[(y * 640 + x) * 4 + 1] - ((want - 16) * 298 + 128 >> 8)) > 40) bad++;
               }
               return n + ':' + bad;
             };
             const out = [];
             for (const at of [1.95, 3.51, 4.11, 5.51, 7.91]) { v.pause(); v.currentTime = at; await when('seeked'); out.push(look()); }
             say('FOTOS ' + out.join(' ') + ' / ' + sizes.join());",
        ),
        // Video de 480x360 con pixeles de 4:3 de ancho, de un archivo o (`-mse`) con Media Source
        // Extensions, sin tamano en el elemento. `ancho` lo dice en su contenedor (`pasp`): se ve
        // a 640x360. `vui` solo en el flujo, que no cuenta (como en Chrome): se ve a 480x360.
        "/ancho" | "/ancho-mse" | "/vui-mse" => page(
            "<video muted></video>",
            "say('LISTO'); await new Promise(r => document.addEventListener('click', r, { once: true }));
             if (location.pathname === '/ancho') v.src = '/ancho.mp4';
             else {
               const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
               await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
               const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.64001f\"');
               (async () => {
                 for (const n of ['init', '0']) { sb.appendBuffer(await (await fetch('/seg/' + location.pathname.slice(1, -4) + '-' + n)).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true })); }
                 ms.endOfStream();
               })();
             }
             const size = () => v.videoWidth + 'x' + v.videoHeight + ' ' + v.offsetWidth + 'x' + v.offsetHeight;
             await when('loadedmetadata'); say('META ' + size());
             const frame = new Promise(r => v.requestVideoFrameCallback((t, m) => r(m.width + 'x' + m.height)));
             v.play(); say('CUADRO ' + await frame);
             await when('ended'); v.currentTime = 1; await when('seeked');
             const b = await createImageBitmap(v);
             const c = document.createElement('canvas'); c.width = 640; c.height = 360; const x2 = c.getContext('2d', { willReadFrequently: true });
             x2.drawImage(v, 0, 0); const d = x2.getImageData(0, 0, 640, 360).data;
             say('COPIA ' + b.width + 'x' + b.height + ' ' + d[(100 * 640 + 400) * 4 + 3] + '/' + d[(100 * 640 + 560) * 4 + 3]);
             x2.drawImage(v, 0, 0, 640, 360); const e = x2.getImageData(0, 0, 640, 360).data;
             const scene = (x, y, n) => y < 40 ? (n >> Math.min(Math.floor(x / 80), 7) & 1 ? 220 : 30) : (Math.floor((x + y + n * 6) / 48) % 2 ? 190 : 60);
             let n = 0; for (let i = 0; i < 8; i++) if (e[(20 * 640 + i * 80 + 40) * 4 + 1] > 128) n |= 1 << i;
             let bad = 0;
             for (let y = 60; y < 340; y += 20) for (let x = 10; x < 630; x += 20) {
               const want = scene(x, y, n);
               if ([[-6, 0], [6, 0], [0, -6], [0, 6]].some(o => scene(x + o[0], y + o[1], n) !== want)) continue;
               if (Math.abs(e[(y * 640 + x) * 4 + 1] - ((want - 16) * 298 + 128 >> 8)) > 40) bad++;
             }
             say('FIN ' + size() + ' ' + n + ':' + bad);",
        ),
        "/mse" => page(
            "<video muted width=320 height=180></video>",
            concat!(
                mse_types!(),
                "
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
             v.play(); await when('ended'); say('FIN ' + v.ended + ' ' + v.currentTime.toFixed(1));"
            ),
        ),
        // Los mismos tipos, preguntados cuando el navegador ya sabe lo que decodifica su GPU.
        "/mse-tipos" => page(
            "<video muted></video>",
            concat!(
                "say('LISTO'); await new Promise(r => addEventListener('mousedown', r, { once: true }));",
                mse_types!(),
                "say('tipos ' + types.map(t => MediaSource.isTypeSupported(t)).join());"
            ),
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
             v.currentTime = 1.5; await when('seeked'); say('SALTO ' + v.currentTime.toFixed(1));
             const c = document.createElement('canvas'); c.width = 320; c.height = 180;
             const x = c.getContext('2d'); let luz = 0;
             while (luz < 16) { x.drawImage(v, 0, 0); luz = x.getImageData(160, 90, 1, 1).data[1]; await new Promise(r => setTimeout(r, 20)); }
             say('LUZ ' + luz);",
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
        // Opus en WebM por Media Source Extensions (el itag 251 de YouTube), sin proceso de GPU.
        // `MediaSource` en un worker (`TRABAJADOR`): el handle, su unico uso y el final del worker.
        "/trabajador" => page(
            "<video muted></video>",
            "say('hay ' + [MediaSource.canConstructInDedicatedWorker, 'handle' in MediaSource.prototype, typeof MediaSourceHandle].join(' '));
             const sleep = ms => new Promise(r => setTimeout(r, ms));
             const oido = [];
             const nuevo = modo => new Promise(r => { const w = new Worker('/trabajador.js'); w.onmessage = e => { if (e.data.handle) r([w, e.data.handle]); else { oido.push(e.data); say('worker ' + e.data); } }; w.postMessage(modo); });
             const tramos = t => t.length ? t.start(0).toFixed(1) + '-' + t.end(t.length - 1).toFixed(1) : 'nada';
             let [w, h] = await nuevo('entero');
             v.srcObject = h;
             say('objeto ' + [v.srcObject === h, v.src === '', v.currentSrc === ''].join(' '));
             await when('loadedmetadata'); say('meta ' + v.duration.toFixed(1));
             v.play(); await when('ended');
             say('fin ' + [v.currentTime.toFixed(1), tramos(v.buffered), tramos(v.seekable), v.currentSrc === ''].join(' '));
             const b = document.createElement('audio'); b.muted = true; b.srcObject = h; await new Promise(r => b.onerror = r);
             say('otro ' + b.error.code + ' ' + v.error);
             v.load(); await when('error'); say('recarga ' + v.error.code);
             while (!oido.includes('sourceclose 0') || !oido.includes('otra-vez DataCloneError')) await sleep(10);
             w.terminate();
             [w, h] = await nuevo('abierto');
             v.srcObject = h; await when('canplay'); v.play(); while (v.currentTime < 0.3) await sleep(20);
             say('SONANDO');
             await new Promise(r => addEventListener('mousedown', r, { once: true }));
             log.length = 0;
             w.terminate(); await sleep(300);
             const t = v.currentTime;
             say('muerto ' + [v.readyState >= 3, v.networkState, String(v.error), v.paused, tramos(v.buffered), tramos(v.seekable)].join(' '));
             v.currentTime = 0.1; await sleep(500);
             say('quieto ' + [v.currentTime === t, v.seeking].join(' '));
             say('eventos ' + log.join());
             [w, h] = await nuevo('abierto'); v.srcObject = h; await when('canplay'); v.play();
             w.postMessage('cierra'); while (v.buffered.length) await sleep(20);
             say('cerrado ' + [v.readyState >= 3, String(v.error), v.paused, tramos(v.seekable)].join(' '));
             [w, h] = await nuevo('abierto'); w.terminate();
             v.srcObject = h; await when('error'); say('tarde ' + v.error.code);
             say('FIN');",
        ),
        // Video en un worker que muere a mitad del segundo 1.
        "/trabajador-video" => page(
            "<video muted width=320 height=180></video>",
            "const w = new Worker('/trabajador.js');
             w.onmessage = e => { v.srcObject = e.data.handle; };
             w.postMessage('video');
             await when('loadedmetadata');
             say('meta ' + v.videoWidth + 'x' + v.videoHeight + ' ' + v.duration.toFixed(1));
             await v.play();
             while (v.currentTime < 1.2) await new Promise(r => setTimeout(r, 10));
             const seen = [];
             for (const n of ['timeupdate', 'pause', 'ended', 'error', 'emptied', 'waiting']) v.addEventListener(n, () => seen.push(n));
             w.terminate();
             await when('ended');
             await new Promise(r => setTimeout(r, 200));
             say('muerto ' + [v.paused, v.ended, v.currentTime === v.duration, v.readyState, v.networkState, v.error, v.videoWidth, v.buffered.length, v.seekable.length].join(' '));
             say('eventos ' + seen.slice(-3).join(' '));
             say('FIN');",
        ),
        // La pagina se va con el worker anadiendo sin parar a un elemento que suena.
        "/trabajador-bucle" => page(
            "<video muted></video>",
            "const w = new Worker('/trabajador.js');
             w.onmessage = async e => { if (e.data.handle) { v.srcObject = e.data.handle; await when('loadedmetadata'); v.play(); say('LISTO'); } };
             w.postMessage('bucle');",
        ),
        // Quitar y anadir sin pausa, y luego alternar el fin del medio sin esperar a nada.
        "/inundacion" => page(
            "<audio></audio>",
            "const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer('audio/webm; codecs=\"opus\"');
             const data = await (await fetch('/opus.webm')).arrayBuffer();
             const op = f => new Promise(r => { sb.addEventListener('updateend', r, { once: true }); f(); });
             await op(() => sb.appendBuffer(data));
             let ticks = 0, frames = 0; setInterval(() => ticks++, 50);
             const frame = () => { frames++; requestAnimationFrame(frame); }; requestAnimationFrame(frame);
             for (let i = 0; i < 2000; i++) {
               await op(() => sb.remove(0, 1000)); sb.timestampOffset = 0; await op(() => sb.appendBuffer(data));
               if (i % 100 === 99) say('vuelta ' + (i + 1));
             }
             say('vivo ' + (ticks > 10) + ' ' + (frames > 10) + ' ' + sb.buffered.length);
             for (let i = 0; i < 2000; i++) { ms.endOfStream(); sb.appendBuffer(new Uint8Array(1)); sb.abort(); }
             await new Promise(r => setTimeout(r, 100));
             say('FIN ' + ms.readyState);",
        ),
        // Un solo segundo de sonido anadido: menos de lo que cabe en el anillo.
        "/mse-corto" => page(
            "<audio></audio>",
            "const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer('audio/webm; codecs=\"opus\"');
             const data = new Uint8Array(await (await fetch('/opus.webm')).arrayBuffer());
             const second = data.findIndex((b, i) => i > 200 && b === 0x1f && data[i + 1] === 0x43 && data[i + 2] === 0xb6 && data[i + 3] === 0x75 && data.subarray(0, i).some((c, k) => c === 0x1f && data[k + 1] === 0x43 && data[k + 2] === 0xb6 && data[k + 3] === 0x75));
             const ready = when('canplaythrough');
             sb.appendBuffer(data.subarray(0, second));
             await ready;
             say('LISTO ' + v.readyState + ' ' + (sb.buffered.end(0) < 1.2));",
        ),
        // Datos ya en la pagina anadidos sin pausa, trama a trama: miles de mensajes seguidos.
        "/sin-pausa" => page(
            "<audio></audio>",
            "const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer('audio/mpeg');
             const frame = new Uint8Array(417); frame.set([0xff, 0xfb, 0x90, 0xc4]);
             const op = f => new Promise(r => { sb.addEventListener('updateend', r, { once: true }); f(); });
             for (let i = 0; i < 3000; i++) await op(() => sb.appendBuffer(frame));
             ms.endOfStream();
             say('ANADIDO ' + sb.buffered.length + ' ' + sb.buffered.end(0).toFixed(2));
             v.muted = true; v.playbackRate = 16;
             const end = when('ended'); v.play(); await end;
             say('FIN ' + v.currentTime.toFixed(2));",
        ),
        "/mse-opus" => page(
            "<audio></audio>",
            "say('tipos ' + ['audio/webm; codecs=\"opus\"', 'video/webm; codecs=\"opus\"', 'audio/webm; codecs=\"vorbis\"', 'audio/webm'].map(t => MediaSource.isTypeSupported(t)).join());
             const ms = new MediaSource(); v.src = URL.createObjectURL(ms);
             await new Promise(r => ms.addEventListener('sourceopen', r, { once: true }));
             const sb = ms.addSourceBuffer('audio/webm; codecs=\"opus\"');
             sb.appendBuffer(await (await fetch('/opus.webm')).arrayBuffer()); await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
             say('anadido ' + sb.buffered.length + ' ' + sb.buffered.start(0).toFixed(2) + ' ' + sb.buffered.end(0).toFixed(2));
             ms.endOfStream();
             addEventListener('mousedown', async () => { await v.play(); await when('ended'); say('FIN ' + v.currentTime.toFixed(1) + ' ' + v.duration.toFixed(1));
               v.currentTime = 1.5; await when('seeked'); await v.play(); await when('ended'); say('OTRA ' + v.currentTime.toFixed(1)); });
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
        // `/bucle-...`: el mismo archivo en bucle (nunca acaba: lo que le pase, le pasa reproduciendo).
        _ if path.starts_with("/roto") || path.starts_with("/bucle") => page(
            &format!(
                "<video muted{} src='{}' width=320 height=180></video>",
                if path.starts_with("/bucle") { " loop" } else { "" },
                path.replace("/roto", "/malo").replace("/bucle", "/malo")
            ),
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

/// Caja de un MP4 que empieza en `at`: bytes de su cabecera y de la caja entera.
fn mp4_box(mp4: &[u8], at: usize) -> (usize, usize) {
    let (head, size) = match u32::from_be_bytes(mp4[at..at + 4].try_into().unwrap()) {
        1 => (16, u64::from_be_bytes(mp4[at + 8..at + 16].try_into().unwrap()) as usize),
        n => (8, n as usize),
    };
    assert!(size >= head && size <= mp4.len() - at, "caja mal formada");
    (head, size)
}

/// Suma `by` a las posiciones de las muestras (`stco` y `co64`) de las cajas de `boxes`.
fn move_samples(boxes: &mut [u8], by: u64) {
    let mut at = 0;
    while at < boxes.len() {
        let (head, size) = mp4_box(boxes, at);
        let kind: [u8; 4] = boxes[at + 4..at + 8].try_into().unwrap();
        let body = &mut boxes[at + head..at + size];
        match &kind {
            b"moov" | b"trak" | b"mdia" | b"minf" | b"stbl" => move_samples(body, by),
            b"stco" => {
                for e in body[8..].as_chunks_mut::<4>().0 {
                    let moved = u32::from_be_bytes(*e) + u32::try_from(by).unwrap();
                    *e = moved.to_be_bytes();
                }
            }
            b"co64" => {
                for e in body[8..].as_chunks_mut::<8>().0 {
                    let moved = u64::from_be_bytes(*e) + by;
                    *e = moved.to_be_bytes();
                }
            }
            _ => {}
        }
        at += size;
    }
}

/// `clip` con los metadatos (`moov`) delante de las muestras (`mdat`), y donde empiezan estas.
///
/// Entre ambos va una caja `free` de relleno: Media Foundation lee por bloques grandes y no toma
/// una lectura corta, asi que lo que se sirve antes de las muestras tiene que llenar uno.
fn metadata_first() -> (Vec<u8>, usize) {
    const PADDING: usize = 1 << 20;
    let c = clip();
    let find = |kind: &[u8]| {
        let mut at = 0;
        loop {
            let (head, size) = mp4_box(c, at);
            if &c[at + 4..at + 8] == kind {
                return (at, head, size);
            }
            at += size;
        }
    };
    let ((mdat, head, data), (moov, _, meta)) = (find(b"mdat"), find(b"moov"));
    assert_eq!(moov, mdat + data, "el escritor deja `moov` justo detras de `mdat`");
    let mut header = c[moov..moov + meta].to_vec();
    move_samples(&mut header, (meta + PADDING) as u64);
    let mut free = (PADDING as u32).to_be_bytes().to_vec();
    free.extend_from_slice(b"free");
    free.resize(PADDING, 0);
    let out = [&c[..mdat], &header, &free, &c[mdat..moov], &c[moov + meta..]].concat();
    (out, mdat + meta + PADDING + head)
}

fn server() -> Server {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let log2 = log.clone();
    // Compuerta de las muestras de `/miniatura.mp4`: la abre `/miniatura.suelta`.
    let thumbnail: Arc<(Mutex<bool>, std::sync::Condvar)> = Arc::default();
    std::thread::spawn(move || {
        for s in l.incoming() {
            let Ok(mut s) = s else { continue };
            let log = log2.clone();
            let thumbnail = thumbnail.clone();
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
                } else if path.split('?').next() == Some("/clip.mp4") {
                    ("video/mp4", clip().to_vec(), true)
                } else if path == "/medios-sw.js" {
                    ("text/javascript", MEDIOS_SW.as_bytes().to_vec(), false)
                } else if path == "/s.vtt" {
                    let vtt = "WEBVTT\n\nuno\n00:00.200 --> 00:00.700\nuno\n\ndos\n00:01.000 --> 00:01.500\n<b>MMMMMMMM</b>\n";
                    ("text/vtt", vtt.as_bytes().to_vec(), false)
                } else if path == "/fragv.mp4" {
                    ("video/mp4", fragmented_video().to_vec(), true)
                } else if path == "/fragh.mp4" {
                    ("video/mp4", FRAGMENTED_HEVC.to_vec(), true)
                } else if path == "/fraga.mp4" {
                    ("audio/mp4", fragmented_audio().to_vec(), true)
                } else if path == "/frag.mp4" {
                    ("video/mp4", fragmented_clip().to_vec(), true)
                } else if path == "/mudo.mp4" {
                    ("video/mp4", mute_clip().to_vec(), true)
                } else if path == "/opus.webm" {
                    ("audio/webm", opus_webm(), true)
                } else if path == "/trabajador.js" {
                    ("text/javascript", TRABAJADOR.as_bytes().to_vec(), false)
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
                } else if path == "/miniatura.suelta" {
                    *thumbnail.0.lock().unwrap() = true;
                    thumbnail.1.notify_all();
                    ("text/plain", Vec::new(), false)
                } else if path == "/miniatura.mp4" {
                    // Entrega al momento los metadatos, que van delante, y las muestras solo
                    // cuando la pagina ya ha asignado `currentTime`.
                    let (c, samples) = metadata_first();
                    let from = range.unwrap_or(0).min(c.len());
                    let head = format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Type: video/mp4\r\nContent-Range: bytes {from}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        c.len() - 1,
                        c.len(),
                        c.len() - from
                    );
                    let first = from.max(samples);
                    if s.write_all(head.as_bytes()).and_then(|_| s.write_all(&c[from..first])).is_err() {
                        return;
                    }
                    let (m, cv) = &*thumbnail;
                    let mut open = m.lock().unwrap();
                    while !*open {
                        open = cv.wait(open).unwrap();
                    }
                    drop(open);
                    let _ = s.write_all(&c[first..]);
                    return;
                } else if let Some(name) = path.strip_prefix("/seg/ancho-") {
                    let (init, media) = anamorphic_segment(true);
                    ("video/mp4", if name == "init" { init.clone() } else { media.clone() }, false)
                } else if let Some(name) = path.strip_prefix("/seg/vui-") {
                    let (init, media) = anamorphic_segment(false);
                    ("video/mp4", if name == "init" { init.clone() } else { media.clone() }, false)
                } else if path == "/ancho.mp4" {
                    ("video/mp4", anamorphic_file().to_vec(), true)
                } else if let Some(name) = path.strip_prefix("/seg/") {
                    let (quality, k) = name.split_once('-').unwrap_or(("360", "init"));
                    let all = segments(quality != "360");
                    let body = match (quality, k.parse::<usize>()) {
                        (_, Err(_)) => all[0].0.clone(),
                        ("banda", Ok(k)) => in_band(&all[k].1, &parameter_sets(&all[0].0)),
                        (_, Ok(k)) => all[k].1.clone(),
                    };
                    ("video/mp4", body, false)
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
    /// El dialogo que pidio la pagina y aun no se ha contestado.
    dialog: Option<u32>,
}

fn open(path: &str) -> Run {
    open_with(path, false)
}

fn open_with(path: &str, extensions: bool) -> Run {
    open_site(path, extensions, true, gpu_off(), |_| {})
}

/// Con proceso de GPU, ya decidido antes de cargar la pagina: si no, «por software» podria ser
/// solo que aun no habia arrancado. `composed`: la pagina se compone por el, como en la aplicacion.
fn open_gpu(path: &str, composed: bool) -> Run {
    open_site(path, false, true, gpu_on(), |p| {
        // El de incognito arranca al pedir sus formatos.
        let _ = p.media.renderer_formats(true);
        let end = Instant::now() + Duration::from_secs(120);
        while !p.gpu_incognito.decided() {
            assert!(Instant::now() < end, "GPU sin decidir: {:?}", p.gpu_incognito.status());
            p.wait(Duration::from_millis(20));
            p.poll(&mut Vec::new());
        }
        if composed {
            p.media.set_gpu_compositing(true, true);
        }
    })
}

/// `incognito`: el perfil de la pagina (sus formatos, su proceso de GPU y su red).
fn open_site(path: &str, extensions: bool, incognito: bool, gpu: rsmium::host::gpu::GpuConfig, ready: impl FnOnce(&mut Processes)) -> Run {
    open_host(path, extensions, incognito, gpu, |_| {}, ready)
}

fn open_host(
    path: &str,
    extensions: bool,
    incognito: bool,
    gpu: rsmium::host::gpu::GpuConfig,
    tune: impl FnOnce(&mut HostConfig),
    ready: impl FnOnce(&mut Processes),
) -> Run {
    static FONTS: OnceLock<Arc<FontShare>> = OnceLock::new();
    let server = server();
    let args = |entry: &str| [entry, "--exact", "--test-threads=1", "-q"].iter().map(Into::into).collect::<Vec<_>>();
    let mut cfg = HostConfig {
        launch_args: args("engine_child_entry"),
        media: MediaConfig { null_audio: true, launch_args: Some(args("media_child_entry")), extensions, ..MediaConfig::default() },
        gpu,
        ..HostConfig::default()
    };
    tune(&mut cfg);
    let mut p = Processes::new(cfg, FONTS.get_or_init(|| Arc::new(FontShare::system())).clone(), Arc::new(|| {}));
    // Los formatos del sistema, antes de que ningun script pregunte.
    let end = Instant::now() + Duration::from_secs(30);
    while p.media.formats().is_none() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    ready(&mut p);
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
    Run { p, page, server, audible: Vec::new(), dialog: None }
}

impl Run {
    fn pump(&mut self, time: Duration) -> bool {
        self.p.wait(time.min(Duration::from_millis(50)));
        let mut out = Vec::new();
        self.p.poll(&mut out);
        for e in &out {
            match e {
                PageEvent::Audible { audible, .. } => self.audible.push(*audible),
                PageEvent::Dialog { dialog, .. } => self.dialog = Some(*dialog),
                PageEvent::Gone { reason, .. } => panic!("el renderer murio: {reason:?}"),
                _ => {}
            }
        }
        !out.is_empty()
    }

    fn said(&self) -> Vec<String> {
        self.p.console(self.page).iter().filter_map(|l| l.split_once("R:").map(|x| x.1.to_string())).collect()
    }

    /// Espera a que la pagina diga algo que empiece por `what`. El plazo cuenta desde lo ultimo que
    /// dijo, no desde el principio: una pagina que recorre varios casos, cada uno reproduciendo en
    /// tiempo real, tarda en total lo que el equipo le deje (27 s en uno libre; en la CI cargada se
    /// pasaba de 60 s a mitad de camino, cada vez en un caso distinto), y lo que se comprueba es que
    /// cada paso llega, no cuanto tarda la suma.
    fn until(&mut self, what: &str) -> Vec<String> {
        let mut end = Instant::now() + Duration::from_secs(60);
        let mut heard = self.said().len();
        while Instant::now() < end {
            self.pump(Duration::from_millis(50));
            let s = self.said();
            if s.iter().any(|l| l.starts_with(what)) {
                return s;
            }
            if s.len() != heard {
                heard = s.len();
                end = Instant::now() + Duration::from_secs(60);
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

    /// Espera a que se cumpla `f` sin plazo total: solo falla si en 60 s no cambia nada (ni lo que
    /// dice la pagina, ni las salidas, ni el reloj de ningun reproductor). Un equipo cargado solo
    /// lo hace mas lento.
    fn settle(&mut self, what: &str, f: impl Fn(&Run) -> bool) {
        let state = |r: &Run| {
            let m = r.p.media.meters(r.page);
            (r.said().len(), r.p.media.audio_outputs(r.page), m.iter().map(|m| m.clock).sum::<f64>().to_bits())
        };
        let clocks = |r: &Run| r.p.media.meters(r.page).iter().map(|m| m.clock).sum::<f64>();
        // Con un video en bucle el reloj no deja de moverse: tampoco se espera mas de cuatro
        // minutos de video reproducido.
        let (mut played, mut clock) = (0.0, clocks(self));
        let (mut seen, mut end) = (state(self), Instant::now() + Duration::from_secs(60));
        while !f(self) {
            let m = self.p.media.meters(self.page);
            assert!(Instant::now() < end && played < 240.0, "no llego: {what}: {m:?}; videos en pantalla: {:?}", self.p.videos(self.page));
            self.pump(Duration::from_millis(20));
            played += (clocks(self) - clock).max(0.0);
            clock = clocks(self);
            let now = state(self);
            if now != seen {
                (seen, end) = (now, Instant::now() + Duration::from_secs(60));
            }
        }
    }

    /// Espera a que el reloj del primer reproductor deje de moverse y lo devuelve.
    fn still_clock(&mut self) -> f64 {
        let mut last = f64::NAN;
        for _ in 0..1000 {
            self.run_for(Duration::from_millis(100));
            let c = self.p.media.meters(self.page)[0].clock;
            if c == last {
                return c;
            }
            last = c;
        }
        panic!("el reloj no se para: {last}");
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

    /// La luz minima y maxima de una zona, de una sola copia de la pagina: [`Self::light`] copia la
    /// pagina entera cada vez, y pixel a pixel `wait_for` apenas llegaba a atender mensajes.
    /// Algun punto de la zona cumple `f` con sus tres canales de color.
    fn any_pixel(&self, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>, f: impl Fn([u8; 3]) -> bool) -> bool {
        let width = self.p.content(self.page).map_or(0, |c| c.width as usize);
        let Some(d) = self.p.snapshot(self.page) else { return false };
        ys.flat_map(|y| xs.clone().map(move |x| (y * width + x) * 4)).any(|at| f([d[at], d[at + 1], d[at + 2]]))
    }

    fn light_ends(&self, xs: std::ops::Range<usize>, ys: std::ops::Range<usize>) -> (u8, u8) {
        let width = self.p.content(self.page).map_or(0, |c| c.width as usize);
        let Some(d) = self.p.snapshot(self.page) else { return (0, 0) };
        let lights = ys.flat_map(|y| xs.clone().map(move |x| (y * width + x) * 4 + 1)).map(|at| d[at]);
        lights.fold((255, 0), |e, l| (e.0.min(l), e.1.max(l)))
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

/// Primer salto sin datos (la miniatura de WhatsApp): en `seeked` hay imagen y `readyState` 4 (como
/// en Chrome), y despues llegan `loadeddata`, `canplay` y `canplaythrough`, como en Chrome. Las
/// muestras no salen del servidor hasta que la pagina ha asignado `currentTime`.
#[test]
fn seek_of_a_detached_video_has_data_at_seeked() {
    let mut r = open("/miniatura");
    let said = r.until("MINIATURA");
    let line = said.iter().find_map(|l| l.strip_prefix("MINIATURA ")).unwrap_or_else(|| panic!("{said:?}"));
    let (events, light) = line.rsplit_once(' ').unwrap();
    let events: Vec<&str> = events.split(',').collect();
    assert_eq!(events[..2], ["loadedmetadata:1", "seeking:1"], "{line}");
    let at: u8 = events[2].strip_prefix("seeked:").and_then(|s| s.parse().ok()).unwrap_or_else(|| panic!("{line}"));
    assert_eq!(at, 4, "{line}");
    let names: Vec<&str> = events[3..].iter().map(|e| e.split(':').next().unwrap()).collect();
    assert_eq!(names, ["loadeddata", "canplay", "canplaythrough"], "{line}");
    assert!(near(light.parse().unwrap(), shown(luma(1))), "{line}: fotograma del segundo 1.5");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Saltos con MSE en el orden de Chrome (medido con los mismos casos): `readyState` 1 desde la
/// asignacion hasta `seeked`, `waiting` si reproducia, y `canplay`, `playing` y `canplaythrough`
/// despues de `seeked`. Fuera de lo anadido espera a que lleguen los datos.
#[test]
fn media_source_seeks_like_chrome() {
    let mut r = open("/saltos");
    let said = r.until("FIN");
    let got: Vec<&str> = said.iter().filter_map(|l| l.strip_prefix("SALTO ")).collect();
    // `seeked` lleva `readyState` 4, como en Chrome; se comprueba aparte.
    let mut cases = Vec::new();
    for l in &got {
        let mut seeked = None;
        let norm: Vec<String> = l
            .split(' ')
            .nth(1)
            .unwrap()
            .split(',')
            .map(|e| match e.strip_prefix("seeked:") {
                Some(s) => {
                    seeked = s.parse::<u8>().ok();
                    "seeked".to_string()
                }
                None if e.starts_with("canplay") || e.starts_with("playing") => e.split(':').next().unwrap().to_string(),
                None => e.to_string(),
            })
            .collect();
        assert_eq!(seeked, Some(4), "{l}");
        // En pausa la posicion es la pedida. Reproduciendo sigue avanzando mientras la pagina la
        // lee: como mucho, lo que haya pasado desde la asignacion.
        let mut end = l.rsplit(' ').map(|n| n.parse::<f64>().unwrap());
        let (elapsed, at) = (end.next().unwrap(), end.next().unwrap());
        let played = if l.starts_with("pausa") { 0.0 } else { elapsed };
        assert!((2.15..2.25 + played).contains(&at), "{l}");
        cases.push(format!("{} {}", l.split(' ').next().unwrap(), norm.join(",")));
    }
    assert_eq!(
        cases,
        [
            "play-dentro set:1,seeking:1,waiting:1,seeked,canplay,playing,canplaythrough",
            "pausa-dentro set:1,seeking:1,seeked,canplay,canplaythrough",
            "play-fuera set:1,seeking:1,waiting:1,antes:1,seeked,canplay,playing,canplaythrough",
            "pausa-fuera set:1,seeking:1,antes:1,seeked,canplay,canplaythrough",
        ],
        "{said:?}"
    );
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// `getVideoPlaybackQuality()` como en Chrome: un objeto nuevo en cada llamada con lo que conto el
/// reproductor. Reproducido entero, se decodificaron al menos sus 90 fotogramas.
#[test]
fn video_playback_quality_counts_frames() {
    let mut r = open("/calidad");
    let said = r.until("CALIDAD");
    assert_eq!(said[0], "forma constructor,corruptedVideoFrames,creationTime,droppedVideoFrames,totalVideoFrames true TypeError 0");
    assert_eq!(said[1], "creada true");
    let n: Vec<u32> = said[2].strip_prefix("CALIDAD ").unwrap().split('/').map(|x| x.parse().unwrap()).collect();
    let frames = FPS * SECONDS;
    assert!(n[0] >= frames && n[0] < 2 * frames, "{said:?}");
    assert!(n[1] < n[0] && n[2] == 0, "{said:?}");
    assert_eq!((n[3], n[4]), (n[0], n[1]), "{said:?}");
}

/// Un `<track>` cargado de la red: las entradas entran y salen segun avanza el video de verdad,
/// `pauseOnExit` lo para y la que queda activa se pinta sobre la imagen hasta apagar la pista.
#[test]
fn text_track_cues_are_timed_and_painted() {
    let mut r = open("/pistas");
    let said = r.until("PARADA");
    assert_eq!(said[0], "cargada 2 showing 2");
    // Parado al salir de la segunda: ya no esta activa.
    assert_eq!(said[1], "PARADA entra uno,sale uno,entra dos,sale dos true ");
    assert_eq!(r.server.log.lock().unwrap().iter().filter(|q| q.starts_with("GET /s.vtt ")).count(), 1);
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// La entrada activa en pausa oscurece su fondo y pinta sus letras encima del video, y al apagar
/// la pista vuelve a verse la imagen lisa.
#[test]
fn an_active_cue_is_drawn_over_the_video() {
    let mut r = open("/pintada");
    r.until("ACTIVA dos");
    // Los extremos de luz en la franja donde va la entrada.
    let range = |r: &Run| r.light_ends(100..220, 140..178);
    let gray = shown(luma(1));
    let cue = |r: &Run| {
        let (low, high) = range(r);
        i32::from(low) < gray / 2 && high > 220
    };
    r.wait_for(cue);
    assert!(cue(&r), "fondo y letras: {:?} sobre {gray}", range(&r));
    r.click(10, 300);
    r.until("QUITADA");
    let smooth = |r: &Run| {
        let (low, high) = range(r);
        near(low, gray) && near(high, gray)
    };
    r.wait_for(smooth);
    assert!(smooth(&r), "{:?} sobre {gray}", range(&r));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// `::cue` pone los colores de la entrada, y un cambio de la hoja repinta con el video parado.
#[test]
fn cue_styles_colour_the_cue_and_follow_the_sheet() {
    let mut r = open("/estilos");
    let said = r.until("ACTIVA true");
    assert_eq!(said.last().map(String::as_str), Some("ACTIVA true"));
    // Que canales tienen algun punto puro en la franja de la entrada: primero, segundo, tercero.
    let pure = |r: &Run| {
        let full = |d: [u8; 3], c: usize| (0..3).all(|i| if i == c { d[i] > 200 } else { d[i] < 60 });
        [0, 1, 2].map(|c| r.any_pixel(100..220, 140..178, |d| full(d, c)))
    };
    r.wait_for(|r| pure(r) == [true, false, true]);
    assert_eq!(pure(&r), [true, false, true], "fondo azul y letras rojas");
    r.click(10, 300);
    r.until("CAMBIADA");
    r.wait_for(|r| pure(r) == [false, true, false]);
    assert_eq!(pure(&r), [false, true, false], "todo verde");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// El boton de subtitulos de los controles abre la lista de pistas: elegir una la ensena,
/// «Desactivados» la apaga, y pulsar fuera de la lista solo la cierra.
#[test]
fn the_captions_button_lists_and_switches_the_tracks() {
    let mut r = open("/elegir");
    let said = r.until("LISTO disabled,disabled");
    assert_eq!(said.last().map(String::as_str), Some("LISTO disabled,disabled"));
    // Letras blancas en la fila de «Desactivados», sobre un video gris oscuro.
    let listed = |r: &Run| r.light_ends(140..300, 60..80).1 > 230;
    r.wait_for(|r| !listed(r));
    assert!(!listed(&r), "{:?}", r.light_ends(140..300, 60..80));
    let button = |r: &mut Run| {
        r.click(256, 160);
        r.wait_for(listed);
        assert!(listed(r), "sin lista");
    };
    // Filas: desactivados, «Uno» y «en».
    button(&mut r);
    r.click(200, 98);
    assert_eq!(r.until("MODOS showing,disabled").last().map(String::as_str), Some("MODOS showing,disabled"));
    r.wait_for(|r| !listed(r));
    assert!(!listed(&r), "la lista se cierra al elegir");
    button(&mut r);
    r.click(200, 126);
    assert_eq!(r.until("MODOS disabled,showing").last().map(String::as_str), Some("MODOS disabled,showing"));
    button(&mut r);
    r.click(200, 70);
    assert_eq!(r.until("MODOS disabled,disabled").last().map(String::as_str), Some("MODOS disabled,disabled"));
    // Pulsar la imagen con la lista abierta solo la cierra.
    button(&mut r);
    r.click(50, 50);
    r.wait_for(|r| !listed(r));
    assert!(!listed(&r), "la lista se cierra al pulsar fuera");
    assert!(!r.said().iter().any(|s| s == "SUENA"), "{:?}", r.said());
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Como Chrome: un `<track default>` que mete un script entra desactivado y se muestra en una
/// tarea posterior, salvo que el script ya le pusiera modo; la lista avisa con `addtrack`.
#[test]
fn tracks_added_by_scripts_are_selected_later_and_announced() {
    let mut r = open("/pistas-nuevas");
    let said = r.until("PISTAS");
    assert_eq!(said.last().map(String::as_str), Some("PISTAS ya disabled,micro disabled,add disabled,add disabled luego showing disabled"));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Con fotogramas de verdad, `requestVideoFrameCallback` corre una vez por cada uno que se pide.
#[test]
fn video_frame_callbacks_count_real_frames() {
    let mut r = open("/fotogramas");
    let said = r.until("CINCO");
    // El ultimo: `mediaTime` es la marca de cada fotograma (el video va a 30 por segundo).
    assert_eq!(said.last().map(String::as_str), Some("CINCO true,true,true,true"));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Al doble de velocidad y conservando el tono, el video con sonido llega a su final y lo que
/// sale es el tono, no silencio.
#[test]
fn double_speed_keeps_the_pitch_to_the_end() {
    let mut r = open("/tono");
    let said = r.until("LISTO");
    assert_eq!(said[0], "tono true");
    r.click(100, 100);
    let said = r.until("FIN");
    assert_eq!(said.last().map(String::as_str), Some("FIN 3.0"));
    let m = r.p.media.meters(r.page);
    // El tono de 12 000 sobre 32 768: energia media en torno a 0,067.
    assert!(m.iter().any(|m| m.mean_energy > 0.02 && m.samples > 48_000), "{m:?}");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Las teclas multimedia: sin nada puesto paran y reanudan el video; con la accion `pause` puesta
/// la llama a ella y no toca el video.
#[test]
fn media_keys_reach_the_media_session() {
    let mut r = open("/sesion");
    let said = r.until("LISTO");
    assert_eq!(said[0], "objeto TypeError");
    let key = |r: &mut Run| {
        let mods = Modifiers::default();
        for pressed in [true, false] {
            r.p.input(r.page, InputEvent::Key { key: 0xB3, scancode: 0, pressed, repeat: false, mods });
        }
    };
    key(&mut r);
    r.until("pausado");
    key(&mut r);
    r.until("sigue");
    r.click(10, 300);
    r.until("PUESTA");
    key(&mut r);
    let said = r.until("accion");
    assert_eq!(said.last().map(String::as_str), Some("accion pause false"));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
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

/// Espera, como la aplicacion, a que los procesos de GPU de los dos perfiles digan que
/// decodifican, y lo pasa a los renderers.
fn wait_for_gpu_formats(r: &mut Run) {
    // Como la aplicacion: cuando el proceso de GPU ya dice que decodifica, los renderers lo saben.
    let end = Instant::now() + Duration::from_secs(60);
    while !r.p.gpu.running() && Instant::now() < end {
        r.pump(Duration::from_millis(20));
    }
    // Lo mismo en los dos perfiles, cuando ya se sabe que decodifica el proceso de GPU de cada uno
    // (el de incognito arranca al pedir sus formatos; hasta entonces su renderer espera antes de
    // responder por HEVC).
    let names = |r: &Run, incognito| r.p.media.renderer_formats(incognito).map(|f| f.names().to_vec());
    let _ = names(r, true);
    let end = Instant::now() + Duration::from_secs(120);
    while !(r.p.gpu.decided() && r.p.gpu_incognito.decided()) {
        assert!(Instant::now() < end, "GPU sin decidir: {:?} y {:?}", r.p.gpu.status(), r.p.gpu_incognito.status());
        r.pump(Duration::from_millis(20));
    }
    assert_eq!(names(r, true), names(r, false));
    r.p.media.refresh_formats();
}

fn hevc_through_media_source(incognito: bool) {
    // Un fragmento HEVC propio por Media Source Extensions: si el navegador dice que lo admite, se
    // decodifica en el proceso de GPU y se ve; si no, lo niega igual que `canPlayType`, y el resto
    // se omite (y lo dice).
    let mut r = open_site("/msehevc", false, incognito, gpu_on(), |_| {});
    r.until("LISTO");
    wait_for_gpu_formats(&mut r);
    r.click(500, 300);
    let said = r.until("TIPOS");
    let line = said.iter().find_map(|l| l.strip_prefix("TIPOS ")).unwrap().to_string();
    let decodes = r.p.media.renderer_formats(incognito).is_some_and(|f| f.can_play_type("video/mp4; codecs=\"hvc1.1.6.L93.B0\"") == "probably");
    let (bytes, kinds) = line.split_once(' ').unwrap();
    assert_eq!(bytes, FRAGMENTED_HEVC.len().to_string(), "{said:?}");
    assert_eq!(kinds, if decodes { "true,true" } else { "false,false" }, "{said:?}");
    if !decodes {
        omitida(format_args!("sin decodificador HEVC en la GPU ({kinds})"));
        return;
    }
    let said = r.until("LUZ");
    assert!(said.iter().any(|l| l == "HEVC 320x180 3.0 3.0"), "{said:?}");
    assert!(said.iter().any(|l| l == "SALTO 1.5"), "{said:?}");
    assert_eq!(r.p.media.gpu_players(), 1, "HEVC solo se decodifica en la GPU");
    // La imagen se mira leyendo el fotograma desde la pagina: el fotograma esta en la GPU y la
    // captura del navegador (`light`) no lo lleva.
    let light: u8 = said.iter().find_map(|l| l.strip_prefix("LUZ ")).unwrap().parse().unwrap();
    assert!(near(light, shown(luma(1))), "luz {light} esperada {} ({said:?})", shown(luma(1)));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn paused_video_without_poster_shows_its_first_frame() {
    // Sin `poster` ni reproducir, el video muestra su primer fotograma en cuanto lo tiene (como
    // Chrome), aunque llegue por la memoria compartida despues del ultimo repintado.
    let mut r = open_gpu("/quieto", false);
    let said = r.until("DATOS");
    assert!(said.iter().any(|l| l.starts_with("DATOS ") && l.ends_with(" true")), "{said:?}");
    r.wait_for(|r| near(r.light(160, 90), shown(luma(0))));
    assert!(near(r.light(160, 90), shown(luma(0))), "luz {} esperada {} ({said:?})", r.light(160, 90), shown(luma(0)));
    assert_eq!(r.p.media.gpu_players(), 0, "sin componer por la GPU, el H.264 va por software");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Con un service worker, un video pide por el: con su rango, y el `fetch(event.request)` sale
/// con la peticion del navegador, tambien a otro origen.
#[test]
fn a_service_worker_answers_the_ranges_of_a_video() {
    let mut r = open_host("/sw-video", false, true, gpu_off(), |cfg| cfg.service_workers = Some(Default::default()), |_| {});
    let said = r.until("FIN");
    let w = format!("{W} 3.0");
    assert_eq!(said[..3], [format!("directo {w}"), format!("ajeno {w}"), format!("troceado {w}")], "{said:?}");
    assert_eq!(said[3], "visto /clip.mp4?ajeno,no-cors,true /clip.mp4?directo,no-cors,true /troceado.mp4,no-cors,true", "{said:?}");
    let reqs: Vec<String> = r.server.log.lock().unwrap().iter().map(|q| q.to_ascii_lowercase()).collect();
    for what in ["get /clip.mp4?directo", "get /clip.mp4?ajeno"] {
        let mine: Vec<_> = reqs.iter().filter(|q| q.starts_with(what)).collect();
        assert!(!mine.is_empty() && mine.iter().all(|q| q.contains("range: bytes=")), "{what}: {mine:?}");
    }
    assert!(!reqs.iter().any(|q| q.starts_with("get /troceado.mp4")), "lo sirve el service worker");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn events_seek_and_pixels() {
    let mut r = open_gpu("/eventos", false);
    let said = r.until("tras salto");
    println!("{said:#?}");
    assert_eq!(said[0], "loadstart,durationchange,loadedmetadata,loadeddata,canplay,canplaythrough");
    assert_eq!(said[1], "3.0,320,180,4,true,3.0");
    assert_eq!(said[2], "promesa true");
    assert_eq!(said[3], "tras play play,playing");
    assert!(said[4].starts_with("avanza true"), "{}", said[4]);
    assert_eq!(said[5], "parado true");
    // Como Chrome: al asignar `currentTime` baja a HAVE_METADATA, y `canplay` y `canplaythrough`
    // salen despues de `seeked`.
    assert_eq!(said[6], "salto true 2.5 1");
    let jump = said[7].strip_prefix("tras salto ").unwrap_or_else(|| panic!("{}", said[7]));
    let (events, at) = jump.rsplit_once(' ').unwrap();
    assert_eq!(events, "seeking,seeked,canplay,canplaythrough 2.5", "{jump}");
    assert!(at.parse::<u8>().is_ok_and(|s| s >= 2), "readyState en seeked: {jump}");
    // El fotograma del tercer segundo, en pantalla.
    r.wait_for(|r| near(r.light(160, 90), shown(luma(2))));
    assert!(near(r.light(160, 90), shown(luma(2))), "luz {} esperada {}", r.light(160, 90), shown(luma(2)));
    assert_eq!(r.p.media.gpu_players(), 0, "sin componer por la GPU, el H.264 va por software");
    let said = r.until("FIN");
    let end = said.iter().find_map(|l| l.strip_prefix("fin true true 3.0 ")).unwrap_or_else(|| panic!("{said:?}"));
    assert_eq!(without_stalls(end), "ratechange,play,playing,pause,ended", "{end}");
    // Se pidio por rangos, sin cookies de mas ni tocar el archivo entero al saltar.
    let reqs = r.server.log.lock().unwrap().clone();
    assert!(reqs.iter().any(|q| q.starts_with("GET /clip.mp4") && q.to_ascii_lowercase().contains("range: bytes=0-")));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Con la pagina compuesta por la GPU, como en la aplicacion, el H.264 se decodifica en su proceso
/// de GPU, tambien despues de un salto. Se omite (y lo dice) sin decodificador por hardware.
#[test]
fn h264_decodes_on_the_gpu_when_the_page_is_composed_there() {
    h264_on_the_gpu("/eventos", "tras salto", "tras salto seeking,seeked,canplay,canplaythrough 2.5 ");
}

#[test]
fn h264_through_media_source_decodes_on_the_gpu_when_the_page_is_composed_there() {
    h264_on_the_gpu("/mse", "salto", "salto 2.5");
}

fn h264_on_the_gpu(path: &str, seek: &str, expected: &str) {
    let mut r = open_gpu(path, true);
    if !r.p.gpu_incognito.dxva_h264() {
        omitida(format_args!("sin decodificador H.264 por hardware: {:?}", r.p.gpu_incognito.status()));
        return;
    }
    let on_gpu = |r: &Run| r.p.videos(r.page).first().is_some_and(|v| r.p.media.gpu_layer(r.page, v.player).is_some());
    let said = r.until(seek);
    assert!(said.iter().any(|l| l.starts_with(expected)), "{said:?}");
    r.wait_for(on_gpu);
    assert!(on_gpu(&r), "el fotograma no esta en la GPU: {said:?}");
    assert_eq!(r.p.media.gpu_players(), 1);
    r.until("FIN");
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
    // Lo primero que cambia es que la pestana suena. Despues puede dejar de sonar un momento: una
    // pestana deja de contar como audible tras 2 s sin sonido, y en la CI cargada el audio llego a
    // quedarse sin turno ese tiempo ([true, false, true]); eso no es lo que se prueba aqui.
    r.wait_for(|r| !r.audible.is_empty());
    assert_eq!(r.audible.first(), Some(&true), "suena la pestana: {:?}", r.audible);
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
    r.wait_for(|r| r.audible.last() == Some(&false));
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

/// Un `AudioContext` suena por el mezclador del navegador (aqui, el sumidero nulo): la pestana
/// suena y se puede silenciar, `suspend()` para su reloj, cada pagina tiene un tope de salidas, y
/// `close()` o el cambio de documento las sueltan en el navegador. Todo se espera por condiciones:
/// con el equipo cargado solo tarda mas.
/// El grafo se calcula en el hilo de audio: con un `alert` abierto la salida sigue sonando, y
/// durante un script largo el reloj del contexto sigue avanzando.
#[test]
fn web_audio_keeps_playing_while_scripts_are_blocked() {
    let mut r = open("/webaudio-parado");
    r.until("LISTO");
    r.click(500, 300);
    // En la misma tarea que crea el contexto, el reloj ya avanza.
    let said = r.until("NUEVO");
    let t: f64 = said.iter().find_map(|l| l.strip_prefix("NUEVO")).and_then(|l| l.trim().parse().ok()).unwrap();
    assert!(t >= 0.3, "{t}");
    r.until("SUENA running");
    r.settle("suena", |r| r.p.media.meters(r.page).first().is_some_and(|m| m.mean_energy > 0.05 && m.clock > 0.1));
    r.click(50, 300);
    r.settle("el dialogo", |r| r.dialog.is_some());
    // Con el dialogo abierto: un segundo de salida no estaba calculado de antemano, y lleva tono.
    let a = r.p.media.meters(r.page)[0];
    r.settle("suena con el dialogo", |r| r.p.media.meters(r.page)[0].clock > a.clock + 1.0);
    let b = r.p.media.meters(r.page)[0];
    let energy = (b.mean_energy * b.samples as f64 - a.mean_energy * a.samples as f64) / (b.samples - a.samples) as f64;
    assert!(energy > 0.05, "no es silencio: {a:?} {b:?}");
    r.p.dialog_reply(r.page, r.dialog.take().unwrap(), true, None);
    let advanced = |r: &mut Run, what: &str| -> f64 {
        let said = r.until(what);
        said.iter().find_map(|l| l.strip_prefix(what)).and_then(|l| l.trim().parse().ok()).unwrap()
    };
    // Y el reloj del contexto lo vio.
    let t = advanced(&mut r, "TRAS-ALERTA");
    assert!(t > 0.9, "{t}");
    // Un bucle de dos segundos: el reloj (el de lo que ya sono) avanzo mientras, mucho mas de lo
    // que habia calculado por delante.
    r.click(500, 300);
    let t = advanced(&mut r, "EN-TAREA");
    assert!(t > 0.5, "dentro de la tarea: {t}");
    let t = advanced(&mut r, "TRAS-BUCLE");
    assert!(t > 0.5, "{t}");
}

#[test]
fn a_hidden_page_keeps_its_priority_while_it_sounds() {
    let mut r = open("/webaudio-parado");
    r.until("LISTO");
    r.p.set_visible(r.page, false);
    assert!(r.p.in_background(r.page), "callada y oculta, en segundo plano");
    r.p.set_visible(r.page, true);
    r.click(500, 300);
    r.until("SUENA running");
    r.settle("suena", |r| !r.audible.is_empty());
    r.p.set_visible(r.page, false);
    assert!(!r.p.in_background(r.page), "oculta pero sonando");
}

#[test]
fn web_audio_plays_through_the_browser_mixer() {
    use rsmium::host::media::MAX_AUDIO_OUTPUTS_PER_PAGE as CAP;
    let mut r = open("/webaudio");
    r.until("LISTO");
    r.click(500, 300);
    assert!(r.until("SUENA").contains(&"SUENA running".to_string()));
    r.settle("una salida", |r| r.p.media.audio_outputs(r.page) == 1);
    r.settle("suena", |r| r.p.media.meters(r.page).first().is_some_and(|m| m.mean_energy > 0.05) && !r.audible.is_empty());
    let m = r.p.media.meters(r.page)[0];
    // Seno de amplitud 0,5: energia media de 0,125 por muestra (menos al principio, antes de sonar).
    assert!((0.05..0.13).contains(&m.mean_energy) && m.clock > 0.0, "{m:?}");
    assert_eq!(r.audible.first(), Some(&true));
    // Pestana en silencio: el reloj sigue y no sale nada mas. La orden llega al proceso de medios
    // cuando le toca (lo que ya se mezclaba sale, con su rampa): se mira tramo a tramo del reloj del
    // audio hasta que uno entero no suma nada; si no calla en veinte, falla.
    r.p.set_tab_muted(r.page, true);
    let mut spans = Vec::new();
    for _ in 0..20 {
        let a = r.p.media.meters(r.page)[0];
        r.settle("el reloj sigue en silencio", |r| r.p.media.meters(r.page)[0].clock > a.clock + 0.2);
        let b = r.p.media.meters(r.page)[0];
        spans.push((b.mean_energy * b.samples as f64 - a.mean_energy * a.samples as f64).abs());
        if spans.last().is_some_and(|e| *e < 1.0) {
            break;
        }
    }
    assert!(spans.last().is_some_and(|e| *e < 1.0), "sigue sonando en silencio: {spans:?}");
    r.p.set_tab_muted(r.page, false);
    // `suspend()`: el reloj se para (se espera a que deje de moverse y se comprueba que sigue
    // quieto mientras la pagina trabaja).
    r.click(50, 300);
    r.until("PARADO suspended");
    let still = r.still_clock();
    r.run_for(Duration::from_millis(300));
    assert_eq!(r.p.media.meters(r.page)[0].clock, still);
    r.click(150, 300);
    r.until("SIGUE running");
    r.settle("el reloj sigue", |r| r.p.media.meters(r.page)[0].clock > still + 0.1);
    // Veinte contextos mas: todos en marcha, pero solo hasta el tope tienen salida.
    r.click(250, 300);
    assert!(r.until("MUCHOS").contains(&"MUCHOS 20".to_string()));
    r.settle("salidas hasta el tope", |r| r.p.media.audio_outputs(r.page) >= CAP);
    assert_eq!(r.p.media.audio_outputs(r.page), CAP);
    assert_eq!(r.p.media.clock_threads(), 1);
    r.click(350, 300);
    r.until("CERRADO closed");
    r.settle("cerrada", |r| r.p.media.audio_outputs(r.page) < CAP);
    assert_eq!(r.p.media.audio_outputs(r.page), CAP - 1);
    // Otro documento en la pagina: no queda ninguna.
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    let url = format!("http://127.0.0.1:{}/webaudio", r.server.port);
    let (head, body, _) = client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let doc = r.p.load_document(r.page, &head, String::new(), 2).unwrap();
    assert_eq!(r.p.media.audio_outputs(r.page), 0);
    assert!(r.p.media.meters(r.page).is_empty());
    r.p.document_data(r.page, doc, &body);
    r.p.document_end(r.page, doc, None);
    r.until("LISTO");
    assert_eq!(r.p.media.audio_outputs(r.page), 0);
}

/// Una pestana silenciada antes de que la pagina abra su `AudioContext` no suena desde el
/// principio; al quitarle el silencio, si.
#[test]
fn web_audio_in_a_muted_tab_is_silent_from_the_start() {
    let mut r = open("/webaudio");
    r.until("LISTO");
    r.p.set_tab_muted(r.page, true);
    r.click(500, 300);
    r.until("SUENA running");
    r.settle("el reloj avanza", |r| r.p.media.meters(r.page).first().is_some_and(|m| m.clock > 0.3));
    let m = r.p.media.meters(r.page)[0];
    assert!(m.samples > 0 && m.mean_energy == 0.0, "{m:?}");
    assert!(r.audible.is_empty());
    r.p.set_tab_muted(r.page, false);
    r.settle("suena al quitar el silencio", |r| r.p.media.meters(r.page)[0].mean_energy > 0.0);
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
    drop(r);

    // Lo que tiene un usuario de verdad: con la GPU decidida, VP9 y HEVC segun lo que ella diga que
    // decodifica; el resto, igual.
    let mut r = open_site("/mse-tipos", false, false, gpu_on(), |_| {});
    r.until("LISTO");
    wait_for_gpu_formats(&mut r);
    let (vp9, hevc) = (r.p.gpu.dxva_vp9(false).is_some(), r.p.gpu.dxva_hevc());
    if !vp9 || !hevc {
        omitida(format_args!("la GPU no decodifica todo (VP9 {vp9}, HEVC {hevc}); lo que no, se comprueba negado"));
    }
    r.click(500, 300);
    let said = r.until("tipos");
    assert_eq!(said.last().unwrap(), &format!("tipos true,true,true,{vp9},{hevc},false,false"), "{:?}", r.p.gpu.status());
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

/// Opus en WebM por Media Source Extensions sin GPU: `isTypeSupported` como Chrome, cada paquete
/// dura lo que dice su TOC (el ultimo del cluster no espera) y el audio suena hasta el final.
#[test]
fn media_source_opus() {
    let mut r = open("/mse-opus");
    let said = r.until("LISTO");
    println!("{said:#?}");
    // Vorbis tambien, con el decodificador propio; `audio/webm` sin codecs no.
    assert_eq!(said[0], "tipos true,true,true,false");
    assert_eq!(said[1], "anadido 1 0.00 2.00");
    r.click(500, 300);
    let said = r.until("FIN");
    assert_eq!(said.last().unwrap(), "FIN 2.0 2.0");
    let m = r.p.media.meters(r.page)[0];
    // 2 s a 48 kHz menos el retardo del codificador y el relleno del final, al sumidero nulo.
    assert!(m.samples > 90_000 && m.mean_energy > 1e-4, "el audio no sono: {m:?}");
    // Tras un salto se decodifica desde 80 ms antes y se descarta hasta el punto pedido.
    assert_eq!(r.until("OTRA").last().unwrap(), "OTRA 2.0");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// `MediaSource` en un worker dedicado, como en Chrome: el handle se transfiere y se adjunta una
/// sola vez, `src` y `currentSrc` siguen vacios y suena hasta el final. Si el worker termina
/// mientras suena algo de duracion conocida, el elemento pasa al final sin error y sin datos, y
/// como no tiene imagen su reproductor se cierra.
#[test]
fn media_source_in_a_worker() {
    let mut r = open("/trabajador");
    r.until("SONANDO");
    r.settle("con reproductor", |r| !r.p.media.meters(r.page).is_empty());
    r.click(500, 300);
    let said = r.until("FIN");
    println!("{said:#?}");
    assert_eq!(said[0], "hay true false function");
    for line in [
        "worker sin-transferir DataCloneError",
        "worker otra-vez DataCloneError",
        "objeto true true true",
        "meta 2.0",
        "fin 2.0 0.0-2.0 0.0-2.0 true",
        "otro 4 null",
        "recarga 4",
        "worker sourceclose 0",
        // Sonando y con la duracion conocida, al morir su worker pasa al final, como en Chrome.
        "muerto true 2 null true nada nada",
        "quieto true false",
        "eventos pause,ended",
        "cerrado true null true nada",
        "tarde 4",
    ] {
        assert!(said.iter().any(|s| s == line), "falta «{line}»: {said:?}");
    }
    r.settle("sin reproductores", |r| r.p.media.meters(r.page).is_empty());
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Video de verdad en un worker: se ve, y al morir el worker mientras suena el elemento pasa al
/// final como en Chrome, con la ultima imagen que se vio y sin reproductor que guarde datos.
#[test]
fn video_from_a_worker_keeps_its_last_picture_when_the_worker_dies() {
    let mut r = open("/trabajador-video");
    let said = r.until("FIN");
    println!("{said:#?}");
    for line in ["meta 320x180 3.0", "muerto true true true 4 2  320 0 0", "eventos timeupdate pause ended"] {
        assert!(said.iter().any(|s| s == line), "falta «{line}»: {said:?}");
    }
    r.run_for(Duration::from_millis(300));
    let gray = shown(luma(1));
    assert!(near(r.light(160, 90), gray), "luz {} esperada {gray} ({said:?})", r.light(160, 90));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// El orden contrario: la pagina se va mientras su worker anade. No queda nada esperando: el
/// documento siguiente carga y repite todo lo anterior con workers nuevos.
#[test]
fn leaving_a_page_whose_worker_is_appending_leaves_nothing_behind() {
    let mut r = open("/trabajador-bucle");
    r.until("LISTO");
    let client = Client::new(Config { incognito: true, ..Config::default() }).unwrap();
    let url = format!("http://127.0.0.1:{}/mse-opus", r.server.port);
    let (head, body, _) = client.fetch(Request::navigate(Url::parse(&url).unwrap())).collect().unwrap();
    let doc = r.p.load_document(r.page, &head, String::new(), 2).unwrap();
    assert!(r.p.media.meters(r.page).is_empty());
    r.p.document_data(r.page, doc, &body);
    r.p.document_end(r.page, doc, None);
    r.until("anadido");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Una pagina que quita y anade sin pausa no se cierra por inundar al navegador: es ella la que
/// espera. El cupo del navegador es menor que el normal (y mayor que el de la pagina): sin esa
/// espera caeria enseguida.
#[test]
fn a_page_that_removes_and_appends_without_pause_stays_alive() {
    let tune = |cfg: &mut HostConfig| (cfg.message_burst, cfg.message_rate) = (4000, 1100);
    let mut r = open_host("/inundacion", false, true, gpu_off(), tune, |_| {});
    let said = r.until("FIN");
    assert!(said.iter().any(|s| s == "vivo true true 1"), "{said:?}");
    assert_eq!(said.last().map(String::as_str), Some("FIN open"));
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

/// Con todo lo anadido ya decodificado se puede reproducir, aunque sea poco: un reproductor que
/// espera a `canplay` para pedir el siguiente tramo no lo recibiria nunca.
#[test]
fn a_short_appended_range_is_enough_to_play() {
    let mut r = open("/mse-corto");
    let said = r.until("LISTO");
    assert_eq!(said.last().map(String::as_str), Some("LISTO 4 true"), "{said:?}");
}

/// Anadir sin pausa datos ya descargados no cierra la pagina por inundar al navegador, y lo anadido
/// llega entero al reproductor: se reproduce hasta el final sin atascarse. El cupo del navegador es
/// menor que el normal (y mayor que el de la pagina): sin la espera caeria.
#[test]
fn a_page_that_appends_downloaded_data_without_pause_stays_alive() {
    let tune = |cfg: &mut HostConfig| (cfg.message_burst, cfg.message_rate) = (4000, 1100);
    let mut r = open_host("/sin-pausa", false, true, gpu_off(), tune, |_| {});
    let said = r.until("FIN");
    assert_eq!(said, ["ANADIDO 1 78.37", "FIN 78.37"]);
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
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
    // Ocupa la pagina: el clic arranca, en la siguiente tarea, un bucle que no suelta la pagina.
    // No se mira durante un tiempo fijo: con el equipo cargado esta prueba tiene pocos turnos y el
    // decodificador da pocos fotogramas (en la CI, 46 en 8 s, y 11 miradas), asi que se mira hasta
    // haber visto cambiar la imagen.
    let cpu = cpu_times(&r);
    let stats = |r: &Run| r.p.media.meters(page).first().map_or([0; rsm_media::shared::STATS], |m| m.stats);
    let stats_before = stats(&r);
    let clicked = Instant::now();
    r.click(160, 90);
    let mut seen = Vec::new();
    let mut looks = 0usize;
    // Solo cuenta lo visto mientras el renderer ha gastado entre 1 y 9 s de CPU desde el clic: antes
    // el bucle puede no haber empezado (parado no gasta nada) y despues el motor puede haberlo
    // cortado. El otro tope solo evita que la prueba se cuelgue si el bucle no llega a empezar.
    let give_up = clicked + Duration::from_secs(120);
    let mut busy = Duration::ZERO;
    while seen.len() < 3 && busy < Duration::from_secs(9) && Instant::now() < give_up {
        r.pump(Duration::from_millis(20));
        busy = cpu_used(&cpu, &cpu_times(&r), "renderer");
        if busy < Duration::from_secs(1) {
            continue;
        }
        looks += 1;
        let l = r.light(160, 90);
        if let Some(level) = (0..3).find(|s| near(l, shown(luma(*s))))
            && seen.last() != Some(&level)
        {
            seen.push(level);
        }
    }
    let wall = clicked.elapsed();
    let after = cpu_times(&r);
    // Contadores del bucle del reproductor (ver `rsm_media::shared::STATS`).
    let loops: Vec<u32> = stats(&r).iter().zip(stats_before).map(|(a, b)| a.wrapping_sub(b)).collect();
    let report = format!(
        "{looks} miradas en {} ms; CPU en nucleos: {}; reproductor (vueltas, sin esperar, lecturas, fotogramas, y us en leer, entregar, recoger y publicar): {loops:?}",
        wall.as_millis(),
        cpu_report(&cpu, &after, wall)
    );
    // El bucle del reproductor no gira en vacio: cada vuelta sin esperar hace algo (leer una
    // muestra, darla al decodificador o recoger un fotograma), asi que se cuentan contra lo hecho.
    // En la CI llego a preguntar sin parar a un decodificador lleno. No se compara la CPU con el
    // reloj: en un equipo saturado el decodificador del sistema gasta mucho mas por fotograma (en la
    // CI, 1,33 nucleos para 30 fotogramas en 8 s, todo dentro de su `ProcessOutput`) sin que el
    // reproductor gire, y esa cuenta depende de la carga (RULES, regla 9).
    let media = cpu_used(&cpu, &after, "medios");
    let (eager, work) = (loops[1], loops[2] + loops[3]);
    assert!(eager <= 4 * work + 100, "{eager} vueltas sin esperar para {work} lecturas y fotogramas (CPU de medios {media:?}): {report}");
    // Un video de 3 s en bucle con un gris por segundo: la imagen cambia de gris dos veces.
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
    // En bucle: un video de 3 s que se acaba antes de matar el decodificador (con el equipo
    // cargado, el reloj corre mientras la prueba espera turno) terminaria bien y no probaria nada.
    let mut r = open("/bucle-corte-100");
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

/// Con un `alert` abierto y el script parado, el video sigue: lo reproduce el proceso de medios y
/// lo compone el navegador.
#[test]
fn a_video_keeps_playing_while_a_dialog_is_open() {
    let mut r = open("/dialogo");
    r.settle("el dialogo", |r| r.dialog.is_some());
    r.settle("el reloj avanza", |r| r.p.media.meters(r.page).first().is_some_and(|m| m.clock > 1.0));
    assert!(!r.p.videos(r.page).is_empty(), "la pagina pinto antes del aviso");
    // Y la imagen con el: llega al tercer segundo, el claro.
    r.settle("la imagen avanza", |r| near(r.light(160, 90), shown(luma(2))));
    assert!(!r.said().iter().any(|l| l == "SIGUE"), "el script no esperaba: {:?}", r.said());
    r.p.dialog_reply(r.page, r.dialog.unwrap(), true, None);
    r.until("SIGUE");
}

/// La escena de 640x360 del cambio de calidad en el fotograma `n`: barras diagonales que avanzan
/// y, arriba, el numero en 8 cuadros. La pagina `/cambio` la calcula igual.
fn scene(x: u32, y: u32, n: u32) -> u8 {
    if y < 40 {
        if n >> (x / 80).min(7) & 1 == 1 { 220 } else { 30 }
    } else if ((x + y + n * 6) / 48).is_multiple_of(2) {
        60
    } else {
        190
    }
}

/// Las cajas de `d`: (tipo, caja entera).
fn boxes(d: &[u8]) -> Vec<(&[u8], &[u8])> {
    let (mut out, mut at) = (Vec::new(), 0);
    while at + 8 <= d.len() {
        let size = (u32::from_be_bytes(d[at..at + 4].try_into().unwrap()) as usize).clamp(8, d.len() - at);
        out.push((&d[at + 4..at + 8], &d[at..at + size]));
        at += size;
    }
    out
}

fn boxed(kind: &[u8], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], kind, body].concat()
}

fn word(d: &[u8], at: usize) -> u32 {
    u32::from_be_bytes(d[at..at + 4].try_into().unwrap())
}

/// Un segmento de 2 s de la escena desde el fotograma `first`, a `w`x`h` con perfil alto (con
/// fotogramas B), como los de Media Source Extensions: la inicializacion y los fragmentos, con
/// posiciones desde su `moof` (el escritor del sistema las da desde el principio del archivo) y
/// `tfdt`.
fn segment(w: u32, h: u32, first: u32) -> (Vec<u8>, Vec<u8>) {
    split_segment(&record(w, h, first, (1, 1), true), first)
}

/// 2 s de la escena desde el fotograma `first`, a `w`x`h` con pixeles de proporcion `par` y perfil
/// alto, en un MP4 (`fragmented`: por fragmentos).
fn record(w: u32, h: u32, first: u32, par: (u32, u32), fragmented: bool) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rsmium-medios-{}-seg-{w}-{first}-{}-{fragmented}", std::process::id(), par.0));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("s.mp4");
    let mut writer = if fragmented { MediaWriter::create_fragmented(&path).unwrap() } else { MediaWriter::create(&path).unwrap() };
    let v = writer.add_h264_anamorphic(w, h, FPS, w * h * 4, par).unwrap();
    let dur = TICKS_PER_SECOND / i64::from(FPS);
    for f in 0..FPS * 2 {
        let mut frame: Vec<u8> = (0..h).flat_map(|y| (0..w).map(move |x| scene(x * 640 / w, y * 360 / h, first + f))).collect();
        frame.resize((w * h * 3 / 2) as usize, 128);
        writer.write(v, &frame, i64::from(f) * dur, dur).unwrap();
    }
    writer.finish().unwrap();
    let d = std::fs::read(&path).unwrap();
    let _ = std::fs::remove_file(&path);
    let _ = std::fs::remove_dir(&dir);
    d
}

/// 480x360 con pixeles de 4:3 de ancho (lo dice el flujo), y si `boxed` tambien el contenedor.
fn anamorphic_segment(boxed: bool) -> &'static (Vec<u8>, Vec<u8>) {
    static RECORDED: OnceLock<Vec<u8>> = OnceLock::new();
    static SEGMENTS: [OnceLock<(Vec<u8>, Vec<u8>)>; 2] = [OnceLock::new(), OnceLock::new()];
    SEGMENTS[usize::from(boxed)].get_or_init(|| {
        let d = RECORDED.get_or_init(|| record(480, 360, 0, (4, 3), true)).clone();
        split_segment(&if boxed { with_pasp(d, 4, 3) } else { d }, 0)
    })
}

fn anamorphic_file() -> &'static [u8] {
    static FILE: OnceLock<Vec<u8>> = OnceLock::new();
    FILE.get_or_init(|| with_pasp(record(480, 360, 0, (4, 3), false), 4, 3))
}

/// El MP4 `d` con un `pasp` en su pista de video (el escritor del sistema no lo pone).
fn with_pasp(mut d: Vec<u8>, h: u32, v: u32) -> Vec<u8> {
    // Cajas desde `moov` hasta la descripcion de la muestra, y lo que ocupa lo propio de cada una.
    let path = [(b"moov", 8), (b"trak", 8), (b"mdia", 8), (b"minf", 8), (b"stbl", 8), (b"stsd", 16), (b"avc1", 86)];
    let size = |d: &[u8], at: usize| u32::from_be_bytes(d[at..at + 4].try_into().unwrap()) as usize;
    let (mut at, mut end, mut around) = (0, d.len(), Vec::new());
    for (kind, inside) in path {
        while &d[at + 4..at + 8] != kind {
            at += size(&d, at);
            assert!(at < end, "sin {kind:?}");
        }
        around.push(at);
        end = at + size(&d, at);
        at += inside;
    }
    // En un MP4 entero las muestras se cuentan desde el principio: tienen que ir delante (en uno
    // por fragmentos, desde su `moof`).
    let has = |kind: &[u8]| d.windows(4).position(|w| w == kind);
    assert!(has(b"moof").is_some() || has(b"mdat").is_some_and(|m| m < around[0]), "habria que mover las muestras");
    let pasp = [&16u32.to_be_bytes()[..], b"pasp", &h.to_be_bytes(), &v.to_be_bytes()].concat();
    for &a in &around {
        let grown = (size(&d, a) + pasp.len()) as u32;
        d[a..a + 4].copy_from_slice(&grown.to_be_bytes());
    }
    d.splice(end..end, pasp);
    d
}

/// La inicializacion y los fragmentos de `d`, como los quiere Media Source Extensions.
fn split_segment(d: &[u8], first: u32) -> (Vec<u8>, Vec<u8>) {
    let (mut init, mut media, mut moof) = (Vec::new(), Vec::new(), None);
    let mut shifts = std::collections::HashSet::new();
    let (mut time, mut scale) = (0u64, 0);
    for (kind, b) in boxes(d) {
        match kind {
            b"moof" => moof = Some(b),
            b"mdat" => {
                let parts = boxes(&moof.take().expect("moof antes de mdat")[8..]);
                let find = |from: &[(&[u8], &[u8])], k: &[u8]| from.iter().find(|p| p.0 == k).expect("caja").1.to_vec();
                let (mfhd, traf) = (find(&parts, b"mfhd"), find(&parts, b"traf"));
                let inner = boxes(&traf[8..]);
                let (tfhd, mut trun) = (find(&inner, b"tfhd"), find(&inner, b"trun"));
                // `base-data-offset` fuera: posiciones desde el `moof` (`default-base-is-moof`).
                let flags = word(&tfhd, 8) & 0xFF_FFFF;
                assert_eq!(flags & 1, 1);
                let tfhd = boxed(b"tfhd", &[&(0x02_0000 | (flags & !1)).to_be_bytes()[..], &tfhd[12..16], &tfhd[24..]].concat());
                // `trun`: duracion, tamano, marcas y composicion de cada muestra.
                assert_eq!(word(&trun, 8) & 0xFF_FFFF, 0x0f01);
                let start = *scale_of(&mut scale, &init);
                if time == 0 {
                    time = u64::from(first) * u64::from(start / FPS);
                }
                let tfdt = boxed(b"tfdt", &[&0x0100_0000u32.to_be_bytes()[..], &time.to_be_bytes()].concat());
                for i in 0..word(&trun, 12) as usize {
                    time += u64::from(word(&trun, 20 + i * 16));
                    shifts.insert(word(&trun, 32 + i * 16));
                }
                let len = 8 + mfhd.len() + 8 + tfhd.len() + tfdt.len() + trun.len();
                trun[16..20].copy_from_slice(&(len as u32 + 8).to_be_bytes());
                media.extend(boxed(b"moof", &[mfhd, boxed(b"traf", &[tfhd, tfdt, trun].concat())].concat()));
                media.extend_from_slice(b);
            }
            b"mfra" => {}
            _ => init.extend_from_slice(b),
        }
    }
    // Sin fotogramas B la prueba no cubriria lo que dice.
    assert!(shifts.len() > 1, "el codificador no reordena: {shifts:?}");
    (init, media)
}

/// Escala de tiempo de la pista, del `mdhd` de `init` (version 0).
fn scale_of<'a>(scale: &'a mut u32, init: &[u8]) -> &'a u32 {
    let at = init.windows(4).position(|w| w == b"mdhd").expect("mdhd");
    *scale = word(init, at + 16);
    scale
}

/// Los dos segmentos a 360p del principio o los dos a 720p que les siguen (en sus sitios 2 y 3).
fn segments(large: bool) -> &'static [(Vec<u8>, Vec<u8>)] {
    static SMALL: OnceLock<Vec<(Vec<u8>, Vec<u8>)>> = OnceLock::new();
    static LARGE: OnceLock<Vec<(Vec<u8>, Vec<u8>)>> = OnceLock::new();
    if large {
        LARGE.get_or_init(|| {
            let one = segment(1280, 720, 2 * FPS * 2);
            vec![one.clone(), one, segment(1280, 720, 2 * FPS * 2), segment(1280, 720, 3 * FPS * 2)]
        })
    } else {
        SMALL.get_or_init(|| (0..2).map(|k| segment(640, 360, k * FPS * 2)).collect())
    }
}

/// Los conjuntos de parametros del `avcC` de `init`, como NAL con longitud de 4 bytes.
fn parameter_sets(init: &[u8]) -> Vec<u8> {
    let mut p = init.windows(4).position(|w| w == b"avcC").unwrap() + 4 + 5;
    let mut out = Vec::new();
    for mask in [31u8, 255] {
        let count = init[p] & mask;
        p += 1;
        for _ in 0..count {
            let len = usize::from(u16::from_be_bytes(init[p..p + 2].try_into().unwrap()));
            out.extend((len as u32).to_be_bytes());
            out.extend_from_slice(&init[p + 2..p + 2 + len]);
            p += 2 + len;
        }
    }
    out
}

/// Mete `sets` en cada muestra con un corte IDR, tras el delimitador, como deja un repaquetado de
/// MPEG-TS un flujo que cambia de SPS por dentro.
fn in_band(media: &[u8], sets: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for pair in boxes(media).as_chunks::<2>().0 {
        let (mut moof, mdat) = (pair[0].1.to_vec(), &pair[1].1[8..]);
        let trun = moof.windows(4).position(|w| w == b"trun").unwrap() - 4;
        let (mut data, mut at) = (Vec::new(), 0);
        for i in 0..word(&moof, trun + 12) as usize {
            let entry = trun + 24 + i * 16;
            let size = word(&moof, entry) as usize;
            let mut sample = mdat[at..at + size].to_vec();
            at += size;
            let (mut p, mut idr) = (0, false);
            while p + 5 <= sample.len() {
                idr |= sample[p + 4] & 31 == 5;
                p += 4 + word(&sample, p) as usize;
            }
            if idr {
                let after = if sample[4] & 31 == 9 { 4 + word(&sample, 0) as usize } else { 0 };
                sample.splice(after..after, sets.iter().copied());
                moof[entry..entry + 4].copy_from_slice(&(sample.len() as u32).to_be_bytes());
            }
            data.extend(sample);
        }
        out.extend(moof);
        out.extend(boxed(b"mdat", &data));
    }
    out
}

/// Cambia de calidad en `path` y comprueba los tamanos y la imagen. `gpu`: con H.264 en el
/// proceso de GPU (se omite, y lo dice, si no lo hay).
fn quality_switch(path: &str, gpu: bool) {
    let mut r = open(path);
    r.until("LISTO");
    if gpu {
        let end = Instant::now() + Duration::from_secs(120);
        while !r.p.gpu_incognito.running() && !(r.p.gpu_incognito.decided() && Instant::now() > end) && Instant::now() < end {
            r.pump(Duration::from_millis(20));
        }
        if !r.p.gpu_incognito.running() {
            eprintln!("omitida: sin proceso de GPU ({:?})", r.p.gpu_incognito.status());
            return;
        }
        r.p.media.set_gpu_compositing(true, true);
    }
    r.click(500, 380);
    let said = r.until("TAMANOS");
    let sizes = said.iter().find_map(|l| l.strip_prefix("TAMANOS ")).unwrap();
    assert_eq!(sizes, "640x360,1280x720 1280x720 1 8.03", "{said:?}");
    if gpu && r.p.media.gpu_frame(r.page, 1).is_none() {
        eprintln!("omitida: el proceso de GPU no decodifica este H.264");
        return;
    }
    let said = r.until("FOTOS");
    let got = said.iter().find_map(|l| l.strip_prefix("FOTOS ")).unwrap();
    // El fotograma `k` se presenta en `(k + 1) / 30` (el primero sale tras uno de reordenacion).
    let want: Vec<String> = [1.95, 3.51, 4.11, 5.51, 7.91].iter().map(|at: &f64| format!("{}:0", (at * f64::from(FPS)) as u32 - 1)).collect();
    // Volver a lo de 360p devuelve su tamano, y otra vez al seguir (como en Chrome).
    assert_eq!(got, format!("{} / 640x360,1280x720,640x360,1280x720", want.join(" ")), "{said:?}");
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn a_new_quality_brings_its_size_and_a_clean_picture() {
    quality_switch("/cambio", false);
}

#[test]
fn a_quality_change_inside_the_stream_brings_its_size_and_a_clean_picture() {
    quality_switch("/cambio-banda", false);
}

#[test]
fn a_new_quality_on_the_gpu() {
    quality_switch("/cambio", true);
}

#[test]
fn a_quality_change_inside_the_stream_on_the_gpu() {
    quality_switch("/cambio-banda", true);
}

/// Un video anamorfico se ve con la forma que dice su contenedor y dice su tamano tal como se
/// ve, de un archivo y con Media Source Extensions, decodificado aqui o en la GPU. Lo que solo
/// dice el flujo no cuenta. Como en Chrome.
fn anamorphic(path: &str, gpu: bool) {
    let mut r = open(path);
    r.until("LISTO");
    if gpu {
        let end = Instant::now() + Duration::from_secs(120);
        while !r.p.gpu_incognito.running() && Instant::now() < end {
            r.pump(Duration::from_millis(20));
        }
        if !r.p.gpu_incognito.running() {
            eprintln!("omitida: sin proceso de GPU ({:?})", r.p.gpu_incognito.status());
            return;
        }
        r.p.media.set_gpu_compositing(true, true);
    }
    r.click(100, 100);
    let said = r.until("FIN");
    let line = |prefix: &str| said.iter().find_map(|l| l.strip_prefix(prefix)).unwrap_or("").to_string();
    let wide = if path.starts_with("/vui") { 480 } else { 640 };
    let size = format!("{wide}x360 {wide}x360");
    let drawn = format!("{wide}x360 255/{}", if wide == 640 { 255 } else { 0 });
    let got = (line("META "), line("CUADRO "), line("COPIA "), line("FIN "));
    // En el segundo 1 se ve el fotograma 29, tambien en Chrome.
    assert_eq!(got, (size.clone(), "480x360".to_string(), drawn, format!("{size} 29:0")), "{said:?}");
    if gpu {
        // En la GPU la imagen la pone el navegador debajo de la pagina, que solo deja su hueco: lo
        // dibujado en el lienzo ya salio de alli.
        if r.p.media.gpu_frame(r.page, 1).is_none() {
            eprintln!("omitida: el proceso de GPU no decodifica este H.264");
        }
    } else {
        // Lo mismo en pantalla, con las barras de la escena donde toca (lejos de sus bordes).
        let points = [(30, 100), (93, 100), (273, 100), (129, 150), (126, 200), (270, 250)];
        let want = |x: usize, y: usize| shown(scene(x as u32 * 640 / wide, y as u32, 29));
        let seen = |r: &Run| points.iter().all(|&(x, y)| near(r.light(x, y), want(x, y)));
        r.wait_for(seen);
        assert!(seen(&r), "{:?}", points.map(|(x, y)| (r.light(x, y), want(x, y))));
    }
    assert!(r.p.violations.is_empty(), "{:?}", r.p.violations);
}

#[test]
fn an_anamorphic_file_has_the_shape_it_is_seen_with() {
    anamorphic("/ancho", false);
}

#[test]
fn an_anamorphic_file_on_the_gpu() {
    anamorphic("/ancho", true);
}

#[test]
fn an_anamorphic_stream_has_the_shape_it_is_seen_with() {
    anamorphic("/ancho-mse", false);
}

#[test]
fn an_anamorphic_stream_on_the_gpu() {
    anamorphic("/ancho-mse", true);
}

#[test]
fn an_aspect_only_in_the_bitstream_does_not_count() {
    anamorphic("/vui-mse", false);
}

#[test]
fn an_aspect_only_in_the_bitstream_does_not_count_on_the_gpu() {
    anamorphic("/vui-mse", true);
}
