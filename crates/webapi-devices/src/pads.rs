//! Las primitivas de `gamepad.js` y `navigator.getGamepads`. La pagina solo dice que los quiere;
//! lo que hay en cada puesto lo manda el navegador cuando decide que la pagina puede saberlo.

use crate::{Lazy, Native, load, num, send, with};
use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{call, get};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_host::devices::{DeviceOp, PadState, Policy};
use std::rc::Rc;

/// Cada cuanto, como mucho, repite `getGamepads` que los quiere.
const ASK_AGAIN_MS: f64 = 1000.0;

const PADS: Lazy = Lazy {
    names: &["Gamepad", "GamepadButton", "GamepadEvent", "GamepadHapticActuator"],
    misc: "padsApi",
    script: include_str!("gamepad.js"),
    url: "rsm:gamepad",
    natives: &[("rumble", 5, rumble as Native), ("later", 2, later), ("trusted", 1, trusted), ("dispatch", 1, dispatch)],
};

/// Los botones de XInput en el orden de la disposicion estandar; `None`, los dos gatillos.
const BUTTONS: [Option<u16>; 16] = [
    Some(0x1000),
    Some(0x2000),
    Some(0x4000),
    Some(0x8000),
    Some(0x0100),
    Some(0x0200),
    None,
    None,
    Some(0x0020),
    Some(0x0010),
    Some(0x0040),
    Some(0x0080),
    Some(0x0001),
    Some(0x0002),
    Some(0x0004),
    Some(0x0008),
];

pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    PADS.install(cx, rt)?;
    let c = cx.clone();
    rt.when_built(cx.c().get("Navigator"), move |rt, _, proto| {
        let c = c.clone();
        let f = rt.new_function("getGamepads", 0, move |rt, call| get_gamepads(&c, rt, call));
        // En un prototipo recien hecho no puede fallar.
        let _ = rt.define_property(proto, "getGamepads", f, true);
    });
    Ok(())
}

fn get_gamepads(cx: &Rc<Cx>, rt: &mut Runtime, c: &rsm_js::CallInfo) -> Res<Value> {
    crate::brand_navigator(cx, rt, c.this)?;
    // Un documento que ya no esta activo no pide nada ni lanza: como Chrome, los ocho puestos.
    let gone = cx.dead.get() || rsm_webapi_core::blank::is_retired(cx);
    if !gone && !cx.with_host(|h, _| h.device_allowed(Policy::Gamepad)) {
        let msg = "Failed to execute 'getGamepads' on 'Navigator': Access to the feature \"gamepad\" is disallowed by permissions policy.";
        return Err(rsm_webapi_core::exc::dom_err(cx, rt, "SecurityError", msg));
    }
    // Los juegos llaman en cada cuadro: basta con decirlo de vez en cuando (un documento que vuelve de
    // la cache de ida y vuelta tiene que repetirlo).
    let now = rsm_webapi_core::window_api::coarse_now(cx);
    if !gone && with(cx, |s| s.asked.is_none_or(|t| now - t >= ASK_AGAIN_MS)) {
        with(cx, |s| s.asked = Some(now));
        send(cx, DeviceOp::WatchPads {});
    }
    let api = load(cx, rt, &PADS)?;
    let f = get(cx, rt, api, "list")?;
    call(cx, rt, f, Value::UNDEFINED, &[])
}

fn rumble(cx: &Rc<Cx>, _: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let magnitude = |v: Value| -> u16 { (v.as_number().unwrap_or(0.0).clamp(0.0, 1.0) * 65535.0) as u16 };
    let (slot, delay_ms, duration_ms) = (num(call.arg(0)) as u8, num(call.arg(1)), num(call.arg(2)));
    let (strong, weak) = (magnitude(call.arg(3)), magnitude(call.arg(4)));
    send(cx, DeviceOp::Rumble { slot, delay_ms, duration_ms, strong, weak });
    Ok(Value::UNDEFINED)
}

/// Llama a la funcion dada a los `ms` milisegundos.
fn later(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let (ms, f) = (f64::from(num(call.arg(0))), call.arg(1));
    crate::timer(cx, rt, ms, f)?;
    Ok(Value::UNDEFINED)
}

/// Evento de confianza creado aqui (`gamepad.js` le pone su prototipo y sus datos).
fn trusted(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let ty = rsm_webapi_core::bind::to_str(cx, rt, call.arg(0))?;
    let (ev, d) = rsm_webapi_core::events::new_event(cx, rt, "Event", &ty, false, false)?;
    rsm_webapi_core::events::with_event(cx, d, |e| e.trusted = true);
    Ok(ev)
}

/// Lanza en la ventana un evento de `trusted`: nunca marca de confianza otro.
fn dispatch(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let ev = call.arg(0);
    let Some(d) = rsm_webapi_core::events::event_data(cx, rt, ev) else { return Ok(Value::UNDEFINED) };
    if rsm_webapi_core::events::with_event(cx, d, |e| e.trusted) == Some(true) {
        let window = rt.global_object();
        let keep = rt.root(ev);
        rsm_webapi_core::events::dispatch_along(cx, rt, &[window], ev, d)?;
        drop(keep);
    }
    Ok(Value::UNDEFINED)
}

/// El eje de XInput de -1 a 1, como Chrome.
fn axis(v: i32) -> f64 {
    f64::from((v as f32 + 32768.0) / 32767.5 - 1.0)
}

/// Los botones y despues los cuatro ejes (los verticales, hacia abajo positivo).
fn values(p: &PadState) -> [f64; 20] {
    let mut out = [0.0; 20];
    let mut triggers = [p.left_trigger, p.right_trigger].into_iter();
    for (i, bit) in BUTTONS.iter().enumerate() {
        out[i] = match bit {
            Some(bit) => f64::from(u8::from(p.buttons & bit != 0)),
            None => f64::from(triggers.next().unwrap_or(0)) / 255.0,
        };
    }
    out[16..].copy_from_slice(&[axis(p.left_x), -axis(p.left_y), axis(p.right_x), -axis(p.right_y)]);
    out
}

/// Cambian los puestos: cada uno que cambie se le dice a `gamepad.js`, que lanza los eventos.
pub(crate) fn deliver(cx: &Rc<Cx>, rt: &mut Runtime, pads: &[PadState]) -> Res<()> {
    let api = load(cx, rt, &PADS)?;
    let time = Value::number(rsm_webapi_core::window_api::coarse_now(cx));
    for slot in 0..4u8 {
        let new = pads.iter().find(|p| p.slot == slot).cloned();
        let index = usize::from(slot);
        if with(cx, |s| std::mem::replace(&mut s.pads[index], new) == new) {
            continue;
        }
        let list = match &new {
            Some(p) => rt.array(&values(p).map(Value::number)).map_err(|e| cx.jerr(e))?,
            None => Value::UNDEFINED,
        };
        let update = get(cx, rt, api, "update")?;
        let keep = rt.root(list);
        call(cx, rt, update, Value::UNDEFINED, &[Value::number(f64::from(slot)), time, list])?;
        drop(keep);
    }
    Ok(())
}
