//! Web Audio desde los scripts, comparado con Chrome 159 (Windows): forma de las interfaces,
//! errores, politica de reproduccion automatica, `OfflineAudioContext` (determinista y con los
//! eventos en el orden de Chrome) y `decodeAudioData`. Nada suena: la salida es un sumidero nulo
//! que solo cuenta muestras.

mod common;
use common::*;
use rsm_webapi::*;

/// Ejecuta tareas (adelantando el reloj del `Host` hasta el siguiente temporizador) hasta que
/// `done` (JS) sea cierto. Sin plazos de reloj: un tope de vueltas.
fn run_until(w: &mut Window, sh: &Shared, done: &str) {
    for _ in 0..100_000 {
        if js(w, done) == "true" {
            return;
        }
        if w.run_tasks(100) == 0 {
            match w.next_wakeup() {
                Some(t) if t > sh.now.get() => sh.now.set(t),
                Some(_) => {}
                None => panic!("nada pendiente y no se cumplio {done}"),
            }
        }
    }
    panic!("no se cumplio {done}");
}

fn click(w: &mut Window) {
    let root = w.document().root();
    let ev = TrustedEvent::Mouse { kind: "click".into(), data: MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() } };
    w.dispatch_event(Some(root), ev);
}

/// Lo que da Chrome 159 en Windows con `audio_casos.js` (sin activacion del usuario).
const CHROME: &str = "\
ctx 48000 0.01 0 suspended 0 2 2 explicit 1 0 -1 128
proto true true [object AudioContext] [object GainNode] [object AudioParam] function 0 1 1 2 3 1
ilegal TypeError TypeError TypeError TypeError
gain 1 1 -3.4028234663852886e+38 3.4028234663852886e+38 a-rate 2 max speakers 1 1 true
osc sine 440 24000 153600 InvalidStateError sine
conexion true true undefined IndexSizeError IndexSizeError TypeError InvalidAccessError ok
errores NotSupportedError NotSupportedError NotSupportedError NotSupportedError NotSupportedError IndexSizeError InvalidStateError InvalidStateError IndexSizeError IndexSizeError RangeError RangeError TypeError NotSupportedError NotSupportedError NotSupportedError
analyser 2048 1024 -100 -30 0.8 IndexSizeError IndexSizeError TypeError
buffer 100 0.0045351473922902496 22050 2 0,0.5,0,0 1 IndexSizeError
buffer2 1 8000 TypeError
nodos -24 30 12 0.003 0.25 0 k-rate InvalidStateError lowpass 350 1 1541.273681640625 equalpower inverse 1 10000 360 1 null none 6 3 true 2048 5 clamped-max
fuente null false k-rate InvalidStateError InvalidStateError InvalidStateError
respuesta 1.049283,0.131185,0.000892 -0.270434,-2.800546,-3.114964 InvalidAccessError
estado suspended closed InvalidStateError InvalidStateError
offline suspended 4410 44100 0
render closed 1807.027582 892.661276 -0.19565 -0.081041 0.249999 0.249999 0 state:running,suspendido:suspended:0.052244897959183675,state:running,state:running,ended,complete:true:4410,state:closed
repetir ok InvalidStateError
decodificar 0 16000 2 4 1 -0.5 ok4 EncodingError TypeError";

#[test]
fn matches_chrome() {
    let (mut w, sh) = window();
    js(&mut w, include_str!("audio_casos.js"));
    js(&mut w, "var fin = null; casos().then(t => { fin = t; }, e => { fin = 'excepcion ' + e + ' ' + e.stack; }); 0");
    run_until(&mut w, &sh, "fin !== null");
    let got = js(&mut w, "fin");
    let (mut bad, mut lines) = (Vec::new(), got.lines());
    for want in CHROME.lines() {
        let have = lines.next().unwrap_or("(falta)");
        // Lo que depende del proceso de la senal (rsm-webaudio, con sus propias tolerancias frente
        // a Chrome): se comparan los numeros con margen; el resto, exacto.
        if have != want && !close_enough(have, want) {
            bad.push(format!("Chrome: {want}\nnuestro: {have}"));
        }
    }
    assert!(bad.is_empty(), "distinto de Chrome:\n{}", bad.join("\n\n"));
    // Sin activacion: ni una salida abierta, y el aviso de Chrome en la consola.
    assert!(sh.audio.borrow().is_empty(), "{:?}", sh.audio.borrow());
    assert!(sh.console.borrow().iter().any(|c| c.1.contains("The AudioContext was not allowed to start")));
}

/// Mismas palabras y numeros a 1e-3 relativo (o 1e-4 absoluto).
fn close_enough(have: &str, want: &str) -> bool {
    let split = |s: &str| s.split([' ', ',']).map(str::to_owned).collect::<Vec<_>>();
    let (h, w) = (split(have), split(want));
    h.len() == w.len()
        && h.iter().zip(&w).all(|(a, b)| {
            a == b
                || match (a.parse::<f64>(), b.parse::<f64>()) {
                    (Ok(x), Ok(y)) => (x - y).abs() <= 1e-4 || (x - y).abs() <= 1e-3 * y.abs(),
                    _ => false,
                }
        })
}

#[test]
fn offline_rendering_is_deterministic() {
    // La misma huella (la de los detectores: triangulo de 10 kHz por un compresor) en dos ventanas.
    let page = "var fin = null; (async () => {
        const c = new OfflineAudioContext(1, 4410, 44100), o = c.createOscillator(), k = c.createDynamicsCompressor();
        o.type = 'triangle'; o.frequency.value = 10000; o.connect(k).connect(c.destination); o.start(0);
        const b = await c.startRendering(), d = b.getChannelData(0);
        let s = 0; for (const x of d) s += Math.abs(x);
        fin = s + ':' + Array.from(d.subarray(1000, 1004)).join(',');
      })(); 0";
    let mut runs = Vec::new();
    for _ in 0..2 {
        let (mut w, sh) = window();
        js(&mut w, page);
        run_until(&mut w, &sh, "fin !== null");
        runs.push(js(&mut w, "fin"));
    }
    assert_eq!(runs[0], runs[1]);
    assert!(!runs[0].starts_with("0:"), "{}", runs[0]);
}

#[test]
fn autoplay_waits_for_a_user_gesture() {
    let (mut w, sh) = window();
    sh.audio_sink.set(true);
    js(
        &mut w,
        "var c = new AudioContext(), log = [], resumed = false;
         c.onstatechange = () => log.push(c.state);
         c.resume().then(() => { resumed = true; });
         const o = c.createOscillator(); o.connect(c.destination); o.start(); 0",
    );
    // Sin gesto: resume() queda pendiente, el estado no cambia y no se abre salida.
    sh.now.set(500.0);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "c.state + ':' + resumed + ':' + c.currentTime"), "suspended:false:0");
    assert!(sh.audio.borrow().is_empty());
    // Tras un clic, un resume() (en el gesto o despues) arranca y resuelve tambien el anterior.
    click(&mut w);
    js(&mut w, "c.resume(); 0");
    run_until(&mut w, &sh, "resumed && log.length > 0");
    assert_eq!(js(&mut w, "c.state + ':' + log.join()"), "running:running");
    assert_eq!(*sh.audio.borrow(), ["open:48000:2"]);
    // El reloj avanza con el del `Host` en cuantos de 128 tramas; lo calculado va a la salida (a
    // golpe de tareas del reloj, como en una pagina que no se queda bloqueada).
    let t0 = sh.now.get();
    for i in 1..=50 {
        sh.now.set(t0 + 20.0 * f64::from(i));
        w.run_tasks(100);
    }
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((0.99..=1.0).contains(&t) && (t * 48000.0 / 128.0).fract() == 0.0, "{t}");
    let frames = sh.audio_samples.get() / 2;
    assert!((47_000..=48_000 + 3 * 2400).contains(&frames), "{frames}");
    assert!(sh.audio_peak.get() > 0.9 && sh.audio_peak.get() <= 1.0, "el oscilador suena: {}", sh.audio_peak.get());
    // Un contexto nuevo con la activacion ya dada empieza en marcha.
    assert_eq!(js(&mut w, "new AudioContext().state"), "running");
    // suspend() para el reloj y la salida; close() la cierra.
    js(&mut w, "c.suspend(); 0");
    let at = js(&mut w, "c.currentTime");
    sh.now.set(sh.now.get() + 1000.0);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "c.currentTime"), at);
    js(&mut w, "c.close(); 0");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "c.state"), "closed");
    assert!(sh.audio.borrow().iter().any(|a| a == "pause:1:true") && sh.audio.borrow().iter().any(|a| a == "close:1"), "{:?}", sh.audio.borrow());
}

#[test]
fn ended_fires_on_a_running_context() {
    let (mut w, sh) = window();
    click(&mut w);
    js(
        &mut w,
        "var c = new AudioContext(), ended = false; const o = c.createOscillator();
         o.onended = () => { ended = true; }; o.connect(c.destination); o.start(); o.stop(0.2); 0",
    );
    run_until(&mut w, &sh, "ended");
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!(t >= 0.2, "{t}");
}

#[test]
fn hostile_input_stays_bounded() {
    let (mut w, sh) = window();
    // Por trozos, cada uno con su presupuesto de script: lo que se comprueba es el resultado.
    check(
        &mut w,
        "globalThis.c = new OfflineAudioContext(1, 128, 3000);
         throws(() => new OfflineAudioContext(1, 1 << 30, 44100), 'NotSupportedError');
         throws(() => new OfflineAudioContext(33, 10, 44100), 'NotSupportedError');
         throws(() => c.createBuffer(32, 1 << 24, 44100), 'RangeError');
         globalThis.g = c.createGain();
         for (let i = 0; i < 70000; i++) g.gain.setValueAtTime(i, i);
         g.gain.value = 1e300; eq(g.gain.value, 3.4028234663852886e38);",
    );
    check(
        &mut w,
        "const ws = c.createWaveShaper(); ws.curve = new Float32Array(1 << 20);
         const p = c.createPeriodicWave(new Float32Array(1 << 16), new Float32Array(1 << 16));
         const o = c.createOscillator(); o.setPeriodicWave(p); o.frequency.value = -1e9;
         o.connect(ws).connect(g).connect(c.destination); g.connect(g.gain); o.start();
         globalThis.made = 0; globalThis.full = null;",
    );
    for _ in 0..20 {
        check(&mut w, "if (full === null) try { for (let i = 0; i < 5000; i++) { c.createGain(); made++; } } catch (e) { full = e.name; }");
    }
    assert_eq!(js(&mut w, "full + ' ' + (made < 70000)"), "NotSupportedError true");
    js(&mut w, "globalThis.fin = null; c.startRendering().then(b => { fin = b.getChannelData(0).every(Number.isFinite); }); 0");
    run_until(&mut w, &sh, "fin !== null");
    assert_eq!(js(&mut w, "String(fin)"), "true");
}

/// Una tarea del reloj calcula como mucho `MAX_PUMP` de audio; un retraso hasta `MAX_CATCH_UP`
/// se recupera en las siguientes y uno mayor queda como hueco (el reloj no salta al futuro).
#[test]
fn realtime_work_per_task_is_bounded() {
    let (mut w, sh) = window();
    sh.audio_sink.set(true);
    click(&mut w);
    js(&mut w, "var c = new AudioContext(), o = c.createOscillator(); o.connect(c.destination); o.start(); 0");
    w.run_tasks(100);
    let before = sh.audio_samples.get() / 2;
    // La pagina estuvo parada un segundo: una sola tarea del reloj.
    sh.now.set(sh.now.get() + 1000.0);
    w.run_tasks(100);
    let frames = sh.audio_samples.get() / 2 - before;
    let cap = (rsm_webapi_audio::audio::MAX_PUMP * 48_000.0) as usize + 128;
    assert!(frames > 0 && frames <= cap, "{frames} tramas en una tarea (tope {cap})");
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!(t > 0.9, "un segundo de retraso se recupera: {t}");
    // Diez segundos: no se recuperan; el grafo sigue desde lo calculado.
    sh.now.set(sh.now.get() + 10_000.0);
    w.run_tasks(100);
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!(t < rsm_webapi_audio::audio::MAX_CATCH_UP, "{t}");
}

/// El calculo sin conexion va por trozos de `MAX_RENDER_CHUNK` como mucho, cada uno en su tarea.
#[test]
fn offline_rendering_goes_in_chunks() {
    let (mut w, sh) = window();
    let chunk = rsm_webapi_audio::audio::MAX_RENDER_CHUNK;
    js(&mut w, &format!("var c = new OfflineAudioContext(1, {}, 44100), done = false; c.startRendering().then(() => {{ done = true; }}); 0", 4 * chunk));
    let mut tasks = 0;
    let mut seen = 0.0f64;
    while js(&mut w, "done") != "true" {
        assert!(w.run_tasks(1) == 1 || w.next_wakeup().is_some(), "se quedo sin tareas");
        tasks += 1;
        let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
        assert!((t - seen) * 44100.0 <= chunk as f64 + 1.0, "{} tramas de una vez", (t - seen) * 44100.0);
        seen = t;
        assert!(tasks < 10_000);
        if let Some(t) = w.next_wakeup().filter(|t| *t > sh.now.get()) {
            sh.now.set(t);
        }
    }
    assert!(tasks >= 4, "{tasks} tareas");
}

#[test]
fn contexts_are_limited() {
    let (mut w, _) = window();
    let max = rsm_webapi_audio::audio::MAX_CONTEXTS;
    check(
        &mut w,
        &format!(
            "const keep = []; for (let i = 0; i < {max}; i++) keep.push(new OfflineAudioContext(1, 128, 44100));
             throws(() => new OfflineAudioContext(1, 128, 44100), 'NotSupportedError');
             throws(() => new AudioContext(), 'NotSupportedError'); globalThis.keep = keep;"
        ),
    );
}

/// `decodeAudioData`: frecuencias de la cabecera como las de `createBuffer`, el remuestreo por pasos
/// (varias tareas, ninguna larga) y siempre una respuesta, tambien sin memoria para el resultado.
#[test]
fn decode_is_bounded_and_always_settles() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "function wav(rate, frames, nch, bits) {
           const bps = bits / 8, data = frames * nch * bps, b = new ArrayBuffer(44 + data), v = new DataView(b);
           const s = (o, t) => { for (let i = 0; i < 4; i++) v.setUint8(o + i, t.charCodeAt(i)); };
           s(0, 'RIFF'); v.setUint32(4, 36 + data, true); s(8, 'WAVE'); s(12, 'fmt '); v.setUint32(16, 16, true);
           v.setUint16(20, 1, true); v.setUint16(22, nch, true); v.setUint32(24, rate, true);
           v.setUint32(28, rate * nch * bps, true); v.setUint16(32, nch * bps, true); v.setUint16(34, bits, true);
           s(36, 'data'); v.setUint32(40, data, true);
           return b;
         }
         var out = {};
         function dec(name, rate, ctxRate, frames, nch, bits) {
           out[name] = null;
           new OfflineAudioContext(1, 128, ctxRate).decodeAudioData(wav(rate, frames, nch, bits))
             .then(b => { out[name] = b.length + ':' + b.sampleRate; }, e => { out[name] = e.name; });
         }
         dec('1hz', 1, 48000, 300, 1, 16); dec('2999', 2999, 48000, 300, 1, 16); dec('3000', 3000, 48000, 300, 1, 16); 0",
    );
    run_until(&mut w, &sh, "out['1hz'] !== null && out['2999'] !== null && out['3000'] !== null");
    assert_eq!(js(&mut w, "out['1hz'] + ' ' + out['2999'] + ' ' + out['3000']"), "EncodingError EncodingError 4800:48000");
    // Mas muestras de las que admite una AudioBuffer: se rechaza (sin quedarse colgada).
    js(&mut w, "dec('enorme', 3000, 768000, 32784, 32, 8); 0");
    run_until(&mut w, &sh, "out['enorme'] !== null");
    assert_eq!(js(&mut w, "out['enorme']"), "EncodingError");
    // Un remuestreo grande va por pasos de trabajo acotado: varias tareas.
    js(&mut w, "dec('grande', 3000, 768000, 2000, 1, 16); 0");
    let mut tasks = 0;
    while js(&mut w, "out['grande'] === null") == "true" {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("algo pendiente");
            sh.now.set(t.max(sh.now.get()));
        }
        tasks += 1;
        assert!(tasks < 10_000);
    }
    assert_eq!(js(&mut w, "out['grande']"), "512000:768000");
    // 512 000 tramas de 33 muestras de entrada cada una, en pasos de `DECODE_STEP_WORK`.
    let steps = 512_000 * 33 / rsm_webapi_audio::audio::DECODE_STEP_WORK;
    assert!(steps >= 4 && tasks >= steps, "{tasks} tareas para {steps} pasos");
}

/// Memoria propia: la misma AudioBuffer en muchos nodos se comparte; lo que no cabe en
/// `MAX_NATIVE_BYTES` (lineas de retardo largas, convolvers) falla con NotSupportedError antes de
/// reservarlo.
#[test]
fn native_memory_is_shared_and_capped() {
    let (mut w, _) = window();
    let max = rsm_webapi_audio::audio::MAX_NATIVE_BYTES;
    // 70 nodos con un buffer de 8 MB: sin compartir pasarian del tope.
    assert!(70 * (8 << 20) > max);
    check(
        &mut w,
        "globalThis.c = new OfflineAudioContext(2, 128, 48000);
         const b = c.createBuffer(1, 1 << 21, 48000);
         for (let i = 0; i < 70; i++) c.createBufferSource().buffer = b;
         globalThis.delays = 0; globalThis.err = null;
         try { for (let i = 0; i < 100; i++) { c.createDelay(179); delays++; } } catch (e) { err = e.name; }
         eq(err, 'NotSupportedError');
         // Lo que queda no basta para la respuesta en frecuencia de un convolver de 4 canales.
         const ir = c.createBuffer(4, 1 << 20, 48000);
         throws(() => { c.createConvolver().buffer = ir; }, 'NotSupportedError');",
    );
    // Cada retardo de 179 s cuenta dos canales a 48 kHz.
    let each = rsm_webapi_audio::audio::delay_bytes(179.0, 48_000.0);
    let delays: usize = js(&mut w, "delays").parse().unwrap();
    assert_eq!(delays, (max - (8 << 20)) / each, "{delays} retardos de {each} bytes");
}

/// Lo que la pagina cambie en los globales antes del primer uso de Web Audio no llega a
/// `audio.js`: los eventos siguen siendo de confianza y lo demas funciona.
#[test]
fn page_cannot_tamper_with_audio_internals() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "window.Event = function () { return { isTrusted: 'falso' }; };
         Map.prototype.get = function () { throw new Error('get'); };
         Array.prototype.indexOf = function () { return 0; };
         Promise.reject = function () { throw new Error('reject'); };
         window.structuredClone = function () { throw new Error('clone'); };
         var c = new OfflineAudioContext(1, 256, 44100), o = c.createOscillator(), log = [];
         o.type = 'square'; log.push(o.type);
         c.onstatechange = e => log.push(e.isTrusted + ':' + c.state);
         o.onended = e => log.push('ended:' + e.isTrusted);
         o.connect(c.destination); o.start(); o.stop(0.001);
         c.suspend(-1).catch(e => log.push(e.name));
         var fin = false; c.startRendering().then(() => { fin = true; }); 0",
    );
    run_until(&mut w, &sh, "fin && log.length >= 5");
    let log = js(&mut w, "log.join()");
    assert!(log.starts_with("square,InvalidStateError,true:running") && log.contains("ended:true") && log.contains("true:closed"), "{log}");
}

#[test]
fn not_in_workers_and_lazy() {
    let (mut w, _) = window();
    // Antes de usarla no hay nada evaluado; los nombres existen y se pueden sustituir.
    assert_eq!(js(&mut w, "Object.getOwnPropertyNames(window).includes('AudioContext')"), "false");
    assert_eq!(js(&mut w, "'AudioContext' in window && typeof webkitAudioContext"), "undefined");
    assert_eq!(js(&mut w, "window.GainNode = 5; GainNode"), "5");
    assert_eq!(js(&mut w, "typeof AudioContext + typeof OfflineAudioContext"), "functionfunction");
}

/// Con dispositivo, el reloj del contexto es lo que este ya hizo sonar, no el del `Host`: si el
/// dispositivo se atrasa, `currentTime` y `ended` esperan, y no se calcula mas de `LEAD` por delante.
#[test]
fn the_device_clock_drives_a_running_context() {
    let (mut w, sh) = window();
    sh.audio_sink.set(true);
    sh.audio_clock.set(Some(0.0));
    click(&mut w);
    js(
        &mut w,
        "var c = new AudioContext(), ended = false; const o = c.createOscillator();
         o.onended = () => { ended = true; }; o.connect(c.destination); o.start(); o.stop(0.5); 0",
    );
    w.run_tasks(100);
    // Pasa un segundo para el `Host`, pero el dispositivo solo ha sonado 0,25 s.
    sh.now.set(sh.now.get() + 1000.0);
    sh.audio_clock.set(Some(0.25));
    w.run_tasks(100);
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((0.24..=0.25).contains(&t), "{t}");
    let frames = sh.audio_samples.get() / 2;
    assert!(frames <= 48_000 * 3 / 10 + 2 * 128, "calculo por delante del dispositivo: {frames}");
    for _ in 0..10 {
        sh.now.set(sh.now.get() + 1000.0);
        w.run_tasks(100);
    }
    assert_eq!(js(&mut w, "ended + ':' + (c.currentTime < 0.26)"), "false:true");
    // El dispositivo llega al final.
    sh.audio_clock.set(Some(0.6));
    run_until(&mut w, &sh, "ended");
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((0.5..=0.6).contains(&t), "{t}");
}
