//! Medios en el motor (sin procesos): Media Source Extensions con el reproductor del anfitrion de
//! pruebas ([`common::player`]). La reproduccion de verdad se prueba en `crates/browser/tests`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::MediaUpdate;
use rsm_media::element::{Command, Update};

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

fn full(rest: &[u8]) -> Vec<u8> {
    [&[0u8; 4][..], rest].concat()
}

/// Pista de un segmento de inicializacion: `language` en el `mdhd` (ISO 639-2 empaquetado).
fn trak(id: u32, handler: &[u8; 4], language: &[u8; 3], entry: Vec<u8>) -> Vec<u8> {
    let tkhd = bx(b"tkhd", &full(&[&[0; 8][..], &id.to_be_bytes(), &[0; 68]].concat()));
    let code = language.iter().fold(0u16, |a, c| (a << 5) | u16::from(c - 0x60));
    let mdhd = bx(b"mdhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &[0; 4], &code.to_be_bytes(), &[0; 2]].concat()));
    let hdlr = bx(b"hdlr", &full(&[&[0; 4][..], handler, &[0; 13]].concat()));
    let stsd = bx(b"stsd", &full(&[&1u32.to_be_bytes()[..], &entry].concat()));
    let minf = bx(b"minf", &bx(b"stbl", &stsd));
    bx(b"trak", &[tkhd, bx(b"mdia", &[mdhd, hdlr, minf].concat())].concat())
}

/// `ftyp` + `moov` con una pista de video H.264 y una de audio AAC, las dos en ingles.
fn init_segment() -> Vec<u8> {
    init_of(true)
}

/// Como [`init_segment`], con la pista de audio o sin ella.
fn init_of(audio: bool) -> Vec<u8> {
    let avcc = bx(b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3]);
    let avc1 = bx(b"avc1", &[&[0; 24][..], &320u16.to_be_bytes(), &180u16.to_be_bytes(), &[0; 50], &avcc].concat());
    let dsi = [0x05, 2, 0x11, 0x90];
    let dcd = [&[0x04, (13 + dsi.len()) as u8, 0x40, 0x15][..], &[0; 11], &dsi].concat();
    let es = [&[0x03, (3 + dcd.len()) as u8, 0, 1, 0][..], &dcd].concat();
    let mp4a = bx(b"mp4a", &[&[0; 16][..], &2u16.to_be_bytes(), &[0; 6], &(48_000u32 << 16).to_be_bytes(), &bx(b"esds", &full(&es))].concat());
    let mvhd = bx(b"mvhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &0u32.to_be_bytes(), &[0; 80]].concat()));
    let trex =
        |id: u32| bx(b"trex", &full(&[id.to_be_bytes(), 1u32.to_be_bytes(), 1000u32.to_be_bytes(), 0u32.to_be_bytes(), 0x0001_0000u32.to_be_bytes()].concat()));
    let mvex = bx(b"mvex", &if audio { [trex(1), trex(2)].concat() } else { trex(1) });
    let sound = if audio { trak(2, b"soun", b"eng", mp4a) } else { Vec::new() };
    let moov = bx(b"moov", &[mvhd, trak(1, b"vide", b"eng", avc1), sound, mvex].concat());
    [bx(b"ftyp", b"iso6\0\0\0\0"), moov].concat()
}

/// Un `SourceBuffer` entra en `activeSourceBuffers` con su segmento de inicializacion y sale al
/// quitarlo. Como en Chrome, ni el ni el elemento tienen listas de pistas de audio y video.
#[test]
fn mse_source_buffers_are_active_without_track_lists() {
    let mut t = Test::scripted();
    t.resource("https://example.test/dir/init.mp4", "video/mp4", init_segment());
    t.load(
        "<!DOCTYPE html><body><video></video><script>
        const v = document.querySelector('video'), ms = new MediaSource(), log = [];
        ms.activeSourceBuffers.addEventListener('addsourcebuffer', () => log.push('activo+'));
        ms.activeSourceBuffers.addEventListener('removesourcebuffer', () => log.push('activo-'));
        ms.addEventListener('sourceopen', async () => {
          const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.640028, mp4a.40.2\"');
          sb.appendBuffer(await (await fetch('init.mp4')).arrayBuffer());
          await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
          await new Promise(r => setTimeout(r, 0));
          log.push('activos ' + ms.activeSourceBuffers.length);
          ms.removeSourceBuffer(sb);
          await new Promise(r => setTimeout(r, 0));
          log.push('quitado ' + ms.activeSourceBuffers.length);
          log.push([typeof AudioTrack, typeof AudioTrackList, typeof VideoTrackList, 'audioTracks' in v, 'videoTracks' in sb, 'fastSeek' in v, typeof Console, typeof WebGLVertexArrayObjectOES, 'emHeightAscent' in TextMetrics.prototype, typeof console.log].join());
          document.title = log.join('|');
        });
        v.src = URL.createObjectURL(ms);
        </script>",
    );
    for _ in 0..200 {
        if t.host.titles.last().is_some_and(|s| s.contains("function")) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    let title = t.host.titles.last().cloned().unwrap_or_default();
    let want = ["activo+", "activos 1", "activo-", "quitado 0", "undefined,undefined,undefined,false,false,false,undefined,undefined,false,function"];
    assert_eq!(title, want.join("|"));
}

/// Un video de otro origen (sin CORS) con datos (`readyState` 2 o mas) cuyo fotograma el
/// renderer no tiene a mano (en la GPU sin respuesta, o al pasar de la GPU al software; aqui, el
/// reproductor de pruebas no da fotogramas) contamina igual el lienzo 2D y `texImage2D` lo
/// rechaza: la decision es del origen, no de si hubo pixeles que copiar. El del mismo origen no.
#[test]
fn media_capabilities_agree_with_can_play_type_and_mse() {
    // Lo que responde `navigator.mediaCapabilities` sale de `canPlayType` (archivos) y de
    // `MediaSource.isTypeSupported`, y valida como Chrome (mensajes medidos en Chrome).
    let mut t = Test::scripted();
    t.load(
        r#"<!DOCTYPE html><body><script>
        const out = [], mc = navigator.mediaCapabilities;
        const V = (ct, x) => Object.assign({ contentType: ct, width: 1280, height: 720, bitrate: 2000000, framerate: 30 }, x || {});
        const A = ct => ({ contentType: ct, channels: '2', bitrate: 128000, samplerate: 44100 });
        const ask = async (name, p) => { try { const r = await p(); out.push(name + ' ' + [r.supported, r.smooth, r.powerEfficient, 'keySystemAccess' in r ? String(r.keySystemAccess) : '-'].join()); } catch (e) { out.push(name + ' ' + e.name + ': ' + e.message.replace("Failed to execute 'decodingInfo' on 'MediaCapabilities': ", '')); } };
        const avc = 'video/mp4; codecs="avc1.42E01E"';
        (async () => {
          out.push('mse ' + ['video/mp4', 'audio/mp4', avc].map(t => MediaSource.isTypeSupported(t)).join());
          await ask('file', () => mc.decodingInfo({ type: 'file', video: V(avc) }));
          await ask('ms', () => mc.decodingInfo({ type: 'media-source', video: V(avc), audio: A('audio/mp4; codecs="mp4a.40.2"') }));
          await ask('sincodec', () => mc.decodingInfo({ type: 'file', video: V('video/mp4') }));
          await ask('mp3', () => mc.decodingInfo({ type: 'file', audio: A('audio/mpeg') }));
          await ask('dos', () => mc.decodingInfo({ type: 'media-source', video: V('video/mp4; codecs="avc1.42E01E, mp4a.40.2"') }));
          await ask('vp9', () => mc.decodingInfo({ type: 'media-source', video: V('video/webm; codecs="vp09.00.10.08"') }));
          await ask('8k', () => mc.decodingInfo({ type: 'file', video: V(avc, { width: 7680, height: 4320 }) }));
          await ask('webrtc', () => mc.decodingInfo({ type: 'webrtc', video: V(avc) }));
          await ask('foo', () => mc.decodingInfo({ type: 'file', video: V('video/foo') }));
          await ask('html', () => mc.decodingInfo({ type: 'file', video: V('text/html') }));
          await ask('sintipo', () => mc.decodingInfo({ video: V(avc) }));
          await ask('tipo', () => mc.decodingInfo({ type: 'x', video: V(avc) }));
          await ask('nada', () => mc.decodingInfo({ type: 'file' }));
          await ask('ancho', () => mc.decodingInfo({ type: 'file', video: { contentType: avc, height: 1, bitrate: 1, framerate: 1 } }));
          await ask('fps', () => mc.decodingInfo({ type: 'file', video: V(avc, { framerate: 0 }) }));
          await ask('vacio', () => mc.decodingInfo());
          const e = await mc.encodingInfo({ type: 'webrtc', video: V('video/VP8') });
          out.push('enc ' + Object.keys(e).join() + ' ' + e.supported);
          try { await mc.encodingInfo({ type: 'record', video: V(avc) }); } catch (x) { out.push('record ' + x.name); }
          try { new MediaCapabilities(); } catch (x) { out.push('ctor ' + x.name); }
          out.push('mismo ' + (navigator.mediaCapabilities === mc) + ' ' + Object.prototype.toString.call(mc));
          document.title = out.join('#');
        })();
        </script>"#,
    );
    for _ in 0..50 {
        if t.host.titles.last().is_some_and(|s| s.contains("mismo")) {
            break;
        }
        t.tick(10);
    }
    let title = t.host.titles.last().cloned().unwrap_or_default();
    let want = [
        "mse false,false,true",
        "file true,true,true,null",
        "ms true,true,true,null",
        "sincodec false,false,false,null",
        "mp3 true,true,true,null",
        "dos false,false,false,null",
        "vp9 false,false,false,null",
        "8k true,true,false,null",
        "webrtc false,false,false,null",
        "foo false,false,false,null",
        "html TypeError: The video configuration dictionary is not valid.",
        "sintipo TypeError: Failed to read the 'type' property from 'MediaDecodingConfiguration': Required member is undefined.",
        "tipo TypeError: Failed to read the 'type' property from 'MediaDecodingConfiguration': The provided value 'x' is not a valid enum value of type MediaDecodingType.",
        "nada TypeError: The configuration dictionary has neither |video| nor |audio| specified and needs at least one of them.",
        "ancho TypeError: Failed to read the 'video' property from 'MediaConfiguration': Failed to read the 'width' property from 'VideoConfiguration': Required member is undefined.",
        "fps TypeError: The video configuration dictionary is not valid.",
        "vacio TypeError: 1 argument required, but only 0 present.",
        "enc powerEfficient,smooth,supported false",
        "record TypeError",
        "ctor TypeError",
        "mismo true [object MediaCapabilities]",
    ];
    assert_eq!(title.split('#').collect::<Vec<_>>(), want);
}

#[test]
fn hevc_in_media_source_only_when_it_plays() {
    // HEVC solo lo decodifica el proceso de GPU: el navegador lo anuncia en los formatos si lo
    // hay. Sin el, `isTypeSupported` dice que no, como `canPlayType`; con el, las dos que si.
    for gpu in [false, true] {
        let mut t = Test::scripted();
        let mut names: Vec<String> = ["mp4", "h264", "aac"].iter().map(|s| s.to_string()).collect();
        if gpu {
            names.push("hevc".into());
        }
        t.page.set_media_formats(rsm_media::mime::Formats::new(names));
        t.load(
            r#"<!DOCTYPE html><body><script>
            const ts = ['video/mp4; codecs="hvc1.1.6.L93.B0"', 'video/mp4; codecs="hev1.1.6.L93.B0, mp4a.40.2"', 'video/mp4; codecs="hvc1"', 'video/mp4; codecs="hvc1x"'];
            document.title = ts.map(t => MediaSource.isTypeSupported(t) + '/' + (document.createElement('video').canPlayType(t) || 'no')).join(' ')
              + ' audio ' + MediaSource.isTypeSupported('audio/mp4; codecs="hvc1.1.6.L93.B0"');
            </script>"#,
        );
        let want = if gpu { "true/probably true/probably true/probably false/no audio false" } else { "false/no false/no false/no false/no audio false" };
        assert_eq!(t.host.titles.last().map(String::as_str), Some(want), "con GPU: {gpu}");
    }
}

#[test]
fn media_capabilities_in_workers() {
    // Como en Chrome, tambien en `WorkerNavigator`, con las mismas respuestas que la pagina.
    let mut t = Test::scripted();
    t.load(
        r#"<!DOCTYPE html><body><script>
        const src = `const V = ct => ({ contentType: ct, width: 640, height: 360, bitrate: 1000000, framerate: 30 });
          Promise.all([navigator.mediaCapabilities.decodingInfo({ type: 'file', video: V('video/mp4; codecs="avc1.42E01E"') }),
                       navigator.mediaCapabilities.decodingInfo({ type: 'media-source', video: V('video/mp4; codecs="avc1.42E01E"') }),
                       navigator.mediaCapabilities.decodingInfo({ type: 'file', video: V('video/webm; codecs="vp8"') })])
            .then(r => postMessage([typeof MediaCapabilities, navigator.mediaCapabilities === navigator.mediaCapabilities].concat(r.map(x => x.supported)).join()));`;
        const w = new Worker(URL.createObjectURL(new Blob([src])));
        w.onmessage = e => { document.title = 'worker ' + e.data; };
        </script>"#,
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !t.host.titles.last().is_some_and(|s| s.starts_with("worker")) {
        assert!(std::time::Instant::now() < end, "{:?} {:?}", t.host.titles, t.host.console);
        t.tick(0);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(t.host.titles.last().unwrap(), "worker function,true,true,true,false");
}

#[test]
fn cross_origin_video_without_a_frame_still_taints() {
    let mut t = Test::scripted();
    t.services.borrow_mut().webgl = true;
    t.resource("https://example.test/dir/v.mp4", "video/mp4", init_segment());
    t.resource("https://other.test/v.mp4", "video/mp4", init_segment());
    t.load(
        "<!DOCTYPE html><body><script>
        const check = (el) => {
          const c = document.createElement('canvas'); c.width = c.height = 8;
          const x = c.getContext('2d'); x.drawImage(el, 0, 0, 8, 8);
          let r; try { x.getImageData(0, 0, 1, 1); r = 'lee'; } catch (e) { r = e.name; }
          const g = document.createElement('canvas').getContext('webgl');
          let u = 'sin-gl';
          if (g) { g.bindTexture(g.TEXTURE_2D, g.createTexture()); try { g.texImage2D(g.TEXTURE_2D, 0, g.RGBA, g.RGBA, g.UNSIGNED_BYTE, el); u = 'sube'; } catch (e) { u = e.name; } }
          return r + ',' + u;
        };
        const video = (src) => new Promise(ok => { const v = document.createElement('video'); v.muted = true; v.src = src;
          v.addEventListener('loadeddata', () => ok(v), { once: true }); document.body.appendChild(v); });
        (async () => {
          const [own, other] = await Promise.all([video('v.mp4'), video('https://other.test/v.mp4')]);
          document.title = 'fin ' + [own.readyState >= 2, other.readyState >= 2, check(own), check(other)].join('|');
        })();
        </script>",
    );
    for _ in 0..200 {
        if t.host.titles.last().is_some_and(|s| s.starts_with("fin")) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    let title = t.host.titles.last().cloned().unwrap_or_default();
    assert_eq!(title, "fin true|true|lee,sube|SecurityError,SecurityError");
}

/// La salida de un `AudioContext` es un reproductor mas: el motor la pide con un numero del mismo
/// espacio que los de `<video>`, escribe sus muestras (en estereo) en el anillo que le da el
/// navegador y, desde que tiene bloque de control, su reloj es el del mezclador.
#[test]
fn audio_context_output_goes_to_the_mixer_ring() {
    use rsm_engine::MediaUpdate;
    use rsm_media::element::Command;
    use rsm_media::shared::{CONTROL_LEN, Control, LocalBytes, RingReader, ring_len};
    use std::sync::Arc;
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><div style='width:50px;height:50px'></div></body>");
    t.settle();
    t.click(10, 10);
    t.js("var c = new AudioContext({ sampleRate: 44100 }), o = c.createOscillator(); o.connect(c.destination); o.start(); c.state");
    t.tick(30);
    assert_eq!(t.host.audio_opens.len(), 1, "se pide una salida");
    let (player, rate) = t.host.audio_opens[0];
    assert_eq!(rate, 44_100);
    assert!(t.host.media_calls.iter().any(|c| matches!(c, player::Call::Command { player: p, command: Command::Play } if *p == player)));
    // El navegador da el bloque de control y el anillo.
    let control = Arc::new(LocalBytes::new(CONTROL_LEN));
    let ring = Arc::new(LocalBytes::new(ring_len(1 << 14)));
    t.page.media_event(&mut t.host, player, MediaUpdate::Control(Box::new(control.clone())));
    t.page.media_event(&mut t.host, player, MediaUpdate::AudioRing(Box::new(ring.clone())));
    for _ in 0..5 {
        t.tick(30);
    }
    let mut r = RingReader::new(ring.clone()).unwrap();
    let (seg, _) = r.segment();
    assert_eq!((seg.rate, seg.start), (44_100, 0));
    let mut got = Vec::new();
    let n = r.read(&mut got, 1 << 14);
    assert!(n > 0 && got.iter().any(|s| s.abs() > 0.5), "suena el oscilador: {n}");
    assert!(got.chunks(2).all(|f| f[0] == f[1]), "mono duplicado en los dos canales");
    // El reloj del contexto sigue al del mezclador, por mucho tiempo que pase para la pagina: lo
    // calculado, que es `currentTime`, va `LEAD` por delante de lo sonado (lo calculado antes de
    // llegar el anillo no sono, pero ya paso: queda como desfase fijo).
    let mut at = |t: &mut Test, s: f64| {
        Control(control.clone()).set_clock(rsm_media::to_ticks(s), true);
        for _ in 0..5 {
            t.tick(2000);
            r.read(&mut Vec::new(), 1 << 14);
        }
        t.js("c.currentTime").parse::<f64>().unwrap()
    };
    let (t0, t1) = (at(&mut t, 0.25), at(&mut t, 0.75));
    assert!((t1 - t0 - 0.5).abs() < 0.01, "{t0} {t1}");
    t.js("c.close(); 0");
    t.tick(30);
    assert!(t.host.media_calls.iter().any(|c| matches!(c, player::Call::Close { player: p } if *p == player)));
}

/// Al irse el documento, sus salidas de Web Audio se cierran en el navegador, tambien las que se
/// abran desde `pagehide`, y la pagina no entra en la cache de ida y vuelta con una abierta.
#[test]
fn audio_outputs_close_with_their_document() {
    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><body style='margin:0'><div style='width:50px;height:50px'></div></body>");
    t.settle();
    t.click(10, 10);
    t.js("var c = new AudioContext(); c.createOscillator().connect(c.destination); addEventListener('pagehide', () => new AudioContext().resume()); c.state");
    t.tick(30);
    assert_eq!(t.host.audio_opens.len(), 1, "se pide una salida");
    let player = t.host.audio_opens[0].0;
    assert!(!t.page.freeze(&mut t.host), "con una salida abierta no se congela");
    t.load("<!DOCTYPE html><body>otro</body>");
    t.tick(30);
    assert_eq!(t.host.media_closed, [player]);
    assert_eq!(t.host.audio_opens.len(), 1, "lo que se abre al irse no llega al navegador");
}

/// Un bloque AAC-LC estereo (un CPE) con un tono por canal: una sola linea, puesta con un pulso
/// sobre una tupla de ceros del libro 1, distinta amplitud en cada canal.
fn aac_block() -> Vec<u8> {
    let mut bits: Vec<bool> = Vec::new();
    let mut put = |v: u32, n: u32| (0..n).rev().for_each(|i| bits.push((v >> i) & 1 == 1));
    // CPE sin ventana comun.
    put(1, 3);
    put(0, 5);
    for amplitude in [5, 11] {
        // Ganancia; ventana larga de una banda; una seccion del libro 1 y su factor de escala.
        put(160, 8);
        put(0, 4);
        put(1, 6);
        put(0, 1);
        put(1, 4);
        put(1, 5);
        put(0, 1);
        // Un pulso en la linea 2; sin TNS ni control de ganancia; la tupla de ceros.
        put(1, 1);
        put(0, 8);
        put(2, 5);
        put(amplitude, 4);
        put(0, 3);
    }
    put(7, 3);
    bits.chunks(8).map(|c| c.iter().enumerate().fold(0, |a, (i, &b)| a | (u8::from(b) << (7 - i)))).collect()
}

/// Los bloques en ADTS (AAC-LC, 48 kHz, estereo, sin CRC).
fn adts(blocks: &[Vec<u8>]) -> Vec<u8> {
    let mut file = Vec::new();
    for b in blocks {
        let len = b.len() + 7;
        file.extend([0xFF, 0xF1, 0x4C, 0x80 | (len >> 11) as u8, (len >> 3) as u8, ((len & 7) << 5) as u8 | 0x1F, 0xFC]);
        file.extend(b);
    }
    file
}

/// Los bloques en un M4A con la configuracion `asc` y una lista de edicion que quita la primera
/// trama (el retraso del codificador).
fn m4a(asc: &[u8], blocks: &[Vec<u8>]) -> Vec<u8> {
    let words = |v: &[u32]| v.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<u8>>();
    let n = blocks.len() as u32;
    let dsi = [&[0x05, asc.len() as u8][..], asc].concat();
    let dcd = [&[0x04, (13 + dsi.len()) as u8, 0x40, 0x15][..], &[0; 11], &dsi].concat();
    let es = [&[0x03, (3 + dcd.len()) as u8, 0, 1, 0][..], &dcd].concat();
    let mp4a = bx(b"mp4a", &[&[0; 16][..], &2u16.to_be_bytes(), &[0; 6], &(48_000u32 << 16).to_be_bytes(), &bx(b"esds", &full(&es))].concat());
    let moov = |offset: u32| {
        let sizes: Vec<u32> = blocks.iter().map(|b| b.len() as u32).collect();
        let stbl = [
            bx(b"stsd", &full(&[&words(&[1])[..], &mp4a].concat())),
            bx(b"stts", &full(&words(&[1, n, 1024]))),
            bx(b"stsc", &full(&words(&[1, 1, n, 1]))),
            bx(b"stsz", &full(&[words(&[0, n]), words(&sizes)].concat())),
            bx(b"stco", &full(&words(&[1, offset]))),
        ]
        .concat();
        let mdhd = bx(b"mdhd", &full(&words(&[0, 0, 48_000, n * 1024, 0])));
        let hdlr = bx(b"hdlr", &full(&[&[0; 4][..], b"soun", &[0; 13]].concat()));
        let mdia = bx(b"mdia", &[mdhd, hdlr, bx(b"minf", &bx(b"stbl", &stbl))].concat());
        let edts = bx(b"edts", &bx(b"elst", &full(&words(&[1, (n - 1) * 1024, 1024, 0x1_0000]))));
        let mvhd = bx(b"mvhd", &full(&[&words(&[0, 0, 48_000, 0])[..], &[0; 80]].concat()));
        bx(b"moov", &[mvhd, bx(b"trak", &[edts, mdia].concat())].concat())
    };
    let ftyp = bx(b"ftyp", b"M4A \0\0\0\0M4A mp42");
    let offset = (ftyp.len() + moov(0).len() + 8) as u32;
    [ftyp, moov(offset), bx(b"mdat", &blocks.concat())].concat()
}

/// `decodeAudioData` de AAC-LC en ADTS y en M4A, con lo pedido por la pagina de principio a fin;
/// HE-AAC (declarado en la configuracion, o SBR en una trama cualquiera) sigue dando
/// `EncodingError`.
#[test]
fn decode_audio_data_takes_aac_lc_and_refuses_he_aac() {
    let blocks = vec![aac_block(); 40];
    // Un `FIL` con `EXT_SBR_DATA` delante de la trama.
    let mut hidden = blocks.clone();
    hidden[20] = [&[0b1100_0101, 0b1010_0000, 0x00][..], &blocks[20]].concat();
    let lc: &[u8] = &[0x11, 0x90];
    let files = [
        ("adts", adts(&blocks)),
        ("m4a", m4a(lc, &blocks)),
        ("resampled", m4a(lc, &blocks)),
        ("he-declared", m4a(&[0x2B, 0x11, 0x88, 0x00], &blocks)),
        ("he-adts", adts(&hidden)),
        ("he-m4a", m4a(lc, &hidden)),
    ];
    let mut t = Test::scripted();
    for (name, file) in &files {
        t.resource(&format!("https://example.test/dir/{name}"), "application/octet-stream", file);
    }
    t.load(
        "<!DOCTYPE html><script>
         for (const name of ['adts', 'm4a', 'resampled', 'he-declared', 'he-adts', 'he-m4a']) {
           const c = new OfflineAudioContext(2, 128, name === 'resampled' ? 44100 : 48000);
           fetch(name).then(r => r.arrayBuffer()).then(data => c.decodeAudioData(data)).then(b => {
             const peak = d => d.reduce((a, v) => Math.max(a, Math.abs(v)), 0);
             const l = peak(b.getChannelData(0)), r = peak(b.getChannelData(1));
             console.log([name, b.numberOfChannels, b.sampleRate, b.length, l > 0.001 && r > l].join(' '));
           }, e => console.log(name + ' ' + e.name));
         }
         </script>",
    );
    for _ in 0..1000 {
        if t.logs().len() == files.len() {
            break;
        }
        t.serve();
        t.tick(10);
    }
    let mut got = t.logs();
    got.sort_unstable();
    assert_eq!(
        got,
        [
            "adts 2 48000 40960 true",
            "he-adts EncodingError",
            "he-declared EncodingError",
            "he-m4a EncodingError",
            "m4a 2 48000 39936 true",
            "resampled 2 44100 36691 true",
        ]
    );
}

/// Pagina con un `<video>` cuyo reproductor hace la propia prueba, y el numero de este.
fn driven(script: &str) -> (Test, u32) {
    let mut t = Test::scripted();
    t.load(&format!("<!DOCTYPE html><body><video muted></video><script>const v = document.querySelector('video'), log = [];{script}</script>"));
    t.js("v.src = 'v.mp4'; 0");
    t.tick(50);
    let player = t.host.media_calls.iter().find_map(|c| if let player::Call::Open { player, .. } = c { Some(*player) } else { None }).expect("abierto");
    say(&mut t, player, Update::Metadata { duration: 100_000_000, width: 64, height: 36, has_audio: false, has_video: true, seekable: true });
    say(&mut t, player, Update::Ready(4));
    t.tick(50);
    (t, player)
}

fn say(t: &mut Test, player: u32, u: Update) {
    t.page.media_event(&mut t.host, player, MediaUpdate::State(u));
}

/// Cada novedad del reproductor es una tarea mas, como en Chrome: aunque lleguen seguidas, sin un
/// `tick` entre ellas, los eventos de una se entregan con su `readyState` antes de aplicar la
/// siguiente.
#[test]
fn events_are_delivered_before_the_next_player_update() {
    let (mut t, player) = driven(
        "for (const n of ['loadedmetadata', 'loadeddata', 'canplay', 'canplaythrough', 'playing', 'seeking', 'seeked', 'waiting'])
          v.addEventListener(n, () => log.push(n + ':' + v.readyState));",
    );
    assert_eq!(t.js("log.splice(0).join()"), "loadedmetadata:1,loadeddata:4,canplay:4,canplaythrough:4");
    t.js("v.play(); 0");
    t.tick(50);
    assert_eq!(t.js("log.splice(0).join()"), "playing:4");
    t.host.media_calls.clear();
    t.js("v.currentTime = 2; 0");
    let seek = |c: &player::Call| if let player::Call::Command { command: Command::Seek { seq, .. }, .. } = c { Some(*seq) } else { None };
    let seq = t.host.media_calls.iter().find_map(seek).expect("salto pedido");
    say(&mut t, player, Update::Ready(4));
    say(&mut t, player, Update::Seeked { seq, ticks: 20_000_000 });
    // Justo despues se queda sin datos: lo de antes ya se conto con los que tenia.
    say(&mut t, player, Update::Ready(2));
    t.tick(50);
    assert_eq!(t.js("log.join()"), "seeking:1,waiting:1,seeked:4,canplay:4,playing:4,canplaythrough:4,waiting:2");
}

/// Una pagina que en cada evento provoca otro no retiene al motor: con cada novedad se entregan
/// los que ya estaban en cola.
#[test]
fn a_page_that_answers_every_event_with_another_does_not_hold_the_engine() {
    let (mut t, player) =
        driven("v.addEventListener('play', () => { log.push(1); v.pause(); }); v.addEventListener('pause', () => { log.push(2); v.play(); });");
    t.js("v.play(); 0");
    say(&mut t, player, Update::Ready(4));
    say(&mut t, player, Update::Ready(4));
    let n: usize = t.js("log.length").parse().unwrap();
    assert!((1..100).contains(&n), "{n} eventos");
}

/// Las muestras de una pista en un fragmento: (pista, `dts` de la primera y, por muestra, lo que
/// tarda en mostrarse, en muestras, y si es clave). Cada muestra dura 100 ms.
type Run<'a> = (u32, u32, &'a [(u32, bool)]);

/// Un fragmento (`moof` y `mdat`) con las muestras de una o varias pistas, en orden de
/// decodificacion.
fn fragment(runs: &[Run]) -> Vec<u8> {
    let word = |v: u32| v.to_be_bytes();
    let moof = |mut data_at: u32| {
        let trafs: Vec<u8> = runs
            .iter()
            .flat_map(|(track, dts, samples)| {
                let tfhd = bx(b"tfhd", &[word(0x02_0000), word(*track)].concat());
                let tfdt = bx(b"tfdt", &full(&word(*dts)));
                // Posicion de los datos, y por muestra: duracion, tamano, marcas y composicion.
                let mut body = [word(0x0f01), word(samples.len() as u32), word(data_at)].concat();
                for (shift, key) in *samples {
                    let flags = if *key { 0x0200_0000 } else { 0x0101_0000 };
                    body.extend([word(100), word(4), word(flags), word(shift * 100)].concat());
                }
                data_at += samples.len() as u32 * 4;
                bx(b"traf", &[tfhd, tfdt, bx(b"trun", &body)].concat())
            })
            .collect();
        bx(b"moof", &trafs)
    };
    let at = moof(0).len() as u32 + 8;
    let samples: usize = runs.iter().map(|r| r.2.len()).sum();
    [moof(at), bx(b"mdat", &vec![1; samples * 4])].concat()
}

/// Un fragmento puede empezar con fotogramas B que se ven antes que el ultimo del anterior, del
/// que dependen: al anadirlo, ese no se quita (como en el algoritmo de fotogramas codificados de
/// Media Source Extensions, que solo quita lo que hay desde el fin de lo ya anadido).
#[test]
fn a_fragment_that_begins_with_b_frames_keeps_the_frame_they_need() {
    let mut t = Test::scripted();
    // Lo que se ve: I0 B1 B2 P3 B4 B5 P6. Lo que llega: I0 P3 | B1 B2 P6 B4 B5.
    let first: &[(u32, bool)] = &[(1, true), (3, false)];
    let second: &[(u32, bool)] = &[(0, false), (0, false), (3, false), (0, false), (0, false)];
    let parts = [init_of(false), fragment(&[(1, 0, first)]), fragment(&[(1, 200, second)])];
    for (name, data) in ["init", "one", "two"].into_iter().zip(parts) {
        t.resource(&format!("https://example.test/dir/{name}.mp4"), "video/mp4", data);
    }
    t.load(
        "<!DOCTYPE html><body><video></video><script>
        const v = document.querySelector('video'), ms = new MediaSource();
        ms.addEventListener('sourceopen', async () => {
          const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.640028\"'), log = [];
          for (const name of ['init', 'one', 'two']) {
            sb.appendBuffer(await (await fetch(name + '.mp4')).arrayBuffer());
            await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
            const b = sb.buffered;
            log.push(Array.from({ length: b.length }, (_, i) => b.start(i).toFixed(1) + '-' + b.end(i).toFixed(1)).join());
          }
          document.title = log.join('|');
        });
        v.src = URL.createObjectURL(ms);
        </script>",
    );
    for _ in 0..200 {
        if t.host.titles.last().is_some_and(|s| s.contains('|')) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    assert_eq!(t.host.titles.last().map(String::as_str), Some("|0.1-0.2,0.4-0.5|0.1-0.8"));
    t.tick(50);
    t.serve();
    // El reproductor sigue teniendo el fotograma de 0,4 s (P3) tras recibir lo que dependia de el.
    let held = t.host.players.samples(1);
    assert!(held.contains(&(4_000_000, 5_000_000)), "{held:?}");
    assert_eq!(held.len(), 7, "{held:?}");
}

/// En modo `sequence` el grupo empieza en lo primero que se presenta de cualquier pista: aqui el
/// audio, aunque el segmento traiga antes el video.
#[test]
fn sequence_mode_places_the_earliest_track_at_the_start() {
    let mut t = Test::scripted();
    let media = fragment(&[(1, 200, &[(1, true), (1, false)]), (2, 200, &[(0, true), (0, true), (0, true)])]);
    for (name, data) in [("init", init_segment()), ("one", media)] {
        t.resource(&format!("https://example.test/dir/{name}.mp4"), "video/mp4", data);
    }
    t.load(
        "<!DOCTYPE html><body><video></video><script>
        const v = document.querySelector('video'), ms = new MediaSource();
        ms.addEventListener('sourceopen', async () => {
          const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.640028, mp4a.40.2\"');
          sb.mode = 'sequence';
          for (const name of ['init', 'one']) {
            sb.appendBuffer(await (await fetch(name + '.mp4')).arrayBuffer());
            await new Promise(r => sb.addEventListener('updateend', r, { once: true }));
          }
          document.title = sb.timestampOffset.toFixed(1) + '|' + sb.buffered.start(0).toFixed(1) + '-' + sb.buffered.end(0).toFixed(1);
        });
        v.src = URL.createObjectURL(ms);
        </script>",
    );
    for _ in 0..200 {
        if t.host.titles.last().is_some_and(|s| s.contains('|')) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    assert_eq!(t.host.titles.last().map(String::as_str), Some("-0.2|0.1-0.3"));
}

/// Sin gesto no se reproduce con sonido; el arnes de WPT lo permite, como wptrunner a Chrome.
#[test]
fn a_page_plays_with_sound_without_a_gesture_only_when_allowed() {
    for allowed in [false, true] {
        let mut t = Test::scripted();
        if allowed {
            t.page.allow_autoplay();
        }
        t.load("<!DOCTYPE html><video></video><script>document.querySelector('video').play().catch(e => console.log(e.name))</script>");
        assert_eq!(t.logs().contains(&"NotAllowedError"), !allowed, "permitido: {allowed}");
    }
}

/// Pasos de un reproductor sobre un `SourceBuffer`: sustituir un tramo no se lleva lo que sigue
/// (las marcas se suman en coma flotante), un hueco de mas de una muestra parte `buffered`, a
/// medio segmento no cambian el modo ni el desfase, y `abort()` deja llegar el `updatestart`.
#[test]
fn source_buffer_splices_gaps_partial_segments_and_abort_as_chrome() {
    let mut t = Test::scripted();
    let key = |n: usize| -> Vec<(u32, bool)> { (0..n).map(|i| (0, i == 0)).collect() };
    let parts = [
        ("init", init_of(false)),
        ("a", fragment(&[(1, 0, &key(3))])),
        ("b", fragment(&[(1, 300, &key(2))])),
        ("over", fragment(&[(1, 200, &key(1))])),
        ("near", fragment(&[(1, 600, &key(1))])),
        ("far", fragment(&[(1, 850, &key(1))])),
        ("late", fragment(&[(1, 2000, &key(2))])),
    ];
    for (name, data) in parts {
        t.resource(&format!("https://example.test/dir/{name}.mp4"), "video/mp4", data);
    }
    t.load(
        "<!DOCTYPE html><body><video></video><script>
        const v = document.querySelector('video'), ms = new MediaSource();
        ms.addEventListener('sourceopen', async () => {
          const sb = ms.addSourceBuffer('video/mp4; codecs=\"avc1.640028\"'), log = [];
          const done = () => new Promise(r => sb.addEventListener('updateend', r, { once: true }));
          const get = async name => (await fetch(name + '.mp4')).arrayBuffer();
          const show = () => Array.from({ length: sb.buffered.length }, (_, i) => +sb.buffered.start(i).toFixed(2) + '-' + +sb.buffered.end(i).toFixed(2)).join();
          for (const name of ['init', 'a', 'b', 'over', 'near', 'far']) {
            sb.appendBuffer(await get(name));
            await done();
            if (name == 'over' || name == 'far') log.push(show());
          }
          const late = await get('late');
          sb.appendBuffer(late.slice(0, late.byteLength - 4));
          await done();
          for (const [what, set] of [['mode', () => sb.mode = 'sequence'], ['offset', () => sb.timestampOffset = 1]]) {
            try { set(); log.push(what + ' ok'); } catch (e) { log.push(what + ' ' + e.name); }
          }
          sb.appendBuffer(late.slice(late.byteLength - 4));
          await done();
          sb.timestampOffset = 0;
          log.push(show());
          const seen = [];
          for (const n of ['updatestart', 'update', 'abort', 'updateend']) sb.addEventListener(n, () => seen.push(n));
          sb.appendBuffer(late);
          sb.abort();
          await done();
          log.push(seen.join());
          document.title = log.join('|');
        });
        v.src = URL.createObjectURL(ms);
        </script>",
    );
    for _ in 0..300 {
        if t.host.titles.last().is_some_and(|s| s.contains("updateend")) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    let want = ["0-0.5", "0-0.7,0.85-0.95", "mode InvalidStateError", "offset InvalidStateError", "0-0.7,0.85-0.95,2-2.2", "updatestart,abort,updateend"];
    assert_eq!(t.host.titles.last().map(String::as_str), Some(want.join("|").as_str()));
}

#[test]
fn source_buffer_takes_loose_mp3_and_adts_with_generated_timestamps() {
    let mut t = Test::scripted();
    t.load(
        "<!DOCTYPE html><body><audio></audio><script>
        const a = document.querySelector('audio'), ms = new MediaSource();
        // MPEG-1 capa III a 48 kHz (384 bytes, 24 ms) y AAC-LC a 48 kHz (1024 muestras).
        const mp3 = n => Uint8Array.from({ length: n * 384 }, (_, i) => [0xFF, 0xFB, 0x94, 0x00][i % 384] ?? 0);
        const aac = n => Uint8Array.from({ length: n * 16 }, (_, i) => [0xFF, 0xF1, 0x4C, 0x80, 0x02, 0x1F, 0xFC][i % 16] ?? 1);
        ms.addEventListener('sourceopen', async () => {
          const log = [], sb = ms.addSourceBuffer('audio/mpeg');
          const done = () => new Promise(r => sb.addEventListener('updateend', r, { once: true }));
          const add = async data => { sb.appendBuffer(data); await done(); };
          const show = () => Array.from({ length: sb.buffered.length }, (_, i) => +sb.buffered.start(i).toFixed(3) + '-' + +sb.buffered.end(i).toFixed(3)).join() + ' ' + +sb.timestampOffset.toFixed(3);
          log.push(['audio/mpeg', 'audio/aac', 'audio/mp3', 'audio/mpeg; codecs=\"mp3\"'].map(MediaSource.isTypeSupported).join());
          log.push(sb.mode);
          try { sb.mode = 'segments'; log.push('set'); } catch (e) { log.push(e.name); }
          await add(mp3(10));
          log.push(show());
          // Una trama partida entre dos anadidos, y otro detras: seguidos.
          const next = mp3(5);
          await add(next.subarray(0, 500));
          await add(next.subarray(500));
          log.push(show());
          sb.timestampOffset = 1;
          await add(mp3(10));
          log.push(show());
          // La ventana descarta las tramas que no caben enteras, y el reloj sigue.
          sb.abort();
          sb.appendWindowEnd = 2.1;
          sb.timestampOffset = 2;
          await add(mp3(10));
          log.push(show());
          sb.appendWindowEnd = Infinity;
          sb.changeType('audio/aac');
          sb.timestampOffset = 3;
          await add(aac(3));
          log.push(sb.mode, show());
          document.title = log.join('|');
        });
        a.src = URL.createObjectURL(ms);
        </script>",
    );
    for _ in 0..300 {
        if t.host.titles.last().is_some_and(|s| s.matches('|').count() >= 8) {
            break;
        }
        t.serve();
        t.tick(10);
    }
    let want = [
        "true,true,false,false",
        "sequence",
        "TypeError",
        "0-0.24 0.24",
        "0-0.36 0.36",
        "0-0.36,1-1.24 1.24",
        "0-0.36,1-1.24,2-2.096 2.24",
        "sequence",
        "0-0.36,1-1.24,2-2.096,3-3.064 3.064",
    ];
    assert_eq!(t.host.titles.last().map(String::as_str), Some(want.join("|").as_str()));
}
