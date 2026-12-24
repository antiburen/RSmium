//! `ScriptProcessorNode`: los bloques que deja llenos el calculo llegan a `audio.js`, que da el
//! evento `audioprocess` y devuelve lo escrito.
//!
//! En tiempo real el hilo de audio avisa al bucle de la pagina (`ThreadServices::wake`), que
//! consulta [`ready`] y llama a [`pump`]: la funcion que `audio.js` dejo para ese contexto corre
//! como una tarea mas. Sin conexion no hace falta: `render` para en cada bloque.

use crate::audio::{Prim, State, state_of, with};
use crate::bind::list_from;
use crate::cx::Cx;
use crate::live::Waker;
use rsm_js::{Runtime, Value};
use rsm_webaudio::{QUANTUM, ScriptBlock};
use std::cell::RefCell;

/// El contexto `id` tiene bloques que nadie esta entregando.
fn due(st: &State) -> impl Iterator<Item = u32> + '_ {
    st.hooks.keys().copied().filter(|id| !st.queued.contains(id) && st.ctxs.get(id).and_then(|c| c.live.as_ref()).is_some_and(|r| r.sound.waiting()))
}

/// Hay bloques de `ScriptProcessor` por entregar.
#[doc(hidden)] // interno de rsm-webapi
pub fn ready(cx: &Cx) -> bool {
    state_of(cx).is_some_and(|st| due(&st.borrow()).next().is_some())
}

/// Encola la tarea que los entrega.
#[doc(hidden)] // interno de rsm-webapi
pub fn pump(cx: &Cx, rt: &mut Runtime) -> bool {
    let Some(st) = state_of(cx) else { return false };
    let ids: Vec<u32> = due(&st.borrow()).collect();
    for &id in &ids {
        let Some(hook) = st.borrow().hooks.get(&id).map(|h| h.get(rt)) else { continue };
        let hook = rt.root(hook);
        let Ok(args) = rt.array(&[]) else { continue };
        let args = rt.root(args);
        let now = cx.now();
        // Temporizador interno: sin los limites de los de la pagina (una pestana oculta los
        // atrasaria a un segundo).
        cx.page.borrow_mut().ev.add_timer(now, now, None, 0, hook, args);
        st.borrow_mut().queued.insert(id);
    }
    !ids.is_empty()
}

/// El bloque lleno mas antiguo del contexto y el instante en que sonara su salida.
fn take(cx: &Cx, st: &RefCell<State>, id: Value) -> Option<(ScriptBlock, f64)> {
    with(st, id, |x| {
        let rate = f64::from(x.graph.sample_rate());
        let (block, start) = match &x.live {
            Some(r) => {
                let b = r.sound.take_block(r.now(cx))?;
                let end = b.end;
                (b, end)
            }
            // Como Chrome: `currentTime` del evento (el principio del cuanto que lo lleno) mas el
            // bloque.
            None => {
                let b = x.graph.take_script_block()?;
                let end = b.end.saturating_sub(QUANTUM as u64);
                (b, end)
            }
        };
        let time = (start + block.size as u64) as f64 / rate;
        Some((block, time))
    })
    .flatten()
}

pub(crate) fn prims() -> Vec<(&'static str, u32, Prim)> {
    vec![
        (
            "hook",
            2,
            Box::new(|cx, rt, c, st| {
                // Solo en tiempo real: desde ahora el hilo de audio avisa de sus bloques.
                let found = with(st, c.arg(0), |x| {
                    let Some(r) = &x.live else { return false };
                    r.sound.set_waker(|| cx.host().thread_services().map(|s| Box::new(move || s.wake()) as Waker));
                    true
                });
                if found == Some(true) {
                    let f = rt.root(c.arg(1));
                    let id = c.arg(0).as_number().unwrap_or(0.0) as u32;
                    st.borrow_mut().hooks.insert(id, f);
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "block",
            1,
            Box::new(|cx, rt, c, st| {
                // [nodo, playbackTime, tramas, un ArrayBuffer por canal de entrada], o undefined.
                let Some((b, time)) = take(cx, st, c.arg(0)) else {
                    let id = c.arg(0).as_number().unwrap_or(0.0) as u32;
                    st.borrow_mut().queued.remove(&id);
                    return Ok(Value::UNDEFINED);
                };
                let list = rt.array(&[Value::number(f64::from(b.node)), Value::number(time), Value::number(b.size as f64)])?;
                let keep = rt.root(list);
                for (i, channel) in b.input.iter().enumerate() {
                    let bytes: Vec<u8> = channel.iter().flat_map(|x| x.to_le_bytes()).collect();
                    let buf = rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))?;
                    rt.define_property(list, &(3 + i).to_string(), buf, true).map_err(|e| cx.jerr(e))?;
                }
                drop(keep);
                Ok(list)
            }),
        ),
        (
            "answer",
            3,
            Box::new(|cx, rt, c, st| {
                // Los canales (`Float32Array`) escritos para el bloque mas antiguo de `nodo`.
                let node = c.arg(1).as_number().unwrap_or(-1.0) as u32;
                let chans = list_from(cx, rt, c.arg(2), rsm_webaudio::MAX_CHANNELS as usize)?;
                let data: Vec<Vec<f32>> = chans
                    .iter()
                    .filter_map(|&v| (rt.typed_array_type(v) == Some("Float32Array")).then(|| rt.buffer_bytes(v)).flatten())
                    .map(|b| b.as_chunks::<4>().0.iter().map(|x| f32::from_le_bytes(*x)).collect())
                    .collect();
                with(st, c.arg(0), |x| {
                    let bytes = data.iter().map(|d| d.len() * 4).sum();
                    x.holds(bytes);
                    match &mut x.live {
                        Some(r) => r.push(move |s| s.graph.script_output(node, data)),
                        None => x.graph.script_output(node, data),
                    }
                });
                Ok(Value::UNDEFINED)
            }),
        ),
    ]
}
