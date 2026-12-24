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
use rsm_webapi_host::capture::{AudioFeed, CaptureError, CaptureOp, DeviceKind, MediaDevice, StreamAudio};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// `getUserMedia` sin contestar a la vez.
const MAX_OPENING: usize = 16;
/// Pistas de un `MediaStream`.
const MAX_TRACKS: usize = 64;
/// Un `deviceId` mas largo no es ninguno de los nuestros.
const MAX_ID: usize = 64;
/// De lo que se guarda para `getConstraints`: caracteres de un texto y textos de una lista.
const MAX_KEPT: usize = 256;
const MAX_LIST: u32 = 16;

/// Un flujo abierto por el navegador: lo comparten una pista y sus clones.
pub(crate) struct Source {
    /// El flujo del navegador; `None` si el sonido es del propio documento.
    stream: Option<u32>,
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
    /// Viva y encendida, para quien saca su sonido (ver [`audio_of`]).
    audible: Arc<AtomicBool>,
    /// Lo pedido en `getUserMedia` o `applyConstraints`, para `getConstraints`.
    constraints: RefCell<Option<DeviceId>>,
}

impl Track {
    fn enable(&self, on: bool) {
        self.enabled.set(on);
        self.audible.store(on && !self.ended.get(), Ordering::Relaxed);
    }
}

/// Sus pistas van en la ranura privada `tracks` del objeto: una pista que apunte a su flujo forma
/// un ciclo de JS corriente.
struct Stream {
    id: String,
}

fn new_id(cx: &Cx) -> String {
    let mut bytes = [0; 16];
    cx.host().random_bytes(&mut bytes);
    rsm_webapi_core::window_api::uuid(bytes)
}

// ---- getUserMedia ----

/// Un texto o una lista de textos.
#[derive(Clone)]
pub(crate) enum Ids {
    One(String),
    Many(Vec<String>),
}

/// Lo que se entiende de unas restricciones de audio: `deviceId`, con la forma en que se pidio.
#[derive(Clone)]
pub(crate) enum DeviceId {
    /// Un valor suelto: vale como `ideal`.
    Bare(Ids),
    Parts {
        exact: Option<Ids>,
        ideal: Option<Ids>,
    },
}

impl Ids {
    fn first(&self) -> Option<&str> {
        match self {
            Ids::One(s) => Some(s),
            Ids::Many(list) => list.first().map(String::as_str),
        }
    }
}

fn is_list(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    Ok(v.is_object() && !get(cx, rt, v, "length")?.is_nullish())
}

fn text(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<String> {
    let mut s = to_str(cx, rt, v)?;
    s.truncate(s.floor_char_boundary(MAX_KEPT));
    Ok(s)
}

fn ids(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Ids> {
    if !is_list(cx, rt, v)? {
        return text(cx, rt, v).map(Ids::One);
    }
    let len = get(cx, rt, v, "length")?;
    let len = (to_num(cx, rt, len)? as u32).min(MAX_LIST);
    let mut list = Vec::new();
    for i in 0..len {
        let item = get(cx, rt, v, &i.to_string())?;
        list.push(text(cx, rt, item)?);
    }
    Ok(Ids::Many(list))
}

fn read_constraints(cx: &Cx, rt: &mut Runtime, constraints: Value) -> Res<Option<DeviceId>> {
    let wanted = dict_get(cx, rt, constraints, "deviceId")?;
    if wanted.is_nullish() {
        return Ok(None);
    }
    if !wanted.is_object() || is_list(cx, rt, wanted)? {
        return Ok(Some(DeviceId::Bare(ids(cx, rt, wanted)?)));
    }
    let part = |cx: &Cx, rt: &mut Runtime, name| -> Res<Option<Ids>> {
        let v = get(cx, rt, wanted, name)?;
        if v.is_nullish() { Ok(None) } else { ids(cx, rt, v).map(Some) }
    };
    let exact = part(cx, rt, "exact")?;
    let ideal = part(cx, rt, "ideal")?;
    Ok(Some(DeviceId::Parts { exact, ideal }))
}

/// Con que se elige el dispositivo: (`exact`, `ideal`). `None` si pide uno que no puede existir.
fn selection(wanted: Option<&DeviceId>) -> Option<(String, String)> {
    let (exact, ideal) = match wanted {
        None => (None, None),
        Some(DeviceId::Bare(ids)) => (None, ids.first()),
        Some(DeviceId::Parts { exact, ideal }) => (exact.as_ref().and_then(Ids::first), ideal.as_ref().and_then(Ids::first)),
    };
    if exact.is_some_and(|e| e.is_empty() || e.len() > MAX_ID) {
        return None;
    }
    let ideal = ideal.filter(|i| i.len() <= MAX_ID);
    Some((exact.unwrap_or_default().to_string(), ideal.unwrap_or_default().to_string()))
}

fn ids_value(rt: &mut Runtime, ids: &Ids) -> HostResult {
    match ids {
        Ids::One(s) => sv(rt, s),
        Ids::Many(list) => {
            let mut items = Vec::new();
            for s in list {
                items.push(sv(rt, s)?);
            }
            array(rt, &items)
        }
    }
}

/// Una copia para `getConstraints`.
fn constraints_value(cx: &Cx, rt: &mut Runtime, kept: Option<&DeviceId>) -> HostResult {
    let out = rt.object();
    let value = match kept {
        None => return Ok(out),
        Some(DeviceId::Bare(ids)) => ids_value(rt, ids)?,
        Some(DeviceId::Parts { exact, ideal }) => {
            let parts = rt.object();
            for (name, ids) in [("exact", exact), ("ideal", ideal)] {
                if let Some(ids) = ids {
                    let v = ids_value(rt, ids)?;
                    define(cx, rt, parts, name, v)?;
                }
            }
            parts
        }
    };
    define(cx, rt, out, "deviceId", value)?;
    Ok(out)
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
    let kept = if audio.is_object() { read_constraints(cx, rt, audio)? } else { None };
    let Some((exact, ideal)) = selection(kept.as_ref()) else {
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

fn pending(s: &mut State, request: u32) -> Option<(Rooted, Option<DeviceId>)> {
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
    let source = Rc::new(Source { stream: Some(stream), device, feed, live: RefCell::default() });
    state(cx, |s| s.sources.push(source.clone()));
    let track = new_track(cx, rt, &source, true, constraints)?;
    let list = array(rt, &[track.1])?;
    let media = new_stream(cx, rt, None, list)?;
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
        let at = s.sources.iter().position(|x| x.stream == Some(stream))?;
        Some(s.sources.remove(at))
    });
    let Some(source) = found else { return Ok(()) };
    let live = std::mem::take(&mut *source.live.borrow_mut());
    for (track, _) in &live {
        track.ended.set(true);
        track.audible.store(false, Ordering::Relaxed);
    }
    for (_, object) in live {
        let target = object.get(rt);
        rsm_webapi_core::events::fire_at(cx, rt, target, "ended", false, false)?;
    }
    Ok(())
}

// ---- pistas ----

/// Una pista de `source`. `live`: nace viva (si no, es el clon de una acabada).
fn new_track(cx: &Cx, rt: &mut Runtime, source: &Rc<Source>, live: bool, constraints: Option<DeviceId>) -> Res<(Rc<Track>, Value)> {
    let track = Rc::new(Track {
        source: source.clone(),
        id: new_id(cx),
        enabled: Cell::new(true),
        ended: Cell::new(!live),
        audible: Arc::new(AtomicBool::new(live)),
        constraints: RefCell::new(constraints),
    });
    let c = cx.c().get("MediaStreamTrack");
    let object = cx.new_obj(rt, c, ObjData::area_new(track.clone()))?;
    // Solo el navegador acaba pistas: las de aqui no hace falta sujetarlas para avisarlas.
    if live && source.stream.is_some() {
        source.live.borrow_mut().push((track.clone(), rt.root(object)));
    }
    Ok((track, object))
}

fn clone_of(cx: &Cx, rt: &mut Runtime, track: &Track) -> Res<(Rc<Track>, Value)> {
    let kept = track.constraints.borrow().clone();
    let (copy, object) = new_track(cx, rt, &track.source, !track.ended.get(), kept)?;
    copy.enable(track.enabled.get());
    Ok((copy, object))
}

/// La para el script: sin evento. Con la ultima viva del flujo, se le dice al navegador.
fn stop(cx: &Cx, track: &Rc<Track>) {
    if track.ended.replace(true) {
        return;
    }
    track.audible.store(false, Ordering::Relaxed);
    let source = &track.source;
    let Some(stream) = source.stream else { return };
    let empty = {
        let mut live = source.live.borrow_mut();
        live.retain(|(t, _)| !Rc::ptr_eq(t, track));
        live.is_empty()
    };
    if empty {
        state(cx, |s| s.sources.retain(|x| x.stream != source.stream));
        cx.host().capture_send(CaptureOp::Stop { stream });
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
    let wanted = if constraints.is_object() { read_constraints(cx, rt, constraints) } else { Ok(None) };
    let refused = match wanted {
        Ok(kept) => match selection(kept.as_ref()) {
            Some((exact, _)) if exact.is_empty() || exact == track.source.device.id => {
                *track.constraints.borrow_mut() = kept;
                None
            }
            _ => Some(overconstrained(cx, rt, "deviceId", "")),
        },
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => Some(e),
    };
    match refused {
        Some(e) => rt.reject_promise_with(promise, e).map_err(|e| cx.jerr(e))?,
        None => rt.fulfill_promise(promise, Value::UNDEFINED).map_err(|e| cx.jerr(e))?,
    }
    Ok(promise)
}

// ---- MediaStream ----

/// Un `MediaStream` con las pistas del array `list`, que hizo el navegador.
fn new_stream(cx: &Cx, rt: &mut Runtime, call: Option<&CallInfo>, list: Value) -> Res<Value> {
    // Crear el objeto de una subclase puede correr codigo de la pagina: la lista, sujeta.
    let keep = rt.root(list);
    let data = ObjData::area_new(Rc::new(Stream { id: new_id(cx) }));
    let c = cx.c().get("MediaStream");
    let stream = match call {
        Some(call) => cx.new_obj_for(rt, call, c, data)?,
        None => cx.new_obj(rt, c, data)?,
    };
    let list = keep.get(rt);
    cx.slot_set(rt, stream, "tracks", list)?;
    Ok(stream)
}

fn stream_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Rc<Stream>> {
    area::<Rc<Stream>>(cx, rt, v, "MediaStream").ok_or_else(|| cx.type_error(rt, "Illegal invocation"))
}

/// Las pistas del flujo `stream`, ya comprobado.
fn tracks_of(cx: &Cx, rt: &mut Runtime, stream: Value) -> Res<Vec<Value>> {
    let list = cx.slot_get(rt, stream, "tracks")?;
    own_list(cx, rt, list)
}

fn set_tracks(cx: &Cx, rt: &mut Runtime, stream: Value, tracks: &[Value]) -> Res<()> {
    let list = array(rt, tracks)?;
    cx.slot_set(rt, stream, "tracks", list)
}

/// `new MediaStream()`, `new MediaStream(stream)` y `new MediaStream(tracks)`.
fn construct(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let from = call.arg(0);
    let mut tracks: Vec<Value> = Vec::new();
    if !call.args.is_empty() {
        let items = match area::<Rc<Stream>>(cx, rt, from, "MediaStream") {
            Some(_) => tracks_of(cx, rt, from)?,
            None => list_from(cx, rt, from, MAX_TRACKS)?,
        };
        for item in items {
            track_of(cx, rt, item)?;
            if !tracks.contains(&item) {
                tracks.push(item);
            }
        }
    }
    let list = array(rt, &tracks)?;
    new_stream(cx, rt, Some(call), list)
}

fn kind_tracks(cx: &Cx, rt: &mut Runtime, call: &CallInfo, audio: bool) -> HostResult {
    stream_of(cx, rt, call.this)?;
    // Todas las pistas son de audio.
    let list = if audio { tracks_of(cx, rt, call.this)? } else { Vec::new() };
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

// ---- el sonido, para otras areas ----

fn has_streams(cx: &Cx) -> bool {
    rsm_webapi_core::page::secure_context(cx) && cx.host().capture_streams()
}

/// La primera pista de audio de `v`, si es un `MediaStream`.
pub fn audio_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<StreamAudio> {
    if !has_streams(cx) || area::<Rc<Stream>>(cx, rt, v, "MediaStream").is_none() {
        return Ok(StreamAudio::NotAStream);
    }
    let tracks = tracks_of(cx, rt, v)?;
    let Some(&first) = tracks.first() else { return Ok(StreamAudio::NoAudioTrack) };
    let track = track_of(cx, rt, first)?;
    let feed = (!track.ended.get()).then(|| track.source.feed.clone());
    let mut active = false;
    for t in tracks {
        active |= !track_of(cx, rt, t)?.ended.get();
    }
    Ok(StreamAudio::Track { feed, audible: track.audible.clone(), active })
}

/// Un `MediaStream` con una pista cuyo sonido es `feed`.
pub fn from_audio(cx: &Cx, rt: &mut Runtime, feed: Arc<dyn AudioFeed>, label: &str) -> Res<Option<Value>> {
    if !has_streams(cx) {
        return Ok(None);
    }
    let device = MediaDevice { id: new_id(cx), kind: DeviceKind::AudioInput, label: label.to_owned(), group: new_id(cx) };
    let source = Rc::new(Source { stream: None, device, feed, live: RefCell::default() });
    let track = new_track(cx, rt, &source, true, None)?;
    let list = array(rt, &[track.1])?;
    new_stream(cx, rt, None, list).map(Some)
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
                t.enable(to_bool(rt, call.arg(0)));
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
            let kept = t.constraints.borrow().clone();
            constraints_value(cx, rt, kept.as_ref())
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
            stream_of(cx, rt, call.this)?;
            for v in tracks_of(cx, rt, call.this)? {
                if !track_of(cx, rt, v)?.ended.get() {
                    return boolean(true);
                }
            }
            boolean(false)
        })
        .method("getTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, true))
        .method("getAudioTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, true))
        .method("getVideoTracks", 0, |cx, rt, call| kind_tracks(cx, rt, call, false))
        .method("getTrackById", 1, |cx, rt, call| {
            stream_of(cx, rt, call.this)?;
            need(cx, rt, call, 1, "Failed to execute 'getTrackById' on 'MediaStream'")?;
            let id = arg_str(cx, rt, call, 0)?;
            for v in tracks_of(cx, rt, call.this)? {
                if track_of(cx, rt, v)?.id == id {
                    return Ok(v);
                }
            }
            Ok(Value::NULL)
        })
        .method("addTrack", 1, |cx, rt, call| {
            stream_of(cx, rt, call.this)?;
            let track = call.arg(0);
            track_of(cx, rt, track)?;
            let mut list = tracks_of(cx, rt, call.this)?;
            if !list.contains(&track) && list.len() < MAX_TRACKS {
                list.push(track);
                set_tracks(cx, rt, call.this, &list)?;
            }
            Ok(Value::UNDEFINED)
        })
        .method("removeTrack", 1, |cx, rt, call| {
            stream_of(cx, rt, call.this)?;
            let track = call.arg(0);
            track_of(cx, rt, track)?;
            let mut list = tracks_of(cx, rt, call.this)?;
            list.retain(|&t| t != track);
            set_tracks(cx, rt, call.this, &list)?;
            Ok(Value::UNDEFINED)
        })
        .method("clone", 0, |cx, rt, call| {
            stream_of(cx, rt, call.this)?;
            let mut copies = Vec::new();
            for v in tracks_of(cx, rt, call.this)? {
                let track = track_of(cx, rt, v)?;
                copies.push(clone_of(cx, rt, &track)?.1);
            }
            let list = array(rt, &copies)?;
            new_stream(cx, rt, None, list)
        })
        .obj(rt, reg);
    Ok(())
}
