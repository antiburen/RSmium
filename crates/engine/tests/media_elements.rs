//! Lo que usan las paginas con video, en el motor con el reproductor del anfitrion de pruebas:
//! pistas de texto y `<track>`, `requestVideoFrameCallback`, `preservesPitch`, `srcObject` y
//! `navigator.mediaSession` con las teclas multimedia.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_engine::host::{InputEvent, Key, Modifiers, RequestMode};
use rsm_media::element::Command;

const PAGE: &str = "https://example.test/dir/";

fn bx(kind: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut v = ((body.len() + 8) as u32).to_be_bytes().to_vec();
    v.extend_from_slice(kind);
    v.extend_from_slice(body);
    v
}

/// Un MP4 de diez segundos con una pista de video H.264 de 320x180: solo sus cabeceras, que es
/// lo que lee el reproductor de pruebas.
fn clip() -> Vec<u8> {
    let full = |rest: &[u8]| [&[0u8; 4][..], rest].concat();
    let avcc = bx(b"avcC", &[1, 0x64, 0, 0x28, 0xFF, 0xE1, 0, 3, 0x67, 1, 2, 1, 0, 2, 0x68, 3]);
    let avc1 = bx(b"avc1", &[&[0; 24][..], &320u16.to_be_bytes(), &180u16.to_be_bytes(), &[0; 50], &avcc].concat());
    let tkhd = bx(b"tkhd", &full(&[&[0; 8][..], &1u32.to_be_bytes(), &[0; 68]].concat()));
    let mdhd = bx(b"mdhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &[0; 4], &[0x55, 0xC4, 0, 0]].concat()));
    let hdlr = bx(b"hdlr", &full(&[&[0; 4][..], b"vide", &[0; 13]].concat()));
    let stsd = bx(b"stsd", &full(&[&1u32.to_be_bytes()[..], &avc1].concat()));
    let minf = bx(b"minf", &bx(b"stbl", &stsd));
    let trak = bx(b"trak", &[tkhd, bx(b"mdia", &[mdhd, hdlr, minf].concat())].concat());
    let mvhd = bx(b"mvhd", &full(&[&[0; 8][..], &1000u32.to_be_bytes(), &10_000u32.to_be_bytes(), &[0; 80]].concat()));
    let trex = bx(b"trex", &full(&[1u32.to_be_bytes(), 1u32.to_be_bytes(), 1000u32.to_be_bytes(), 0u32.to_be_bytes(), 0u32.to_be_bytes()].concat()));
    let moov = bx(b"moov", &[mvhd, trak, bx(b"mvex", &trex)].concat());
    [bx(b"ftyp", b"iso6\0\0\0\0"), moov].concat()
}

fn page(body: &str) -> Test {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.load(&format!("<!DOCTYPE html><style>body{{margin:0}} video{{width:640px;height:360px}}</style><body>{body}"));
    t
}

/// Sirve red y medios y deja pasar el tiempo de 50 en 50 ms hasta que `done`.
fn run(t: &mut Test, what: &str, done: impl Fn(&Test) -> bool) {
    for _ in 0..600 {
        if done(t) {
            return;
        }
        t.serve();
        t.pump_media();
        t.tick(50);
        t.paint();
    }
    panic!("no llego: {what}; titulos {:?}; consola {:?}", t.host.titles, t.host.console);
}

fn titled(t: &Test, start: &str) -> bool {
    t.host.titles.last().is_some_and(|s| s.starts_with(start))
}

fn title(t: &Test) -> String {
    t.host.titles.last().cloned().unwrap_or_default()
}

/// El `load` de la ventana lo suelta un medio que no contesta a los 3 s, con su `stalled` antes.
#[test]
fn a_silent_media_resource_delays_load_until_it_stalls() {
    let mut t = Test::scripted();
    t.host.stalled.push("https://example.test/dir/v.mp4".into());
    t.load_pending(
        "<!DOCTYPE html><body><script>var seen = []; onload = () => seen.push('load')</script>\
         <video src=v.mp4 onstalled=\"seen.push('stalled')\"></video>",
    );
    assert_eq!(t.js("document.readyState + ' ' + seen"), "interactive ");
    t.tick(2900);
    assert_eq!(t.js("document.readyState"), "interactive");
    for _ in 0..3 {
        t.tick(100);
    }
    assert_eq!(t.js("document.readyState + ' ' + seen"), "complete stalled,load");
}

/// Las entradas entran y salen con sus eventos al avanzar el video, `pauseOnExit` lo para y lo
/// activo se pinta sobre la imagen.
#[test]
fn cues_become_active_as_the_video_plays() {
    let mut t = page(
        "<video muted></video><script>
        const v = document.querySelector('video'), log = [];
        const track = v.addTextTrack('subtitles', 'Uno', 'es');
        const one = new VTTCue(0.5, 3, 'uno'), two = new VTTCue(1, 1.5, 'dos');
        one.id = 'primera';
        for (const [c, n] of [[one, '1'], [two, '2']]) { c.onenter = () => log.push('entra' + n); c.onexit = () => log.push('sale' + n); }
        two.pauseOnExit = true;
        track.addCue(two); track.addCue(one);
        track.oncuechange = () => log.push('cambio ' + Array.from({ length: track.activeCues.length }, (_, i) => track.activeCues[i].text).join('+'));
        const before = [track.mode, track.cues.length, track.cues[0].text, track.cues.getCueById('primera') === one, track.cues.getCueById(''), one.track === track, v.textTracks[0] === track, v.textTracks.length].join();
        track.mode = 'showing';
        v.onpause = () => { document.title = [before, log.join(), v.currentTime >= 1.5 && v.currentTime < 2.5].join('|'); };
        v.src = 'v.mp4'; v.play();
        </script>",
    );
    run(&mut t, "pausa al salir", |t| titled(t, "hidden"));
    assert_eq!(title(&t), "hidden,2,uno,true,,true,true,1|entra1,cambio uno,entra2,cambio uno+dos,sale2,cambio uno|true");
    // Parado dentro de `uno`: sus letras y su fondo se pintan en la parte baja del video.
    let cue_boxes = |t: &mut Test| t.paint().items.iter().filter_map(|i| i.bounds()).filter(|b| b.y >= 300.0 && b.x > 200.0 && b.x < 440.0).count();
    let shown = cue_boxes(&mut t);
    assert!(shown >= 2, "{shown}");
    assert_eq!(t.js("document.querySelector('video').textTracks[0].mode = 'hidden'"), "hidden");
    t.tick(50);
    assert_eq!(cue_boxes(&mut t), 0);
    assert_eq!(t.js("const k = document.querySelector('video').textTracks[0]; k.activeCues.length"), "1");
    assert_eq!(t.js("k.mode = 'disabled'; String(k.cues) + String(k.activeCues)"), "nullnull");
}

/// Los miembros de `VTTCue` y sus errores, `getCueAsHTML` como Chrome, `removeCue` y el orden.
#[test]
fn vtt_cue_members() {
    let mut t = page("<video></video>");
    assert_eq!(
        t.js("const c = new VTTCue(1, Infinity, 'x'); [c.id, c.startTime, c.endTime, c.pauseOnExit, c.vertical, c.snapToLines, c.line, c.position, c.size, c.align, c.track, Object.prototype.toString.call(c), c instanceof TextTrackCue]"),
        ",1,Infinity,false,,true,auto,auto,100,center,,[object VTTCue],true"
    );
    assert_eq!(
        t.js("const errors = []; for (const f of [() => new VTTCue(NaN, 1, ''), () => new VTTCue(0, NaN, ''), () => new TextTrackCue(), () => c.size = 101, () => c.position = -1, () => c.line = 'x']) { try { f(); errors.push('no'); } catch (e) { errors.push(e.name); } } errors.join()"),
        "TypeError,TypeError,TypeError,IndexSizeError,IndexSizeError,TypeError"
    );
    assert_eq!(
        t.js("c.line = -2; c.position = 10; c.vertical = 'no'; c.align = 'nada'; c.vertical = 'rl'; [c.line, c.position, c.vertical, c.align]"),
        "-2,10,rl,center"
    );
    assert_eq!(
        t.js("c.text = '<v Ana>hola <i>y</i> <c.a.b>z</c><00:01.500>'; const d = document.createElement('div'); d.append(c.getCueAsHTML()); d.innerHTML"),
        "<span title=\"Ana\">hola <i>y</i> <span class=\"a b\">z</span><?timestamp 00:00:01.500?></span>"
    );
    // Solo una entrada sin texto da un nodo vacio; una que no deja nada al leerla, ninguno.
    assert_eq!(t.js("['', '<0'].map(x => { c.text = x; return c.getCueAsHTML().childNodes.length; }).join()"), "1,0");
    assert_eq!(
        t.js("const k = document.querySelector('video').addTextTrack('captions'), other = document.querySelector('video').addTextTrack('captions');
              const late = new VTTCue(2, 3, 'late'), long = new VTTCue(1, 9, 'long'), short = new VTTCue(1, 2, 'short');
              k.addCue(late); k.addCue(short); k.addCue(long);
              const names = () => Array.from(k.cues, x => x.text).join(); const out = [names()];
              late.startTime = 0; out.push(names());
              other.addCue(late); out.push(names(), other.cues.length, late.track === other);
              try { k.removeCue(late); } catch (e) { out.push(e.name); }
              k.removeCue(long); out.push(names(), long.track, k.cues === k.cues, [...k.cues].length, [...document.querySelector('video').textTracks].length);
              out.join('|')"),
        "long,short,late|late,long,short|long,short|1|true|NotFoundError|short||true|1|2"
    );
}

/// Un `<track default>` carga y avisa; uno que falta, falla. Sin `crossorigin` en el video se
/// piden en modo `same-origin`, que el navegador hace cumplir.
#[test]
fn track_elements_load_their_file() {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.resource(&format!("{PAGE}s.vtt"), "text/vtt", "WEBVTT\n\nuno\n00:00.200 --> 00:05.000 align:start\nhola\n\n00:06.000 --> 00:07.000\nluego\n");
    t.load(
        "<!DOCTYPE html><body><video muted src=v.mp4><track id=a default src=s.vtt label=Es srclang=es><track id=b src=no.vtt></video><script>
        const [a, b] = document.querySelectorAll('track'), log = [];
        const report = () => { if (log.length === 2) document.title = log.sort().join('|'); };
        a.onload = () => { const k = a.track; log.push(['a', a.readyState, k.mode, k.kind, k.label, k.language, k.id, k.cues.length, k.cues[0].id, k.cues[0].align, k.cues[1].startTime].join()); report(); };
        b.onerror = () => { log.push('b,' + b.readyState); report(); };
        b.track.mode = 'hidden';
        </script>",
    );
    run(&mut t, "los dos avisos", |t| titled(t, "a,"));
    assert_eq!(title(&t), "a,2,showing,subtitles,Es,es,a,2,uno,start,6|b,3");
    let modes: Vec<RequestMode> = t.host.requests.iter().filter(|r| r.1.url.ends_with(".vtt")).map(|r| r.1.mode).collect();
    assert_eq!(modes, [RequestMode::SameOrigin; 2]);
}

/// Un `<track default>` carga aunque el video no este en el documento; al cambiar su `src` las
/// entradas del archivo anterior dejan de estar en el acto y llegan las del nuevo.
#[test]
fn tracks_of_detached_videos_load_and_reload() {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}a.vtt"), "text/vtt", "WEBVTT\n\n00:00.000 --> 00:01.000\nuno\n\n00:01.000 --> 00:02.000\ndos\n");
    t.resource(&format!("{PAGE}b.vtt"), "text/vtt", "WEBVTT\n\n00:00.000 --> 00:01.000\n");
    t.load(
        "<!DOCTYPE html><body><script>
        const v = document.createElement('video'), k = document.createElement('track'), log = [];
        k.default = true; k.src = 'a.vtt';
        v.textTracks.onaddtrack = e => log.push('evento ' + (e instanceof TrackEvent) + ' ' + (e.track.kind));
        v.addTextTrack('chapters');
        k.onload = () => {
          const cues = k.track.cues; log.push(cues.length);
          if (k.src.endsWith('a.vtt')) { k.src = 'b.vtt'; log.push(cues.length); return; }
          log.push(cues[0].getCueAsHTML().childNodes.length, new TrackEvent('x').track);
          document.title = 'fin|' + log.join('|');
        };
        v.appendChild(k);
        </script>",
    );
    run(&mut t, "los dos archivos", |t| titled(t, "fin"));
    // Como Chrome: el `<track>` que mete un script tambien avisa con `addtrack`.
    assert_eq!(title(&t), "fin|evento true chapters|evento true subtitles|2|0|1|1|");
}

/// `requestVideoFrameCallback` corre con el siguiente fotograma, una vez, y se puede cancelar.
#[test]
fn video_frame_callbacks_follow_the_frames() {
    let mut t = Test::scripted();
    t.host.players.frames = true;
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.load(
        "<!DOCTYPE html><body><video muted></video><script>
        const v = document.querySelector('video'), log = [], seen = [];
        v.cancelVideoFrameCallback(v.requestVideoFrameCallback(() => log.push('cancelado')));
        const each = (now, m) => {
          seen.push(m.presentedFrames);
          log.push([typeof now, m.presentationTime === now, m.width, m.height, m.mediaTime >= 0].join());
          if (seen.length < 3) v.requestVideoFrameCallback(each);
          else document.title = 'fin|' + log.join('|') + '|' + (seen[0] < seen[1] && seen[1] < seen[2]);
        };
        // Desde un aviso se cancela otro del mismo fotograma; y sin verse tambien llegan.
        let second;
        v.requestVideoFrameCallback(() => v.cancelVideoFrameCallback(second));
        second = v.requestVideoFrameCallback(() => log.push('cancelado'));
        v.style.display = 'none';
        v.requestVideoFrameCallback(each);
        v.src = 'v.mp4'; v.play();
        </script>",
    );
    run(&mut t, "tres fotogramas", |t| titled(t, "fin"));
    let one = "number,true,320,180,true";
    assert_eq!(title(&t), format!("fin|{one}|{one}|{one}|true"));
}

fn commands(t: &Test) -> Vec<Command> {
    t.host.media_calls.iter().filter_map(|c| if let common::player::Call::Command { command, .. } = c { Some(*command) } else { None }).collect()
}

/// `preservesPitch` llega al reproductor (tambien al que se abre despues) y `srcObject`, como en
/// Chrome, no admite un `MediaSource`.
#[test]
fn preserves_pitch_and_src_object() {
    let mut t = page("<video muted></video>");
    assert_eq!(t.js("const v = document.querySelector('video'); [v.preservesPitch, v.srcObject, 'webkitPreservesPitch' in v]"), "true,,false");
    assert_eq!(t.js("v.preservesPitch = 0; v.src = 'v.mp4'; v.preservesPitch"), "false");
    t.tick(10);
    assert!(commands(&t).contains(&Command::PreservesPitch(false)), "{:?}", commands(&t));
    run(&mut t, "abierto", |t| t.host.media_calls.is_empty());
    assert_eq!(t.js("v.preservesPitch = true; 'ok'"), "ok");
    t.tick(10);
    assert_eq!(commands(&t), [Command::PreservesPitch(true)]);
    assert_eq!(t.js("try { v.srcObject = new MediaSource(); 'no' } catch (e) { e.name + ' ' + e.message.includes('MediaSourceHandle') }"), "TypeError true");
    // Poner `null` vuelve a cargar, como `load()`.
    assert_eq!(t.js("v.onemptied = () => document.title = 'vaciado'; v.srcObject = null; 'ok'"), "ok");
    run(&mut t, "emptied", |t| titled(t, "vaciado"));
}

/// `navigator.mediaSession` y sus datos, con las comprobaciones de Chrome.
#[test]
fn media_session_members() {
    let mut t = page("");
    assert_eq!(
        t.js("const s = navigator.mediaSession; [s === navigator.mediaSession, s.metadata, s.playbackState, (s.playbackState = 'x', s.playbackState), (s.playbackState = 'playing', s.playbackState)]"),
        "true,,none,none,playing"
    );
    assert_eq!(
        t.js("const m = new MediaMetadata({ title: 't', album: 'a', artwork: [{ src: 'i.png', sizes: '96x96' }], chapterInfo: [{ title: 'c', startTime: 2 }] });
              s.metadata = m;
              [s.metadata === m, m.title, m.artist, m.album, JSON.stringify(m.artwork), Object.isFrozen(m.artwork), Object.isFrozen(m.artwork[0]), m.chapterInfo[0].title, m.chapterInfo[0].startTime, m.chapterInfo[0] instanceof ChapterInformation]"),
        "true,t,,a,[{\"sizes\":\"96x96\",\"src\":\"https://example.test/dir/i.png\",\"type\":\"\"}],true,true,c,2,true"
    );
    assert_eq!(
        t.js("const errors = []; for (const f of [() => new MediaMetadata({ artwork: [{}] }), () => new MediaMetadata('x'), () => s.metadata = {}, () => s.setActionHandler('foo', null), () => s.setActionHandler('play', 3), () => s.setPositionState({ position: 1 }), () => s.setPositionState({ duration: -1 }), () => s.setPositionState({ duration: 1, position: 2 }), () => s.setPositionState({ duration: 1, playbackRate: 0 })]) { try { f(); errors.push('no'); } catch (e) { errors.push(e.name); } } errors.join()"),
        ["TypeError"; 9].join(",")
    );
    assert_eq!(t.js("[s.setPositionState(), s.setPositionState({ duration: Infinity }), s.setActionHandler('seekto', null), s.setCameraActive(true) instanceof Promise, m.title = 'u', m.title]"), ",,,true,u,u");
}

/// La tecla de reproducir y pausar llama a lo que puso la pagina; sin nada puesto, para y
/// reanuda el video.
#[test]
fn hardware_media_keys() {
    let mut t = page(
        "<video muted></video><script>const v = document.querySelector('video'); v.src = 'v.mp4'; v.play().then(() => document.title = 'sonando');</script>",
    );
    run(&mut t, "reproduciendo", |t| titled(t, "sonando"));
    let key = |t: &mut Test, vk: u16| {
        t.input(InputEvent::KeyDown { key: Key::Other, vk, mods: Modifiers::default() });
        t.input(InputEvent::KeyUp { key: Key::Other, vk, mods: Modifiers::default() });
        t.tick(50);
    };
    key(&mut t, 0xB3);
    assert_eq!(t.js("v.paused"), "true");
    key(&mut t, 0xB3);
    assert_eq!(t.js("v.paused"), "false");
    t.js("const asked = []; for (const a of ['play', 'pause', 'nexttrack', 'previoustrack', 'stop']) navigator.mediaSession.setActionHandler(a, d => asked.push(d.action));");
    for vk in [0xB3, 0xB0, 0xB1, 0xB2] {
        key(&mut t, vk);
    }
    t.tick(50);
    assert_eq!(t.js("[asked.join(), v.paused]"), "pause,nexttrack,previoustrack,stop,false");
}

/// El menu de subtitulos de los controles se maneja entero con el teclado: C lo abre, las flechas
/// senalan una fila, Intro o Espacio la eligen y Tab lo cierra sin elegir.
#[test]
fn the_captions_menu_works_from_the_keyboard() {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.load(
        "<!DOCTYPE html><body style=margin:0><video controls muted src=v.mp4 width=320 height=180></video><script>
        const v = document.querySelector('video');
        v.addTextTrack('captions', 'uno'); v.addTextTrack('captions', 'dos');
        v.volume = 0.5; v.onloadeddata = () => { v.focus(); document.title = 'listo'; };
        </script>",
    );
    run(&mut t, "el video", |t| titled(t, "listo"));
    let press = |t: &mut Test, key: Key, vk: u16| {
        t.input(InputEvent::KeyDown { key, vk, mods: Modifiers::default() });
        t.input(InputEvent::KeyUp { key, vk, mods: Modifiers::default() });
        t.tick(10);
    };
    let marked = |t: &mut Test| has_fill(&t.paint(), rsm_gfx::Color::rgba(88, 88, 88, 245));
    let modes = |t: &mut Test| t.js("[...v.textTracks].map(k => k.mode).join()");
    let c = u16::from(b'C');
    // Las pistas llegan a los controles en la vuelta siguiente; antes, C no hace nada.
    let open = (0..200).any(|_| {
        press(&mut t, Key::Other, c);
        marked(&mut t)
    });
    assert!(open, "C abre el menu");
    // Se abre senalando «Desactivados»; dos abajo es la segunda pista y mas alla no hay nada.
    for _ in 0..3 {
        press(&mut t, Key::Down, 0);
    }
    press(&mut t, Key::Enter, 0);
    assert_eq!(modes(&mut t), "hidden,showing");
    assert!(!marked(&mut t), "elegir cierra el menu");
    // Vuelve a abrirse sobre la que se ve.
    press(&mut t, Key::Other, c);
    press(&mut t, Key::Up, 0);
    press(&mut t, Key::Space, 0);
    assert_eq!(modes(&mut t), "showing,disabled");
    press(&mut t, Key::Other, c);
    press(&mut t, Key::Home, 0);
    press(&mut t, Key::Enter, 0);
    assert_eq!(modes(&mut t), "disabled,disabled");
    // Con el menu abierto las flechas no tocan el volumen; Tab lo cierra sin elegir nada.
    press(&mut t, Key::Other, c);
    press(&mut t, Key::End, 0);
    assert_eq!(t.js("v.volume"), "0.5");
    press(&mut t, Key::Tab, 0);
    assert!(!marked(&mut t));
    assert_eq!(modes(&mut t), "disabled,disabled");
}

/// Lo que un script pide al anfitrion desde la promesa de `fetch` (llega con la cabecera) sale en
/// el acto: con un cuerpo que no acaba no habra otro aviso, y el medio se quedaba sin abrir y sin
/// `error`.
#[test]
fn media_set_from_a_response_opens_before_the_body_ends() {
    for part in ["head", "body"] {
        let mut t = Test::scripted();
        t.load(&format!(
            "<!DOCTYPE html><body><script>
            const open = () => {{ new Audio().src = 'a.mp3'; }};
            setTimeout(() => fetch('sin-fin').then(r => '{part}' === 'head' ? open() : r.body.getReader().read().then(open)), 1);
            </script>"
        ));
        t.tick(10);
        let (id, req) = t.host.requests.iter().find(|r| r.1.url.ends_with("sin-fin")).expect("pedido").clone();
        t.page.fetch_response(&mut t.host, id, &head(&req.url, "text/plain"));
        if part == "body" {
            t.page.fetch_data(&mut t.host, id, b"algo");
        }
        let opened = |c: &common::player::Call| matches!(c, common::player::Call::Open { url, .. } if url.ends_with("a.mp3"));
        assert!(t.host.media_calls.iter().any(opened), "{part}: {} llamadas", t.host.media_calls.len());
    }
}

/// Quitar un `<track>` de su video avisa con `removetrack`, quita la pista de la lista y deja sus
/// entradas de estar activas; al volver a ponerlo avisa otra vez con `addtrack`.
#[test]
fn removing_a_track_fires_removetrack() {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.resource(&format!("{PAGE}s.vtt"), "text/vtt", "WEBVTT\n\n00:00.000 --> 00:09.000\nhola\n");
    t.load(
        "<!DOCTYPE html><body><video muted src=v.mp4><track default src=s.vtt></video><script>
        const v = document.querySelector('video'), k = v.querySelector('track'), list = v.textTracks, log = [];
        const seen = e => log.push(e.type + ' ' + (e instanceof TrackEvent) + ' ' + (e.track === k.track));
        list.onremovetrack = list.onaddtrack = seen;
        k.track.oncuechange = () => {
          if (document.title || !k.track.activeCues.length) return;
          const cues = k.track.activeCues;
          k.remove();
          log.push(list.length, cues.length, k.track.mode);
          setTimeout(() => {
            document.body.appendChild(v).appendChild(k);
            setTimeout(() => { document.title = 'fin|' + log.join('|') + '|' + list.length; }, 0);
          }, 0);
        };
        </script>",
    );
    run(&mut t, "los avisos", |t| titled(t, "fin"));
    assert_eq!(title(&t), "fin|addtrack true true|0|0|showing|removetrack true true|addtrack true true|1");
}

/// Las letras de un subtitulo con marcas de tiempo se pintan segun `::cue(:past)` y
/// `::cue(:future)`, y cambian al pasar por la marca.
#[test]
fn cue_timestamps_drive_past_and_future() {
    let mut t = Test::scripted();
    t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
    t.resource(&format!("{PAGE}s.vtt"), "text/vtt", "WEBVTT\n\n00:00.000 --> 00:09.000\n<c>uno</c> <00:00.500><c>dos</c>\n");
    t.load(
        "<!DOCTYPE html><style>body{margin:0} video{width:640px;height:360px}
        video::cue(c:past){color:rgb(1,2,3)} video::cue(c:future){color:rgb(4,5,6)}</style>
        <body><video muted preload=auto src=v.mp4><track default src=s.vtt></video><script>
        const v = document.querySelector('video');
        </script>",
    );
    let inks = |t: &mut Test| -> (bool, bool) {
        let list = t.paint();
        let has = |c| list.items.iter().any(|i| matches!(i, rsm_gfx::Item::Glyphs { color, .. } if *color == c));
        (has(rsm_gfx::Color::rgb(1, 2, 3)), has(rsm_gfx::Color::rgb(4, 5, 6)))
    };
    let at = |t: &mut Test, seconds: &str, want: (bool, bool)| {
        t.js(&format!("v.currentTime = {seconds}"));
        let ok = (0..600).any(|_| {
            t.serve();
            t.pump_media();
            t.tick(10);
            inks(t) == want
        });
        assert!(ok, "en {seconds} s: (pasado, futuro) = {:?}", inks(t));
    };
    // Antes de la marca, «dos» esta por llegar; despues, «uno» ya paso.
    at(&mut t, "0.2", (false, true));
    at(&mut t, "0.8", (true, false));
    at(&mut t, "0.3", (false, true));
}

/// Un `<video>` suelto con algo en marcha no se recoge aunque ningun script lo recuerde, como en
/// Chrome: cargando y sonando, con sus oyentes. Cuando ya no le queda nada (acabo, fallo, en
/// pausa o sin recurso) se recoge.
#[test]
fn detached_media_is_kept_only_while_it_has_something_going_on() {
    // Lo que se le hace, lo que ha de llegar a verse y si despues se recoge.
    let cases = [
        ("sonando", "v.muted = true; v.src = 'v.mp4'; v.play();", "playing", true),
        ("cargando", "v.src = 'v.mp4';", "loadeddata", true),
        ("sin respuesta", "v.src = 'mudo.mp4';", "loadstart", false),
        ("sin respuesta, con play", "v.muted = true; v.src = 'mudo.mp4'; v.play(); v.pause(); v.play();", "play", false),
        ("fallido", "v.src = 'no.mp4';", "error", true),
        ("sin recurso", "v.src = 'mudo.mp4'; v.removeAttribute('src'); v.load();", "emptied", true),
        ("sin preload", "v.preload = 'none'; v.src = 'v.mp4';", "suspend", true),
        ("con MediaSource", "const m = new MediaSource(); m.onsourceopen = () => log.push('sourceopen'); v.src = URL.createObjectURL(m);", "sourceopen", true),
    ];
    for (name, setup, expected, collected) in cases {
        let mut t = Test::scripted();
        t.resource(&format!("{PAGE}v.mp4"), "video/mp4", clip());
        t.host.stalled.push(format!("{PAGE}mudo.mp4"));
        t.load(&format!(
            "<!DOCTYPE html><body><script>var log = [], weak;
            setTimeout(() => {{
                const v = document.createElement('video');
                weak = new WeakRef(v);
                for (const n of ['loadstart', 'loadeddata', 'play', 'playing', 'pause', 'ended', 'error', 'emptied', 'suspend'])
                    v.addEventListener(n, () => log.push(n));
                {setup}
            }}, 1);</script>"
        ));
        for _ in 0..40 {
            t.serve();
            t.pump_media();
            t.tick(50);
            t.paint();
            t.page.collect_garbage();
        }
        assert!(t.js("log.join()").split(',').any(|e| e == expected), "{name}: {}", t.js("log.join()"));
        // Lo que suena se deja acabar.
        if name == "sonando" {
            assert_eq!(t.js("weak.deref() !== undefined"), "true", "{name}: {}", t.js("log.join()"));
            for _ in 0..80 {
                t.pump_media();
                t.tick(200);
                t.page.collect_garbage();
            }
            assert!(t.js("log.join()").ends_with("pause,ended"), "{}", t.js("log.join()"));
        }
        for _ in 0..4 {
            t.pump_media();
            t.tick(50);
            t.page.collect_garbage();
        }
        assert_eq!(t.js("weak.deref() === undefined"), collected.to_string(), "{name}: {}", t.js("log.join()"));
    }
}

/// El recurso se elige al acabar el script: hasta entonces, por mucha basura que haga la misma
/// tarea (y con ella recolecciones), el elemento suelto sigue ahi.
#[test]
fn media_dropped_in_a_busy_task_still_loads() {
    let mut t = page(
        "<script>var log = [];
        function make() {
            const v = document.createElement('video');
            v.onloadeddata = () => log.push('video');
            v.src = 'v.mp4';
            const a = new Audio();
            a.onloadeddata = () => log.push('audio');
            a.src = 'v.mp4?audio';
        }
        setTimeout(() => { make(); for (let i = 0; i < 500000; i++) ({ i, b: [i] }); }, 1);</script>",
    );
    t.resource(&format!("{PAGE}v.mp4?audio"), "video/mp4", clip());
    run(&mut t, "cargan los dos", |t| t.host.media_calls.iter().filter(|c| matches!(c, common::player::Call::Open { .. })).count() == 2);
    for _ in 0..10 {
        t.serve();
        t.pump_media();
        t.tick(50);
    }
    assert_eq!(t.js("log.sort().join()"), "audio,video");
}

/// Irse del documento cierra tambien lo que solo sujetaba el navegador.
#[test]
fn leaving_the_document_closes_the_media_only_the_browser_held() {
    let mut t =
        page("<script>setTimeout(() => { const v = document.createElement('video'); v.muted = true; v.loop = true; v.src = 'v.mp4'; v.play(); }, 1)</script>");
    let count = |t: &Test, open: bool| {
        t.host
            .media_calls
            .iter()
            .filter(|c| if open { matches!(c, common::player::Call::Open { .. }) } else { matches!(c, common::player::Call::Close { .. }) })
            .count()
    };
    run(&mut t, "abre", |t| count(t, true) == 1);
    for _ in 0..80 {
        t.pump_media();
        t.tick(200);
        t.page.collect_garbage();
    }
    assert_eq!(count(&t, false), 0);
    t.page.unload_document(&mut t.host);
    assert_eq!(count(&t, false), 1);
}
