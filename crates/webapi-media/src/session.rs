//! Media Session: `navigator.mediaSession`, `MediaMetadata` y `ChapterInformation`.
//!
//! Las acciones las dispara el usuario con las teclas multimedia de la ventana o con los
//! controles de multimedia de Windows ([`run_action`]); estos ensenan lo que dice [`info`].

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Acciones que se aceptan (las de Chrome).
const ACTIONS: [&str; 15] = [
    "play",
    "pause",
    "seekbackward",
    "seekforward",
    "previoustrack",
    "nexttrack",
    "skipad",
    "stop",
    "seekto",
    "togglemicrophone",
    "togglecamera",
    "hangup",
    "previousslide",
    "nextslide",
    "enterpictureinpicture",
];

/// Imagenes y capitulos de unos datos, como mucho.
const MAX_ITEMS: usize = 64;

/// Caracteres de un titulo, artista o album que salen hacia los controles del sistema.
const MAX_SHOWN: usize = 512;

/// Lo que la pagina declara de lo que suena.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SessionInfo {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// `playbackState`; `None` con `none`.
    pub playing: Option<bool>,
    /// Hay quien atienda `nexttrack`, `previoustrack` y `seekto`.
    pub next: bool,
    pub previous: bool,
    pub seek: bool,
    /// `setPositionState`: duracion, posicion y velocidad.
    pub position: Option<(f64, f64, f64)>,
}

/// Los tres numeros de `setPositionState` en el objeto de la sesion.
const POSITION: [&str; 3] = ["positionDuration", "positionAt", "positionRate"];

/// Lo que dice la sesion, o `None` si la pagina nunca la pidio.
#[doc(hidden)] // interno de rsm-webapi
pub fn info(cx: &Cx, rt: &mut Runtime) -> Res<Option<SessionInfo>> {
    let g = rt.global_object();
    let session = cx.slot_get(rt, g, "mediaSessionObject")?;
    if !session.is_object() {
        return Ok(None);
    }
    let mut out = SessionInfo::default();
    let m = cx.slot_get(rt, session, "metadata")?;
    if m.is_object() {
        let cut = |s: &str| s.chars().take(MAX_SHOWN).collect::<String>();
        (out.title, out.artist, out.album) = metadata(cx, rt, m, |d| (cut(&d.title), cut(&d.artist), cut(&d.album)))?;
    }
    let mut at = [0.0; 3];
    let mut stated = true;
    for (n, name) in at.iter_mut().zip(POSITION) {
        let v = cx.slot_get(rt, session, name)?;
        match v.as_number() {
            Some(x) => *n = x,
            None => stated = false,
        }
    }
    out.position = stated.then_some((at[0], at[1], at[2]));
    let page = cx.page.borrow();
    let state = &page.media.session;
    out.playing = match state.playback {
        "playing" => Some(true),
        "paused" => Some(false),
        _ => None,
    };
    let handled = |a: &str| state.handlers.iter().any(|h| h.0 == a);
    (out.next, out.previous, out.seek) = (handled("nexttrack"), handled("previoustrack"), handled("seekto"));
    Ok(Some(out))
}

/// Guarda (o borra) la posicion declarada.
fn store_position(cx: &Cx, rt: &mut Runtime, session: Value, state: Option<[f64; 3]>) -> Res<()> {
    for (i, name) in POSITION.into_iter().enumerate() {
        cx.slot_set(rt, session, name, state.map_or(Value::UNDEFINED, |s| Value::number(s[i])))?;
    }
    Ok(())
}

struct MetadataData {
    title: String,
    artist: String,
    album: String,
}

struct ChapterData {
    title: String,
    start: f64,
}

fn text(cx: &Cx, rt: &mut Runtime, dict: Value, name: &str) -> Res<String> {
    Ok(dict_str(cx, rt, dict, name)?.unwrap_or_default())
}

fn freeze(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<()> {
    let f = cx.misc(rt, "freeze");
    call(cx, rt, f, Value::UNDEFINED, &[v]).map(|_| ())
}

/// `artwork`: cada `MediaImage` con su URL resuelta, en un array congelado de objetos congelados.
fn artwork(cx: &Cx, rt: &mut Runtime, dict: Value, what: &str) -> Res<Value> {
    let list = dict_get(cx, rt, dict, "artwork")?;
    let items = if list.is_undefined() { Vec::new() } else { list_from(cx, rt, list, MAX_ITEMS)? };
    let mut out = Vec::new();
    for item in items {
        let src = dict_get(cx, rt, item, "src")?;
        if src.is_undefined() {
            return Err(cx.type_error(rt, &format!("Failed to {what}: Failed to read the 'src' property from 'MediaImage': Required member is undefined.")));
        }
        let src = to_str(cx, rt, src)?;
        let Some(url) = crate::page::resolve(cx, &src).map(|u| u.as_str().to_string()) else {
            return Err(cx.type_error(rt, &format!("Failed to {what}: '{src}' can't be resolved to a valid URL.")));
        };
        let o = rt.object();
        for (k, v) in [("sizes", text(cx, rt, item, "sizes")?), ("src", url), ("type", text(cx, rt, item, "type")?)] {
            let v = rt.string(&v)?;
            rt.define_property(o, k, v, true).map_err(|e| cx.jerr(e))?;
        }
        freeze(cx, rt, o)?;
        out.push(o);
    }
    let a = array(rt, &out)?;
    freeze(cx, rt, a)?;
    Ok(a)
}

/// `chapterInfo`, como `artwork`.
fn chapters(cx: &Cx, rt: &mut Runtime, dict: Value, what: &str) -> Res<Value> {
    let list = dict_get(cx, rt, dict, "chapterInfo")?;
    let items = if list.is_undefined() { Vec::new() } else { list_from(cx, rt, list, MAX_ITEMS)? };
    let mut out = Vec::new();
    for item in items {
        let title = text(cx, rt, item, "title")?;
        let start = dict_num(cx, rt, item, "startTime")?.unwrap_or(0.0);
        if !(start.is_finite() && start >= 0.0) {
            return Err(cx.type_error(rt, &format!("Failed to {what}: The 'startTime' of a chapter cannot be negative.")));
        }
        let art = artwork(cx, rt, item, what)?;
        let c = cx.c().get("ChapterInformation");
        let v = cx.new_obj(rt, c, ObjData::area_new(ChapterData { title, start }))?;
        cx.slot_set(rt, v, "artwork", art)?;
        freeze(cx, rt, v)?;
        out.push(v);
    }
    let a = array(rt, &out)?;
    freeze(cx, rt, a)?;
    Ok(a)
}

fn metadata<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&mut MetadataData) -> R) -> Res<R> {
    let d = cx.obj_data(rt, v);
    match d.and_then(|d| cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<MetadataData>).map(f)) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn chapter<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&ChapterData) -> R) -> Res<R> {
    let d = cx.obj_data(rt, v);
    match d.and_then(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<ChapterData>).map(f)) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn this_session(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<()> {
    let ok = cx.obj_data(rt, call.this).is_some_and(|d| cx.s.borrow().objs.get(d).and_then(ObjData::area::<SessionMark>).is_some());
    if ok { Ok(()) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

/// Marca del objeto `MediaSession`; su estado esta en la pagina.
struct SessionMark;

fn action_name(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<&'static str> {
    let s = to_str(cx, rt, v)?;
    match ACTIONS.iter().find(|a| **a == s) {
        Some(a) => Ok(a),
        None => Err(cx.type_error(
            rt,
            &format!("Failed to execute 'setActionHandler' on 'MediaSession': The provided value '{s}' is not a valid enum value of type MediaSessionAction."),
        )),
    }
}

fn set_position(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    this_session(cx, rt, call)?;
    let state = call.arg(0);
    let fail = |cx: &Cx, rt: &mut Runtime, m: &str| Err(cx.type_error(rt, &format!("Failed to execute 'setPositionState' on 'MediaSession': {m}")));
    let duration = dict_num(cx, rt, state, "duration")?;
    let position = dict_num(cx, rt, state, "position")?;
    let rate = dict_num(cx, rt, state, "playbackRate")?;
    // Sin ningun miembro se borra la posicion.
    if duration.is_none() && position.is_none() && rate.is_none() {
        store_position(cx, rt, call.this, None)?;
        return UNDEF;
    }
    let Some(duration) = duration else { return fail(cx, rt, "The duration must be provided.") };
    if duration.is_nan() || duration < 0.0 {
        return fail(cx, rt, "The provided duration cannot be less than zero.");
    }
    let position = position.unwrap_or(0.0);
    if !position.is_finite() || position < 0.0 {
        return fail(cx, rt, "The provided position cannot be less than zero.");
    }
    if position > duration {
        return fail(cx, rt, "The provided position cannot be greater than the duration.");
    }
    let rate = rate.unwrap_or(1.0);
    if !rate.is_finite() || rate == 0.0 {
        return fail(cx, rt, "The provided playbackRate cannot be equal to zero.");
    }
    store_position(cx, rt, call.this, Some([duration, position, rate]))?;
    UNDEF
}

/// El usuario pide `action`: la atiende el guion que puso la pagina, como una tarea. Como en
/// Chrome, todo menos parar y pausar cuenta como un gesto suyo. `seek_time`, los segundos de
/// `seekto`. `false` si no puso ninguno.
#[doc(hidden)] // interno de rsm-webapi
pub fn run_action(cx: &Cx, rt: &mut Runtime, action: &str, seek_time: Option<f64>) -> bool {
    let handler = cx.page.borrow().media.session.handlers.iter().find(|h| h.0 == action).map(|h| (h.0, h.1.get(rt)));
    let Some((name, f)) = handler else { return false };
    let f = rt.root(f);
    if !matches!(name, "pause" | "stop") {
        let mut page = cx.page.borrow_mut();
        page.last_activation = Some(std::time::Instant::now());
        page.has_been_active = true;
    }
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let details = rt.object();
            let v = rt.string(name)?;
            rt.define_property(details, "action", v, true).map_err(|e| cx.jerr(e))?;
            if let Some(t) = seek_time {
                rt.define_property(details, "seekTime", Value::number(t), true).map_err(|e| cx.jerr(e))?;
            }
            let f = f.get(rt);
            crate::bind::call(cx, rt, f, Value::UNDEFINED, &[details]).map(|_| ())
        }),
    );
    true
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "ChapterInformation")
        .getter("title", |cx, rt, call| {
            let t = chapter(cx, rt, call.this, |c| c.title.clone())?;
            sv(rt, &t)
        })
        .getter("startTime", |cx, rt, call| num(chapter(cx, rt, call.this, |c| c.start)?))
        .getter("artwork", |cx, rt, call| {
            chapter(cx, rt, call.this, |_| ())?;
            cx.slot_get(rt, call.this, "artwork")
        })
        .obj(rt, reg);

    let mut meta = Cls::new(cx, "MediaMetadata").ctor(|cx, rt, call| {
        let init = call.arg(0);
        if !(init.is_undefined() || init.is_null() || init.is_object()) {
            return Err(cx.type_error(rt, "Failed to construct 'MediaMetadata': The provided value is not of type 'MediaMetadataInit'."));
        }
        let data = MetadataData { title: text(cx, rt, init, "title")?, artist: text(cx, rt, init, "artist")?, album: text(cx, rt, init, "album")? };
        let art = artwork(cx, rt, init, "construct 'MediaMetadata'")?;
        let info = chapters(cx, rt, init, "construct 'MediaMetadata'")?;
        let c = cx.c().get("MediaMetadata");
        let v = cx.new_obj_for(rt, call, c, ObjData::area_new(data))?;
        cx.slot_set(rt, v, "artwork", art)?;
        cx.slot_set(rt, v, "chapterInfo", info)?;
        Ok(v)
    });
    macro_rules! field {
        ($name:literal, $f:ident) => {
            meta = meta.accessor(
                $name,
                |cx, rt, call| {
                    let t = metadata(cx, rt, call.this, |m| m.$f.clone())?;
                    sv(rt, &t)
                },
                |cx, rt, call| {
                    let t = to_str(cx, rt, call.arg(0))?;
                    metadata(cx, rt, call.this, |m| m.$f = t)?;
                    UNDEF
                },
            );
        };
    }
    field!("title", title);
    field!("artist", artist);
    field!("album", album);
    meta.accessor(
        "artwork",
        |cx, rt, call| {
            metadata(cx, rt, call.this, |_| ())?;
            cx.slot_get(rt, call.this, "artwork")
        },
        |cx, rt, call| {
            metadata(cx, rt, call.this, |_| ())?;
            let dict = rt.object();
            rt.define_property(dict, "artwork", call.arg(0), true).map_err(|e| cx.jerr(e))?;
            let art = artwork(cx, rt, dict, "set the 'artwork' property on 'MediaMetadata'")?;
            cx.slot_set(rt, call.this, "artwork", art)?;
            UNDEF
        },
    )
    .accessor(
        "chapterInfo",
        |cx, rt, call| {
            metadata(cx, rt, call.this, |_| ())?;
            cx.slot_get(rt, call.this, "chapterInfo")
        },
        |_, _, _| UNDEF,
    )
    .obj(rt, reg);

    Cls::new(cx, "MediaSession")
        .accessor(
            "metadata",
            |cx, rt, call| {
                this_session(cx, rt, call)?;
                let v = cx.slot_get(rt, call.this, "metadata")?;
                Ok(if v.is_object() { v } else { Value::NULL })
            },
            |cx, rt, call| {
                this_session(cx, rt, call)?;
                let v = call.arg(0);
                if !v.is_null() && !v.is_undefined() && metadata(cx, rt, v, |_| ()).is_err() {
                    return Err(cx.type_error(rt, "Failed to set the 'metadata' property on 'MediaSession': Failed to convert value to 'MediaMetadata'."));
                }
                cx.slot_set(rt, call.this, "metadata", v)?;
                UNDEF
            },
        )
        .accessor(
            "playbackState",
            |cx, rt, call| {
                this_session(cx, rt, call)?;
                let s = cx.page.borrow().media.session.playback;
                sv(rt, if s.is_empty() { "none" } else { s })
            },
            |cx, rt, call| {
                this_session(cx, rt, call)?;
                let v = to_str(cx, rt, call.arg(0))?;
                // Un valor que no es de la enumeracion se ignora (atributo de Web IDL).
                if let Some(s) = ["none", "paused", "playing"].into_iter().find(|s| *s == v) {
                    cx.page.borrow_mut().media.session.playback = s;
                }
                UNDEF
            },
        )
        .method("setActionHandler", 2, |cx, rt, call| {
            this_session(cx, rt, call)?;
            need(cx, rt, call, 2, "setActionHandler")?;
            let action = action_name(cx, rt, call.arg(0))?;
            let f = call.arg(1);
            let new = if f.is_null() || f.is_undefined() {
                None
            } else if is_callable(rt, f) {
                Some(rt.root(f))
            } else {
                return Err(cx.type_error(rt, "Failed to execute 'setActionHandler' on 'MediaSession': parameter 2 is not of type 'Function'."));
            };
            let old = {
                let mut p = cx.page.borrow_mut();
                let list = &mut p.media.session.handlers;
                let old = list.iter().position(|h| h.0 == action).map(|i| list.remove(i));
                if let Some(f) = new {
                    list.push((action, f));
                }
                old
            };
            drop(old);
            UNDEF
        })
        .method("setPositionState", 0, set_position)
        .method("setMicrophoneActive", 1, |cx, rt, call| active(cx, rt, call, "setMicrophoneActive"))
        .method("setCameraActive", 1, |cx, rt, call| active(cx, rt, call, "setCameraActive"))
        .obj(rt, reg);
    Ok(())
}

/// `setMicrophoneActive` y `setCameraActive`: no hay controles de captura que actualizar (no hay
/// captura), asi que la promesa se cumple sin mas.
fn active(cx: &Cx, rt: &mut Runtime, call: &CallInfo, what: &str) -> HostResult {
    this_session(cx, rt, call)?;
    need(cx, rt, call, 1, what)?;
    let p = rt.create_promise();
    rt.fulfill_promise(p, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
    Ok(p)
}

/// `navigator.mediaSession`: siempre el mismo objeto.
#[doc(hidden)] // interno de rsm-webapi
pub fn navigator_session(cx: &Cx, rt: &mut Runtime, navigator: Value) -> HostResult {
    let v = cx.slot_get(rt, navigator, "mediaSession")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("MediaSession");
    let v = cx.new_obj(rt, c, ObjData::area_new(SessionMark))?;
    cx.slot_set(rt, navigator, "mediaSession", v)?;
    // [`info`] la busca aqui: la pagina puede redefinir `navigator`.
    let g = rt.global_object();
    cx.slot_set(rt, g, "mediaSessionObject", v)?;
    Ok(v)
}
