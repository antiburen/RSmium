//! `navigator.mediaCapabilities`: `decodingInfo` y `encodingInfo`, con las mismas respuestas que
//! `canPlayType` (archivos) y `MediaSource.isTypeSupported` (Media Source Extensions), y la
//! validacion y los mensajes de Chrome. Sin WebRTC, lo de `webrtc` no se admite.

use crate::bind::*;
use crate::cx::{Cx, Res};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Lo que se pregunta de una pista: su tipo MIME y, si es video, su tamano en pixeles.
struct Track {
    mime: String,
    pixels: f64,
}

/// `TypeError` con el prefijo de Chrome para el metodo `m`.
fn fail(cx: &Cx, rt: &mut Runtime, m: &str, msg: &str) -> Value {
    cx.type_error(rt, &format!("Failed to execute '{m}' on 'MediaCapabilities': {msg}"))
}

/// Lee un miembro obligatorio de un diccionario (`pre`: de que miembro de fuera viene).
fn required(cx: &Cx, rt: &mut Runtime, m: &str, d: Value, name: &str, dict: &str, pre: &str) -> Res<Value> {
    let v = dict_get(cx, rt, d, name)?;
    if v.is_undefined() {
        return Err(fail(cx, rt, m, &format!("{pre}Failed to read the '{name}' property from '{dict}': Required member is undefined.")));
    }
    Ok(v)
}

/// `VideoConfiguration` o `AudioConfiguration` (`video`) convertido; `None` si falta.
fn track(cx: &Cx, rt: &mut Runtime, m: &str, config: Value, video: bool) -> Res<Option<Track>> {
    let (key, dict) = if video { ("video", "VideoConfiguration") } else { ("audio", "AudioConfiguration") };
    let d = dict_get(cx, rt, config, key)?;
    if d.is_undefined() || d.is_null() {
        return Ok(None);
    }
    let pre = format!("Failed to read the '{key}' property from 'MediaConfiguration': ");
    if !d.is_object() {
        return Err(fail(cx, rt, m, &format!("{pre}The provided value is not of type '{dict}'.")));
    }
    // En el orden del IDL (alfabetico), como los lee Chrome.
    if video {
        let v = required(cx, rt, m, d, "bitrate", dict, &pre)?;
        to_num(cx, rt, v)?;
    }
    let v = required(cx, rt, m, d, "contentType", dict, &pre)?;
    let mime = to_str(cx, rt, v)?;
    if !video {
        return Ok(Some(Track { mime, pixels: 0.0 }));
    }
    let mut num = |name: &str| -> Res<f64> {
        let v = required(cx, rt, m, d, name, dict, &pre)?;
        to_num(cx, rt, v)
    };
    let (framerate, h, w) = (num("framerate")?, num("height")?, num("width")?);
    if !(framerate.is_finite() && framerate > 0.0) {
        return Err(fail(cx, rt, m, "The video configuration dictionary is not valid."));
    }
    Ok(Some(Track { mime, pixels: w.max(0.0) * h.max(0.0) }))
}

/// Tipo MIME de la familia pedida (`video/...` o `audio/...`) y sus codecs; `None` si no lo es.
fn parse_mime(mime: &str, video: bool) -> Option<Vec<String>> {
    let mut parts = mime.split(';');
    let essence = parts.next()?.trim().to_ascii_lowercase();
    let (top, sub) = essence.split_once('/')?;
    let token = !sub.is_empty() && sub.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$&-^_.+".contains(&b));
    if top != if video { "video" } else { "audio" } || !token {
        return None;
    }
    let mut codecs = Vec::new();
    for p in parts {
        let (k, v) = p.split_once('=')?;
        if k.trim().eq_ignore_ascii_case("codecs") {
            codecs = v.trim().trim_matches('"').split(',').map(|c| c.trim().to_ascii_lowercase()).filter(|c| !c.is_empty()).collect();
        }
    }
    Some(codecs)
}

/// Se decodifica: un solo codec (o ninguno si el tipo ya lo dice) y que lo digan
/// `MediaSource.isTypeSupported` o `canPlayType` ("probably").
fn decodes(cx: &Cx, t: &Track, video: bool, mse: bool) -> bool {
    if parse_mime(&t.mime, video).is_none_or(|c| c.len() > 1) {
        return false;
    }
    if mse { crate::mse::supported(cx, &t.mime) } else { cx.with_host(|h, _| h.can_play_type(&t.mime)) == "probably" }
}

/// Se decodifica por hardware: H.264 y HEVC (Media Foundation o el proceso de GPU) hasta 4K.
fn efficient(t: &Track) -> bool {
    let codecs = parse_mime(&t.mime, true).unwrap_or_default();
    let hw = codecs.first().is_some_and(|c| ["avc1", "avc3", "hev1", "hvc1"].iter().any(|p| c.starts_with(p)));
    hw && t.pixels <= 3840.0 * 2160.0
}

fn info(cx: &Cx, rt: &mut Runtime, supported: bool, efficient: bool, key_system: bool) -> HostResult {
    let o = rt.object();
    define(cx, rt, o, "powerEfficient", Value::from(supported && efficient))?;
    define(cx, rt, o, "smooth", Value::from(supported))?;
    define(cx, rt, o, "supported", Value::from(supported))?;
    if key_system {
        define(cx, rt, o, "keySystemAccess", Value::NULL)?;
    }
    Ok(o)
}

/// Responde con una promesa: cumplida con la respuesta, o rechazada con el error (el `TypeError`
/// de Chrome si la configuracion no vale, o lo que lance un getter del script).
fn answer(cx: &Cx, rt: &mut Runtime, call: &CallInfo, m: &str, f: fn(&Cx, &mut Runtime, &str, Value) -> HostResult) -> HostResult {
    let r = if call.args.is_empty() { Err(fail(cx, rt, m, "1 argument required, but only 0 present.")) } else { f(cx, rt, m, call.arg(0)) };
    let p = rt.create_promise();
    match r {
        Ok(v) => rt.fulfill_promise(p, v),
        Err(e) => rt.reject_promise_with(p, e),
    }
    .map_err(|e| cx.jerr(e))?;
    Ok(p)
}

/// `type` y la regla de que haya al menos una pista.
fn kind(cx: &Cx, rt: &mut Runtime, m: &str, config: Value, dict: &str, en: &str, valid: &[&str]) -> Res<String> {
    let v = required(cx, rt, m, config, "type", dict, "")?;
    let s = to_str(cx, rt, v)?;
    if !valid.contains(&s.as_str()) {
        return Err(fail(
            cx,
            rt,
            m,
            &format!("Failed to read the 'type' property from '{dict}': The provided value '{s}' is not a valid enum value of type {en}."),
        ));
    }
    Ok(s)
}

fn decoding(cx: &Cx, rt: &mut Runtime, m: &str, config: Value) -> HostResult {
    let audio = track(cx, rt, m, config, false)?;
    let video = track(cx, rt, m, config, true)?;
    let ty = kind(cx, rt, m, config, "MediaDecodingConfiguration", "MediaDecodingType", &["file", "media-source", "webrtc"])?;
    tracks_ok(cx, rt, m, &audio, &video)?;
    // Sin WebRTC no hay nada que decodificar por ahi.
    let mse = ty == "media-source";
    let ok = ty != "webrtc" && audio.as_ref().is_none_or(|a| decodes(cx, a, false, mse)) && video.as_ref().is_none_or(|v| decodes(cx, v, true, mse));
    info(cx, rt, ok, video.as_ref().is_none_or(efficient), true)
}

/// Al menos una pista, y cada una de su familia (`video/...` para video): si no, `TypeError`.
fn tracks_ok(cx: &Cx, rt: &mut Runtime, m: &str, audio: &Option<Track>, video: &Option<Track>) -> Res<()> {
    if audio.is_none() && video.is_none() {
        return Err(fail(cx, rt, m, "The configuration dictionary has neither |video| nor |audio| specified and needs at least one of them."));
    }
    // `video/foo` vale como video (y no se decodifica); `text/html` o `audio/mp4` no.
    let family = |t: &Track, top: &str| {
        t.mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase().split_once('/').is_some_and(|(a, b)| a == top && !b.is_empty())
    };
    if video.as_ref().is_some_and(|v| !family(v, "video")) {
        return Err(fail(cx, rt, m, "The video configuration dictionary is not valid."));
    }
    if audio.as_ref().is_some_and(|a| !family(a, "audio")) {
        return Err(fail(cx, rt, m, "The audio configuration dictionary is not valid."));
    }
    Ok(())
}

fn encoding(cx: &Cx, rt: &mut Runtime, m: &str, config: Value) -> HostResult {
    let audio = track(cx, rt, m, config, false)?;
    let video = track(cx, rt, m, config, true)?;
    let v = required(cx, rt, m, config, "type", "MediaEncodingConfiguration", "")?;
    // `record` esta en el IDL pero Chrome lo tiene desactivado: su mensaje no dice el miembro.
    if to_str(cx, rt, v)? == "record" {
        return Err(fail(cx, rt, m, "The provided value 'record' is not a valid enum value of type MediaEncodingType."));
    }
    kind(cx, rt, m, config, "MediaEncodingConfiguration", "MediaEncodingType", &["webrtc"])?;
    tracks_ok(cx, rt, m, &audio, &video)?;
    // El unico tipo es `webrtc`, y no hay WebRTC.
    info(cx, rt, false, false, false)
}

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "MediaCapabilities")
        .method("decodingInfo", 1, |cx, rt, call| answer(cx, rt, call, "decodingInfo", decoding))
        .method("encodingInfo", 1, |cx, rt, call| answer(cx, rt, call, "encodingInfo", encoding))
        .obj(rt, reg);
    Ok(())
}
