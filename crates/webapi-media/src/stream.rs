//! El sonido de un elemento con un `MediaStream` en `srcObject`. El motor lleva su estado (como el
//! de cualquier otro) y aqui se le da voz con Web Audio, por `areas`.

use crate::areas::areas;
use crate::bind::{call, get};
use crate::cx::{Cx, Res};
use crate::host::StreamPlayback;
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};
use rsm_webapi_host::capture::StreamAudio;

pub fn control(cx: &Cx, rt: &mut Runtime, node: NodeId, op: StreamPlayback) -> bool {
    run(cx, rt, node, op).unwrap_or(false)
}

fn run(cx: &Cx, rt: &mut Runtime, node: NodeId, op: StreamPlayback) -> Res<bool> {
    match op {
        StreamPlayback::Open => {
            close(cx, rt, node)?;
            let stream = source(cx, rt, node)?;
            let Some(made) = (areas().stream_play)(cx, rt, stream)? else { return Ok(false) };
            let keep = rt.root(made);
            cx.page.borrow_mut().stream_playbacks.insert(node, keep);
            Ok(true)
        }
        StreamPlayback::Active => {
            let stream = source(cx, rt, node)?;
            Ok(matches!((areas().stream_audio)(cx, rt, stream)?, StreamAudio::Track { active: true, .. }))
        }
        StreamPlayback::Run(on) => {
            let object = playback(cx, rt, node);
            method(cx, rt, object, "run", &[Value::boolean(on)])
        }
        StreamPlayback::Volume(v) => {
            let object = playback(cx, rt, node);
            method(cx, rt, object, "volume", &[Value::number(v)])
        }
        StreamPlayback::Close => close(cx, rt, node),
    }
}

/// Lo que hace sonar al elemento `node`; lo sujeta el mapa de la pagina, que se consulta por nodo
/// porque hay que poder cerrarlo cuando el elemento ya no existe.
fn playback(cx: &Cx, rt: &mut Runtime, node: NodeId) -> Value {
    cx.page.borrow().stream_playbacks.get(&node).map_or(Value::UNDEFINED, |r| r.get(rt))
}

/// Cierra lo que haga sonar al elemento y lo olvida.
fn close(cx: &Cx, rt: &mut Runtime, node: NodeId) -> Res<bool> {
    let Some(kept) = cx.page.borrow_mut().stream_playbacks.remove(&node) else { return Ok(false) };
    let object = kept.get(rt);
    method(cx, rt, object, "close", &[])
}

/// El `srcObject` del elemento `node`.
fn source(cx: &Cx, rt: &mut Runtime, node: NodeId) -> Res<Value> {
    let element = cx.wrap(rt, node)?;
    cx.slot_get(rt, element, "srcObject")
}

/// Llama a `name` de `object`, si lo hay. El objeto es de `stream.js`, sin prototipo.
fn method(cx: &Cx, rt: &mut Runtime, object: Value, name: &str, args: &[Value]) -> Res<bool> {
    if !object.is_object() {
        return Ok(false);
    }
    let f = get(cx, rt, object, name)?;
    call(cx, rt, f, object, args)?;
    Ok(true)
}
