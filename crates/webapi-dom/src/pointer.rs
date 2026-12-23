//! Captura del puntero (`setPointerCapture`). El raton es el unico puntero (id 1). El elemento
//! pedido se aplica antes del siguiente evento de puntero del navegador, con `lostpointercapture` y
//! `gotpointercapture`, y el motor manda a quien la tiene los eventos del raton.

use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{Cls, to_i32};
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::element::this_element;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::input::{TrustedEvent, dispatch_trusted};

use rsm_webapi_core::pointerlock::{CAPTURE_PENDING as PENDING, locked};

/// El id del raton.
const MOUSE: i32 = 1;

/// Envoltorio del elemento pedido y del que tiene la captura, y si hay algun boton pulsado.
const CAPTURED: &str = "pointerCaptured";
const PRESSED: &str = "pointerPressed";

/// Los tres metodos de `Element`.
pub(crate) fn element_members(c: Cls) -> Cls {
    c.method("setPointerCapture", 1, set_capture).method("releasePointerCapture", 1, release_capture).method("hasPointerCapture", 1, has_capture)
}

fn pointer_id(cx: &Cx, rt: &mut Runtime, call: &CallInfo, method: &str) -> Res<i32> {
    if call.args.is_empty() {
        return Err(cx.type_error(rt, &format!("Failed to execute '{method}' on 'Element': 1 argument required, but only 0 present.")));
    }
    to_i32(cx, rt, call.arg(0))
}

fn unknown_pointer(cx: &Cx, rt: &mut Runtime, method: &str) -> Value {
    let message = format!("Failed to execute '{method}' on 'Element': No active pointer with the given id is found.");
    dom_err(cx, rt, "NotFoundError", &message)
}

fn set_capture(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    let el = this_element(cx, rt, c)?;
    if pointer_id(cx, rt, c, "setPointerCapture")? != MOUSE {
        return Err(unknown_pointer(cx, rt, "setPointerCapture"));
    }
    if !cx.doc().is_connected(el) || locked(cx) {
        return Err(dom_err(cx, rt, "InvalidStateError", "Failed to execute 'setPointerCapture' on 'Element': InvalidStateError"));
    }
    // Sin botones pulsados no se captura.
    if cx.misc(rt, PRESSED) == Value::TRUE {
        cx.set_misc(rt, PENDING, c.this);
    }
    UNDEF
}

fn release_capture(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    this_element(cx, rt, c)?;
    if pointer_id(cx, rt, c, "releasePointerCapture")? != MOUSE {
        return Err(unknown_pointer(cx, rt, "releasePointerCapture"));
    }
    if cx.misc(rt, PENDING) == c.this {
        cx.set_misc(rt, PENDING, Value::UNDEFINED);
    }
    UNDEF
}

fn has_capture(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    this_element(cx, rt, c)?;
    let id = pointer_id(cx, rt, c, "hasPointerCapture")?;
    Ok(Value::boolean(id == MOUSE && cx.misc(rt, PENDING) == c.this))
}

/// El elemento de la ranura `name`, si sigue en el documento.
fn connected(cx: &Cx, rt: &mut Runtime, name: &str) -> Option<NodeId> {
    let v = cx.misc(rt, name);
    cx.node_of(rt, v).filter(|&n| cx.doc().is_connected(n))
}

fn fire(cx: &Cx, rt: &mut Runtime, template: &TrustedEvent, kind: &str, target: NodeId) -> Res<()> {
    let mut event = template.clone();
    // Con los datos del evento que viene, sin presion, como Chrome.
    if let TrustedEvent::Pointer { kind: k, data, pressure, .. } = &mut event {
        *k = kind.to_string();
        data.detail = 0;
        *pressure = 0.0;
    }
    dispatch_trusted(cx, rt, Some(target), &event)?;
    Ok(())
}

/// Antes de despachar `event` (de puntero): aplica lo pedido, con sus avisos, y devuelve el
/// elemento que tiene la captura. Con `release` la suelta, que es lo que toca tras `pointerup`.
#[doc(hidden)] // interno de rsm-webapi
pub fn process(cx: &Cx, rt: &mut Runtime, event: &TrustedEvent, release: bool) -> Res<Option<NodeId>> {
    if let TrustedEvent::Pointer { data, .. } = event {
        cx.set_misc(rt, PRESSED, Value::boolean(data.buttons != 0 && !release));
    }
    if release {
        cx.set_misc(rt, PENDING, Value::UNDEFINED);
    }
    // Un oyente puede pedir otra cosa mientras se avisa: unas pocas vueltas.
    for _ in 0..4 {
        let had = cx.misc(rt, CAPTURED);
        let next = connected(cx, rt, PENDING);
        let next_value = match next {
            Some(n) => cx.wrap(rt, n)?,
            None => Value::UNDEFINED,
        };
        let had_node = cx.node_of(rt, had);
        let gone = had_node.is_some_and(|n| !cx.doc().is_connected(n));
        if had == next_value && !gone {
            break;
        }
        cx.set_misc(rt, CAPTURED, next_value);
        if let Some(old) = had_node {
            // Quitado del documento, el aviso es para el documento.
            let target = if gone { cx.doc().root() } else { old };
            fire(cx, rt, event, "lostpointercapture", target)?;
        }
        if let Some(n) = next {
            fire(cx, rt, event, "gotpointercapture", n)?;
        }
    }
    Ok(connected(cx, rt, CAPTURED))
}
