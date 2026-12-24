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
    // Lo que lo hace sonar va en una ranura del global, por elemento: hay que poder cerrarlo cuando
    // el elemento ya no existe.
    let global = rt.global_object();
    let slot = format!("streamPlayback:{node:?}");
    let playback = cx.slot_get(rt, global, &slot)?;
    match op {
        StreamPlayback::Open => {
            method(cx, rt, playback, "close", &[])?;
            let stream = source(cx, rt, node)?;
            let made = (areas().stream_play)(cx, rt, stream)?;
            let keep = made.map(|v| rt.root(v));
            cx.slot_set(rt, global, &slot, made.unwrap_or(Value::UNDEFINED))?;
            drop(keep);
            Ok(made.is_some())
        }
        StreamPlayback::Active => {
            let stream = source(cx, rt, node)?;
            Ok(matches!((areas().stream_audio)(cx, rt, stream)?, StreamAudio::Track { active: true, .. }))
        }
        StreamPlayback::Run(on) => method(cx, rt, playback, "run", &[Value::boolean(on)]),
        StreamPlayback::Volume(v) => method(cx, rt, playback, "volume", &[Value::number(v)]),
        StreamPlayback::Close => {
            let done = method(cx, rt, playback, "close", &[])?;
            if done {
                cx.slot_set(rt, global, &slot, Value::UNDEFINED)?;
            }
            Ok(done)
        }
    }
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
