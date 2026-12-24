//! Web Audio desde los scripts, comparado con Chrome 159 (Windows): forma de las interfaces,
//! errores, politica de reproduccion automatica, `OfflineAudioContext` (determinista y con los
//! eventos en el orden de Chrome) y `decodeAudioData`. Nada suena: la salida es un sumidero nulo
//! que solo cuenta muestras.
#![forbid(unsafe_code)]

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
    // golpe de tareas del reloj, como en una pagina que no se queda bloqueada). `currentTime` es lo
    // calculado, que va `LEAD` por delante; lo oido lo dice `getOutputTimestamp`, como en Chrome.
    let t0 = sh.now.get();
    for i in 1..=50 {
        sh.now.set(t0 + 20.0 * f64::from(i));
        w.run_tasks(100);
    }
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((1.0..=1.06).contains(&t) && (t * 48000.0 / 128.0).fract() == 0.0, "{t}");
    let heard: f64 = js(&mut w, "c.getOutputTimestamp().contextTime").parse().unwrap();
    assert!((0.99..=1.0).contains(&heard), "{heard}");
    // Ni la posicion que se oye ni su instante dicen mas que `performance.now()`.
    let fine = "const s = c.getOutputTimestamp(); [s.contextTime * 1e4, s.performanceTime * 10].filter(x => Math.abs(x - Math.round(x)) > 1e-6).join()";
    assert_eq!(js(&mut w, fine), "");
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

/// Con hilo de audio, como en Chrome: el reloj avanza dentro de una tarea, lo programado respecto
/// a el llega al grafo que suena sin esperar a que la tarea acabe y un parametro puesto se lee al
/// momento. Sin salida, el reloj es el del hilo: aqui solo se espera a que avance.
#[test]
fn a_threaded_context_advances_while_a_task_runs() {
    let (mut w, sh) = window();
    sh.audio_threaded.set(true);
    click(&mut w);
    let wait = |w: &mut Window, done: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while js(w, done) != "true" {
            assert!(std::time::Instant::now() < end, "no se cumplio {done}");
            sh.now.set(sh.now.get() + 20.0);
            w.run_tasks(100);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    };
    js(
        &mut w,
        "var c = new AudioContext(), o = c.createOscillator(), g = c.createGain(), a = c.createAnalyser(), ended = false;
         g.gain.value = 0.25; o.connect(g).connect(a).connect(c.destination); o.start(); 0",
    );
    wait(&mut w, "c.currentTime > 0.05");
    // En una sola tarea: el reloj avanza (la espera acaba), la posicion que se oye no lo pasa y una
    // fuente programada para mas tarde suena y acaba con el hilo de los scripts ocupado.
    let seen = js(
        &mut w,
        "const t = c.currentTime, s = c.getOutputTimestamp();
         const e = c.createConstantSource(); e.connect(a); e.onended = () => { globalThis.done = true; };
         e.start(t + 0.01); e.stop(t + 0.02);
         let n = 0; while (c.currentTime < t + 0.1 && n < 5e7) n++;
         const u = c.getOutputTimestamp(), now = c.currentTime;
         [now >= t + 0.1, Number.isInteger(Math.round(now * c.sampleRate) / 128), u.contextTime > s.contextTime, u.contextTime <= now,
          u.performanceTime >= s.performanceTime].join()",
    );
    assert_eq!(seen, "true,true,true,true,true");
    wait(&mut w, "globalThis.done === true");
    assert_eq!(js(&mut w, "const k = c.createGain(); g.gain.value = 0.75; k.gain.value + ' ' + g.gain.value"), "1 0.75");
    assert_eq!(js(&mut w, "g.gain.value"), "0.75");
    // El analizador recibe lo que calcula el hilo.
    js(&mut w, "var d = new Float32Array(a.fftSize); 0");
    wait(&mut w, "a.getFloatTimeDomainData(d); d.some(x => Math.abs(x) > 0.5)");
    // Mas llamadas en una tarea de las que se guardan sin entregar.
    js(&mut w, "for (let i = 0; i <= 70000; i++) g.gain.value = i / 1e5; 0");
    assert_eq!(js(&mut w, "g.gain.value === Math.fround(0.7)"), "true");
    js(&mut w, "o.onended = () => { ended = true; }; o.stop(c.currentTime + 0.05); 0");
    wait(&mut w, "ended");
    js(&mut w, "c.suspend(); 0");
    let at = js(&mut w, "c.currentTime");
    for _ in 0..5 {
        std::thread::sleep(std::time::Duration::from_millis(10));
        w.run_tasks(100);
    }
    assert_eq!(js(&mut w, "c.currentTime"), at);
    js(&mut w, "c.close(); 0");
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
    for _ in 0..20 {
        w.run_tasks(100);
        js(&mut w, "c.currentTime");
    }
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
    // Antes de usarla no hay nada evaluado (el nombre es un accesor, propio del global como en
    // Chrome); los nombres existen y se pueden sustituir.
    assert_eq!(js(&mut w, "typeof Object.getOwnPropertyDescriptor(window, 'AudioContext').get"), "function");
    assert_eq!(js(&mut w, "'AudioContext' in window && typeof webkitAudioContext"), "undefined");
    assert_eq!(js(&mut w, "window.GainNode = 5; GainNode"), "5");
    assert_eq!(js(&mut w, "typeof AudioContext + typeof OfflineAudioContext"), "functionfunction");
}

/// Con dispositivo, el reloj del contexto sigue a lo que este ya hizo sonar, no al del `Host`: no
/// se calcula mas de `LEAD` por delante, asi que si el dispositivo se atrasa, `currentTime` y
/// `ended` esperan.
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
    for _ in 0..5 {
        w.run_tasks(100);
        js(&mut w, "c.currentTime");
    }
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((0.29..=0.31).contains(&t), "{t}");
    let heard: f64 = js(&mut w, "c.getOutputTimestamp().contextTime").parse().unwrap();
    assert!((0.24..=0.25).contains(&heard), "{heard}");
    let frames = sh.audio_samples.get() / 2;
    assert!(frames <= 48_000 * 3 / 10 + 2 * 128, "calculo por delante del dispositivo: {frames}");
    for _ in 0..10 {
        sh.now.set(sh.now.get() + 1000.0);
        w.run_tasks(100);
    }
    assert_eq!(js(&mut w, "ended + ':' + (c.currentTime < 0.31)"), "false:true");
    // El dispositivo llega al final.
    sh.audio_clock.set(Some(0.6));
    run_until(&mut w, &sh, "ended");
    let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
    assert!((0.5..=0.66).contains(&t), "{t}");
}

/// Un `OfflineAudioContext` terminado conserva lo del final del calculo, como Chrome 159 (que da
/// `reduction` -6.42, pico del analizador -30.04 dB en el bin 6 y 254 en bytes): antes se soltaba el
/// grafo y salian 0 y -Infinity. Solo se guardan los `MAX_CLOSED` ultimos, fuera de `MAX_CONTEXTS`.
/// De paso: las opciones de `AudioParam` en los constructores (`frequency: 1000`) lanzaban TypeError.
#[test]
fn closed_offline_context_keeps_its_last_values() {
    let (mut w, sh) = window();
    let script = "var out = null; (async () => {
           const r = [];
           const make = (len) => {
             const c = new OfflineAudioContext(1, len, 44100);
             const o = new OscillatorNode(c, { frequency: 1000 });
             const k = new DynamicsCompressorNode(c);
             const a = new AnalyserNode(c, { fftSize: 256 });
             o.connect(k).connect(a).connect(c.destination); o.start();
             return { c, k, a };
           };
           const first = make(44100);
           await first.c.startRendering();
           const f = new Float32Array(128); first.a.getFloatFrequencyData(f);
           const b = new Uint8Array(128); first.a.getByteFrequencyData(b);
           const t = new Float32Array(256); first.a.getFloatTimeDomainData(t);
           r.push(first.k.reduction, f[6], b[6], b[127], t.some(x => x !== 0) ? 1 : 0, first.c.state);
           r.push(new GainNode(first.c, { gain: 0.25 }).gain.value);
           // Mas terminados que MAX_CLOSED y que MAX_CONTEXTS: no agotan los contextos y el primero se suelta.
           const n = N_CTX;
           let last = null;
           for (let i = 0; i < n; i++) { last = make(2048); await last.c.startRendering(); }
           r.push(last.k.reduction < -3 ? 1 : 0, first.k.reduction);
           first.a.getFloatFrequencyData(f);
           r.push(f[6]);
           out = r.join(' ');
         })().catch(e => { out = 'excepcion ' + e; }); 0";
    js(&mut w, &script.replace("N_CTX", &(rsm_webapi_audio::audio::MAX_CONTEXTS + 2).to_string()));
    run_until(&mut w, &sh, "out !== null");
    let out = js(&mut w, "out");
    let v: Vec<&str> = out.split(' ').collect();
    assert_eq!(v.len(), 10, "{out}");
    let num = |i: usize| v[i].parse::<f64>().unwrap_or_else(|_| panic!("{out}"));
    assert!((-7.0..-5.0).contains(&num(0)), "reduction {out}");
    assert!((num(1) + 30.04).abs() < 0.5, "pico del analizador {out}");
    assert!(num(2) >= 250.0 && num(3) == 0.0 && num(4) == 1.0, "{out}");
    assert_eq!(v[5], "closed");
    assert_eq!(num(6), 0.25, "opcion del constructor {out}");
    assert_eq!(num(7), 1.0, "{out}");
    // El mas antiguo ya no se guarda: `reduction` vuelve a 0 y el analizador deja el array como estaba.
    assert_eq!((num(8), num(9)), (0.0, num(1)), "{out}");
}

/// `complete` se crea en Rust: si la pagina cambia el [[Prototype]] de la clase
/// `OfflineAudioCompletionEvent`, `super()` ya no le da a marcar como de confianza un evento suyo
/// (antes, un `click` forjado llegaba con `isTrusted`).
#[test]
fn completion_event_cannot_be_forged() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "var log = [], mine = null;
         Object.setPrototypeOf(OfflineAudioCompletionEvent, function () { mine = new MouseEvent('click', { bubbles: true }); return mine; });
         var c = new OfflineAudioContext(1, 128, 8000);
         c.addEventListener('click', e => log.push('click ' + e.isTrusted));
         c.oncomplete = e => log.push(e.type + ' ' + e.isTrusted + ' ' + (e instanceof OfflineAudioCompletionEvent) + ' ' + (e.renderedBuffer instanceof AudioBuffer));
         c.onstatechange = e => log.push(e.type + ' ' + e.isTrusted);
         c.startRendering(); 0",
    );
    run_until(&mut w, &sh, "log.length >= 3");
    assert_eq!(js(&mut w, "log.join(' ; ') + ' | ' + (mine === null)"), "statechange true ; complete true true true ; statechange true | true");
}

/// El tope de 512 MiB cuenta tambien lo que ocupan los nodos (antes no): analizadores (~720 KB con
/// fftSize 32768), formas de onda (una tabla por PeriodicWave, compartida por sus osciladores) y lo
/// que crecen las lineas de retardo al sonar con mas canales (se crece solo si cabe; si no, silencio).
#[test]
fn node_memory_is_capped() {
    let (mut w, sh) = window();
    let max = rsm_webapi_audio::audio::MAX_NATIVE_BYTES;
    // Analizadores: tantos como caben, y no mas.
    let r = js(
        &mut w,
        "var made = 0, err = ''; try { const c = new OfflineAudioContext(1, 128, 48000);
           for (let i = 0; i < 5000; i++) { new AnalyserNode(c, { fftSize: 32768 }); made++; } } catch (e) { err = e.name; } made + ' ' + err",
    );
    let (made, err) = r.split_once(' ').unwrap();
    let made: usize = made.parse().unwrap();
    assert_eq!(err, "NotSupportedError", "{r}");
    let per = max / made;
    assert!((600_000..800_000).contains(&per), "{r}: {per} bytes por analizador");
    // Subir fftSize tambien reserva.
    assert_eq!(
        js(
            &mut w,
            "let e = ''; const c2 = new OfflineAudioContext(1, 128, 48000); try { for (let i = 0; i < 5000; i++) { const a = new AnalyserNode(c2); a.fftSize = 32768; } } catch (x) { e = x.name; } e"
        ),
        "NotSupportedError"
    );
    drop((w, sh));
    let (mut w, _sh) = window();
    // Una tabla de 4096 armonicos a 768 kHz ocupa megas: compartida, valen miles de osciladores;
    // una por oscilador, se acaba la memoria mucho antes.
    js(
        &mut w,
        "var re = new Float32Array(4096), im = new Float32Array(4096); for (let i = 1; i < 4096; i++) im[i] = 1 / i;
         var c = new OfflineAudioContext(1, 128, 768000), pw = c.createPeriodicWave(re, im);
         var shared = 0, own = 0, err = '';
         for (let i = 0; i < 2000; i++) { const o = c.createOscillator(); o.setPeriodicWave(pw); shared++; } 0",
    );
    // Las tablas propias, de 20 en 20: cada llamada tiene su propio plazo de script, y en un equipo
    // cargado 2000 seguidas no caben en uno.
    for _ in 0..100 {
        let more = js(
            &mut w,
            "try { for (let i = 0; i < 20; i++) { const o = c.createOscillator(); o.setPeriodicWave(c.createPeriodicWave(re, im)); own++; } } catch (e) { err = e.name; } err === ''",
        );
        if more != "true" {
            break;
        }
    }
    let r = js(&mut w, "shared + ' ' + own + ' ' + err");
    let v: Vec<&str> = r.split(' ').collect();
    assert_eq!((v[0], v[2]), ("2000", "NotSupportedError"), "{r}");
    assert!(v[1].parse::<usize>().unwrap() < 400, "{r}");
}

/// Lineas de retardo que crecen de 2 a 32 canales al sonar: lo que crecen sale del mismo tope.
#[test]
fn delay_growth_is_capped() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "var c = new OfflineAudioContext(32, 1280, 48000), made = 0, err = '', done = false;
         var b = c.createBuffer(32, 128, 48000); for (let k = 0; k < 32; k++) b.getChannelData(k).fill(0.5);
         var s = c.createBufferSource(); s.buffer = b; s.channelCount = 32;
         try { for (let i = 0; i < 8; i++) { const d = c.createDelay(43); d.delayTime.value = 0; s.connect(d); d.connect(c.destination); made++; } } catch (e) { err = e.name; }
         s.start(); c.startRendering().then(r => { done = [0, 1, 31].map(k => r.getChannelData(k)[0]).join(' '); }); 0",
    );
    run_until(&mut w, &sh, "done !== false");
    assert_eq!(js(&mut w, "made + ' ' + err"), "8 ");
    // El canal 0 de cada linea esta contado desde el principio y suena (8 * 0.5); el 31 solo en las
    // que pudieron crecer: sin margen para las 8 (32 canales de 43 s son 264 MB cada una).
    let done = js(&mut w, "done");
    // Y las lineas no se comen el margen de los buses: el destino conserva sus canales (antes de
    // guardar margen para ellos, los canales 1 a 31 salian en silencio).
    let v: Vec<f64> = done.split(' ').map(|x| x.parse().unwrap()).collect();
    assert!(v[0] == 4.0 && v[1] == 4.0 && v[2] > 0.0 && v[2] < 4.0, "{done}");
    // Lo crecido cuenta: ya no cabe otra linea igual.
    assert_eq!(js(&mut w, "let e = 'ok'; try { new OfflineAudioContext(1, 128, 48000).createDelay(43); } catch (x) { e = x.name; } e"), "NotSupportedError");
}

/// Una tarea de calculo hace como mucho `RENDER_WORK` de trabajo (contado, no medido con el reloj):
/// con 1000 nodos, unos pocos cuantos por tarea, sin conexion y en tiempo real.
#[test]
fn render_work_per_task_is_bounded() {
    const N: u64 = 1000;
    // Cada GainNode conectado cuesta al menos un canal de entrada, uno de salida y su parametro.
    let per_task = (rsm_webapi_audio::audio::RENDER_WORK / (N * 3 * 128) + 1) * 128;
    let graph = format!("for (let i = 0; i < {N}; i++) {{ const g = c.createGain(); s.connect(g); g.connect(c.destination); }} s.start();");
    // Sin conexion.
    let (mut w, sh) = window();
    js(
        &mut w,
        &format!(
            "var c = new OfflineAudioContext(1, 128 * 64, 48000), s = c.createConstantSource(), done = false; {graph} c.startRendering().then(() => {{ done = true; }}); 0"
        ),
    );
    let (mut tasks, mut seen) = (0, 0.0f64);
    while js(&mut w, "done") != "true" {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("se quedo sin tareas");
            sh.now.set(t.max(sh.now.get()));
            continue;
        }
        tasks += 1;
        let t: f64 = js(&mut w, "c.currentTime").parse().unwrap();
        assert!(((t - seen) * 48000.0).round() as u64 <= per_task, "{} tramas en una tarea (tope {per_task})", (t - seen) * 48000.0);
        seen = t;
        assert!(tasks < 10_000);
    }
    assert!(tasks as u64 >= 128 * 64 / per_task, "{tasks} tareas");
    // En tiempo real: un segundo de retraso se recupera por partes.
    let (mut w, sh) = window();
    sh.audio_sink.set(true);
    click(&mut w);
    js(&mut w, &format!("var c = new AudioContext(), s = c.createConstantSource(); {graph} 0"));
    w.run_tasks(100);
    sh.now.set(sh.now.get() + 1000.0);
    let mut rendered = 0;
    for _ in 0..1000 {
        let before = sh.audio_samples.get() / 2;
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("se quedo sin tareas");
            sh.now.set(t.max(sh.now.get()));
            continue;
        }
        let frames = (sh.audio_samples.get() / 2 - before) as u64;
        assert!(frames <= per_task, "{frames} tramas en una tarea (tope {per_task})");
        rendered += frames;
    }
    // Y se recupera (con tareas de sobra: cada una mas que un cuanto).
    assert!(rendered >= 48_000, "{rendered}");
}

const WAV_JS: &str = "function wav(rate, frames, nch, bits) {
   const bps = bits / 8, data = frames * nch * bps, b = new ArrayBuffer(44 + data), v = new DataView(b);
   const s = (o, t) => { for (let i = 0; i < 4; i++) v.setUint8(o + i, t.charCodeAt(i)); };
   s(0, 'RIFF'); v.setUint32(4, 36 + data, true); s(8, 'WAVE'); s(12, 'fmt '); v.setUint32(16, 16, true);
   v.setUint16(20, 1, true); v.setUint16(22, nch, true); v.setUint32(24, rate, true);
   v.setUint32(28, rate * nch * bps, true); v.setUint16(32, nch * bps, true); v.setUint16(34, bits, true);
   s(36, 'data'); v.setUint32(40, data, true);
   return b;
 }";

/// La copia decodificada cuenta en `MAX_NATIVE_BYTES`, y como mucho `MAX_DECODE_JOBS`
/// decodificaciones van a la vez: las demas esperan a que acabe alguna.
#[test]
fn decodes_are_limited() {
    let (mut w, sh) = window();
    js(
        &mut w,
        &format!(
            "{WAV_JS}
             var c = new OfflineAudioContext(1, 128, 48000), out = {{}};
             try {{ for (let i = 0; i < 100000; i++) c.createDelay(1); }} catch (e) {{}}
             c.decodeAudioData(wav(48000, 200000, 1, 16)).then(b => {{ out.big = 'ok'; }}, e => {{ out.big = e.name; }});
             c.decodeAudioData(wav(48000, 10, 1, 16)).then(b => {{ out.small = b.length; }}, e => {{ out.small = e.name; }}); 0"
        ),
    );
    run_until(&mut w, &sh, "out.big !== undefined && out.small !== undefined");
    assert_eq!(js(&mut w, "out.big + ' ' + out.small"), "EncodingError 10");
    let (mut w, sh) = window();
    let n = rsm_webapi_audio::audio::MAX_DECODE_JOBS + 2;
    js(
        &mut w,
        &format!(
            "{WAV_JS}
             var c = new OfflineAudioContext(1, 128, 48000), done = [];
             for (let i = 0; i < {n}; i++) c.decodeAudioData(wav(3000, 20000, 1, 16)).then(() => done.push(i));
             0"
        ),
    );
    // Tarea en que acaba cada una.
    let mut at = Vec::new();
    for task in 0..100_000 {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("algo pendiente");
            sh.now.set(t.max(sh.now.get()));
            continue;
        }
        let k: usize = js(&mut w, "done.length").parse().unwrap();
        while at.len() < k {
            at.push(task);
        }
        if k == n {
            break;
        }
    }
    assert_eq!(at.len(), n);
    // 320 000 tramas de 33 muestras de entrada: varios pasos cada una.
    let steps = 320_000 * 33 / rsm_webapi_audio::audio::DECODE_STEP_WORK;
    let max = rsm_webapi_audio::audio::MAX_DECODE_JOBS;
    assert!(at[max] - at[max - 1] >= steps, "{at:?} ({steps} pasos)");
}

/// Un nodo que no cabe en la memoria de la pagina da `NotSupportedError` por falta de memoria al
/// crearlo (no por demasiados nodos: aun no hay tantos).
#[test]
fn nodes_beyond_memory_throw() {
    let (mut w, _sh) = window();
    let r = js(
        &mut w,
        "var made = 0, err = ''; try { const c = new OfflineAudioContext(1, 128, 48000);
           for (let i = 0; i < 60000; i++) { c.createChannelMerger(32); made++; } } catch (e) { err = e.name + ': ' + e.message; } made + ' ' + err",
    );
    let (made, err) = r.split_once(' ').unwrap();
    // Muy por debajo de los 65 536 nodos por contexto.
    assert!(made.parse::<usize>().unwrap() < 30_000, "{r}");
    assert_eq!(err, "NotSupportedError: Not enough memory for the audio data.");
}

/// Ogg Opus mono hecho aqui: `OpusHead` (pre-skip de 312), `OpusTags` y `packets` tramas CELT de
/// 20 ms con contenido al azar (el decodificador acepta cualquier byte), con la ultima pagina
/// marcando el final. Se pasa a la pagina en hexadecimal.
fn ogg_opus_hex(packets: usize, seed: u32) -> String {
    ogg_opus_hex_with(packets, seed, |i, _| (i as i64 + 1) * 960)
}

/// Como [`ogg_opus_hex`], con la posicion de granulo de cada pagina de audio (`granule(i, last)`).
fn ogg_opus_hex_with(packets: usize, seed: u32, granule: impl Fn(usize, bool) -> i64) -> String {
    fn crc(d: &[u8]) -> u32 {
        let mut c = 0u32;
        for &b in d {
            c ^= u32::from(b) << 24;
            for _ in 0..8 {
                c = if c & 0x8000_0000 != 0 { (c << 1) ^ 0x04C1_1DB7 } else { c << 1 };
            }
        }
        c
    }
    fn page(out: &mut Vec<u8>, seq: u32, flags: u8, granule: i64, p: &[u8]) {
        let start = out.len();
        out.extend_from_slice(b"OggS\0");
        out.push(flags);
        out.extend_from_slice(&granule.to_le_bytes());
        out.extend_from_slice(&1u32.to_le_bytes());
        out.extend_from_slice(&seq.to_le_bytes());
        out.extend_from_slice(&[0; 4]);
        out.push(1);
        out.push(p.len() as u8);
        out.extend_from_slice(p);
        let c = crc(&out[start..]);
        out[start + 22..start + 26].copy_from_slice(&c.to_le_bytes());
    }
    let mut f = Vec::new();
    let mut head = b"OpusHead\x01\x01".to_vec();
    head.extend_from_slice(&312u16.to_le_bytes());
    head.extend_from_slice(&48_000u32.to_le_bytes());
    head.extend_from_slice(&[0, 0, 0]);
    page(&mut f, 0, 2, 0, &head);
    page(&mut f, 1, 0, 0, b"OpusTags\0\0\0\0\0\0\0\0");
    let mut s = seed;
    for i in 0..packets {
        let mut p = vec![0xF8u8];
        for _ in 0..80 {
            s ^= s << 13;
            s ^= s >> 17;
            s ^= s << 5;
            p.push(s as u8);
        }
        let last = i + 1 == packets;
        page(&mut f, i as u32 + 2, if last { 4 } else { 0 }, granule(i, last), &p);
    }
    f.iter().map(|b| format!("{b:02x}")).collect()
}

const HEX_JS: &str =
    "function hex(h) { const b = new Uint8Array(h.length / 2); for (let i = 0; i < b.length; i++) b[i] = parseInt(h.substr(2 * i, 2), 16); return b.buffer; }";

/// `decodeAudioData` de Opus en Ogg: por pasos de trabajo acotado (varias tareas), sin el pre-skip,
/// remuestreado a la frecuencia del contexto; un archivo roto da EncodingError.
#[test]
fn compressed_audio_decodes_by_steps() {
    let (mut w, sh) = window();
    let packets = 500;
    js(
        &mut w,
        &format!(
            "{HEX_JS} var out = {{}};
             new OfflineAudioContext(1, 128, 44100).decodeAudioData(hex('{}'))
               .then(b => {{ const d = b.getChannelData(0); let peak = 0; for (const v of d) peak = Math.max(peak, Math.abs(v));
                             out.ok = b.numberOfChannels + ' ' + b.sampleRate + ' ' + b.length + ' ' + (peak > 0.001); }}, e => {{ out.ok = e.name; }});
             new OfflineAudioContext(1, 128, 44100).decodeAudioData(hex('{}'))
               .then(b => {{ out.bad = 'decodificado'; }}, e => {{ out.bad = e.name; }}); 0",
            ogg_opus_hex(packets, 1),
            &ogg_opus_hex(3, 2)[..120],
        ),
    );
    let mut tasks = 0;
    while js(&mut w, "out.ok === undefined || out.bad === undefined") == "true" {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("algo pendiente");
            sh.now.set(t.max(sh.now.get()));
        }
        tasks += 1;
        assert!(tasks < 10_000);
    }
    let frames = (packets * 960 - 312) as f64 * 44_100.0 / 48_000.0;
    let got = js(&mut w, "out.ok");
    let parts: Vec<&str> = got.split(' ').collect();
    assert_eq!((parts[0], parts[1], parts[3]), ("1", "44100", "true"), "{got}");
    let len: f64 = parts[2].parse().unwrap();
    assert!((len - frames).abs() <= 1.0, "{len} tramas, no {frames}");
    assert_eq!(js(&mut w, "out.bad"), "EncodingError");
    // 480 000 muestras en pasos de `DECODE_PACKET_WORK`, y luego el remuestreo.
    let steps = packets * 960 / rsm_webapi_audio::audio::DECODE_PACKET_WORK;
    assert!(steps >= 3 && tasks > steps, "{tasks} tareas para {steps} pasos");
}

/// Las decodificaciones de audio comprimido cuentan en `MAX_DECODE_JOBS` y en la memoria: muchas a
/// la vez acaban todas, y una cuyo resultado no cabe da EncodingError.
#[test]
fn compressed_decodes_are_limited() {
    let (mut w, sh) = window();
    let n = rsm_webapi_audio::audio::MAX_DECODE_JOBS + 3;
    js(
        &mut w,
        &format!(
            "{HEX_JS} var c = new OfflineAudioContext(1, 128, 48000), done = [], file = '{}';
             for (let i = 0; i < {n}; i++) c.decodeAudioData(hex(file)).then(b => done.push(b.length), e => done.push(e.name));
             0",
            ogg_opus_hex(100, 3)
        ),
    );
    run_until(&mut w, &sh, &format!("done.length === {n}"));
    assert_eq!(js(&mut w, "done.join()"), vec![(100 * 960 - 312).to_string(); n].join(","));
    // Sin memoria para lo decodificado: error, sin quedarse colgada.
    js(
        &mut w,
        &format!(
            "var c2 = new OfflineAudioContext(1, 128, 48000), r = null;
             try {{ for (let i = 0; i < 100000; i++) c2.createDelay(1); }} catch (e) {{}}
             c2.decodeAudioData(hex('{}')).then(b => {{ r = 'ok'; }}, e => {{ r = e.name; }}); 0",
            ogg_opus_hex(2000, 4)
        ),
    );
    run_until(&mut w, &sh, "r !== null");
    assert_eq!(js(&mut w, "r"), "EncodingError");
}

/// Si la memoria de la pagina se llena con una decodificacion a medias, la decodificacion falla
/// al no caber lo siguiente (el margen se mira en cada paso, no solo al empezar). El archivo no
/// dice su longitud (ninguna pagina tiene posicion de granulo), asi que lo decodificado crece
/// paso a paso.
#[test]
fn compressed_decoding_fails_when_the_cap_fills_midway() {
    let (mut w, sh) = window();
    js(
        &mut w,
        &format!(
            "{HEX_JS} var c = new OfflineAudioContext(1, 128, 48000), r = null;
             c.decodeAudioData(hex('{}')).then(b => {{ r = 'ok ' + b.length; }}, e => {{ r = e.name; }}); 0",
            ogg_opus_hex_with(2000, 7, |_, _| -1)
        ),
    );
    for _ in 0..4 {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("algo pendiente");
            sh.now.set(t.max(sh.now.get()));
        }
    }
    assert_eq!(js(&mut w, "r"), "null");
    // Se llena lo que queda.
    js(&mut w, "try { for (;;) c.createDelay(0.1); } catch (e) {} 0");
    run_until(&mut w, &sh, "r !== null");
    assert_eq!(js(&mut w, "r"), "EncodingError");
}

/// Decodifica `hex` (Opus en Ogg) en un contexto a 48 kHz, dando unos pasos y llenando despues la
/// memoria de la pagina con lineas de retardo. Lo que da (`ok` y la longitud, o el error) y
/// cuantas lineas cupieron.
fn decode_and_fill(hex: &str) -> (String, usize) {
    let (mut w, sh) = window();
    js(&mut w, &format!("{HEX_JS} var c = new OfflineAudioContext(1, 128, 48000), r = null, k = 0; 0"));
    js(&mut w, &format!("c.decodeAudioData(hex('{hex}')).then(b => {{ r = 'ok ' + b.length; }}, e => {{ r = e.name; }}); 0"));
    // Unos pasos (uno corto puede acabar antes).
    for _ in 0..4 {
        if w.run_tasks(1) == 0 {
            let Some(t) = w.next_wakeup() else { break };
            sh.now.set(t.max(sh.now.get()));
        }
    }
    let k = js(&mut w, "try { for (;;) { c.createDelay(0.1); k++; } } catch (e) {} k").parse::<usize>().unwrap();
    run_until(&mut w, &sh, "r !== null");
    (js(&mut w, "r"), k)
}

/// Con la longitud que dice el archivo (la ultima posicion de granulo), lo decodificado se reserva
/// de una vez en el primer paso: llenar despues la memoria de la pagina ya no lo rompe.
#[test]
fn compressed_decoding_reserves_the_declared_length_at_once() {
    let (r, _) = decode_and_fill(&ogg_opus_hex(2000, 7));
    assert_eq!(r, format!("ok {}", 2000 * 960 - 312));
}

/// Una longitud que dice mucho mas de lo que hay no reserva mas que 256 tramas por byte del
/// archivo (que no pase del margen lo comprueba `decode.rs`).
#[test]
fn compressed_decoding_caps_an_overstated_length() {
    let packets = 2000;
    let hex = ogg_opus_hex_with(packets, 8, |i, last| if last { i64::MAX / 2 } else { (i as i64 + 1) * 960 });
    let file = hex.len() / 2;
    let delay = rsm_webapi_audio::audio::delay_bytes(0.1, 48_000.0);
    // Sin decodificar caben `free` lineas; con la decodificacion empezada, `busy`.
    let free = decode_and_fill(&ogg_opus_hex(1, 9)).1;
    let (r, busy) = decode_and_fill(&hex);
    assert_eq!(r, format!("ok {}", packets * 960 - 312));
    let taken = (free - busy) * delay;
    assert!(taken <= file * 256 * 4 + (1 << 20), "{taken} bytes con un archivo de {file}");
}

/// Lo que va decodificado de audio comprimido cuenta en la memoria propia de la pagina mientras
/// se decodifica (no solo al acabar), y como mucho `MAX_DECODE_JOBS` decodificaciones van a la vez.
#[test]
fn compressed_decoding_counts_while_it_runs() {
    // Lineas de retardo de 0,1 s que caben con la pagina vacia, y con una decodificacion a medias.
    let delays = |decoding: bool| {
        let (mut w, sh) = window();
        js(
            &mut w,
            &format!(
                "{HEX_JS} var c = new OfflineAudioContext(1, 128, 48000), r = null;
                 if ({decoding}) c.decodeAudioData(hex('{}')).then(() => {{ r = 'ok'; }}, e => {{ r = e.name; }}); 0",
                ogg_opus_hex(2000, 5)
            ),
        );
        if decoding {
            // Unos pasos: lleva decodificadas cientos de miles de muestras, sin acabar.
            for _ in 0..4 {
                if w.run_tasks(1) == 0 {
                    let t = w.next_wakeup().expect("algo pendiente");
                    sh.now.set(t.max(sh.now.get()));
                }
            }
            assert_eq!(js(&mut w, "r"), "null");
        }
        js(&mut w, "let k = 0; try { for (;;) { c.createDelay(0.1); k++; } } catch (e) {} k").parse::<usize>().unwrap()
    };
    let (free, busy) = (delays(false), delays(true));
    // Lo decodificado (mas de 512 KiB tras un paso) no deja crear unas cuantas.
    assert!(busy + 5 < free, "{busy} con la decodificacion, {free} sin ella");

    // Una mas que `MAX_DECODE_JOBS`: la ultima espera a que acabe otra.
    let (mut w, sh) = window();
    let n = rsm_webapi_audio::audio::MAX_DECODE_JOBS + 1;
    js(
        &mut w,
        &format!(
            "{HEX_JS} var c = new OfflineAudioContext(1, 128, 48000), done = [], file = '{}';
             for (let i = 0; i < {n}; i++) c.decodeAudioData(hex(file)).then(() => done.push(i));
             0",
            ogg_opus_hex(600, 6)
        ),
    );
    let mut at = Vec::new();
    for task in 0..100_000 {
        if w.run_tasks(1) == 0 {
            let t = w.next_wakeup().expect("algo pendiente");
            sh.now.set(t.max(sh.now.get()));
            continue;
        }
        let k: usize = js(&mut w, "done.length").parse().unwrap();
        while at.len() < k {
            at.push(task);
        }
        if k == n {
            break;
        }
    }
    // 576 000 muestras: cuatro pasos de decodificacion cada una, mas los del remuestreo.
    let steps = 600 * 960 / rsm_webapi_audio::audio::DECODE_PACKET_WORK;
    assert!(at[n - 1] - at[n - 2] >= steps, "{at:?} ({steps} pasos)");
}

/// `ScriptProcessorNode` sin conexion, con lo que da Chrome 159 sin ventana: cuando salen los
/// eventos, lo que ven, que suena (dos bloques despues de entrar) y que nodos los reciben.
#[test]
fn script_processor_offline_matches_chrome() {
    let (mut w, sh) = window();
    js(
        &mut w,
        "var out = [], fin = false; const log = s => out.push(s);
         const off = n => new OfflineAudioContext(1, n, 48000);
         const src = c => { const s = new ConstantSourceNode(c); s.start(); return s; };
         const at = (r, list) => list.map(k => r.getChannelData(0)[k * 256]).join();
         (async () => {
           let c = off(256 * 8), sp = c.createScriptProcessor(256, 1, 1), n = 0, lastIn, lastOut;
           sp.onaudioprocess = e => {
             const i = e.inputBuffer.getChannelData(0), o = e.outputBuffer.getChannelData(0);
             if (n < 3) log(`${e.playbackTime * 48000 | 0} ${c.currentTime * 48000 | 0} ${i[0]}${i[255]} ${e.isTrusted} ${c.state} ${i.length} ${o.every(x => x === 0)} ${e.constructor.name} ${e.target === sp} ${e.inputBuffer === lastIn}${e.outputBuffer === lastOut}`);
             lastIn = e.inputBuffer; lastOut = e.outputBuffer;
             for (let k = 0; k < 256; k++) o[k] = i[k] * (n + 2);
             n++;
           };
           src(c).connect(sp).connect(c.destination);
           let r = await c.startRendering();
           log([0, 1, 2, 3, 4, 5, 6, 7].map(k => r.getChannelData(0)[k * 256] + '/' + r.getChannelData(0)[k * 256 + 255]).join(' ') + ' n=' + n);

           // Que nodos reciben eventos.
           const count = async wire => {
             const c = off(256 * 6), sp = c.createScriptProcessor(256, 1, 1); let n = 0;
             sp.onaudioprocess = () => n++; wire(c, sp); await c.startRendering(); return n;
           };
           log('reglas ' + [
             await count((c, sp) => src(c).connect(sp)),
             await count((c, sp) => sp.connect(c.destination)),
             await count(() => {}),
             await count((c, sp) => sp.connect(c.createGain())),
             await count((c, sp) => sp.connect(c.createAnalyser())),
             await count((c, sp) => { const a = c.createAnalyser(); sp.connect(a); a.connect(c.createGain()); }),
             await count((c, sp) => { const g = c.createGain(); g.connect(c.destination); sp.connect(g.gain); }) > 0,
           ].join());

           c = off(256 * 6); sp = c.createScriptProcessor(256, 0, 1); n = 0;
           sp.onaudioprocess = e => { if (!n++) log('sin entradas ' + e.inputBuffer + ' ' + e.outputBuffer.numberOfChannels); e.outputBuffer.getChannelData(0).fill(0.5); };
           sp.connect(c.destination); r = await c.startRendering();
           log([sp.numberOfInputs, sp.numberOfOutputs, sp.channelCount, sp.channelCountMode, n, at(r, [0, 1, 2, 5])].join(' '));

           c = off(256 * 6); sp = c.createScriptProcessor(256, 1, 0); n = 0; sp.onaudioprocess = () => n++;
           src(c).connect(sp);
           let e1 = 'no', e2 = 'no';
           try { sp.connect(c.destination); } catch (e) { e1 = e.name; }
           try { sp.connect(c.createGain().gain); } catch (e) { e2 = e.name; }
           await c.startRendering();
           log(['sin salidas', e1, e2, n, sp.numberOfInputs, sp.numberOfOutputs, sp.channelCount].join(' '));

           // Conectado a media pausa: el bloque empieza ahi.
           c = off(128 * 12); sp = c.createScriptProcessor(256, 1, 1); const mid = [];
           sp.onaudioprocess = e => mid.push((e.playbackTime * 48000 | 0) + '/' + Math.round(c.currentTime * 48000));
           c.suspend(128 * 3 / 48000).then(() => { sp.connect(c.destination); c.resume(); });
           await c.startRendering(); log('a medias ' + mid.join(' '));

           c = off(128); log('tamano ' + c.createScriptProcessor().bufferSize + ' ' + c.createScriptProcessor(0, 1, 1).bufferSize);

           // Lo que no se escribe suena a cero: el bufer llega limpio a cada evento.
           c = off(256 * 8); sp = c.createScriptProcessor(256, 1, 1); n = 0; let dirty = 0;
           sp.onaudioprocess = e => { const o = e.outputBuffer.getChannelData(0); if (o[0] !== 0) dirty++; if (n < 2) o.fill(n + 1); n++; };
           sp.connect(c.destination); r = await c.startRendering();
           log('limpio ' + dirty + ' ' + at(r, [0, 1, 2, 3, 4, 5]));

           // Las microtareas del evento llegan a tiempo; una excepcion no para los siguientes.
           c = off(256 * 6); sp = c.createScriptProcessor(256, 1, 1); n = 0;
           sp.onaudioprocess = e => { n++; Promise.resolve().then(() => e.outputBuffer.getChannelData(0).fill(0.25)); throw new Error('x'); };
           sp.connect(c.destination); r = await c.startRendering();
           log('microtarea ' + n + ' ' + at(r, [1, 2, 5]));

           // Entrada mono con dos canales pedidos, y sin nadie escuchando: silencio.
           c = new OfflineAudioContext(2, 256 * 6, 48000); sp = c.createScriptProcessor(256, 2, 2); let two = '';
           sp.addEventListener('audioprocess', e => { two = e.inputBuffer.getChannelData(0)[0] + ',' + e.inputBuffer.getChannelData(1)[0]; });
           src(c).connect(sp).connect(c.destination); await c.startRendering(); log('mezcla ' + two);
           c = off(256 * 6); sp = c.createScriptProcessor(256, 1, 1); src(c).connect(sp).connect(c.destination);
           r = await c.startRendering(); log('sin oyentes ' + r.getChannelData(0).every(x => x === 0));

           // La pagina puede transferir los canales: el siguiente evento trae otros enteros.
           c = off(256 * 8); sp = c.createScriptProcessor(256, 1, 1); n = 0; const lens = [];
           sp.onaudioprocess = e => {
             const i = e.inputBuffer.getChannelData(0), o = e.outputBuffer.getChannelData(0);
             lens.push(i.length + '/' + o.length);
             if (n++ === 0) { structuredClone(i.buffer, { transfer: [i.buffer] }); structuredClone(o.buffer, { transfer: [o.buffer] }); }
             else o.fill(i[0]);
           };
           src(c).connect(sp).connect(c.destination); r = await c.startRendering();
           log('transferidos ' + lens.slice(0, 2).join(' ') + ' ' + at(r, [2, 3, 4]));
           fin = true;
         })().catch(e => { log('excepcion ' + e + ' ' + e.stack); fin = true; }); 0",
    );
    run_until(&mut w, &sh, "fin");
    let got = js(&mut w, "out.join('\\n')");
    let want = "\
384 128 11 true running 256 true AudioProcessingEvent true falsefalse
640 384 11 true running 256 true AudioProcessingEvent true truetrue
896 640 11 true running 256 true AudioProcessingEvent true truetrue
0/0 0/0 2/2 3/3 4/4 5/5 6/6 7/7 n=8
reglas 0,6,0,0,6,0,true
sin entradas null 1
1 1 0 explicit 6 0,0,0.5,0.5
sin salidas InvalidAccessError InvalidAccessError 0 1 1 1
a medias 768/512 1024/768 1280/1024 1536/1280
tamano 256 256
limpio 0 0,0,1,2,0,0
microtarea 6 0,0.25,0.25
mezcla 1,1
sin oyentes true
transferidos 256/256 256/256 0,1,1";
    let got: Vec<&str> = got.lines().collect();
    for (g, w) in got.iter().zip(want.lines()) {
        assert_eq!(*g, w, "{got:#?}");
    }
    assert_eq!(got.len(), want.lines().count(), "{got:#?}");
}

/// En marcha y sin hilo de audio: un evento por bloque, `playbackTime` de bloque en bloque, lo
/// escrito suena y al cerrar no llegan mas.
#[test]
fn script_processor_on_a_running_context() {
    let (mut w, sh) = window();
    sh.audio_sink.set(true);
    click(&mut w);
    js(
        &mut w,
        "var c = new AudioContext(), sp = c.createScriptProcessor(1024, 1, 1), times = [], size = sp.bufferSize;
         sp.onaudioprocess = e => { times.push(e.playbackTime * c.sampleRate); e.outputBuffer.getChannelData(0).fill(0.25); };
         sp.connect(c.destination); [c.state, size, c.createScriptProcessor().bufferSize].join()",
    );
    run_until(&mut w, &sh, "times.length >= 8");
    assert_eq!(
        js(&mut w, "times.every((t, i) => !i || Math.round(t - times[i - 1]) === 1024) && Math.round(times[0]) === 2048"),
        "true",
        "{}",
        js(&mut w, "times.join()")
    );
    assert_eq!(sh.audio_peak.get(), 0.25);
    js(&mut w, "c.close(); 0");
    w.run_tasks(1000);
    let n = js(&mut w, "times.length");
    for _ in 0..20 {
        sh.now.set(sh.now.get() + 100.0);
        w.run_tasks(100);
    }
    assert_eq!(js(&mut w, "times.length"), n);
}

/// Con hilo de audio: el hilo sigue aunque la pagina este ocupada (no la espera) y los eventos
/// vuelven despues. Solo se esperan condiciones.
#[test]
fn script_processor_with_the_audio_thread() {
    let (mut w, sh) = window();
    sh.audio_threaded.set(true);
    click(&mut w);
    let wait = |w: &mut Window, done: &str| {
        let end = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while js(w, done) != "true" {
            assert!(std::time::Instant::now() < end, "no se cumplio {done}");
            sh.now.set(sh.now.get() + 20.0);
            w.run_tasks(100);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    };
    js(
        &mut w,
        "var c = new AudioContext(), s = c.createConstantSource(), sp = c.createScriptProcessor(256, 1, 1), a = c.createAnalyser();
         var n = 0, heard = 0, d = new Float32Array(a.fftSize);
         s.offset.value = 0.25; s.connect(sp); sp.connect(a); a.connect(c.destination); s.start();
         sp.onaudioprocess = e => { n++; const i = e.inputBuffer.getChannelData(0), o = e.outputBuffer.getChannelData(0); heard = Math.max(heard, i[255]); for (let k = 0; k < 256; k++) o[k] = i[k] * 2; }; 0",
    );
    wait(&mut w, "n > 20 && heard === 0.25");
    // Lo escrito llega al que suena.
    wait(&mut w, "a.getFloatTimeDomainData(d); d.some(x => x === 0.5)");
    // Una tarea que ocupa la pagina: el reloj del contexto sigue.
    assert_eq!(js(&mut w, "const t = c.currentTime; let k = 0; while (c.currentTime < t + 0.3 && k < 5e7) k++; c.currentTime >= t + 0.3"), "true");
    let before: u32 = js(&mut w, "n").parse().unwrap();
    wait(&mut w, &format!("n > {before} + 20"));
    // Lo atrasado no se acumula: como mucho los bloques que se guardan.
    assert_eq!(js(&mut w, "c.close(); 0"), "0");
}

/// Los bloques cuentan en la memoria de la pagina.
#[test]
fn script_processor_memory_is_capped() {
    let (mut w, _sh) = window();
    let r = js(
        &mut w,
        "var c = new OfflineAudioContext(1, 128, 48000), made = 0, err = '';
         try { for (let i = 0; i < 200; i++) { c.createScriptProcessor(16384, 32, 32); made++; } } catch (e) { err = e.name; }
         made + ' ' + err",
    );
    let (made, err) = r.split_once(' ').unwrap();
    assert_eq!(err, "NotSupportedError", "{r}");
    assert!((20..60).contains(&made.parse::<u32>().unwrap()), "{r}");
}
