//! Las primitivas de `sensors.js`: `devicemotion`, `deviceorientation*` y la familia `Sensor`, solo
//! en contextos seguros. La pagina solo dice que sensor quiere y cada cuanto; el navegador comprueba,
//! lee solo mientras este a la vista y redondea antes de contestar.

use crate::{Lazy, Native, load, num, receive, send, trusted};
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_core::bind::{call, get};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_host::devices::{DeviceEvent, DeviceOp, Policy};
use std::rc::Rc;

const SENSORS: Lazy = Lazy {
    names: &[
        "DeviceMotionEvent",
        "DeviceMotionEventAcceleration",
        "DeviceMotionEventRotationRate",
        "DeviceOrientationEvent",
        "Sensor",
        "SensorErrorEvent",
        "Accelerometer",
        "LinearAccelerationSensor",
        "GravitySensor",
        "Gyroscope",
        "OrientationSensor",
        "AbsoluteOrientationSensor",
        "RelativeOrientationSensor",
    ],
    misc: "sensorsApi",
    script: include_str!("sensors.js"),
    url: "rsm:sensors",
    natives: &[
        ("sense", 2, sense as Native),
        ("allowed", 1, allowed),
        ("atan2", 2, atan2),
        ("asin", 1, asin),
        ("matrix", 2, matrix),
        ("trusted", 1, trusted),
        ("fire", 2, fire),
    ],
};

/// Los flujos del navegador, en el orden de los de `sensors.js`.
const POLICIES: [&[Policy]; 4] = [
    &[Policy::Accelerometer],
    &[Policy::Gyroscope],
    &[Policy::Accelerometer, Policy::Gyroscope, Policy::Magnetometer],
    &[Policy::Accelerometer, Policy::Gyroscope],
];

pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if rsm_webapi_core::page::secure_context(cx) {
        SENSORS.install(cx, rt)?;
    }
    Ok(())
}

fn permitted(cx: &Cx, kind: usize) -> bool {
    POLICIES.get(kind).is_some_and(|all| cx.with_host(|h, _| all.iter().all(|&p| h.device_allowed(p))))
}

fn sense(cx: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    let (kind, interval_ms) = (num(call.arg(0)) as u8, num(call.arg(1)));
    // El documento en blanco de un marco no tiene canal con el navegador: para el no hay sensores.
    if rsm_webapi_core::blank::is_blank_frame(cx) {
        if interval_ms > 0 {
            receive(cx, DeviceEvent::Sensed { kind, available: false, x: 0.0, y: 0.0, z: 0.0, w: 0.0 });
        }
    } else {
        send(cx, DeviceOp::Sense { kind, interval_ms });
    }
    Ok(Value::UNDEFINED)
}

fn allowed(cx: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    Ok(Value::boolean(permitted(cx, num(call.arg(0)) as usize)))
}

fn atan2(_: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    let (y, x) = (call.arg(0).as_number().unwrap_or(0.0), call.arg(1).as_number().unwrap_or(0.0));
    Ok(Value::number(y.atan2(x)))
}

fn asin(_: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    Ok(Value::number(call.arg(0).as_number().unwrap_or(0.0).asin()))
}

/// Escribe los 16 numeros de `values` en una matriz de la pagina: 0, hecho; 1, no es una; 2, no
/// caben.
fn matrix(cx: &Rc<Cx>, rt: &mut Runtime, c: &CallInfo) -> Res<Value> {
    let (target, values) = (c.arg(0), c.arg(1));
    if matches!(rt.typed_array_type(target), Some("Float32Array" | "Float64Array")) {
        let length = get(cx, rt, target, "length")?.as_number().unwrap_or(0.0);
        if length < 16.0 {
            return Ok(Value::number(2.0));
        }
        for i in 0..16 {
            let name = i.to_string();
            let v = get(cx, rt, values, &name)?;
            rt.define_property(target, &name, v, true).map_err(|e| cx.jerr(e))?;
        }
        return Ok(Value::number(0.0));
    }
    let write = cx.misc(rt, "domWrite");
    let done = !write.is_undefined() && {
        let r = call(cx, rt, write, Value::UNDEFINED, &[target, values])?;
        rt.to_boolean(r)
    };
    Ok(Value::number(if done { 0.0 } else { 1.0 }))
}

/// Lanza en un `Sensor` (o, sin destino, en la ventana) un evento de `trusted`: nunca marca de
/// confianza otro.
fn fire(cx: &Rc<Cx>, rt: &mut Runtime, c: &CallInfo) -> Res<Value> {
    let target = if c.arg(0).is_undefined() { rt.global_object() } else { c.arg(0) };
    crate::dispatch_on(cx, rt, target, c.arg(1))
}

/// `document.createEvent` de `devicemotionevent` y `deviceorientationevent`: sin iniciar, como los
/// demas. `None`, aqui no existen.
pub(crate) fn create(cx: &Rc<Cx>, rt: &mut Runtime, name: &str) -> Res<Option<Value>> {
    if !rsm_webapi_core::page::secure_context(cx) || !cx.host().devices() {
        return Ok(None);
    }
    let api = load(cx, rt, &SENSORS)?;
    let f = get(cx, rt, api, "create")?;
    let ev = call(cx, rt, f, Value::UNDEFINED, &[Value::boolean(name == "deviceorientationevent")])?;
    if let Some(d) = rsm_webapi_core::events::event_data(cx, rt, ev) {
        rsm_webapi_core::events::with_event(cx, d, |e| e.initialized = false);
    }
    Ok(Some(ev))
}

/// La pagina escucha en la ventana a `ty`.
pub(crate) fn listen(cx: &Rc<Cx>, rt: &mut Runtime, ty: &str) -> Res<()> {
    let (what, kind) = match ty {
        "devicemotion" => (0, 3),
        "deviceorientation" => (1, 3),
        "deviceorientationabsolute" => (2, 2),
        _ => return Ok(()),
    };
    if !rsm_webapi_core::page::secure_context(cx) || rsm_webapi_core::blank::is_blank_frame(cx) || !permitted(cx, kind) {
        return Ok(());
    }
    let api = load(cx, rt, &SENSORS)?;
    let f = get(cx, rt, api, "listen")?;
    call(cx, rt, f, Value::UNDEFINED, &[Value::number(f64::from(what))])?;
    Ok(())
}

/// Una lectura del sensor `kind`; sin valores, el equipo no lo tiene.
pub(crate) fn deliver(cx: &Rc<Cx>, rt: &mut Runtime, kind: u8, values: Option<[f64; 4]>) -> Res<()> {
    let api = load(cx, rt, &SENSORS)?;
    let time = Value::number(rsm_webapi_core::window_api::coarse_now(cx));
    let list = match values {
        Some(v) => rt.array(&v.map(Value::number)).map_err(|e| cx.jerr(e))?,
        None => Value::UNDEFINED,
    };
    let keep = rt.root(list);
    let f = get(cx, rt, api, "sensed")?;
    call(cx, rt, f, Value::UNDEFINED, &[Value::number(f64::from(kind)), time, list])?;
    drop(keep);
    Ok(())
}
