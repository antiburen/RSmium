//! Camara y microfono para scripts, como en Chrome: `navigator.mediaDevices` con
//! `enumerateDevices()` y `devicechange`, `MediaDeviceInfo` e `InputDeviceInfo`. Solo en documentos
//! seguros y si el integrador ofrece capturar (`Host::capture`).
//!
//! La pagina solo pide (`Host::capture_send`); el navegador decide que ve cada documento y
//! contesta con [`receive`]. Aqui no se filtra nada: lo que llega es lo que ve la pagina.
//!
//! Si el integrador puede abrirlos (`Host::capture_streams`), ademas `getUserMedia({audio})`,
//! `getSupportedConstraints`, `MediaStream`, `MediaStreamTrack` y `OverconstrainedError`.
//!
//! No soportado todavia: video, `getDisplayMedia` y los nombres antiguos (`navigator.getUserMedia`).
//! De las restricciones de audio solo se aplica `deviceId`. `getCapabilities()` solo dice
//! `deviceId` y `groupId`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod stream;

use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::eventloop::queue_task;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::capture::{CaptureEvent, CaptureOp, DeviceKind, MediaDevice};
use std::rc::Rc;
use stream::Source;
pub use stream::{audio_of, from_audio};

/// Listas pedidas sin contestar a la vez.
const MAX_PENDING: usize = 64;

#[derive(Default)]
struct State {
    last: u32,
    /// `enumerateDevices` sin contestar.
    pending: Vec<(u32, Rooted)>,
    /// `getUserMedia` sin contestar: (peticion, promesa, restricciones de audio).
    opening: Vec<(u32, Rooted, Option<stream::DeviceId>)>,
    /// Los flujos abiertos que aun tienen alguna pista viva.
    sources: Vec<Rc<Source>>,
}

impl Drop for State {
    fn drop(&mut self) {
        // Cada flujo sujeta sus pistas y ellas a el: al irse el documento hay que soltarlos.
        for source in &self.sources {
            source.release();
        }
    }
}

fn state<R>(cx: &Cx, f: impl FnOnce(&mut State) -> R) -> R {
    let mut slot = cx.capture.borrow_mut();
    let any = slot.get_or_insert_with(|| Box::new(State::default()));
    match any.downcast_mut::<State>() {
        Some(s) => f(s),
        None => f(&mut State::default()),
    }
}

fn enumerate(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let promise = rt.create_promise();
    let ours = cx.own_data(rt, call.this).is_some_and(|(c, _)| c == cx.c().get("MediaDevices"));
    let refused = if !ours {
        Some(cx.type_error(rt, "Failed to execute 'enumerateDevices' on 'MediaDevices': Illegal invocation"))
    } else if state(cx, |s| s.pending.len()) >= MAX_PENDING {
        Some(dom_err(cx, rt, "InvalidStateError", "Too many pending requests."))
    } else {
        None
    };
    match refused {
        Some(e) if cx.is_term(e) => return Err(e),
        Some(e) => rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))?,
        None => {
            let rooted = rt.root(promise);
            let request = state(cx, |s| {
                s.last = s.last.wrapping_add(1);
                s.pending.push((s.last, rooted));
                s.last
            });
            cx.host().capture_send(CaptureOp::Enumerate { request });
        }
    }
    Ok(promise)
}

fn info(cx: &Cx, rt: &mut Runtime, d: MediaDevice) -> Res<Value> {
    let class = if d.kind == DeviceKind::AudioOutput { "MediaDeviceInfo" } else { "InputDeviceInfo" };
    let c = cx.c().get(class);
    cx.new_obj(rt, c, ObjData::area_new(d))
}

/// El aparato de un `MediaDeviceInfo` o de un `InputDeviceInfo`.
fn device(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<MediaDevice> {
    let classes = [cx.c().get("MediaDeviceInfo"), cx.c().get("InputDeviceInfo")];
    let found =
        cx.own_data(rt, v).filter(|(c, _)| classes.contains(c)).and_then(|(_, d)| cx.s.borrow().objs.get(d).and_then(ObjData::area::<MediaDevice>).cloned());
    found.ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn kind_name(k: DeviceKind) -> &'static str {
    match k {
        DeviceKind::AudioInput => "audioinput",
        DeviceKind::VideoInput => "videoinput",
        DeviceKind::AudioOutput => "audiooutput",
    }
}

fn object(cx: &Cx, rt: &mut Runtime, fields: &[(&str, &str)]) -> Res<Value> {
    let o = rt.object();
    for (name, v) in fields {
        let v = sv(rt, v)?;
        define(cx, rt, o, name, v)?;
    }
    Ok(o)
}

/// El navegador contesta o avisa de un cambio: se atiende en una tarea.
pub fn receive(cx: &Cx, ev: CaptureEvent) {
    queue_task(cx, Box::new(move |cx, rt| deliver(cx, rt, ev)));
}

fn deliver(cx: &Cx, rt: &mut Runtime, ev: CaptureEvent) -> Res<()> {
    match ev {
        CaptureEvent::Devices { request, devices } => {
            let found = state(cx, |s| {
                let at = s.pending.iter().position(|p| p.0 == request)?;
                Some(s.pending.remove(at).1)
            });
            // De un documento anterior.
            let Some(rooted) = found else { return Ok(()) };
            let mut list = Vec::with_capacity(devices.len());
            for d in devices {
                list.push(info(cx, rt, d)?);
            }
            let list = array(rt, &list)?;
            let promise = rooted.get(rt);
            rt.fulfill_promise(promise, list).map_err(|e| cx.jerr(e))
        }
        CaptureEvent::Opened { request, stream, device, feed } => stream::opened(cx, rt, request, stream, device, feed),
        CaptureEvent::Failed { request, error } => stream::failed(cx, rt, request, error),
        CaptureEvent::Ended { stream } => stream::ended(cx, rt, stream),
        CaptureEvent::Changed => {
            let g = rt.global_object();
            let target = cx.slot_get(rt, g, "mediaDevices")?;
            if !target.is_object() {
                return Ok(());
            }
            rsm_webapi_core::events::fire_at(cx, rt, target, "devicechange", false, false).map(|_| ())
        }
    }
}

/// Registra las interfaces, si el documento es un contexto seguro y el integrador captura.
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    if !rsm_webapi_core::page::secure_context(cx) || !cx.host().capture() {
        return Ok(());
    }
    // En el orden de Chrome: el manejador antes que el metodo.
    let devices = Cls::new(cx, "MediaDevices").parent(reg.get("EventTarget"));
    let mut devices = rsm_webapi_core::events::handler_props(devices, &["devicechange"]).method("enumerateDevices", 0, enumerate);
    if cx.host().capture_streams() {
        stream::register(cx, rt, reg)?;
        devices = devices.method("getSupportedConstraints", 0, stream::supported_constraints).method("getUserMedia", 0, stream::get_user_media);
    }
    devices.obj(rt, reg);
    let info = Cls::new(cx, "MediaDeviceInfo")
        .getter("deviceId", |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            sv(rt, &d.id)
        })
        .getter("kind", |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            sv(rt, kind_name(d.kind))
        })
        .getter("label", |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            sv(rt, &d.label)
        })
        .getter("groupId", |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            sv(rt, &d.group)
        })
        .method("toJSON", 0, |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            object(cx, rt, &[("deviceId", &d.id), ("kind", kind_name(d.kind)), ("label", &d.label), ("groupId", &d.group)])
        })
        .obj(rt, reg);
    Cls::new(cx, "InputDeviceInfo")
        .parent(info)
        .method("getCapabilities", 0, |cx, rt, call| {
            let d = device(cx, rt, call.this)?;
            let fields: &[(&str, &str)] = if d.id.is_empty() { &[] } else { &[("deviceId", &d.id), ("groupId", &d.group)] };
            object(cx, rt, fields)
        })
        .obj(rt, reg);
    Ok(())
}
