//! Los sensores de movimiento y orientacion desde los scripts (`sensors.js`), con el navegador de
//! mentira: lo que sale de la ventana y lo que se le dice a mano. Quien puede leerlos, cuando y con
//! que redondeo se prueba en `rsm-devices`; el recorrido entero en `crates/browser/tests/sensors.rs`.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::devices::*;
use rsm_webapi::*;
use std::cell::Cell;
use std::rc::Rc;

const HTML: &str = "<!DOCTYPE html><html><head></head><body></body></html>";

fn open(url: &str) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared { seed: Cell::new(1), ..Default::default() });
    shared.devices.set(true);
    window_with_shared(HTML, WindowOptions { url: url.into(), ..Default::default() }, shared)
}

fn page() -> (Window, Rc<Shared>) {
    let (mut w, sh) = open("https://example.test/page.html");
    js(&mut w, "self.log = []; self.thrown = f => { try { f(); return 'nada'; } catch (e) { return e.name + ': ' + e.message; } };");
    (w, sh)
}

fn take(sh: &Shared) -> Vec<DeviceOp> {
    std::mem::take(&mut *sh.device_ops.borrow_mut())
}

fn sense(kind: u8, interval_ms: u32) -> DeviceOp {
    DeviceOp::Sense { kind, interval_ms }
}

fn read(w: &mut Window, kind: u8, values: Option<[f64; 4]>) {
    let [x, y, z, a] = values.unwrap_or_default();
    w.device_event(DeviceEvent::Sensed { kind, available: values.is_some(), x, y, z, w: a });
    w.run_tasks(100);
}

fn log(w: &mut Window) -> String {
    js(w, "{ const out = log.join('|'); log.length = 0; out }")
}

const NAMES: &str = "[typeof DeviceMotionEvent, typeof DeviceOrientationEvent, typeof Sensor, typeof Accelerometer, typeof AbsoluteOrientationSensor,
    'ondevicemotion' in window, 'ondeviceorientation' in window, 'ondeviceorientationabsolute' in window].join()";

#[test]
fn sensors_are_only_for_secure_contexts_of_an_embedder_with_devices() {
    let (mut w, _) = page();
    assert_eq!(js(&mut w, NAMES), "function,function,function,function,function,true,true,true");
    // Como en Chrome, en un contexto inseguro no estan ni los eventos ni sus manejadores.
    let (mut w, sh) = open("http://example.test/");
    assert_eq!(js(&mut w, NAMES), "undefined,undefined,undefined,undefined,undefined,false,false,false");
    js(&mut w, "addEventListener('devicemotion', () => {}); addEventListener('deviceorientation', () => {})");
    assert!(take(&sh).is_empty());
}

#[test]
fn the_interfaces_have_the_shape_of_chrome() {
    let (mut w, _) = page();
    let script = "const members = C => Object.getOwnPropertyNames(C.prototype).filter(n => n !== 'constructor').sort().join(' ');
        [DeviceMotionEvent, DeviceMotionEventAcceleration, DeviceMotionEventRotationRate, DeviceOrientationEvent, Sensor, SensorErrorEvent, Accelerometer,
         LinearAccelerationSensor, GravitySensor, Gyroscope, OrientationSensor, AbsoluteOrientationSensor, RelativeOrientationSensor]
        .map(C => C.name + ':' + C.length + ' ' + Object.getPrototypeOf(C.prototype).constructor.name + ' ' + members(C)).join('\\n')";
    assert_eq!(
        js(&mut w, script),
        "DeviceMotionEvent:1 Event acceleration accelerationIncludingGravity interval rotationRate\n\
         DeviceMotionEventAcceleration:0 Object x y z\n\
         DeviceMotionEventRotationRate:0 Object alpha beta gamma\n\
         DeviceOrientationEvent:1 Event absolute alpha beta gamma\n\
         Sensor:0 EventTarget activated hasReading onactivate onerror onreading start stop timestamp\n\
         SensorErrorEvent:2 Event error\n\
         Accelerometer:0 Sensor x y z\n\
         LinearAccelerationSensor:0 Accelerometer \n\
         GravitySensor:0 Accelerometer \n\
         Gyroscope:0 Sensor x y z\n\
         OrientationSensor:0 Sensor populateMatrix quaternion\n\
         AbsoluteOrientationSensor:0 OrientationSensor \n\
         RelativeOrientationSensor:0 OrientationSensor "
    );
    assert_eq!(js(&mut w, "const e = new DeviceMotionEvent('devicemotion'); String([e.acceleration, e.rotationRate, e.interval, e.isTrusted])"), ",,0,false");
    assert_eq!(
        js(
            &mut w,
            "const f = new DeviceMotionEvent('x', { acceleration: { x: 1, z: 3 }, interval: 4 }); String([f.acceleration, f.acceleration.x, f.acceleration.y, f.acceleration.z, f.interval])"
        ),
        "[object DeviceMotionEventAcceleration],1,,3,4"
    );
    assert_eq!(js(&mut w, "thrown(() => new Sensor())"), "TypeError: Failed to construct 'Sensor': Illegal constructor");
    // Un miembro a `null` es un diccionario vacio.
    assert_eq!(
        js(
            &mut w,
            "const g = new DeviceMotionEvent('x', { acceleration: null, rotationRate: {} }); String([g.acceleration.x, g.rotationRate.alpha, g.accelerationIncludingGravity])"
        ),
        ",,"
    );
    let script = "const m = document.createEvent('DeviceMotionEvent'), o = document.createEvent('deviceorientationevent');
        String([m.type === '', m.acceleration, m.interval, o.alpha, o.absolute, m instanceof DeviceMotionEvent, o instanceof DeviceOrientationEvent,
            thrown(() => dispatchEvent(m)).startsWith('InvalidStateError')])";
    assert_eq!(js(&mut w, script), "true,,0,,false,true,true,true");
    let (mut w, _) = open("http://example.test/");
    js(&mut w, "self.thrown = f => { try { f(); return 'nada'; } catch (e) { return e.name; } };");
    assert_eq!(js(&mut w, "thrown(() => document.createEvent('DeviceMotionEvent'))"), "NotSupportedError");
}

#[test]
fn listening_on_the_window_asks_and_a_missing_sensor_says_so_once() {
    let (mut w, sh) = page();
    js(&mut w, "typeof DeviceMotionEvent; document.addEventListener('devicemotion', () => {}); addEventListener('click', () => {})");
    assert!(take(&sh).is_empty());
    js(
        &mut w,
        "addEventListener('devicemotion', e => log.push([e.isTrusted, e.interval, e.acceleration.x, e.accelerationIncludingGravity.z, e.rotationRate.alpha].join(' ')));
         ondeviceorientation = e => log.push('o ' + [e.alpha, e.beta, e.gamma, e.absolute].join(' '));",
    );
    let mut asked = take(&sh);
    asked.sort_by_key(|op| format!("{op:?}"));
    assert_eq!(asked, [sense(0, 16), sense(1, 16), sense(3, 16)]);
    for kind in [0, 1, 3, 0, 1, 3] {
        read(&mut w, kind, None);
    }
    assert_eq!(log(&mut w), "true 16   |o    false");
    js(&mut w, "ondeviceorientationabsolute = () => {}");
    assert_eq!(take(&sh), [sense(2, 16)]);
}

#[test]
fn readings_become_motion_and_orientation_events() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "const v = o => [o.x ?? o.alpha, o.y ?? o.beta, o.z ?? o.gamma].join(' ');
         ondevicemotion = e => log.push([v(e.acceleration), v(e.accelerationIncludingGravity), v(e.rotationRate)].join('/'));
         ondeviceorientation = e => log.push('o ' + [e.alpha, e.beta, e.gamma, e.absolute].join(' '));
         ondeviceorientationabsolute = e => log.push('a ' + [e.alpha, e.beta, e.gamma, e.absolute].join(' '));",
    );
    take(&sh);
    // Quieto sobre la mesa: la gravedad esta en z y no hay mas aceleracion.
    read(&mut w, 3, Some([0.0, 0.0, 0.0, 1.0]));
    read(&mut w, 0, Some([0.0, 0.0, 9.8, 0.0]));
    read(&mut w, 1, Some([std::f64::consts::PI / 2.0, 0.0, 0.0, 0.0]));
    assert_eq!(log(&mut w), "o 0 0 0 false|0 0 0/0 0 9.8/90 0 0");
    // La misma orientacion no se repite; otra, si.
    read(&mut w, 3, Some([0.0, 0.0, 0.0, 1.0]));
    assert_eq!(log(&mut w), "0 0 0/0 0 9.8/90 0 0");
    let half = std::f64::consts::FRAC_1_SQRT_2;
    read(&mut w, 2, Some([0.0, 0.0, half, half]));
    assert_eq!(log(&mut w), "a 90 0 0 true");
}

#[test]
fn a_sensor_asks_reads_and_stops() {
    let (mut w, sh) = page();
    js(
        &mut w,
        "self.a = new Accelerometer(); a.onactivate = () => log.push('activo'); a.onreading = () => log.push([a.x, a.y, a.z, a.hasReading, a.activated].join(' '));
         a.onerror = e => log.push(e.error.name + ': ' + e.error.message);",
    );
    assert!(take(&sh).is_empty());
    assert_eq!(js(&mut w, "[a.x, a.timestamp, a.hasReading, a.activated].join()"), ",,false,false");
    // Sin frecuencia, 5 por segundo.
    js(&mut w, "a.start(); a.start()");
    assert_eq!(take(&sh), [sense(0, 200)]);
    // Otro mas rapido acorta el intervalo, nunca por debajo de 60 por segundo, y al pararlo vuelve.
    js(&mut w, "self.b = new Accelerometer({ frequency: 1000 }); b.start()");
    assert_eq!(take(&sh), [sense(0, 16)]);
    js(&mut w, "b.stop()");
    assert_eq!(take(&sh), [sense(0, 200)]);
    read(&mut w, 0, Some([0.1, 0.2, 9.8, 0.0]));
    assert_eq!(log(&mut w), "activo|0.1 0.2 9.8 true true");
    js(&mut w, "a.stop()");
    assert_eq!(take(&sh), [sense(0, 0)]);
    assert_eq!(js(&mut w, "[a.x, a.hasReading, a.activated].join()"), ",false,false");
    read(&mut w, 0, Some([1.0, 1.0, 1.0, 0.0]));
    assert_eq!(log(&mut w), "");
    // Sin el sensor en el equipo: el fallo de Chrome, y deja de pedirlo.
    js(&mut w, "a.start()");
    take(&sh);
    read(&mut w, 0, None);
    assert_eq!(log(&mut w), "NotReadableError: Could not connect to a sensor");
    assert_eq!(take(&sh), [sense(0, 0)]);
    assert_eq!(js(&mut w, "a.activated"), "false");
}

#[test]
fn an_orientation_sensor_fills_matrices() {
    let (mut w, sh) = page();
    js(&mut w, "self.s = new RelativeOrientationSensor(); s.start()");
    assert_eq!(take(&sh), [sense(3, 200)]);
    assert_eq!(
        js(&mut w, "thrown(() => s.populateMatrix(new Float32Array(16)))"),
        "NotReadableError: Failed to execute 'populateMatrix' on 'OrientationSensor': Orientation data is not available."
    );
    read(&mut w, 3, Some([0.0, 0.0, 1.0, 0.0]));
    assert_eq!(js(&mut w, "s.quaternion.join() + ' ' + Object.isFrozen(s.quaternion)"), "0,0,1,0 true");
    let script = "const f = new Float32Array(16), m = new DOMMatrix(); s.populateMatrix(f); s.populateMatrix(m);
        [f[0], f[5], f[10], f[15], m.m11, m.m22, m.m33, m.m44].join()";
    assert_eq!(js(&mut w, script), "-1,-1,1,1,-1,-1,1,1");
    assert_eq!(
        js(&mut w, "thrown(() => s.populateMatrix(new Float64Array(3)))"),
        "TypeError: Failed to execute 'populateMatrix' on 'OrientationSensor': Target buffer is too small."
    );
    assert_eq!(
        js(&mut w, "thrown(() => s.populateMatrix(DOMMatrixReadOnly.fromMatrix()))"),
        "TypeError: Failed to execute 'populateMatrix' on 'OrientationSensor': parameter 1 is not of type '(Float32Array or Float64Array or DOMMatrix)'."
    );
}

#[test]
fn the_policy_takes_the_sensors_away() {
    let (mut w, sh) = page();
    sh.sensors_blocked.set(true);
    assert_eq!(
        js(&mut w, "thrown(() => new Gyroscope())"),
        "SecurityError: Failed to construct 'Gyroscope': Access to sensor features is disallowed by permissions policy"
    );
    js(&mut w, "addEventListener('devicemotion', () => {}); ondeviceorientation = () => {}");
    assert!(take(&sh).is_empty());
}

/// El guion se carga cuando la pagina ya ha cambiado todo lo de fabrica, y no usa nada suyo.
#[test]
fn the_sensor_script_uses_nothing_of_the_page() {
    let traps = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap();
    let (mut w, _) = open("https://example.com/");
    js(&mut w, &traps);
    js(
        &mut w,
        "var out = '';
        spy(['DeviceMotionEvent', 'DeviceOrientationEvent', 'Sensor', 'SensorErrorEvent', 'Accelerometer', 'Gyroscope', 'RelativeOrientationSensor']);
        const s = new RelativeOrientationSensor({ frequency: 30 }), g = new GravitySensor(), a = new Gyroscope();
        s.onreading = () => { out += 'r '; }; g.onreading = () => { out += 'g '; }; a.onerror = e => { out += e.error.name + ' '; };
        s.start(); g.start(); a.start();
        ondevicemotion = e => { out += 'm ' + e.accelerationIncludingGravity.z + ' '; };
        ondeviceorientation = e => { out += 'o ' + e.beta + ' '; }; ''",
    );
    read(&mut w, 3, Some([0.0, 0.0, 0.0, 1.0]));
    read(&mut w, 0, Some([0.0, 0.0, 9.8, 0.0]));
    read(&mut w, 1, None);
    assert_eq!(js(&mut w, "on = false; out"), "r o 0 g NotReadableError m 9.8 ");
    assert_eq!(js(&mut w, "String(seen)"), "");
}
