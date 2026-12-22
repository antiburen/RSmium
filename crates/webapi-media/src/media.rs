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

fn act(cx: &Cx, n: NodeId, a: MediaAction) -> bool {
    cx.with_host(|h, d| h.media_action(d, n, a))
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
        let mse = crate::mse::element_ranges(cx, rt, n, kind);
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
        if !act(cx, n, if default { MediaAction::DefaultRate(v) } else { MediaAction::Rate(v) }) {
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
    .getter("audioTracks", |cx, rt, call| {
        this_media(cx, rt, call)?;
        crate::tracks::list(cx, rt, call.this, false)
    })
    .getter("videoTracks", |cx, rt, call| {
        this_media(cx, rt, call)?;
        crate::tracks::list(cx, rt, call.this, true)
    })
    .getter("textTracks", |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        text_tracks(cx, rt, n)
    })
    .method("addTextTrack", 1, |cx, rt, call| {
        let n = this_media(cx, rt, call)?;
        need(cx, rt, call, 1, "addTextTrack")?;
        let kind = arg_str(cx, rt, call, 0)?;
        if !KINDS.contains(&kind.as_str()) {
            return Err(cx.type_error(
                rt,
                &format!(
                    "Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '{kind}' is not a valid enum value of type TextTrackKind."
                ),
            ));
        }
        let label = opt_str(cx, rt, call.arg(1))?.unwrap_or_default();
        let language = opt_str(cx, rt, call.arg(2))?.unwrap_or_default();
        let list = text_tracks(cx, rt, n)?;
        let c = cx.c().get("TextTrack");
        let t = cx.new_obj(rt, c, ObjData::area_new(TrackData { el: None, media: Some(n), kind, label, language, mode: Mode::Hidden }))?;
        let (Some(ld), Some(td)) = (cx.obj_data(rt, list), cx.obj_data(rt, t)) else { return Ok(t) };
        let count = match cx.s.borrow_mut().objs.get_mut(ld).and_then(ObjData::area_mut::<TextTracksData>) {
            Some(TextTracksData { added, .. }) if added.len() < MAX_ADDED_TRACKS => {
                added.push(td);
                added.len()
            }
            _ => return Err(dom_err(cx, rt, "QuotaExceededError", "Too many text tracks.")),
        };
        cx.slot_set(rt, list, &format!("t{td}"), t)?;
        let _ = count;
        queue_track_event(cx, rt, list, "addtrack", Some(t));
        Ok(t)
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

/// Pistas anadidas por script a un elemento, como mucho.
const MAX_ADDED_TRACKS: usize = 1024;

/// Valores de `TextTrackKind`.
const KINDS: [&str; 5] = ["subtitles", "captions", "descriptions", "chapters", "metadata"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Disabled,
    Hidden,
    Showing,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Mode::Disabled => "disabled",
            Mode::Hidden => "hidden",
            Mode::Showing => "showing",
        }
    }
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

/// `TextTrackList` de un elemento de medios y las pistas que se le anadieron por script.
pub(crate) struct TextTracksData {
    pub media: NodeId,
    pub added: Vec<u64>,
}

/// Enganche de `transplant`: los objetos de medios que citan nodos (una `TextTrackList` su
/// elemento, una `TextTrack` su `<track>` o su elemento de medios, un `MediaSource` el elemento
/// al que esta adjunto) impiden trasladarlos a otra ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    if let Some(t) = o.area::<TextTracksData>() {
        return cites(&t.media);
    }
    if let Some(t) = o.area::<TrackData>() {
        return t.el.as_ref().is_some_and(cites) || t.media.as_ref().is_some_and(cites);
    }
    crate::mse::cites_node(o, cites) || crate::tracks::cites_node(o, cites)
}

/// Una `TextTrack`. Las de un `<track>` leen su tipo, etiqueta e idioma del elemento.
pub(crate) struct TrackData {
    el: Option<NodeId>,
    /// Elemento de medios de una pista anadida por script.
    media: Option<NodeId>,
    kind: String,
    label: String,
    language: String,
    mode: Mode,
}

/// `kind` de un `<track>`: subtitulos si falta y metadatos si no es valido.
fn track_kind(doc: &rsm_dom::Document, el: NodeId) -> String {
    match domcore::get_attr(doc, el, "kind").map(|k| k.to_ascii_lowercase()) {
        None => "subtitles".into(),
        Some(k) if KINDS.contains(&k.as_str()) => k,
        Some(_) => "metadata".into(),
    }
}

/// La `TextTrackList` de un elemento de medios: siempre la misma.
fn text_tracks(cx: &Cx, rt: &mut Runtime, n: NodeId) -> HostResult {
    let w = cx.wrap(rt, n)?;
    let v = cx.slot_get(rt, w, "textTracks")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("TextTrackList");
    let list = cx.new_obj(rt, c, ObjData::area_new(TextTracksData { media: n, added: Vec::new() }))?;
    cx.slot_set(rt, list, "el", w)?;
    cx.slot_set(rt, w, "textTracks", list)?;
    Ok(list)
}

/// La pista de un `<track>`: siempre la misma. Con `default`, los subtitulos se muestran (no
/// se pinta nada, pero el modo es el que pide la pagina) y el resto queda oculto.
fn element_track(cx: &Cx, rt: &mut Runtime, el: NodeId) -> HostResult {
    let w = cx.wrap(rt, el)?;
    let v = cx.slot_get(rt, w, "track")?;
    if v.is_object() {
        return Ok(v);
    }
    let mode = {
        let d = cx.doc();
        match domcore::get_attr(&d, el, "default") {
            Some(_) if matches!(track_kind(&d, el).as_str(), "subtitles" | "captions") => Mode::Showing,
            Some(_) => Mode::Hidden,
            None => Mode::Disabled,
        }
    };
    let c = cx.c().get("TextTrack");
    let t = cx.new_obj(
        rt,
        c,
        ObjData::area_new(TrackData { el: Some(el), media: None, kind: String::new(), label: String::new(), language: String::new(), mode }),
    )?;
    cx.slot_set(rt, t, "el", w)?;
    cx.slot_set(rt, w, "track", t)?;
    Ok(t)
}

/// Pistas de una lista, en orden: las de los `<track>` hijos y despues las anadidas.
/// El `this` de un metodo de `TextTrackList`, o `TypeError` si no lo es.
fn this_tracks(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if cx.s.borrow().objs.get(d).and_then(ObjData::area::<TextTracksData>).is_some() => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn list_items(cx: &Cx, rt: &mut Runtime, d: u64) -> Res<Vec<Value>> {
    let Some((media, added)) = (match cx.s.borrow().objs.get(d).and_then(ObjData::area::<TextTracksData>) {
        Some(TextTracksData { media, added }) => Some((*media, added.clone())),
        _ => None,
    }) else {
        return Ok(Vec::new());
    };
    let els: Vec<NodeId> = {
        let doc = cx.doc();
        doc.children(media).filter(|c| doc.element(*c).is_some_and(|e| e.is_html("track"))).collect()
    };
    let mut out = Vec::with_capacity(els.len() + added.len());
    for el in els {
        out.push(element_track(cx, rt, el)?);
    }
    let w = cx.wrap(rt, media)?;
    let list = cx.slot_get(rt, w, "textTracks")?;
    for t in added {
        let v = cx.slot_get(rt, list, &format!("t{t}"))?;
        if v.is_object() {
            out.push(v);
        }
    }
    Ok(out)
}

/// Encola un evento de pista (`addtrack`, `change`) en una lista.
fn queue_track_event(cx: &Cx, rt: &mut Runtime, list: Value, ty: &'static str, track: Option<Value>) {
    let r = rt.root(list);
    let t = track.map(|t| rt.root(t));
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let list = r.get(rt);
            let target = crate::events::target_of(cx, rt, list)?;
            let (ev, ed) = crate::events::new_event(cx, rt, "Event", ty, false, false)?;
            crate::events::with_event(cx, ed, |e| e.trusted = true);
            if let Some(t) = &t {
                let t = t.get(rt);
                define(cx, rt, ev, "track", t)?;
            }
            crate::events::dispatch(cx, rt, target, list, ev, ed)?;
            Ok(())
        }),
    );
}

fn track_data<R>(cx: &Cx, rt: &mut Runtime, call: &CallInfo, f: impl FnOnce(&TrackData) -> R) -> Res<R> {
    let d = cx.obj_data(rt, call.this);
    match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<TrackData>).map(f)) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Un atributo de la pista: el del `<track>` o el guardado.
fn track_text(what: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let (el, own) = track_data(cx, rt, call, |t| {
            (
                t.el,
                match what {
                    "kind" => t.kind.clone(),
                    "label" => t.label.clone(),
                    "language" => t.language.clone(),
                    _ => String::new(),
                },
            )
        })?;
        let v = match el {
            Some(el) => {
                let d = cx.doc();
                match what {
                    "kind" => track_kind(&d, el),
                    "label" => domcore::get_attr(&d, el, "label").unwrap_or_default(),
                    "language" => domcore::get_attr(&d, el, "srclang").unwrap_or_default(),
                    "id" => domcore::get_attr(&d, el, "id").unwrap_or_default(),
                    _ => String::new(),
                }
            }
            None => own,
        };
        sv(rt, &v)
    }
}

/// `cues` y `activeCues`: nulas con la pista desactivada; si no, una lista vacia (no se cargan
/// subtitulos), siempre la misma.
fn track_cues(slot: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        if track_data(cx, rt, call, |t| t.mode)? == Mode::Disabled {
            return Ok(Value::NULL);
        }
        let v = cx.slot_get(rt, call.this, slot)?;
        if v.is_object() {
            return Ok(v);
        }
        let c = cx.c().get("TextTrackCueList");
        let l = cx.new_obj(rt, c, ObjData::Plain)?;
        cx.slot_set(rt, call.this, slot, l)?;
        Ok(l)
    }
}

/// `HTMLTrackElement`: su pista y su estado de carga (nunca se carga).
#[doc(hidden)] // interno de rsm-webapi
pub fn track_element(c: Cls) -> Cls {
    c.getter("track", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        element_track(cx, rt, n)
    })
    .getter("readyState", |cx, rt, call| {
        this_element(cx, rt, call)?;
        num(0.0)
    })
}

/// Miembros propios de `HTMLVideoElement`.
#[doc(hidden)] // interno de rsm-webapi
pub fn video(c: Cls) -> Cls {
    c.getter("videoWidth", |cx, rt, call| num(f64::from(state(cx, rt, call)?.width)))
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
    crate::tracks::register(cx, rt, reg)?;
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
    let tracks = Cls::new(cx, "TextTrackList")
        .parent(reg.get("EventTarget"))
        .getter("length", |cx, rt, call| {
            let d = this_tracks(cx, rt, call)?;
            num(list_items(cx, rt, d)?.len() as f64)
        })
        .method("getTrackById", 1, |cx, rt, call| {
            let d = this_tracks(cx, rt, call)?;
            need(cx, rt, call, 1, "getTrackById")?;
            let id = arg_str(cx, rt, call, 0)?;
            for t in list_items(cx, rt, d)? {
                let tid = crate::bind::get(cx, rt, t, "id")?;
                if to_str(cx, rt, tid)? == id {
                    return Ok(t);
                }
            }
            Ok(Value::NULL)
        })
        .indexed(|cx, rt, d, i| Ok(list_items(cx, rt, d)?.get(i as usize).copied()), |cx, rt, d| list_items(cx, rt, d).map_or(0, |l| l.len() as u32));
    crate::events::handler_props(tracks, &["change", "addtrack", "removetrack"]).obj(rt, reg);
    let track = Cls::new(cx, "TextTrack")
        .parent(reg.get("EventTarget"))
        .getter("kind", track_text("kind"))
        .getter("label", track_text("label"))
        .getter("language", track_text("language"))
        .getter("id", track_text("id"))
        .getter("inBandMetadataTrackDispatchType", |cx, rt, call| {
            track_data(cx, rt, call, |_| ())?;
            sv(rt, "")
        })
        .accessor(
            "mode",
            |cx, rt, call| {
                let m = track_data(cx, rt, call, |t| t.mode)?;
                sv(rt, m.name())
            },
            |cx, rt, call| {
                let v = to_str(cx, rt, call.arg(0))?;
                // Un valor que no es del enumerado se ignora, como manda WebIDL para atributos.
                let Some(mode) = [Mode::Disabled, Mode::Hidden, Mode::Showing].into_iter().find(|m| m.name() == v) else { return UNDEF };
                let d = cx.obj_data(rt, call.this).unwrap_or(0);
                let changed = match cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<TrackData>) {
                    Some(t) if t.mode != mode => {
                        t.mode = mode;
                        Some((t.media, t.el))
                    }
                    Some(_) => None,
                    _ => return Err(cx.type_error(rt, "Illegal invocation")),
                };
                // La lista que avisa: la del elemento de medios de la pista.
                let media = changed.and_then(|(media, el)| {
                    media.or_else(|| {
                        let d = cx.doc();
                        el.and_then(|e| d.get(e)?.parent()).filter(|p| d.element(*p).is_some_and(|x| x.is_html("audio") || x.is_html("video")))
                    })
                });
                if let Some(media) = media {
                    let w = cx.wrap(rt, media)?;
                    let list = cx.slot_get(rt, w, "textTracks")?;
                    if list.is_object() {
                        queue_track_event(cx, rt, list, "change", None);
                    }
                }
                UNDEF
            },
        )
        .getter("cues", track_cues("cues"))
        .getter("activeCues", track_cues("activeCues"));
    crate::events::handler_props(track, &["cuechange"]).obj(rt, reg);
    Cls::new(cx, "TextTrackCueList")
        .getter("length", |_, _, _| num(0.0))
        .method("getCueById", 1, |_, _, _| Ok(Value::NULL))
        .indexed(|_, _, _, _| Ok(None), |_, _, _| 0)
        .obj(rt, reg);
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
    let (ctor, proto) = (rt.class_constructor(class), rt.class_prototype(class));
    for (name, v) in list {
        for o in [ctor, proto] {
            rt.define_property(o, name, Value::number(f64::from(*v)), true).map_err(|e| e.value)?;
        }
    }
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
