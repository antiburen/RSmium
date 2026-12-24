//! `getUserMedia({audio})`: `MediaStream`, `MediaStreamTrack` y `OverconstrainedError`.
//!
//! El navegador pregunta, ensena su indicador y abre el aparato; aqui llega el flujo ya
//! capturando. Cuando ninguna pista de un flujo sigue viva se le dice que pare. Las pistas vivas
//! se sujetan para que puedan recibir `ended` aunque el script ya no las tenga.

use crate::{State, object, state};
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::capture::{AudioFeed, CaptureError, CaptureOp, MediaDevice};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

/// `getUserMedia` sin contestar a la vez.
const MAX_OPENING: usize = 16;
/// Pistas de un `MediaStream`.
const MAX_TRACKS: usize = 64;
/// Un `deviceId` mas largo no es ninguno de los nuestros.
const MAX_ID: usize = 64;

/// Un flujo abierto por el navegador: lo comparten una pista y sus clones.
pub(crate) struct Source {
    stream: u32,
    device: MediaDevice,
    feed: Arc<dyn AudioFeed>,
    /// Las pistas vivas.
    live: RefCell<Vec<(Rc<Track>, Rooted)>>,
}

impl Source {
    /// Deja de sujetar sus pistas.
    pub(crate) fn release(&self) {
        self.live.borrow_mut().clear();
    }
}

pub(crate) struct Track {
    source: Rc<Source>,
    id: String,
    enabled: Cell<bool>,
    /// Parada por el script, o acabada por el navegador.
    ended: Cell<bool>,
    /// Lo pedido en `getUserMedia` o `applyConstraints`, para `getConstraints`.
    constraints: RefCell<Option<Rooted>>,
}

struct Stream {
    id: String,
    tracks: RefCell<Vec<(Rc<Track>, Rooted)>>,
}

fn new_id(cx: &Cx) -> String {
    let mut bytes = [0; 16];
    cx.host().random_bytes(&mut bytes);
    rsm_webapi_core::window_api::uuid(bytes)
}

// ---- getUserMedia ----

/// El `deviceId` de unas restricciones: (`exact`, `ideal`). `None` si pide uno que no puede
/// existir.
fn device_id(cx: &Cx, rt: &mut Runtime, constraints: Value) -> Res<Option<(String, String)>> {
    let wanted = dict_get(cx, rt, constraints, "deviceId")?;
    if wanted.is_nullish() {
        return Ok(Some(Default::default()));
    }
    // Un valor suelto (o una lista) es `ideal`; de una lista se mira el primero.
    let first = |cx: &Cx, rt: &mut Runtime, v: Value| -> Res<Option<String>> {
        if v.is_nullish() {
            Ok(None)
        } else if v.is_object() {
            let item = get(cx, rt, v, "0")?;
            if item.is_nullish() { Ok(None) } else { to_str(cx, rt, item).map(Some) }
        } else {
            to_str(cx, rt, v).map(Some)
        }
    };
    let list = wanted.is_object() && !get(cx, rt, wanted, "length")?.is_nullish();
    let (exact, ideal) = if wanted.is_object() && !list {
        let v = get(cx, rt, wanted, "exact")?;
        let exact = first(cx, rt, v)?;
        let v = get(cx, rt, wanted, "ideal")?;
        (exact, first(cx, rt, v)?)
    } else {
        (None, first(cx, rt, wanted)?)
    };
    if exact.as_deref().is_some_and(|e| e.is_empty() || e.len() > MAX_ID) {
        return Ok(None);
    }
    Ok(Some((exact.unwrap_or_default(), ideal.filter(|i| i.len() <= MAX_ID).unwrap_or_default())))
}

/// El error de `getUserMedia` que corresponde.
fn error(cx: &Cx, rt: &mut Runtime, error: CaptureError) -> Value {
    match error {
        CaptureError::NotAllowed => dom_err(cx, rt, "NotAllowedError", "Permission denied"),
        CaptureError::NotFound => dom_err(cx, rt, "NotFoundError", "Requested device not found"),
        CaptureError::NotReadable => dom_err(cx, rt, "NotReadableError", "Could not start audio source"),
        CaptureError::Overconstrained => overconstrained(cx, rt, "deviceId", ""),
    }
}

pub(crate) fn get_user_media(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let promise = rt.create_promise();
    let rooted = rt.root(promise);
    match request(cx, rt, call, rooted) {
        Ok(()) => Ok(promise),
        Err(e) if cx.is_term(e) => Err(e),
        Err(e) => {
            rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))?;
            Ok(promise)
        }
    }
}

fn request(cx: &Cx, rt: &mut Runtime, call: &CallInfo, promise: Rooted) -> Res<()> {
    const WHAT: &str = "Failed to execute 'getUserMedia' on 'MediaDevices'";
    if !cx.own_data(rt, call.this).is_some_and(|(c, _)| c == cx.c().get("MediaDevices")) {
        return Err(cx.type_error(rt, &format!("{WHAT}: Illegal invocation")));
    }
    let constraints = call.arg(0);
    if !constraints.is_nullish() && !constraints.is_object() {
        return Err(cx.type_error(rt, &format!("{WHAT}: The provided value is not of type 'MediaStreamConstraints'.")));
    }
    let (audio, video) =
        if constraints.is_nullish() { (Value::UNDEFINED, Value::UNDEFINED) } else { (get(cx, rt, constraints, "audio")?, get(cx, rt, constraints, "video")?) };
    let asked = |rt: &Runtime, v: Value| v.is_object() || to_bool(rt, v);
    if !asked(rt, audio) && !asked(rt, video) {
        return Err(cx.type_error(rt, &format!("{WHAT}: At least one of audio and video must be requested")));
    }
    // Aun no se captura video; y se entrega todo lo pedido o nada.
    if asked(rt, video) {
        return Err(dom_err(cx, rt, "NotReadableError", "Could not start video source"));
    }
    let kept = audio.is_object().then(|| rt.root(audio));
    let wanted = if audio.is_object() { device_id(cx, rt, audio)? } else { Some(Default::default()) };
    let Some((exact, ideal)) = wanted else {
        return Err(error(cx, rt, CaptureError::Overconstrained));
    };
    if state(cx, |s| s.opening.len()) >= MAX_OPENING {
        return Err(dom_err(cx, rt, "InvalidStateError", "Too many pending requests."));
    }
    let request = state(cx, |s| {
        s.last = s.last.wrapping_add(1);
        s.opening.push((s.last, promise, kept));
        s.last
    });
    cx.host().capture_send(CaptureOp::Open { request, exact, ideal });
    Ok(())
}

fn pending(s: &mut State, request: u32) -> Option<(Rooted, Option<Rooted>)> {
    let at = s.opening.iter().position(|p| p.0 == request)?;
    let (_, promise, constraints) = s.opening.remove(at);
    Some((promise, constraints))
}

pub(crate) fn opened(cx: &Cx, rt: &mut Runtime, request: u32, stream: u32, device: MediaDevice, feed: Arc<dyn AudioFeed>) -> Res<()> {
    // De un documento anterior: que no quede capturando.
    let Some((promise, constraints)) = state(cx, |s| pending(s, request)) else {
        cx.host().capture_send(CaptureOp::Stop { stream });
        return Ok(());
    };
    let source = Rc::new(Source { stream, device, feed, live: RefCell::default() });
    state(cx, |s| s.sources.push(source.clone()));
    let track = new_track(cx, rt, &source, true, constraints)?;
    let media = new_stream(cx, rt, None, vec![track])?;
    let promise = promise.get(rt);
    rt.fulfill_promise(promise, media).map_err(|e| cx.jerr(e))
}

pub(crate) fn failed(cx: &Cx, rt: &mut Runtime, request: u32, why: CaptureError) -> Res<()> {
    let Some((promise, _)) = state(cx, |s| pending(s, request)) else { return Ok(()) };
    let e = error(cx, rt, why);
    let promise = promise.get(rt);
    rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))
}

/// El navegador cerro el flujo: sus pistas acaban y se les avisa.
pub(crate) fn ended(cx: &Cx, rt: &mut Runtime, stream: u32) -> Res<()> {
    let found = state(cx, |s| {
        let at = s.sources.iter().position(|x| x.stream == stream)?;
        Some(s.sources.remove(at))
    });
    let Some(source) = found else { return Ok(()) };
    let live = std::mem::take(&mut *source.live.borrow_mut());
    for (track, _) in &live {
        track.ended.set(true);
    }
    for (_, object) in live {
        let target = object.get(rt);
        rsm_webapi_core::events::fire_at(cx, rt, target, "ended", false, false)?;
    }
    Ok(())
}

// ---- pistas ----

/// Una pista de `source`. `live`: nace viva (si no, es el clon de una acabada).
fn new_track(cx: &Cx, rt: &mut Runtime, source: &Rc<Source>, live: bool, constraints: Option<Rooted>) -> Res<(Rc<Track>, Value)> {
    let track =
        Rc::new(Track { source: source.clone(), id: new_id(cx), enabled: Cell::new(true), ended: Cell::new(!live), constraints: RefCell::new(constraints) });
    let c = cx.c().get("MediaStreamTrack");
    let object = cx.new_obj(rt, c, ObjData::area_new(track.clone()))?;
    if live {
        source.live.borrow_mut().push((track.clone(), rt.root(object)));
    }
    Ok((track, object))
}

fn clone_of(cx: &Cx, rt: &mut Runtime, track: &Track) -> Res<(Rc<Track>, Value)> {
    let kept = track.constraints.borrow().as_ref().map(|r| r.get(rt));
    let kept = kept.map(|v| rt.root(v));
    let (copy, object) = new_track(cx, rt, &track.source, !track.ended.get(), kept)?;
    copy.enabled.set(track.enabled.get());
    Ok((copy, object))
}

/// La para el script: sin evento. Con la ultima viva del flujo, se le dice al navegador.
fn stop(cx: &Cx, track: &Rc<Track>) {
    if track.ended.replace(true) {
        return;
    }
    let source = &track.source;
    let empty = {
        let mut live = source.live.borrow_mut();
        live.retain(|(t, _)| !Rc::ptr_eq(t, track));
        live.is_empty()
    };
    if empty {
        state(cx, |s| s.sources.retain(|x| x.stream != source.stream));
        cx.host().capture_send(CaptureOp::Stop { stream: source.stream });
    }
}

fn area<T: Clone + 'static>(cx: &Cx, rt: &mut Runtime, v: Value, class: &str) -> Option<T> {
    let (c, d) = cx.own_data(rt, v)?;
    if c != cx.c().get(class) {
        return None;
    }
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<T>).cloned()
}

fn track_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Rc<Track>> {
    area::<Rc<Track>>(cx, rt, v, "MediaStreamTrack").ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn settings(cx: &Cx, rt: &mut Runtime, track: &Track) -> HostResult {
    let device = &track.source.device;
    let o = object(cx, rt, &[("deviceId", &device.id), ("groupId", &device.group)])?;
    // Solo lo que es verdad de lo que llega: no se aplica ningun tratamiento.
    let numbers = [("channelCount", 2.0), ("sampleRate", f64::from(track.source.feed.rate()))];
    for (name, n) in numbers {
        define(cx, rt, o, name, Value::number(n))?;
    }
    for name in ["autoGainControl", "echoCancellation", "noiseSuppression"] {
        define(cx, rt, o, name, Value::FALSE)?;
    }
    Ok(o)
}

fn apply_constraints(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let track = track_of(cx, rt, call.this)?;
    let promise = rt.create_promise();
    let constraints = call.arg(0);
    let wanted = if constraints.is_object() { device_id(cx, rt, constraints) } else { Ok(Some(Default::default())) };
    let refused = match wanted {
        Ok(Some((exact, _))) if exact.is_empty() || exact == track.source.device.id => None,
        Ok(_) => Some(overconstrained(cx, rt, "deviceId", "")),
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => Some(e),
    };
    match refused {
        Some(e) => rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))?,
        None => {
            let kept = constraints.is_object().then(|| rt.root(constraints));
            *track.constraints.borrow_mut() = kept;
            rt.fulfill_promise(promise, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(promise)
}

// ---- MediaStream ----

fn new_stream(cx: &Cx, rt: &mut Runtime, call: Option<&CallInfo>, tracks: Vec<(Rc<Track>, Value)>) -> Res<Value> {
    let tracks = tracks.into_iter().map(|(t, v)| (t, rt.root(v))).collect();
    let data = ObjData::area_new(Rc::new(Stream { id: new_id(cx), tracks: RefCell::new(tracks) }));
    let c = cx.c().get("MediaStream");
    match call {
        Some(call) => cx.new_obj_for(rt, call, c, data),
        None => cx.new_obj(rt, c, data),
    }
}

fn stream_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Rc<Stream>> {
    area::<Rc<Stream>>(cx, rt, v, "MediaStream").ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

fn tracks_of(rt: &mut Runtime, stream: &Stream) -> Vec<(Rc<Track>, Value)> {
    stream.tracks.borrow().iter().map(|(t, r)| (t.clone(), r.get(rt))).collect()
}

/// `new MediaStream()`, `new MediaStream(stream)` y `new MediaStream(tracks)`.
fn construct(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let from = call.arg(0);
    let mut tracks: Vec<(Rc<Track>, Value)> = Vec::new();
    if !call.args.is_empty() {
        let items = match area::<Rc<Stream>>(cx, rt, from, "MediaStream") {
            Some(stream) => tracks_of(rt, &stream).into_iter().map(|t| t.1).collect(),
            None => list_from(cx, rt, from, MAX_TRACKS)?,
        };
        for item in items {
            let track = track_of(cx, rt, item)?;
            if !tracks.iter().any(|(t, _)| Rc::ptr_eq(t, &track)) {
                tracks.push((track, item));
            }
        }
    }
    new_stream(cx, rt, Some(call), tracks)
}

fn kind_tracks(cx: &Cx, rt: &mut Runtime, call: &CallInfo, audio: bool) -> HostResult {
    let stream = stream_of(cx, rt, call.this)?;
    // Todas las pistas son de audio.
    let list: Vec<Value> = tracks_of(rt, &stream).into_iter().filter(|_| audio).map(|t| t.1).collect();
    array(rt, &list)
}

pub(crate) fn supported_constraints(cx: &Cx, rt: &mut Runtime, _call: &CallInfo) -> HostResult {
    let o = rt.object();
    define(cx, rt, o, "deviceId", Value::TRUE)?;
    Ok(o)
}

// ---- OverconstrainedError ----

fn overconstrained(cx: &Cx, rt: &mut Runtime, constraint: &str, message: &str) -> Value {
    let class = cx.c().get("OverconstrainedError");
    let data = ObjData::DomException { name: "OverconstrainedError".into(), message: message.to_string(), quota: None };
    let made = cx.new_obj(rt, class, data).and_then(|v| {
        let c = sv(rt, constraint)?;
        rt.define_property(v, "constraint", c, false).map_err(|e| cx.jerr(e))?;
        Ok(v)
    });
    made.unwrap_or_else(|e| e)
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "OverconstrainedError")
        .parent(reg.get("DOMException"))
        .ctor(|cx, rt, call| {
            need(cx, rt, call, 1, "Failed to construct 'OverconstrainedError'")?;
            let constraint = arg_str(cx, rt, call, 0)?;
            let message = opt_str(cx, rt, call.arg(1))?.unwrap_or_default();
            let class = cx.c().get("OverconstrainedError");
            let data = ObjData::DomException { name: "OverconstrainedError".into(), message, quota: None };
            let v = cx.new_obj_for(rt, call, class, data)?;
            let c = sv(rt, &constraint)?;
            rt.define_property(v, "constraint", c, false).map_err(|e| cx.jerr(e))?;
            Ok(v)
        })
        .obj(rt, reg);
    let track = Cls::new(cx, "MediaStreamTrack").parent(reg.get("EventTarget"));
    rsm_webapi_core::events::handler_props(track, &["mute", "unmute", "ended"])
        .getter("kind", |cx, rt, call| {
            track_of(cx, rt, call.this)?;
            sv(rt, "audio")
        })
        .getter("id", |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            sv(rt, &t.id)
        })
        .getter("label", |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            sv(rt, &t.source.device.label)
        })
        .accessor(
            "enabled",
            |cx, rt, call| {
                let t = track_of(cx, rt, call.this)?;
                boolean(t.enabled.get())
            },
            |cx, rt, call| {
                let t = track_of(cx, rt, call.this)?;
                t.enabled.set(to_bool(rt, call.arg(0)));
                Ok(Value::UNDEFINED)
            },
        )
        .getter("muted", |cx, rt, call| {
            track_of(cx, rt, call.this)?;
            boolean(false)
        })
        .getter("readyState", |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            sv(rt, if t.ended.get() { "ended" } else { "live" })
        })
        .method("stop", 0, |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            stop(cx, &t);
            Ok(Value::UNDEFINED)
        })
        .method("clone", 0, |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            clone_of(cx, rt, &t).map(|c| c.1)
        })
        .method("getSettings", 0, |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            settings(cx, rt, &t)
        })
        .method("getCapabilities", 0, |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            let d = &t.source.device;
            object(cx, rt, &[("deviceId", &d.id), ("groupId", &d.group)])
        })
        .method("getConstraints", 0, |cx, rt, call| {
            let t = track_of(cx, rt, call.this)?;
            let kept = t.constraints.borrow().as_ref().map(|r| r.get(rt));
            Ok(kept.unwrap_or_else(|| rt.object()))
        })
        .method("applyConstraints", 0, apply_constraints)
        .obj(rt, reg);
    let stream = Cls::new(cx, "MediaStream").parent(reg.get("EventTarget")).ctor(construct);
    rsm_webapi_core::events::handler_props(stream, &["addtrack", "removetrack"])
        .getter("id", |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            sv(rt, &s.id)
        })
        .getter("active", |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            let live = s.tracks.borrow().iter().any(|(t, _)| !t.ended.get());
            boolean(live)
        })
        .method("getTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, true))
        .method("getAudioTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, true))
        .method("getVideoTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, false))
        .method("getTrackById", 1, |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            need(cx, rt, call, 1, "Failed to execute 'getTrackById' on 'MediaStream'")?;
            let id = arg_str(cx, rt, call, 0)?;
            let found = s.tracks.borrow().iter().find(|(t, _)| t.id == id).map(|(_, r)| r.get(rt));
            Ok(found.unwrap_or(Value::NULL))
        })
        .method("addTrack", 1, |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            let track = track_of(cx, rt, call.arg(0))?;
            let has = s.tracks.borrow().iter().any(|(t, _)| Rc::ptr_eq(t, &track));
            if !has && s.tracks.borrow().len() < MAX_TRACKS {
                let object = rt.root(call.arg(0));
                s.tracks.borrow_mut().push((track, object));
            }
            Ok(Value::UNDEFINED)
        })
        .method("removeTrack", 1, |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            let track = track_of(cx, rt, call.arg(0))?;
            s.tracks.borrow_mut().retain(|(t, _)| !Rc::ptr_eq(t, &track));
            Ok(Value::UNDEFINED)
        })
        .method("clone", 0, |cx, rt, call| {
            let s = stream_of(cx, rt, call.this)?;
            let mut copies = Vec::new();
            for (track, _) in tracks_of(rt, &s) {
                copies.push(clone_of(cx, rt, &track)?);
            }
            new_stream(cx, rt, None, copies)
        })
        .obj(rt, reg);
    Ok(())
}
