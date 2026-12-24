//! `HTMLMediaElement`, `HTMLVideoElement`, `Audio()`, `TimeRanges` y `MediaError`, y las
//! pistas de texto (`textTracks`, `addTextTrack`, `HTMLTrackElement.track`).
//!
//! Las pistas de texto existen con su estado (tipo, etiqueta, idioma y modo) y sus eventos, pero
//! no se descarga ni se pinta ningun subtitulo: sus listas de `cues` estan siempre vacias.
//!
//! El estado del elemento y la reproduccion son del integrador ([`Host::media_state`],
//! [`Host::media_action`]): aqui solo se traduce entre el y los scripts. Los eventos y las
//! promesas llegan con [`crate::Window::media_notice`], cada uno como una tarea.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore;
use crate::element::this_element;
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::host::{MediaAction, MediaNotice, MediaRanges, MediaState};
use crate::obj::ObjData;
use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webapi_host::capture::StreamAudio;
use std::rc::Rc;

/// Promesas de `play()` sin resolver.
const MAX_PROMISES: usize = 4096;

fn state(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<MediaState> {
    let n = this_media(cx, rt, call)?;
    Ok(cx.with_host(|h, d| h.media_state(d, n)).unwrap_or_default())
}

fn this_media(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_element(cx, rt, call)?;
    let ok = cx.doc().element(n).is_some_and(|e| e.is_html("audio") || e.is_html("video"));
    if ok { Ok(n) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

/// Pasa la orden al anfitrion y sujeta el elemento hasta que este diga que no tiene nada en
/// marcha: el script que la dio puede soltarlo en la misma tarea.
fn act(cx: &Cx, rt: &mut Runtime, n: NodeId, a: MediaAction) -> Res<bool> {
    rsm_webapi_core::areas::hold_media(cx, rt, n)?;
    Ok(cx.with_host(|h, d| h.media_action(d, n, a)))
}

/// Numero finito, como exige `double` en IDL.
fn finite(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<f64> {
    let x = to_num(cx, rt, v)?;
    if x.is_finite() {
        Ok(x)
    } else {
        Err(cx.type_error(rt, &format!("Failed to set the '{what}' property on 'HTMLMediaElement': The provided double value is non-finite.")))
    }
}

fn ranges(kind: MediaRanges) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let mse = crate::mse::element_ranges(cx, rt, n, kind).or_else(|| crate::remote::element_ranges(cx, rt, n, kind));
        let r = match mse {
            Some(r) => r,
            None => cx.with_host(|h, d| h.media_ranges(d, n, kind)),
        };
        let c = cx.c().get("TimeRanges");
        cx.new_obj(rt, c, ObjData::area_new(TimeRangesData(r)))
    }
}

fn set_rate(default: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = finite(cx, rt, call.arg(0), if default { "defaultPlaybackRate" } else { "playbackRate" })?;
        if !act(cx, rt, n, if default { MediaAction::DefaultRate(v) } else { MediaAction::Rate(v) })? {
            return Err(dom_err(cx, rt, "NotSupportedError", "The provided playback rate is not in the supported playback range."));
        }
        UNDEF
    }
}

/// Miembros de `HTMLMediaElement` que no son atributos reflejados.
#[doc(hidden)] // interno de rsm-webapi
pub fn element(c: Cls) -> Cls {
    let n = |f: fn(&MediaState) -> f64| move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| num(f(&state(cx, rt, call)?));
    let b = |f: fn(&MediaState) -> bool| move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| boolean(f(&state(cx, rt, call)?));
    c.method("load", 0, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        crate::mse::unload(cx, rt, n);
        act(cx, rt, n, MediaAction::Load)?;
        UNDEF
    })
    .method("play", 0, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let p = rt.create_promise();
        let root = rt.root(p);
        let (id, old) = {
            let mut g = cx.page.borrow_mut();
            let m = &mut g.media;
            m.next = m.next.wrapping_add(1).max(1);
            let id = m.next;
            // Una pagina que acumula promesas sin fin pierde las mas antiguas, sin resolver.
            let old = if m.promises.len() >= MAX_PROMISES { m.promises.keys().min().copied().and_then(|k| m.promises.remove(&k)) } else { None };
            m.promises.insert(id, root);
            (id, old)
        };
        drop(old);
        act(cx, rt, n, MediaAction::Play { promise: id })?;
        Ok(p)
    })
    .method("pause", 0, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        act(cx, rt, n, MediaAction::Pause)?;
        UNDEF
    })
    .method("canPlayType", 1, |cx, rt, call| {
        this_media(cx, rt, call)?;
        need(cx, rt, call, 1, "canPlayType")?;
        let t = arg_str(cx, rt, call, 0)?;
        let r = cx.with_host(|h, _| h.can_play_type(&t));
        sv(rt, r)
    })
    .accessor("currentTime", n(|s| s.current_time), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let t = finite(cx, rt, call.arg(0), "currentTime")?;
        act(cx, rt, n, MediaAction::Seek(t))?;
        UNDEF
    })
    .accessor("volume", n(|s| s.volume), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = finite(cx, rt, call.arg(0), "volume")?;
        if !(0.0..=1.0).contains(&v) {
            return Err(dom_err(cx, rt, "IndexSizeError", "The volume provided is outside the range [0, 1]."));
        }
        act(cx, rt, n, MediaAction::Volume(v))?;
        UNDEF
    })
    .accessor("muted", b(|s| s.muted), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = to_bool(rt, call.arg(0));
        act(cx, rt, n, MediaAction::Muted(v))?;
        UNDEF
    })
    .accessor("preservesPitch", b(|s| !s.varies_pitch), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = to_bool(rt, call.arg(0));
        act(cx, rt, n, MediaAction::PreservesPitch(v))?;
        UNDEF
    })
    .accessor("playbackRate", n(|s| s.rate), set_rate(false))
    .accessor("defaultPlaybackRate", n(|s| s.default_rate), set_rate(true))
    .getter("duration", n(|s| s.duration))
    .getter("readyState", n(|s| f64::from(s.ready)))
    .getter("networkState", n(|s| f64::from(s.network)))
    .getter("paused", b(|s| s.paused))
    .getter("ended", b(|s| s.ended))
    .getter("seeking", b(|s| s.seeking))
    // Como Chrome: admite un `MediaSourceHandle`, un `MediaStream` o `null`, y al ponerlo el
    // elemento vuelve a cargar.
    .accessor(
        "srcObject",
        |cx, rt, call| {
            this_media(cx, rt, call)?;
            let v = cx.slot_get(rt, call.this, "srcObject")?;
            Ok(if v.is_object() { v } else { Value::NULL })
        },
        |cx, rt, call| {
            let n = this_media(cx, rt, call)?;
            let v = call.arg(0);
            let mut object = None;
            let action = if v.is_null() || v.is_undefined() {
                MediaAction::Object(None)
            } else if let Some(id) = crate::remote::handle_id(cx, rt, v) {
                object = Some(id);
                MediaAction::Object(object)
            } else if !matches!((crate::areas::areas().stream_audio)(cx, rt, v)?, StreamAudio::NotAStream) {
                MediaAction::Stream
            } else {
                let m = "Failed to set the 'srcObject' property on 'HTMLMediaElement': The provided value is not of type '(MediaSourceHandle or MediaStream)'.";
                return Err(cx.type_error(rt, m));
            };
            if object.is_some() {
                crate::remote::assign(cx, rt, v);
            }
            cx.slot_set(rt, call.this, "srcObject", if v.is_object() { v } else { Value::UNDEFINED })?;
            crate::mse::unload(cx, rt, n);
            act(cx, rt, n, action)?;
            UNDEF
        },
    )
    .getter("currentSrc", |cx, rt, call| {
        let s = state(cx, rt, call)?;
        // La fuente de un objeto no tiene direccion.
        let object = cx.slot_get(rt, call.this, "srcObject")?.is_object();
        sv(rt, if object { "" } else { &s.current_src })
    })
    .getter("textTracks", |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        crate::texttracks::text_tracks_of(cx, rt, n)
    })
    .method("addTextTrack", 1, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        crate::texttracks::add_text_track(cx, rt, n, call)
    })
    .getter("buffered", ranges(MediaRanges::Buffered))
    .getter("played", ranges(MediaRanges::Played))
    .getter("seekable", ranges(MediaRanges::Seekable))
    .getter("error", |cx, rt, call| match state(cx, rt, call)?.error {
        Some((code, message)) => {
            let c = cx.c().get("MediaError");
            cx.new_obj(rt, c, ObjData::area_new(MediaErrorData(code, message)))
        }
        None => Ok(Value::NULL),
    })
}

/// `TimeRanges`: intervalos de tiempo.
pub(crate) struct TimeRangesData(pub Vec<(f64, f64)>);

/// Codigo y mensaje de `MediaError`.
pub(crate) struct MediaErrorData(pub u8, pub String);

/// `VideoPlaybackQuality`: una foto de los contadores del reproductor.
pub(crate) struct QualityData {
    created: f64,
    total: u32,
    dropped: u32,
}

/// Enganche de `transplant`: los objetos de medios que citan nodos (una `TextTrackList` su
/// elemento, una `TextTrack` su `<track>` o su elemento de medios, un `MediaSource` el elemento
/// al que esta adjunto) impiden trasladarlos a otra ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    crate::texttracks::cites_node(o, cites) || crate::mse::cites_node(o, cites)
}

/// `requestVideoFrameCallback` pendientes en una ventana, como mucho.
const MAX_VIDEO_CALLBACKS: usize = 1024;

/// Lo que se sabe del fotograma que acaba de salir (`VideoFrameCallbackMetadata`).
#[derive(Clone, Copy, Debug)]
pub struct VideoFrame {
    pub width: u32,
    pub height: u32,
    /// Segundos del medio.
    pub media_time: f64,
    /// Fotogramas entregados a la pantalla desde que se abrio el reproductor.
    pub presented: u32,
}

/// Llama a lo pedido con `requestVideoFrameCallback` para `node`: acaba de salir `frame`.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_video_callbacks(cx: &Cx, rt: &mut Runtime, node: NodeId, now: f64, frame: VideoFrame) -> Res<()> {
    // Los de este fotograma: los que se pidan desde uno de ellos esperan al siguiente y los que
    // se cancelen desde uno de ellos ya no se llaman.
    let due: Vec<u32> = cx.page.borrow().media.video_callbacks.iter().filter(|c| c.0 == node).map(|c| c.1).collect();
    let at = rsm_webapi_core::window_api::coarse(now);
    for id in due {
        let f = {
            let mut p = cx.page.borrow_mut();
            let i = p.media.video_callbacks.iter().position(|c| c.0 == node && c.1 == id);
            i.map(|i| p.media.video_callbacks.remove(i).2)
        };
        let Some(f) = f else { continue };
        let meta = rt.object();
        for (name, value) in [
            ("presentationTime", at),
            ("expectedDisplayTime", at),
            ("width", f64::from(frame.width)),
            ("height", f64::from(frame.height)),
            ("mediaTime", frame.media_time),
            ("presentedFrames", f64::from(frame.presented)),
        ] {
            rt.define_property(meta, name, Value::number(value), true).map_err(|e| cx.jerr(e))?;
        }
        let f = f.get(rt);
        // Un fallo en uno no deja sin llamar a los demas.
        let _ = cx.invoke(rt, f, Value::UNDEFINED, &[Value::number(at), meta]);
    }
    Ok(())
}

fn request_video_frame(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_media(cx, rt, call)?;
    need(cx, rt, call, 1, "requestVideoFrameCallback")?;
    if !is_callable(rt, call.arg(0)) {
        return Err(
            cx.type_error(rt, "Failed to execute 'requestVideoFrameCallback' on 'HTMLVideoElement': The callback provided as parameter 1 is not a function.")
        );
    }
    let f = rt.root(call.arg(0));
    let id = {
        let mut p = cx.page.borrow_mut();
        if p.media.video_callbacks.len() >= MAX_VIDEO_CALLBACKS {
            drop(p);
            return Err(dom_err(cx, rt, "QuotaExceededError", "Too many video frame callbacks."));
        }
        p.media.next = p.media.next.wrapping_add(1).max(1);
        let id = p.media.next;
        p.media.video_callbacks.push((n, id, f));
        id
    };
    cx.with_host(|h, d| h.video_frame_requested(d, n));
    num(f64::from(id))
}

/// Miembros propios de `HTMLVideoElement`.
#[doc(hidden)] // interno de rsm-webapi
pub fn video(c: Cls) -> Cls {
    c.method("requestVideoFrameCallback", 1, request_video_frame)
        .method("cancelVideoFrameCallback", 1, |cx, rt, call| {
            let n = this_media(cx, rt, call)?;
            need(cx, rt, call, 1, "cancelVideoFrameCallback")?;
            let id = to_u32(cx, rt, call.arg(0))?;
            let gone: Vec<(NodeId, u32, Rooted)> = {
                let mut p = cx.page.borrow_mut();
                let (gone, rest) = std::mem::take(&mut p.media.video_callbacks).into_iter().partition(|c| c.0 == n && c.1 == id);
                p.media.video_callbacks = rest;
                gone
            };
            drop(gone);
            UNDEF
        })
        .getter("videoWidth", |cx, rt, call| num(f64::from(state(cx, rt, call)?.width)))
        .getter("videoHeight", |cx, rt, call| num(f64::from(state(cx, rt, call)?.height)))
        // Como Chrome: un objeto nuevo en cada llamada, con lo contado hasta ahora por el
        // reproductor del elemento (se reinicia con cada carga). Un fotograma con datos danados
        // para el reproductor con MEDIA_ERR_DECODE en vez de mostrarse, asi que no hay corruptos.
        .method("getVideoPlaybackQuality", 0, |cx, rt, call| {
            let s = state(cx, rt, call)?;
            let c = cx.c().get("VideoPlaybackQuality");
            let q = QualityData { created: rsm_webapi_core::window_api::coarse_now(cx), total: s.decoded_frames, dropped: s.dropped_frames };
            cx.new_obj(rt, c, ObjData::area_new(q))
        })
        .getter("webkitDecodedFrameCount", |cx, rt, call| num(f64::from(state(cx, rt, call)?.decoded_frames)))
        .getter("webkitDroppedFrameCount", |cx, rt, call| num(f64::from(state(cx, rt, call)?.dropped_frames)))
}

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    crate::capabilities::register(cx, rt, reg)?;
    fn list(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Vec<(f64, f64)>> {
        let d = cx.obj_data(rt, call.this);
        match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<TimeRangesData>).map(|r| r.0.clone())) {
            Some(r) => Ok(r),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    }
    fn bound(end: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
        move |cx, rt, call| {
            let r = list(cx, rt, call)?;
            need(cx, rt, call, 1, if end { "end" } else { "start" })?;
            let i = to_u32(cx, rt, call.arg(0))?;
            match r.get(i as usize) {
                Some(x) => num(if end { x.1 } else { x.0 }),
                None => Err(dom_err(cx, rt, "IndexSizeError", "The index provided is greater than or equal to the maximum bound.")),
            }
        }
    }
    crate::texttracks::register(cx, rt, reg)?;
    crate::session::register(cx, rt, reg)?;
    crate::pip::register(cx, rt, reg)?;
    let te = reg.get("HTMLTrackElement");
    constants(rt, te, &[("NONE", 0), ("LOADING", 1), ("LOADED", 2), ("ERROR", 3)])?;

    Cls::new(cx, "TimeRanges")
        .getter("length", |cx, rt, call| num(list(cx, rt, call)?.len() as f64))
        .method("start", 1, bound(false))
        .method("end", 1, bound(true))
        .obj(rt, reg);

    fn error(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u8, String)> {
        let d = cx.obj_data(rt, call.this);
        match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<MediaErrorData>).map(|e| (e.0, e.1.clone()))) {
            Some(r) => Ok(r),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    }
    fn quality(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(f64, u32, u32)> {
        let d = cx.obj_data(rt, call.this);
        match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<QualityData>).map(|q| (q.created, q.total, q.dropped))) {
            Some(r) => Ok(r),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    }
    Cls::new(cx, "VideoPlaybackQuality")
        .getter("creationTime", |cx, rt, call| num(quality(cx, rt, call)?.0))
        .getter("totalVideoFrames", |cx, rt, call| num(f64::from(quality(cx, rt, call)?.1)))
        .getter("droppedVideoFrames", |cx, rt, call| num(f64::from(quality(cx, rt, call)?.2)))
        .getter("corruptedVideoFrames", |cx, rt, call| {
            quality(cx, rt, call)?;
            num(0.0)
        })
        .obj(rt, reg);
    let id = Cls::new(cx, "MediaError")
        .getter("code", |cx, rt, call| num(f64::from(error(cx, rt, call)?.0)))
        .getter("message", |cx, rt, call| {
            let m = error(cx, rt, call)?.1;
            sv(rt, &m)
        })
        .obj(rt, reg);
    constants(rt, id, &[("MEDIA_ERR_ABORTED", 1), ("MEDIA_ERR_NETWORK", 2), ("MEDIA_ERR_DECODE", 3), ("MEDIA_ERR_SRC_NOT_SUPPORTED", 4)])?;
    let media = reg.get("HTMLMediaElement");
    constants(
        rt,
        media,
        &[
            ("NETWORK_EMPTY", 0),
            ("NETWORK_IDLE", 1),
            ("NETWORK_LOADING", 2),
            ("NETWORK_NO_SOURCE", 3),
            ("HAVE_NOTHING", 0),
            ("HAVE_METADATA", 1),
            ("HAVE_CURRENT_DATA", 2),
            ("HAVE_FUTURE_DATA", 3),
            ("HAVE_ENOUGH_DATA", 4),
        ],
    )
}

fn constants(rt: &mut Runtime, class: rsm_js::ClassId, list: &[(&str, u32)]) -> Res<()> {
    let list: Vec<(Box<str>, u32)> = list.iter().map(|&(n, v)| (n.into(), v)).collect();
    rt.when_built(class, move |rt, ctor, proto| {
        for (name, v) in list {
            for o in [ctor, proto] {
                // En objetos recien hechos no puede fallar.
                let _ = rt.define_constant(o, &name, Value::number(f64::from(v)));
            }
        }
    });
    Ok(())
}

/// `new Audio(src)`.
#[doc(hidden)] // interno de rsm-webapi
pub fn audio_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let src = opt_str(cx, rt, call.arg(0))?;
    let n = domcore::create_element(cx, rt, Namespace::Html, "audio")?;
    domcore::set_attribute(cx, rt, n, None, None, "preload", "auto")?;
    if let Some(s) = src {
        domcore::set_attribute(cx, rt, n, None, None, "src", &s)?;
    }
    cx.s.borrow_mut().pending_free.push(n);
    cx.wrap(rt, n)
}

/// Encola lo que el integrador cuenta de un elemento, una tarea por aviso.
#[doc(hidden)] // interno de rsm-webapi
pub fn notice(cx: &Cx, rt: &mut Runtime, node: NodeId, what: MediaNotice) -> Res<()> {
    match what {
        MediaNotice::Fire(name) => {
            let w = cx.wrap(rt, node)?;
            let target = rt.root(w);
            let before = cx.page.borrow().ev.tasks.len();
            crate::eventloop::queue_task(
                cx,
                Box::new(move |cx, rt| {
                    {
                        let mut p = cx.page.borrow_mut();
                        p.media.undelivered = p.media.undelivered.saturating_sub(1);
                    }
                    let w = target.get(rt);
                    if let Some(node) = cx.node_of(rt, w) {
                        events::fire(cx, rt, Tgt::Node(node), name, false, false, true)?;
                    }
                    Ok(())
                }),
            );
            // Solo cuenta si cupo en la cola.
            let mut page = cx.page.borrow_mut();
            if page.ev.tasks.len() > before {
                page.media.undelivered += 1;
            }
            Ok(())
        }
        MediaNotice::Resolve(ids) => {
            settle(cx, ids, None);
            Ok(())
        }
        MediaNotice::Reject(ids, name, message) => {
            settle(cx, ids, Some((name, message)));
            Ok(())
        }
    }
}

fn settle(cx: &Cx, ids: Vec<u32>, error: Option<(&'static str, &'static str)>) {
    let promises: Vec<Rooted> = {
        let mut g = cx.page.borrow_mut();
        ids.iter().filter_map(|i| g.media.promises.remove(i)).collect()
    };
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            for p in promises {
                let v = p.get(rt);
                match error {
                    None => rt.fulfill_promise(v, Value::UNDEFINED).map_err(|e| cx.jerr(e))?,
                    Some((name, message)) => {
                        let e = dom_err(cx, rt, name, message);
                        rt.reject_promise_with(v, e).map_err(|e| cx.jerr(e))?;
                    }
                }
            }
            Ok(())
        }),
    );
}
