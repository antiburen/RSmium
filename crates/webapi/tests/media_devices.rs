//! `navigator.mediaDevices` y el estado de camara y microfono desde los scripts, con el navegador
//! de mentira: lo que sale de la ventana y lo que se le contesta a mano. Lo que ve cada documento
//! se prueba en `rsm-capture` y el recorrido entero en `crates/browser/tests/capture.rs`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::capture::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;

const HTML: &str = "<!DOCTYPE html><html><head></head><body></body></html>";

fn open(url: &str, frame_depth: u8, capture: bool) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.capture.set(capture);
    window_with_shared(HTML, WindowOptions { url: url.into(), frame_depth, ..Default::default() }, shared)
}

fn page() -> (Window, Rc<Shared>) {
    open("https://example.test/dir/page.html", 0, true)
}

fn take(sh: &Shared) -> Vec<CaptureOp> {
    std::mem::take(&mut *sh.capture_ops.borrow_mut())
}

fn entry(kind: DeviceKind, id: &str, label: &str, group: &str) -> MediaDevice {
    MediaDevice { kind, id: id.into(), label: label.into(), group: group.into() }
}

#[test]
fn solo_existe_en_documentos_seguros_de_quien_captura() {
    let (mut w, _) = page();
    assert_eq!(js(&mut w, "'mediaDevices' in navigator"), "true");
    assert_eq!(js(&mut w, "navigator.mediaDevices === navigator.mediaDevices"), "true");
    assert_eq!(js(&mut w, "Object.prototype.toString.call(navigator.mediaDevices)"), "[object MediaDevices]");
    assert_eq!(js(&mut w, "navigator.mediaDevices instanceof EventTarget"), "true");
    assert_eq!(js(&mut w, "navigator.mediaDevices.enumerateDevices.length"), "0");
    assert_eq!(js(&mut w, "'getUserMedia' in navigator.mediaDevices"), "false");
    for (url, capture) in [("http://example.test/", true), ("https://example.test/", false)] {
        let (mut w, sh) = open(url, 0, capture);
        assert_eq!(js(&mut w, "'mediaDevices' in navigator"), "false", "{url} {capture}");
        assert_eq!(js(&mut w, "typeof MediaDevices + typeof InputDeviceInfo"), "undefinedundefined", "{url}");
        assert!(take(&sh).is_empty());
    }
}

#[test]
fn enumera_lo_que_manda_el_navegador() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "self.log = [];
         navigator.mediaDevices.enumerateDevices().then(l => { self.list = l; log.push(l.length); });
         navigator.mediaDevices.enumerateDevices().then(l => log.push('second ' + l.length));",
    );
    let ops = take(&sh);
    assert_eq!(ops.first(), Some(&CaptureOp::Watch));
    let requests: Vec<u32> = ops.iter().filter_map(|o| if let CaptureOp::Enumerate { request } = o { Some(*request) } else { None }).collect();
    assert_eq!(requests.len(), 2);
    // En otro orden, y una respuesta de nadie.
    let answer = |w: &mut Window, request, devices| {
        w.capture_event(CaptureEvent::Devices { request, devices });
        w.run_tasks(10);
    };
    answer(&mut w, requests[1], Vec::new());
    answer(&mut w, 999, Vec::new());
    let devices = vec![
        entry(DeviceKind::AudioInput, "", "", ""),
        entry(DeviceKind::VideoInput, "abc", "Camara", "def"),
        entry(DeviceKind::AudioOutput, "default", "Default - Altavoces", "0"),
    ];
    answer(&mut w, requests[0], devices);
    assert_eq!(js(&mut w, "log.join()"), "second 0,3");
    assert_eq!(
        js(&mut w, "list.map(d => d.constructor.name + ' ' + d.kind).join()"),
        "InputDeviceInfo audioinput,InputDeviceInfo videoinput,MediaDeviceInfo audiooutput"
    );
    assert_eq!(js(&mut w, "[list[1].deviceId, list[1].label, list[1].groupId].join()"), "abc,Camara,def");
    assert_eq!(js(&mut w, "JSON.stringify(list[2])"), r#"{"deviceId":"default","kind":"audiooutput","label":"Default - Altavoces","groupId":"0"}"#);
    assert_eq!(js(&mut w, "JSON.stringify([list[0].getCapabilities(), list[1].getCapabilities()])"), r#"[{},{"deviceId":"abc","groupId":"def"}]"#);
    assert_eq!(js(&mut w, "list[1] instanceof MediaDeviceInfo"), "true");
    assert_eq!(js(&mut w, "'getCapabilities' in list[2]"), "false");
    assert_eq!(js(&mut w, "try { new MediaDeviceInfo(); 'no' } catch (e) { e.name }"), "TypeError");
    assert_eq!(js(&mut w, "try { Object.getOwnPropertyDescriptor(MediaDeviceInfo.prototype, 'label').get.call({}); 'no' } catch (e) { e.name }"), "TypeError");
    js(&mut w, "navigator.mediaDevices.enumerateDevices.call({}).catch(e => log.push(e.name))");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.at(-1)"), "TypeError");
}

#[test]
fn devicechange_por_el_manejador_y_por_oyentes() {
    let (mut w, _) = page();
    js(
        &mut w,
        "self.log = [];
         navigator.mediaDevices.ondevicechange = e => log.push('on ' + e.type + ' ' + e.isTrusted);
         navigator.mediaDevices.addEventListener('devicechange', e => log.push(e.target === navigator.mediaDevices));",
    );
    w.capture_event(CaptureEvent::Changed);
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join()"), "on devicechange true,true");
}

/// `permissions.query` de camara y microfono: lo decidido, con la politica de permisos, y `change`
/// cuando cambia.
#[test]
fn permisos_de_camara_y_microfono_al_dia() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "self.log = [];
         navigator.permissions.query({ name: 'camera' }).then(s => {
           self.cam = s;
           s.onchange = () => log.push('cam ' + s.state);
         });
         navigator.permissions.query({ name: 'microphone' }).then(s => {
           self.mic = s;
           s.addEventListener('change', e => log.push('mic ' + e.target.state));
         });
         navigator.permissions.query({ name: 'midi' }).then(s => { self.midi = s; s.onchange = () => log.push('midi') });",
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "[cam.state, cam.name, mic.state, mic.name].join()"), "prompt,video_capture,prompt,audio_capture");
    let changed = |w: &mut Window, saved: Option<bool>| {
        sh.permission_saved.set(saved);
        w.permissions_changed();
        w.run_tasks(10);
    };
    changed(&mut w, Some(true));
    assert_eq!(js(&mut w, "log.join()"), "cam granted,mic granted");
    assert_eq!(js(&mut w, "cam.state + midi.state"), "grantedprompt");
    // Sin cambio no hay aviso.
    changed(&mut w, Some(true));
    assert_eq!(js(&mut w, "log.length"), "2");
    changed(&mut w, Some(false));
    assert_eq!(js(&mut w, "log.join()"), "cam granted,mic granted,cam denied,mic denied");
    changed(&mut w, None);
    assert_eq!(js(&mut w, "cam.state"), "prompt");
}

#[test]
fn la_politica_de_permisos_y_los_marcos() {
    let ask = |frame: u8, allowed: Option<bool>, saved: Option<bool>| {
        let (mut w, sh) = open("https://example.test/", frame, true);
        sh.capture_allowed.set(allowed);
        sh.permission_saved.set(saved);
        js(&mut w, "navigator.permissions.query({ name: 'camera' }).then(s => self.got = s.state)");
        w.run_tasks(10);
        js(&mut w, "got")
    };
    assert_eq!(ask(0, Some(false), Some(true)), "denied");
    assert_eq!(ask(1, Some(false), Some(true)), "denied");
    // Con `allow`, el marco ve lo decidido para la pestana.
    assert_eq!(ask(1, Some(true), Some(true)), "granted");
    assert_eq!(ask(1, Some(true), None), "prompt");
    // Sin saber la politica, un marco se trata como uno sin `allow`.
    assert_eq!(ask(1, None, Some(true)), "denied");
    assert_eq!(ask(0, None, Some(true)), "granted");
}

/// Un flujo de mentira.
#[derive(Debug)]
struct Quiet;

impl AudioFeed for Quiet {
    fn rate(&self) -> u32 {
        48_000
    }
    fn read(&self, _: &mut Vec<f32>, _: usize) -> usize {
        0
    }
    fn reader(&self) -> std::sync::Arc<dyn AudioFeed> {
        std::sync::Arc::new(Quiet)
    }
}

fn with_streams() -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.capture.set(true);
    shared.capture_streams.set(true);
    let options = WindowOptions { url: "https://example.test/".into(), ..Default::default() };
    window_with_shared(HTML, options, shared)
}

fn event(w: &mut Window, event: CaptureEvent) {
    w.capture_event(event);
    w.run_tasks(10);
}

fn opened(request: u32, stream: u32) -> CaptureEvent {
    let device = entry(DeviceKind::AudioInput, "abc", "Micro", "def");
    CaptureEvent::Opened { request, stream, device, feed: std::sync::Arc::new(Quiet) }
}

/// Las peticiones de abrir: (numero, `exact`, `ideal`).
fn asked(sh: &Shared) -> Vec<(u32, String, String)> {
    let open = |o| if let CaptureOp::Open { request, exact, ideal } = o { Some((request, exact, ideal)) } else { None };
    take(sh).into_iter().filter_map(open).collect()
}

#[test]
fn get_user_media_pide_lo_que_se_le_dice() {
    let (mut w, sh) = with_streams();
    assert_eq!(js(&mut w, "navigator.mediaDevices.getUserMedia.length"), "0");
    assert_eq!(js(&mut w, "navigator.mediaDevices.getSupportedConstraints().deviceId"), "true");
    js(
        &mut w,
        "self.log = [];
         const ask = c => navigator.mediaDevices.getUserMedia(c).then(() => log.push('ok'), e => log.push(e.name + (e.constraint ? ' ' + e.constraint : '')));
         ask(); ask({}); ask({audio: false, video: false}); ask(1);
         ask({video: true}); ask({audio: true, video: {}});
         ask({audio: {deviceId: {exact: ''}}}); ask({audio: {deviceId: {exact: 'x'.repeat(65)}}});
         navigator.mediaDevices.getUserMedia.call({}, {audio: true}).catch(e => log.push('this ' + e.name));",
    );
    w.run_tasks(10);
    assert_eq!(
        js(&mut w, "log.join()"),
        "TypeError,TypeError,TypeError,TypeError,NotReadableError,NotReadableError,OverconstrainedError deviceId,OverconstrainedError deviceId,this TypeError"
    );
    assert!(asked(&sh).is_empty());
    js(
        &mut w,
        "ask({audio: true}); ask({audio: {deviceId: 'a'}}); ask({audio: {deviceId: ['b', 'c']}});
         ask({audio: {deviceId: {exact: ['d']}, echoCancellation: true}}); ask({audio: {deviceId: {ideal: 'e'.repeat(65)}}});",
    );
    let got: Vec<(String, String)> = asked(&sh).into_iter().map(|a| (a.1, a.2)).collect();
    let want = [("", ""), ("", "a"), ("", "b"), ("d", ""), ("", "")];
    assert_eq!(got, want.map(|(a, b)| (a.to_string(), b.to_string())));
}

#[test]
fn las_pistas_paran_el_flujo_cuando_no_queda_ninguna() {
    let (mut w, sh) = with_streams();
    js(&mut w, "self.got = null; navigator.mediaDevices.getUserMedia({audio: true}).then(s => { self.got = s; });");
    let request = asked(&sh)[0].0;
    event(&mut w, opened(request, 7));
    assert_eq!(
        js(&mut w, "[got instanceof MediaStream, got instanceof EventTarget, got.active, got.getTracks().length, got.getVideoTracks().length].join()"),
        "true,true,true,1,0"
    );
    assert_eq!(js(&mut w, "got.id.length + ' ' + (got.getTrackById(got.getTracks()[0].id) === got.getAudioTracks()[0])"), "36 true");
    assert_eq!(
        js(
            &mut w,
            "self.t = got.getTracks()[0]; [t.kind, t.label, t.enabled, t.muted, t.readyState, t.getSettings().deviceId, t.getSettings().groupId, t.getSettings().sampleRate].join()"
        ),
        "audio,Micro,true,false,live,abc,def,48000"
    );
    // El flujo sigue mientras quede un clon.
    js(&mut w, "self.copy = got.clone(); t.stop(); t.stop();");
    assert_eq!(
        js(&mut w, "[t.readyState, got.active, copy.active, copy.id === got.id, copy.getTracks()[0].id === t.id].join()"),
        "ended,false,true,false,false"
    );
    assert!(take(&sh).is_empty());
    js(&mut w, "copy.getTracks()[0].stop();");
    assert_eq!(take(&sh), [CaptureOp::Stop { stream: 7 }]);
}

#[test]
fn lo_que_cierra_el_navegador_acaba_las_pistas() {
    let (mut w, sh) = with_streams();
    js(
        &mut w,
        "self.log = [];
         navigator.mediaDevices.getUserMedia({audio: true}).then(s => {
             const t = s.getTracks()[0];
             t.onended = () => log.push('ended ' + t.readyState + ' ' + s.active);
             const other = t.clone();
             other.addEventListener('ended', () => log.push('clone'));
         });
         navigator.mediaDevices.getUserMedia({audio: true}).catch(e => log.push(e.name));",
    );
    let requests: Vec<u32> = asked(&sh).iter().map(|a| a.0).collect();
    event(&mut w, opened(requests[0], 3));
    event(&mut w, CaptureEvent::Failed { request: requests[1], error: CaptureError::NotAllowed });
    event(&mut w, CaptureEvent::Ended { stream: 3 });
    assert_eq!(js(&mut w, "log.join()"), "NotAllowedError,ended ended false,clone");
    // Ya no hay nada que parar; y lo que llegue para una peticion de nadie se suelta.
    assert!(take(&sh).is_empty());
    event(&mut w, opened(999, 9));
    assert_eq!(take(&sh), [CaptureOp::Stop { stream: 9 }]);
}

#[test]
fn get_constraints_devuelve_una_copia_de_lo_que_se_entiende() {
    let (mut w, sh) = with_streams();
    js(
        &mut w,
        "self.asked = {deviceId: {ideal: ['abc', 'x']}, echoCancellation: true};
         self.log = [];
         navigator.mediaDevices.getUserMedia({audio: asked}).then(s => {
             self.t = s.getTracks()[0];
             log.push(JSON.stringify(t.getConstraints()));
             log.push(t.getConstraints() !== t.getConstraints());
             asked.deviceId.ideal[0] = 'otro';
             log.push(JSON.stringify(s.clone().getTracks()[0].getConstraints()));
             return t.applyConstraints({deviceId: 'abc', track: t});
         }).then(() => {
             log.push(JSON.stringify(t.getConstraints()));
             return t.applyConstraints({deviceId: {exact: 'otro'}});
         }).catch(e => log.push(e.name + ' ' + e.constraint + ' ' + JSON.stringify(t.getConstraints())));",
    );
    let request = asked(&sh)[0].0;
    event(&mut w, opened(request, 1));
    w.run_tasks(10);
    let kept = r#"{"deviceId":{"ideal":["abc","x"]}}"#;
    let applied = r#"{"deviceId":"abc"}"#;
    assert_eq!(js(&mut w, "log.join(';')"), format!("{kept};true;{kept};{applied};OverconstrainedError deviceId {applied}"));
}

#[test]
fn mil_flujos_parados_y_soltados_no_dejan_nada() {
    let (mut w, sh) = with_streams();
    js(
        &mut w,
        "self.refs = [];
         self.open = () => navigator.mediaDevices.getUserMedia({audio: {deviceId: 'abc'}}).then(s => {
             const t = s.getTracks()[0];
             // Ciclos por todas partes: la pista, su flujo, sus clones y sus manejadores.
             t.stream = s;
             t.onended = () => s;
             const c = s.clone(), twin = c.getTracks()[0];
             twin.stream = c;
             const both = new MediaStream([t, twin]);
             t.both = both;
             both.onaddtrack = () => t;
             refs.push(new WeakRef(s), new WeakRef(t), new WeakRef(c), new WeakRef(twin), new WeakRef(both));
             t.stop();
             twin.stop();
         });",
    );
    let feed: std::sync::Arc<dyn AudioFeed> = std::sync::Arc::new(Quiet);
    for stream in 1..=1000 {
        js(&mut w, "open();");
        let request = asked(&sh)[0].0;
        let device = entry(DeviceKind::AudioInput, "abc", "Micro", "def");
        event(&mut w, CaptureEvent::Opened { request, stream, device, feed: feed.clone() });
        assert_eq!(take(&sh), [CaptureOp::Stop { stream }]);
    }
    w.run_tasks(10);
    assert_eq!(js(&mut w, "refs.length"), "5000");
    w.collect_garbage();
    w.collect_garbage();
    assert_eq!(js(&mut w, "refs.filter(r => r.deref()).length"), "0");
    // Ni una pista viva de Rust sujeta el anillo.
    assert_eq!(std::sync::Arc::strong_count(&feed), 1);
}

/// Un microfono que siempre da 0,5, un cuanto por lectura.
#[derive(Debug)]
struct Half;

impl AudioFeed for Half {
    fn rate(&self) -> u32 {
        48_000
    }
    fn read(&self, out: &mut Vec<f32>, max: usize) -> usize {
        let n = max.min(128);
        out.resize(out.len() + 2 * n, 0.5);
        n
    }
    fn reader(&self) -> std::sync::Arc<dyn AudioFeed> {
        std::sync::Arc::new(Half)
    }
}

/// Corre tareas y adelanta el reloj hasta que `done` se cumple.
fn run_until(w: &mut Window, sh: &Shared, done: &str) {
    for _ in 0..10_000 {
        if js(w, done) == "true" {
            return;
        }
        if w.run_tasks(100) == 0 {
            match w.next_wakeup() {
                Some(t) if t > sh.now.get() => sh.now.set(t),
                Some(_) => {}
                None => sh.now.set(sh.now.get() + 10.0),
            }
        }
    }
    panic!("no se cumplio {done}");
}

/// Un gesto del usuario: sin el, un `AudioContext` no arranca.
fn click(w: &mut Window) {
    let root = w.document().root();
    let data = MouseData { client_x: 1.0, client_y: 1.0, detail: 1, ..Default::default() };
    w.dispatch_event(Some(root), TrustedEvent::Mouse { kind: "click".into(), data });
}

/// Un `AudioContext` en marcha, un analizador (`a`) y `heard(v)`: si lo ultimo que le llego vale
/// `v` entero.
const LISTENING: &str = "var c = new AudioContext(), a = c.createAnalyser(), data = new Float32Array(64);
     self.heard = v => { a.getFloatTimeDomainData(data); return data.every(x => Math.abs(x - v) < 1e-6); };
     0";

#[test]
fn el_microfono_entra_en_el_grafo_mientras_su_pista_vive_y_esta_encendida() {
    let (mut w, sh) = with_streams();
    js(&mut w, "navigator.mediaDevices.getUserMedia({ audio: true }).then(s => { self.mic = s; }); 0");
    let request = asked(&sh)[0].0;
    let device = entry(DeviceKind::AudioInput, "abc", "Micro", "def");
    event(&mut w, CaptureEvent::Opened { request, stream: 1, device, feed: std::sync::Arc::new(Half) });
    click(&mut w);
    js(&mut w, LISTENING);
    js(&mut w, "var s = c.createMediaStreamSource(mic); s.connect(a); var t = mic.getAudioTracks()[0]; 0");
    assert_eq!(
        js(
            &mut w,
            "[s.constructor.name, s instanceof AudioNode, s.mediaStream === mic, s.numberOfInputs, s.numberOfOutputs, s.channelCount, s.channelCountMode].join()"
        ),
        "MediaStreamAudioSourceNode,true,true,0,1,2,max"
    );
    run_until(&mut w, &sh, "heard(0.5)");
    js(&mut w, "t.enabled = false; 0");
    run_until(&mut w, &sh, "heard(0)");
    js(&mut w, "t.enabled = true; 0");
    run_until(&mut w, &sh, "heard(0.5)");
    js(&mut w, "t.stop(); 0");
    run_until(&mut w, &sh, "heard(0)");
    // De una pista ya acabada se puede hacer, y no suena.
    assert_eq!(js(&mut w, "new MediaStreamAudioSourceNode(c, { mediaStream: mic }).numberOfOutputs"), "1");
}

#[test]
fn lo_que_llega_al_destino_de_flujo_sale_por_su_pista() {
    let (mut w, sh) = with_streams();
    click(&mut w);
    js(&mut w, LISTENING);
    js(
        &mut w,
        "var d = c.createMediaStreamDestination(), k = c.createConstantSource(), t = d.stream.getTracks()[0];
         k.offset.value = 0.25; k.connect(d); k.start();
         var back = c.createMediaStreamSource(d.stream); back.connect(a); 0",
    );
    assert_eq!(
        js(&mut w, "[d.constructor.name, d.numberOfInputs, d.numberOfOutputs, d.channelCount, d.channelCountMode, d.stream === d.stream].join()"),
        "MediaStreamAudioDestinationNode,1,0,2,explicit,true"
    );
    assert_eq!(
        js(&mut w, "[t.kind, t.label, t.readyState, t.enabled, t.getSettings().channelCount].join()"),
        "audio,MediaStreamAudioDestinationNode,live,true,2"
    );
    run_until(&mut w, &sh, "heard(0.25)");
    js(&mut w, "t.enabled = false; 0");
    run_until(&mut w, &sh, "heard(0)");
    js(&mut w, "t.enabled = true; 0");
    run_until(&mut w, &sh, "heard(0.25)");
    // En otro contexto tambien suena, y un clon sigue vivo cuando se para la original.
    js(
        &mut w,
        "var c2 = new AudioContext(), a2 = c2.createAnalyser(), copy = t.clone(), data2 = new Float32Array(64);
         c2.createMediaStreamSource(new MediaStream([copy])).connect(a2); c2.resume(); t.stop(); 0",
    );
    run_until(&mut w, &sh, "heard(0) && (a2.getFloatTimeDomainData(data2), data2.every(x => x === 0.25))");
    // Nada que decirle al navegador: el sonido es del documento.
    js(&mut w, "copy.stop(); 0");
    w.run_tasks(10);
    assert!(take(&sh).is_empty());
}

#[test]
fn lo_que_no_vale_como_flujo() {
    let (mut w, sh) = with_streams();
    js(
        &mut w,
        "var c = new AudioContext(), o = new OfflineAudioContext(1, 128, 48000);
         self.tried = f => { try { f(); return 'no'; } catch (e) { return e.name + ': ' + e.message; } }; 0",
    );
    let on = "Failed to execute 'createMediaStreamSource' on 'AudioContext': ";
    assert_eq!(js(&mut w, "tried(() => c.createMediaStreamSource())"), format!("TypeError: {on}1 argument required, but only 0 present."));
    assert_eq!(js(&mut w, "tried(() => c.createMediaStreamSource({}))"), format!("TypeError: {on}parameter 1 is not of type 'MediaStream'."));
    assert_eq!(js(&mut w, "tried(() => c.createMediaStreamSource(new MediaStream()))"), format!("InvalidStateError: {on}MediaStream has no audio track"));
    assert_eq!(js(&mut w, "'createMediaStreamSource' in o"), "false");
    assert!(js(&mut w, "tried(() => new MediaStreamAudioDestinationNode(o))").ends_with("is not of type 'AudioContext'."));
    assert!(js(&mut w, "tried(() => new MediaStreamAudioSourceNode(c, {}))").contains("Required member is undefined."));
    assert!(take(&sh).is_empty());
    // Sin flujos en la ventana no hay donde dejar el sonido.
    let (mut w, _) = page();
    js(&mut w, "self.tried = f => { try { f(); return 'no'; } catch (e) { return e.name; } }; var c = new AudioContext(); 0");
    assert_eq!(js(&mut w, "tried(() => c.createMediaStreamDestination())"), "NotSupportedError");
    assert_eq!(js(&mut w, "tried(() => c.createMediaStreamSource({}))"), "TypeError");
}

/// `stream.js` se carga cuando la pagina ya ha cambiado todo lo de fabrica, y no usa nada suyo.
#[test]
fn los_nodos_de_flujo_no_usan_nada_de_la_pagina() {
    let (mut w, sh) = with_streams();
    js(&mut w, "navigator.mediaDevices.getUserMedia({ audio: true }).then(s => { self.mic = s; }); 0");
    let request = asked(&sh)[0].0;
    let device = entry(DeviceKind::AudioInput, "abc", "Micro", "def");
    event(&mut w, CaptureEvent::Opened { request, stream: 1, device, feed: std::sync::Arc::new(Half) });
    click(&mut w);
    js(&mut w, "document.body.innerHTML = '<audio id=a></audio>'; var el = document.getElementById('a'); el.srcObject = mic; 0");
    assert_eq!(js(&mut w, "el.srcObject === mic && el.currentSrc === ''"), "true");
    js(&mut w, &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap());
    js(&mut w, "spy(); 0");
    // Lo que hace sonar un elemento, que ademas es aqui quien carga `audio.js`.
    let node = w.document().element_by_id("a").unwrap();
    assert!(w.media_stream(node, StreamPlayback::Open));
    for op in [StreamPlayback::Run(true), StreamPlayback::Volume(0.5), StreamPlayback::Active, StreamPlayback::Run(false), StreamPlayback::Close] {
        assert!(w.media_stream(node, op), "{op:?}");
        w.run_tasks(100);
    }
    // Cerrado se olvida: no queda nada que mandar.
    for op in [StreamPlayback::Run(true), StreamPlayback::Close] {
        assert!(!w.media_stream(node, op), "{op:?}");
    }
    js(
        &mut w,
        "var c = new AudioContext(), s = c.createMediaStreamSource(mic), d = c.createMediaStreamDestination();
         s.connect(d); var made = [s.mediaStream === mic, d.stream.id.length, new MediaStreamAudioSourceNode(c, { __proto__: null, mediaStream: d.stream }).channelCount];
         var bad = ''; try { c.createMediaStreamSource({ __proto__: null }); } catch (e) { bad = e.name; } 0",
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "on = false; made[0] + ' ' + made[1] + ' ' + made[2] + ' ' + bad"), "true 36 2 TypeError");
    assert_eq!(js(&mut w, "String(seen)"), "");
}
