//! Las primitivas de `geolocation.js` y `navigator.geolocation`.

use crate::{Lazy, Native, brand_navigator, load, num, receive, send, timer, with};
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_core::bind::{call, get};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_host::devices::{DeviceEvent, DeviceOp, LocationError};
use std::rc::Rc;

const LOCATION: Lazy = Lazy {
    names: &["Geolocation", "GeolocationCoordinates", "GeolocationPosition", "GeolocationPositionError"],
    misc: "devicesApi",
    script: include_str!("geolocation.js"),
    url: "rsm:geolocation",
    natives: &[("locate", 4, locate as Native), ("stop", 1, stop), ("deadline", 2, deadline), ("fail", 1, fail), ("busy", 1, set_busy), ("gone", 0, gone)],
};

pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    LOCATION.install(cx, rt)?;
    let c = cx.clone();
    rt.when_built(cx.c().get("Navigator"), move |rt, _, proto| {
        let c = c.clone();
        // En un prototipo recien hecho no puede fallar.
        let _ = rt.define_getter(proto, "geolocation", move |rt, call| {
            brand_navigator(&c, rt, call.this)?;
            let api = load(&c, rt, &LOCATION)?;
            get(&c, rt, api, "geolocation")
        });
    });
    Ok(())
}

fn locate(cx: &Rc<Cx>, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    let id = num(call.arg(0));
    // El documento en blanco de un marco no tiene canal con el navegador.
    if rsm_webapi_core::blank::is_blank_frame(cx) {
        receive(cx, DeviceEvent::LocationFailed { id, error: LocationError::Unavailable });
    } else {
        let (high_accuracy, watch) = (rt.to_boolean(call.arg(1)), rt.to_boolean(call.arg(2)));
        send(cx, DeviceOp::Locate { id, high_accuracy, watch, maximum_age_ms: num(call.arg(3)) });
    }
    Ok(Value::UNDEFINED)
}

/// El marco del documento se quito.
fn gone(cx: &Rc<Cx>, _: &mut Runtime, _: &CallInfo) -> Res<Value> {
    Ok(Value::boolean(cx.dead.get() || rsm_webapi_core::blank::is_retired(cx)))
}

fn stop(cx: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    send(cx, DeviceOp::StopLocating { id: num(call.arg(0)) });
    Ok(Value::UNDEFINED)
}

/// Peticion que no sale del renderer (hay demasiadas): su error llega en una tarea, como los demas.
fn fail(cx: &Rc<Cx>, _: &mut Runtime, call: &CallInfo) -> Res<Value> {
    receive(cx, DeviceEvent::LocationFailed { id: num(call.arg(0)), error: LocationError::Unavailable });
    Ok(Value::UNDEFINED)
}

/// El plazo de la peticion `id`: a los `ms` milisegundos llama a `expire(id)`.
fn deadline(cx: &Rc<Cx>, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    let (id, ms) = (num(call.arg(0)), f64::from(num(call.arg(1))));
    let c = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| {
        let api = c.misc(rt, "devicesApi");
        let f = get(&c, rt, api, "expire")?;
        rsm_webapi_core::bind::call(&c, rt, f, Value::UNDEFINED, &[Value::number(f64::from(id))])
    });
    timer(cx, rt, ms, f)?;
    Ok(Value::UNDEFINED)
}

fn set_busy(cx: &Rc<Cx>, rt: &mut Runtime, call: &CallInfo) -> Res<Value> {
    let busy = rt.to_boolean(call.arg(0));
    with(cx, |s| s.busy = busy);
    Ok(Value::UNDEFINED)
}

/// Novedad de una peticion de ubicacion.
pub(crate) fn deliver(cx: &Cx, rt: &mut Runtime, ev: DeviceEvent) -> Res<()> {
    let api = cx.misc(rt, "devicesApi");
    // Sin API cargada no hay peticiones que atender.
    if api.is_undefined() {
        return Ok(());
    }
    let number = |v: f64| Value::number(v);
    let optional = |v: Option<f64>| v.map_or(Value::NULL, Value::number);
    let (name, args) = match ev {
        DeviceEvent::Locating { id } => ("locating", vec![number(f64::from(id))]),
        DeviceEvent::Position { id, fix } => (
            "position",
            vec![
                number(f64::from(id)),
                number(fix.latitude),
                number(fix.longitude),
                optional(fix.altitude),
                number(fix.accuracy),
                optional(fix.altitude_accuracy),
                optional(fix.heading),
                optional(fix.speed),
                number(fix.timestamp_ms as f64),
            ],
        ),
        DeviceEvent::LocationFailed { id, error } => {
            let (code, message) = match error {
                LocationError::Denied => (1, "User denied Geolocation"),
                LocationError::Insecure => (1, "Only secure origins are allowed (see: https://goo.gl/Y0ZkNV)."),
                LocationError::Policy => (1, "Geolocation has been disabled in this document by permissions policy."),
                LocationError::Unavailable => (2, "Position update is unavailable"),
            };
            let message = rt.string(message).map_err(|e| cx.jerr(e))?;
            ("failed", vec![number(f64::from(id)), number(f64::from(code)), message])
        }
        DeviceEvent::Pads { .. } | DeviceEvent::Sensed { .. } => return Ok(()),
    };
    let f = get(cx, rt, api, name)?;
    call(cx, rt, f, Value::UNDEFINED, &args)?;
    Ok(())
}
