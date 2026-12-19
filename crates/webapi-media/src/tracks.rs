//! Pistas de audio y video: `AudioTrack`, `VideoTrack`, `AudioTrackList` y `VideoTrackList`.
//!
//! Las tiene un `SourceBuffer` (las de sus segmentos de inicializacion) y el elemento de medios
//! al que esta adjunto (las de todos). La primera pista de audio queda activada y la primera de
//! video seleccionada; cambiar eso decide si el `SourceBuffer` esta en `activeSourceBuffers`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Pistas por lista (una pagina no puede crear mas de las que traen sus segmentos).
const MAX_TRACKS: usize = 64;

/// Una pista de audio o de video.
pub(crate) struct AvTrackData {
    video: bool,
    id: String,
    language: String,
    /// `enabled` (audio) o `selected` (video).
    on: bool,
    /// Elemento de medios en cuya lista esta.
    media: Option<NodeId>,
}

/// Lista de pistas de una clase, de un `SourceBuffer` o de un elemento.
pub(crate) struct AvListData {
    video: bool,
    items: Vec<u64>,
}

/// Enganche de `transplant`: una pista de audio o video cita su elemento de medios.
pub(crate) fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    o.area::<AvTrackData>().is_some_and(|t| t.media.as_ref().is_some_and(cites))
}

fn list_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Option<(u64, bool)> {
    let d = cx.obj_data(rt, v)?;
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<AvListData>).map(|l| (d, l.video))
}

fn items(cx: &Cx, d: u64) -> Vec<u64> {
    cx.s.borrow().objs.get(d).and_then(ObjData::area::<AvListData>).map(|l| l.items.clone()).unwrap_or_default()
}

fn track<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut AvTrackData) -> R) -> Option<R> {
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<AvTrackData>).map(f)
}

fn value_of(cx: &Cx, rt: &mut Runtime, list: Value, t: u64) -> Res<Value> {
    cx.slot_get(rt, list, &format!("t{t}"))
}

/// La lista `audioTracks` o `videoTracks` de `owner` (un elemento o un `SourceBuffer`): siempre
/// la misma.
pub(crate) fn list(cx: &Cx, rt: &mut Runtime, owner: Value, video: bool) -> HostResult {
    let slot = if video { "videoTracks" } else { "audioTracks" };
    let v = cx.slot_get(rt, owner, slot)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get(if video { "VideoTrackList" } else { "AudioTrackList" });
    let l = cx.new_obj(rt, c, ObjData::area_new(AvListData { video, items: Vec::new() }))?;
    cx.slot_set(rt, owner, slot, l)?;
    Ok(l)
}

fn push(cx: &Cx, rt: &mut Runtime, list: Value, t: u64, tv: Value) -> Res<bool> {
    let Some((d, _)) = list_of(cx, rt, list) else { return Ok(false) };
    let added = match cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<AvListData>) {
        Some(l) if l.items.len() < MAX_TRACKS => {
            l.items.push(t);
            true
        }
        _ => false,
    };
    if added {
        cx.slot_set(rt, list, &format!("t{t}"), tv)?;
        sync(cx, rt, list, d)?;
    }
    Ok(added)
}

/// Pone los indices de la lista como propiedades propias (`list[0]`...).
fn sync(cx: &Cx, rt: &mut Runtime, list: Value, d: u64) -> Res<()> {
    let now = items(cx, d);
    for i in now.len()..=now.len() {
        let _ = rt.delete_property(list, &i.to_string());
    }
    for (i, t) in now.iter().enumerate() {
        let v = value_of(cx, rt, list, *t)?;
        rt.define_property(list, &i.to_string(), v, false).map_err(|e| e.value)?;
    }
    Ok(())
}

fn take(cx: &Cx, rt: &mut Runtime, list: Value, t: u64) -> Res<bool> {
    let Some((d, _)) = list_of(cx, rt, list) else { return Ok(false) };
    let found = match cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<AvListData>) {
        Some(l) => {
            let n = l.items.len();
            l.items.retain(|x| *x != t);
            l.items.len() != n
        }
        None => false,
    };
    if found {
        cx.slot_set(rt, list, &format!("t{t}"), Value::UNDEFINED)?;
        sync(cx, rt, list, d)?;
    }
    Ok(found)
}

/// Anade al `SourceBuffer` `sb` (y a su elemento `media`) las pistas de un segmento de
/// inicializacion: (video, id, idioma). La primera de audio queda activada si el elemento no
/// tiene otra; la primera de video, seleccionada si no hay otra.
pub(crate) fn add(cx: &Cx, rt: &mut Runtime, sb: Value, media: Option<NodeId>, tracks: &[(bool, String, String)]) -> Res<()> {
    let element = match media {
        Some(n) => Some(cx.wrap(rt, n)?),
        None => None,
    };
    for (video, id, language) in tracks {
        let (video, id, language) = (*video, id.clone(), language.clone());
        let mine = list(cx, rt, sb, video)?;
        let theirs = match element {
            Some(w) => Some(list(cx, rt, w, video)?),
            None => None,
        };
        let taken =
            theirs.map(|l| list_of(cx, rt, l).map_or(0, |x| x.0)).is_some_and(|d| items(cx, d).iter().any(|t| track(cx, *t, |x| x.on).unwrap_or(false)));
        let c = cx.c().get(if video { "VideoTrack" } else { "AudioTrack" });
        let tv = cx.new_obj(rt, c, ObjData::area_new(AvTrackData { video, id, language, on: !taken, media }))?;
        let t = cx.obj_data(rt, tv).unwrap_or(0);
        cx.slot_set(rt, tv, "sb", sb)?;
        if push(cx, rt, mine, t, tv)? {
            queue_event(cx, rt, mine, "addtrack", Some(tv));
        }
        if let Some(l) = theirs
            && push(cx, rt, l, t, tv)?
        {
            queue_event(cx, rt, l, "addtrack", Some(tv));
        }
    }
    Ok(())
}

/// Quita las pistas del `SourceBuffer` `sb` de sus listas y de las de su elemento, con
/// `removetrack` y, si alguna estaba activada o seleccionada, `change` en la del elemento.
pub(crate) fn remove(cx: &Cx, rt: &mut Runtime, sb: Value, media: Option<NodeId>) -> Res<()> {
    for video in [false, true] {
        let mine = list(cx, rt, sb, video)?;
        let theirs = match media {
            Some(n) => {
                let w = cx.wrap(rt, n)?;
                Some(list(cx, rt, w, video)?)
            }
            None => None,
        };
        let Some((d, _)) = list_of(cx, rt, mine) else { continue };
        let mut changed = false;
        for t in items(cx, d) {
            let tv = value_of(cx, rt, mine, t)?;
            changed |= track(cx, t, |x| x.media.take().is_some() && x.on).unwrap_or(false);
            cx.slot_set(rt, tv, "sb", Value::NULL)?;
            take(cx, rt, mine, t)?;
            queue_event(cx, rt, mine, "removetrack", Some(tv));
            if let Some(l) = theirs
                && take(cx, rt, l, t)?
            {
                queue_event(cx, rt, l, "removetrack", Some(tv));
            }
        }
        if let (Some(l), true) = (theirs, changed) {
            queue_event(cx, rt, l, "change", None);
        }
    }
    Ok(())
}

/// El `SourceBuffer` tiene alguna pista activada o seleccionada (va en `activeSourceBuffers`).
pub(crate) fn any_on(cx: &Cx, rt: &mut Runtime, sb: Value) -> Res<bool> {
    for video in [false, true] {
        let l = list(cx, rt, sb, video)?;
        let Some((d, _)) = list_of(cx, rt, l) else { continue };
        if items(cx, d).iter().any(|t| track(cx, *t, |x| x.on).unwrap_or(false)) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn queue_event(cx: &Cx, rt: &mut Runtime, list: Value, ty: &'static str, track: Option<Value>) {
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

fn this_track(cx: &Cx, rt: &mut Runtime, call: &CallInfo, video: bool) -> Res<u64> {
    match cx.obj_data(rt, call.this) {
        Some(d) if track(cx, d, |x| x.video == video).unwrap_or(false) => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn this_list(cx: &Cx, rt: &mut Runtime, call: &CallInfo, video: bool) -> Res<u64> {
    match list_of(cx, rt, call.this) {
        Some((d, v)) if v == video => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `enabled` o `selected` cambia: aviso a la lista del elemento y a `activeSourceBuffers`. Una
/// pista de video seleccionada deja sin seleccionar a las demas del elemento.
fn set_on(cx: &Cx, rt: &mut Runtime, this: Value, d: u64, on: bool) -> Res<()> {
    let Some((was, video, media)) = track(cx, d, |x| (std::mem::replace(&mut x.on, on), x.video, x.media)) else { return Ok(()) };
    if was == on {
        return Ok(());
    }
    let mut touched = vec![this];
    if let Some(n) = media {
        let w = cx.wrap(rt, n)?;
        let l = list(cx, rt, w, video)?;
        if video
            && on
            && let Some((ld, _)) = list_of(cx, rt, l)
        {
            for t in items(cx, ld).into_iter().filter(|t| *t != d) {
                if track(cx, t, |x| std::mem::replace(&mut x.on, false)).unwrap_or(false) {
                    touched.push(value_of(cx, rt, l, t)?);
                }
            }
        }
        queue_event(cx, rt, l, "change", None);
    }
    // Tambien avisa la lista del `SourceBuffer` de cada pista que cambio (una vez por lista).
    let mut lists: Vec<Value> = Vec::new();
    for t in touched {
        let sb = cx.slot_get(rt, t, "sb")?;
        if sb.is_object() {
            let l = list(cx, rt, sb, video)?;
            if !lists.contains(&l) {
                queue_event(cx, rt, l, "change", None);
                lists.push(l);
            }
            crate::mse::tracks_changed(cx, rt, sb)?;
        }
    }
    Ok(())
}

fn text(video: bool, what: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let d = this_track(cx, rt, call, video)?;
        let s = track(cx, d, |x| match what {
            "id" => x.id.clone(),
            "language" => x.language.clone(),
            // Lo que dan los segmentos MP4: la pista principal y sin etiqueta.
            "kind" => "main".into(),
            _ => String::new(),
        })
        .unwrap_or_default();
        sv(rt, &s)
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    for video in [false, true] {
        let flag = if video { "selected" } else { "enabled" };
        let t = Cls::new(cx, if video { "VideoTrack" } else { "AudioTrack" })
            .getter("id", text(video, "id"))
            .getter("kind", text(video, "kind"))
            .getter("label", text(video, "label"))
            .getter("language", text(video, "language"))
            .accessor(
                flag,
                move |cx, rt, call| {
                    let d = this_track(cx, rt, call, video)?;
                    boolean(track(cx, d, |x| x.on).unwrap_or(false))
                },
                move |cx, rt, call| {
                    let d = this_track(cx, rt, call, video)?;
                    let on = to_bool(rt, call.arg(0));
                    set_on(cx, rt, call.this, d, on)?;
                    UNDEF
                },
            )
            .getter("sourceBuffer", move |cx, rt, call| {
                this_track(cx, rt, call, video)?;
                let sb = cx.slot_get(rt, call.this, "sb")?;
                Ok(if sb.is_object() { sb } else { Value::NULL })
            });
        t.obj(rt, reg);
        let mut l = Cls::new(cx, if video { "VideoTrackList" } else { "AudioTrackList" })
            .parent(reg.get("EventTarget"))
            .getter("length", move |cx, rt, call| {
                let d = this_list(cx, rt, call, video)?;
                num(items(cx, d).len() as f64)
            })
            .method("getTrackById", 1, move |cx, rt, call| {
                let d = this_list(cx, rt, call, video)?;
                need(cx, rt, call, 1, "getTrackById")?;
                let id = arg_str(cx, rt, call, 0)?;
                for t in items(cx, d) {
                    if track(cx, t, |x| x.id == id).unwrap_or(false) {
                        return value_of(cx, rt, call.this, t);
                    }
                }
                Ok(Value::NULL)
            });
        if video {
            l = l.getter("selectedIndex", |cx, rt, call| {
                let d = this_list(cx, rt, call, true)?;
                let i = items(cx, d).iter().position(|t| track(cx, *t, |x| x.on).unwrap_or(false));
                num(i.map_or(-1.0, |i| i as f64))
            });
        }
        crate::events::handler_props(l, &["change", "addtrack", "removetrack"]).obj(rt, reg);
    }
    Ok(())
}
