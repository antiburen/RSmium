//! `HTMLMediaElement`, `HTMLVideoElement`, `Audio()`, `TimeRanges` y `MediaError`.
//!
//! El estado del elemento y la reproduccion son del integrador ([`Host::media_state`],
//! [`Host::media_action`]): aqui solo se traduce entre el y los scripts. Los eventos y las
//! promesas llegan con [`crate::Window::media_notice`], cada uno como una tarea.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore;
use crate::element::this_element;
use crate::events::Tgt;
use crate::exc::dom_err;
use crate::host::{MediaAction, MediaNotice, MediaRanges, MediaState};
use crate::obj::ObjData;
use rsm_dom::{Namespace, NodeId};
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use std::collections::HashMap;
use std::rc::Rc;

/// Promesas de `play()` sin resolver.
const MAX_PROMISES: usize = 4096;

#[derive(Default)]
pub(crate) struct Pending {
    promises: HashMap<u32, Rooted>,
    next: u32,
    /// Elementos en reproduccion: no se recogen aunque ningun script los recuerde.
    playing: HashMap<NodeId, Rooted>,
}

fn state(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<MediaState> {
    let n = this_media(cx, rt, call)?;
    Ok(cx.with_host(|h, d| h.media_state(d, n)).unwrap_or_default())
}

fn this_media(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<NodeId> {
    let n = this_element(cx, rt, call)?;
    let ok = cx.doc().element(n).is_some_and(|e| e.is_html("audio") || e.is_html("video"));
    if ok { Ok(n) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

fn act(cx: &Cx, n: NodeId, a: MediaAction) -> bool {
    cx.with_host(|h, d| h.media_action(d, n, a))
}

/// Numero finito, como exige `double` en IDL.
fn finite(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<f64> {
    let x = to_num(cx, rt, v)?;
    if x.is_finite() { Ok(x) } else { Err(cx.type_error(rt, &format!("Failed to set the '{what}' property on 'HTMLMediaElement': The provided double value is non-finite."))) }
}

fn ranges(kind: MediaRanges) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let r = cx.with_host(|h, d| h.media_ranges(d, n, kind));
        let c = cx.c().get("TimeRanges");
        cx.new_obj(rt, c, ObjData::TimeRanges(r))
    }
}

fn set_rate(default: bool) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = finite(cx, rt, call.arg(0), if default { "defaultPlaybackRate" } else { "playbackRate" })?;
        if !act(cx, n, if default { MediaAction::DefaultRate(v) } else { MediaAction::Rate(v) }) {
            return Err(dom_err(cx, rt, "NotSupportedError", "The provided playback rate is not in the supported playback range."));
        }
        UNDEF
    }
}

/// Miembros de `HTMLMediaElement` que no son atributos reflejados.
pub(crate) fn element(c: Cls) -> Cls {
    let n = |f: fn(&MediaState) -> f64| move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| num(f(&state(cx, rt, call)?));
    let b = |f: fn(&MediaState) -> bool| move |cx: &Cx, rt: &mut Runtime, call: &CallInfo| boolean(f(&state(cx, rt, call)?));
    c.method("load", 0, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        act(cx, n, MediaAction::Load);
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
        act(cx, n, MediaAction::Play { promise: id });
        Ok(p)
    })
    .method("pause", 0, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        act(cx, n, MediaAction::Pause);
        UNDEF
    })
    .method("fastSeek", 1, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        need(cx, rt, call, 1, "fastSeek")?;
        let t = finite(cx, rt, call.arg(0), "currentTime")?;
        act(cx, n, MediaAction::Seek(t));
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
        act(cx, n, MediaAction::Seek(t));
        UNDEF
    })
    .accessor("volume", n(|s| s.volume), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = finite(cx, rt, call.arg(0), "volume")?;
        if !(0.0..=1.0).contains(&v) {
            return Err(dom_err(cx, rt, "IndexSizeError", "The volume provided is outside the range [0, 1]."));
        }
        act(cx, n, MediaAction::Volume(v));
        UNDEF
    })
    .accessor("muted", b(|s| s.muted), |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        let v = to_bool(rt, call.arg(0));
        act(cx, n, MediaAction::Muted(v));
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
    .getter("currentSrc", |cx, rt, call| {
        let s = state(cx, rt, call)?;
        sv(rt, &s.current_src)
    })
    .getter("buffered", ranges(MediaRanges::Buffered))
    .getter("played", ranges(MediaRanges::Played))
    .getter("seekable", ranges(MediaRanges::Seekable))
    .getter("error", |cx, rt, call| match state(cx, rt, call)?.error {
        Some((code, message)) => {
            let c = cx.c().get("MediaError");
            cx.new_obj(rt, c, ObjData::MediaError(code, message))
        }
        None => Ok(Value::NULL),
    })
}

/// Miembros propios de `HTMLVideoElement`.
pub(crate) fn video(c: Cls) -> Cls {
    c.getter("videoWidth", |cx, rt, call| num(f64::from(state(cx, rt, call)?.width))).getter("videoHeight", |cx, rt, call| num(f64::from(state(cx, rt, call)?.height)))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    fn list(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<Vec<(f64, f64)>> {
        let d = cx.obj_data(rt, call.this);
        match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(|o| if let ObjData::TimeRanges(r) = o { Some(r.clone()) } else { None })) {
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
    Cls::new(cx, "TimeRanges").getter("length", |cx, rt, call| num(list(cx, rt, call)?.len() as f64)).method("start", 1, bound(false)).method("end", 1, bound(true)).obj(rt, reg);

    fn error(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u8, String)> {
        let d = cx.obj_data(rt, call.this);
        match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(|o| if let ObjData::MediaError(c, m) = o { Some((*c, m.clone())) } else { None })) {
            Some(r) => Ok(r),
            None => Err(cx.type_error(rt, "Illegal invocation")),
        }
    }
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
    let (ctor, proto) = (rt.class_constructor(class), rt.class_prototype(class));
    for (name, v) in list {
        for o in [ctor, proto] {
            rt.define_property(o, name, Value::number(f64::from(*v)), true).map_err(|e| e.value)?;
        }
    }
    Ok(())
}

/// `new Audio(src)`.
pub(crate) fn audio_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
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
pub(crate) fn notice(cx: &Cx, rt: &mut Runtime, node: NodeId, what: MediaNotice) -> Res<()> {
    match what {
        MediaNotice::Fire(name) => {
            match name {
                "play" => {
                    let w = cx.wrap(rt, node)?;
                    let r = rt.root(w);
                    cx.page.borrow_mut().media.playing.insert(node, r);
                }
                "pause" | "emptied" | "error" => {
                    let old = cx.page.borrow_mut().media.playing.remove(&node);
                    drop(old);
                }
                _ => {}
            }
            crate::eventloop::queue_fire(cx, rt, Tgt::Node(node), name, false, false)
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
