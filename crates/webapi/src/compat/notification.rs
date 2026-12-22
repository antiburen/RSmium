//! `Notification` como en Chrome: `permission` empieza en "default", `maxActions` es 2 y
//! `requestPermission()` pasa por el flujo de permisos del navegador (ver
//! [`crate::Host::request_permission`]), que pregunta al usuario o usa lo que ya contesto.
//! Fuera de un contexto seguro y en los marcos, "denied" sin preguntar.
//!
//! Aun no se muestran notificaciones del sistema: cada `new Notification()` valida sus opciones
//! como Chrome y despues lanza `error`, como Chrome cuando no puede mostrarla.

use crate::host::Permission;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

/// Peticiones de `requestPermission` que esperan a la vez; las demas se quedan en "default".
const MAX_WAITING: u32 = 16;
/// Botones de una notificacion (`Notification.maxActions`).
const MAX_ACTIONS: f64 = 2.0;
/// Patron de vibracion: entradas y duracion maximas, como `VibrationController` de Chrome.
const MAX_VIBRATE_LEN: usize = 99;
const MAX_VIBRATE_MS: f64 = 10_000.0;

/// Lo que la pagina puede saber ya del permiso: "denied" donde no se puede pedir, lo contestado
/// a este documento, o lo que el usuario ya habia decidido para su origen. Es tambien lo que dice
/// `navigator.permissions.query`.
pub(crate) fn state(cx: &Cx, rt: &mut Runtime) -> Res<String> {
    let blocked = !rsm_webapi_core::page::secure_context(cx) || {
        let p = cx.page.borrow();
        p.frame.depth > 0 || p.origin().is_opaque()
    };
    if blocked {
        return Ok("denied".into());
    }
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "notifPerm")?;
    if v.is_string() {
        return rt.value_to_string(v).map_err(|e| cx.jerr(e));
    }
    Ok(match cx.host().permission_state(Permission::Notifications) {
        Some(true) => "granted".into(),
        Some(false) => "denied".into(),
        None => "default".into(),
    })
}

/// Cumple la promesa y llama a la funcion (la forma antigua) con el estado.
fn finish(cx: &Cx, rt: &mut Runtime, p: Value, cb: Value, s: &str) -> Res<()> {
    let v = rt.string(s)?;
    if is_callable(rt, cb) {
        // Lo que lance la funcion no impide cumplir la promesa.
        if let Err(e) = call(cx, rt, cb, Value::UNDEFINED, &[v])
            && cx.is_term(e)
        {
            return Err(e);
        }
    }
    rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))
}

/// Peticiones que esperan al navegador: `"0"`, `"1"`... -> `[promesa, funcion]` (`notifOpen`
/// dice cuantas). Todas reciben la misma respuesta, la primera que llegue.
fn waiting(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    let w = cx.slot_get(rt, g, "notifWait")?;
    if w.is_object() {
        return Ok(w);
    }
    let w = cx.nobj(rt)?;
    cx.slot_set(rt, g, "notifWait", w)?;
    Ok(w)
}

fn request_permission(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let cb = call.arg(0);
    if !cb.is_undefined() && !is_callable(rt, cb) {
        return Err(cx.type_error(rt, "Failed to execute 'requestPermission' on 'Notification': The callback provided as parameter 1 is not a function."));
    }
    let p = rt.create_promise();
    let now = state(cx, rt)?;
    if now != "default" {
        finish(cx, rt, p, cb, &now)?;
        return Ok(p);
    }
    let g = rt.global_object();
    let w = waiting(cx, rt)?;
    let open = cx.slot_get(rt, g, "notifOpen")?.as_number().unwrap_or(0.0) as u32;
    if open >= MAX_WAITING {
        finish(cx, rt, p, cb, "default")?;
        return Ok(p);
    }
    // Una sola pregunta al navegador a la vez: las demas esperan su respuesta.
    let answer = if open > 0 {
        None
    } else {
        let id = cx.slot_get(rt, g, "notifSeq")?.as_number().unwrap_or(0.0) as u32 % u32::MAX + 1;
        cx.slot_set(rt, g, "notifSeq", Value::number(id as f64))?;
        cx.host().request_permission(Permission::Notifications, id)
    };
    match answer {
        Some(granted) => {
            let s = remember(cx, rt, granted)?;
            finish(cx, rt, p, cb, s)?;
        }
        None => {
            let entry = array(rt, &[p, cb])?;
            define(cx, rt, w, &open.to_string(), entry)?;
            cx.slot_set(rt, g, "notifOpen", Value::number((open + 1) as f64))?;
        }
    }
    Ok(p)
}

/// Guarda la respuesta del navegador para el resto del documento.
fn remember(cx: &Cx, rt: &mut Runtime, granted: bool) -> Res<&'static str> {
    let s = if granted { "granted" } else { "denied" };
    let g = rt.global_object();
    let v = rt.string(s)?;
    cx.slot_set(rt, g, "notifPerm", v)?;
    Ok(s)
}

/// El navegador contesto a la peticion `id` de `requestPermission`. La respuesta vale para
/// todas las que esperan (el navegador pregunta una vez por origen y la recuerda); una que llega
/// sin ninguna esperando se ignora.
pub(crate) fn permission_reply(cx: &Cx, id: u32, granted: Option<bool>) {
    let _ = id;
    rsm_webapi_core::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let g = rt.global_object();
            let open = cx.slot_get(rt, g, "notifOpen")?.as_number().unwrap_or(0.0) as u32;
            if open == 0 {
                return Ok(());
            }
            let w = waiting(cx, rt)?;
            let mut all = Vec::with_capacity(open as usize);
            for i in 0..open {
                all.push(get(cx, rt, w, &i.to_string())?);
            }
            let fresh = cx.nobj(rt)?;
            cx.slot_set(rt, g, "notifWait", fresh)?;
            cx.slot_set(rt, g, "notifOpen", Value::number(0.0))?;
            // Cerrada sin contestar: sigue sin decidir y no se guarda nada.
            let s = match granted {
                Some(g) => remember(cx, rt, g)?,
                None => "default",
            };
            for e in all {
                if !e.is_object() {
                    continue;
                }
                let p = rt.get_index(e, 0).map_err(|e| cx.jerr(e))?;
                let cb = rt.get_index(e, 1).map_err(|e| cx.jerr(e))?;
                finish(cx, rt, p, cb, s)?;
            }
            Ok(())
        }),
    );
}

/// URL absoluta respecto al documento; vacia si no es valida (como Chrome).
fn url_option(cx: &Cx, rt: &mut Runtime, opts: Value, name: &str) -> Res<String> {
    let Some(s) = dict_str(cx, rt, opts, name)? else { return Ok(String::new()) };
    if s.is_empty() {
        return Ok(s);
    }
    let base = cx.page.borrow().url.clone();
    Ok(base.join(&s).map(|u| u.as_str().to_string()).unwrap_or_default())
}

/// `vibrate`: un numero o una secuencia, recortada como hace Chrome.
fn vibrate_option(cx: &Cx, rt: &mut Runtime, opts: Value) -> Res<Vec<f64>> {
    let v = dict_get(cx, rt, opts, "vibrate")?;
    if v.is_undefined() {
        return Ok(Vec::new());
    }
    let raw = if v.is_object() {
        let items = list_from(cx, rt, v, 1 << 16)?;
        let mut out = Vec::with_capacity(items.len().min(MAX_VIBRATE_LEN));
        for i in items {
            out.push(to_u32(cx, rt, i)? as f64);
        }
        out
    } else {
        vec![to_u32(cx, rt, v)? as f64]
    };
    let mut p: Vec<f64> = raw.into_iter().take(MAX_VIBRATE_LEN).map(|d| d.min(MAX_VIBRATE_MS)).collect();
    // Una pausa al final no sirve de nada.
    if !p.is_empty() && p.len().is_multiple_of(2) {
        p.pop();
    }
    Ok(p)
}

fn construct(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if call.new_target.is_none() {
        return Err(
            cx.type_error(rt, "Failed to construct 'Notification': Please use the 'new' operator, this DOM object constructor cannot be called as a function.")
        );
    }
    if call.args.is_empty() {
        return Err(cx.type_error(rt, "Failed to construct 'Notification': 1 argument required, but only 0 present."));
    }
    let title = to_str(cx, rt, call.arg(0))?;
    let opts = call.arg(1);
    if !opts.is_nullish() && !opts.is_object() {
        return Err(cx.type_error(rt, "Failed to construct 'Notification': The provided value is not of type 'NotificationOptions'."));
    }
    let actions = dict_get(cx, rt, opts, "actions")?;
    let actions = if actions.is_undefined() { Vec::new() } else { list_from(cx, rt, actions, 1 << 16)? };
    let dir = dict_str(cx, rt, opts, "dir")?.unwrap_or_else(|| "auto".into());
    if !matches!(dir.as_str(), "auto" | "ltr" | "rtl") {
        return Err(cx.type_error(
            rt,
            &format!("Failed to construct 'Notification': Failed to read the 'dir' property from 'NotificationOptions': The provided value '{dir}' is not a valid enum value of type NotificationDirection."),
        ));
    }
    let body = dict_str(cx, rt, opts, "body")?.unwrap_or_default();
    let lang = dict_str(cx, rt, opts, "lang")?.unwrap_or_default();
    let tag = dict_str(cx, rt, opts, "tag")?.unwrap_or_default();
    let icon = url_option(cx, rt, opts, "icon")?;
    let badge = url_option(cx, rt, opts, "badge")?;
    let image = url_option(cx, rt, opts, "image")?;
    let vibrate = vibrate_option(cx, rt, opts)?;
    let renotify = dict_bool(cx, rt, opts, "renotify", false)?;
    let silent = dict_bool(cx, rt, opts, "silent", false)?;
    let require = dict_bool(cx, rt, opts, "requireInteraction", false)?;
    let data = dict_get(cx, rt, opts, "data")?;
    let data = if data.is_undefined() || data.is_null() { Value::NULL } else { rsm_webapi_core::eventloop::structured_clone(cx, rt, data, Value::UNDEFINED)? };
    if silent && !vibrate.is_empty() {
        return Err(cx.type_error(rt, "Failed to construct 'Notification': Silent notifications must not specify vibration patterns."));
    }
    if renotify && tag.is_empty() {
        return Err(cx.type_error(rt, "Failed to construct 'Notification': Notifications which set the renotify flag must specify a non-empty tag."));
    }
    if !actions.is_empty() {
        return Err(cx.type_error(
            rt,
            "Failed to construct 'Notification': Actions are only supported for persistent notifications shown using ServiceWorkerRegistration.showNotification().",
        ));
    }
    let c = cx.c().get("Notification");
    let n = cx.new_obj_for(rt, call, c, rsm_webapi_core::obj::ObjData::Plain)?;
    for (k, s) in [("title", title), ("body", body), ("dir", dir), ("lang", lang), ("tag", tag), ("icon", icon), ("badge", badge), ("image", image)] {
        let v = rt.string(&s)?;
        cx.slot_set(rt, n, k, v)?;
    }
    let vib: Vec<Value> = vibrate.into_iter().map(Value::number).collect();
    let vib = super::frozen_array(cx, rt, &vib)?;
    cx.slot_set(rt, n, "vibrate", vib)?;
    let acts = super::frozen_array(cx, rt, &[])?;
    cx.slot_set(rt, n, "actions", acts)?;
    for (k, b) in [("renotify", renotify), ("silent", silent), ("requireInteraction", require)] {
        cx.slot_set(rt, n, k, Value::boolean(b))?;
    }
    cx.slot_set(rt, n, "data", data)?;
    let stamp = (cx.page.borrow().time_origin + cx.now()).floor();
    cx.slot_set(rt, n, "timestamp", Value::number(stamp))?;
    // Sin notificaciones del sistema todavia: no se puede mostrar.
    let keep = rt.root(n);
    rsm_webapi_core::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let n = keep.get(rt);
            let Some(d) = cx.obj_data(rt, n) else { return Ok(()) };
            let (ev, ed) = rsm_webapi_core::events::new_event(cx, rt, "Event", "error", false, false)?;
            rsm_webapi_core::events::dispatch(cx, rt, rsm_webapi_core::events::Tgt::Obj(d), n, ev, ed)?;
            Ok(())
        }),
    );
    Ok(n)
}

fn field(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        if !super::is_class(cx, rt, call.this, "Notification") {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        cx.slot_get(rt, call.this, k)
    }
}

pub(super) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut n = Cls::new(cx, "Notification").parent(reg.get("EventTarget")).ctor(construct);
    for k in
        ["actions", "badge", "body", "data", "dir", "icon", "image", "lang", "renotify", "requireInteraction", "silent", "tag", "timestamp", "title", "vibrate"]
    {
        n = n.getter(k, field(k));
    }
    let n = n.method("close", 0, |_, _, _| Ok(Value::UNDEFINED)).static_method("requestPermission", 0, request_permission);
    let n = rsm_webapi_core::events::handler_props(n, &["click", "close", "error", "show"]);
    let class = n.obj(rt, reg);
    // `permission` y `maxActions` son accesores estaticos.
    let ctor = rt.class_constructor(class);
    let def = rt
        .eval("(function(){const d=Object.defineProperty;return(o,n,g)=>d(o,n,{__proto__:null,get:g,enumerable:true,configurable:true});})()", "rsm:compat")
        .map_err(|e| cx.jerr(e))?;
    let keep = rt.root(def);
    super::getter(cx, rt, def, ctor, "permission", |cx, rt, _| {
        let s = state(cx, rt)?;
        Ok(rt.string(&s)?)
    })?;
    super::getter(cx, rt, def, ctor, "maxActions", |_, _, _| Ok(Value::number(MAX_ACTIONS)))?;
    drop(keep);
    Ok(())
}
