//! `navigator.permissions` (Permissions API), como en Chrome: `query({name})` resuelve un
//! `PermissionStatus` nuevo con `name`, `state` y `onchange`.
//!
//! El estado es el que da Chrome con un perfil sin decisiones, salvo el de los permisos que leen
//! lo decidido (`notifications`, el portapapeles, `geolocation`, `camera` y `microphone`): ese es
//! el de ahora, con la politica de permisos del documento, y `change` avisa cuando cambia. El
//! integrador manda lo que el documento puede ver: su origen en la ventana superior y, en un
//! marco, los delegables de la pestana. El documento no recibe decisiones de otros origenes. El
//! resto no lo pide hoy ninguna API de la pagina (la de Storage Access se contesta aparte); el que
//! empiece a pedirse se anade a [`live_state`].
//!
//! En un marco cuya politica no conoce el integrador se contesta como Chrome en uno de otro origen
//! sin atributo `allow`. En los workers no existe todavia.

use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::host::Permission;
use std::rc::Rc;

/// Estado de un `PermissionStatus`: `state` es el que tenia al crearse, y vale para los fijos.
struct Status {
    name: &'static str,
    state: &'static str,
}

/// Los `PermissionStatus` que pueden cambiar y el ultimo estado que se conto de cada uno.
#[derive(Default)]
struct Tracked(Vec<(Rooted, &'static str, &'static str)>);

/// Cuantos se siguen a la vez: al pasarse, se suelta el mas antiguo sin oyentes.
const MAX_TRACKED: usize = 64;

fn tracked<R>(cx: &Cx, f: impl FnOnce(&mut Tracked) -> R) -> R {
    let mut slot = cx.permission_statuses.borrow_mut();
    let any = slot.get_or_insert_with(|| Box::new(Tracked::default()));
    match any.downcast_mut::<Tracked>() {
        Some(t) => f(t),
        None => f(&mut Tracked::default()),
    }
}

/// El estado de ahora del permiso `name` (el que devuelve Chrome) si puede cambiar.
fn live_state(cx: &Cx, rt: &mut Runtime, name: &str) -> Res<Option<&'static str>> {
    let secure = rsm_webapi_core::page::secure_context(cx);
    let (frame, opaque) = {
        let p = cx.page.borrow();
        (p.frame.depth > 0, p.origin().is_opaque())
    };
    Ok(match name {
        "notifications" => Some(match crate::compat::notification_state(cx, rt)?.as_str() {
            "granted" => "granted",
            "denied" => "denied",
            _ => "prompt",
        }),
        "clipboard_read" | "clipboard_write" if secure => Some(clipboard_state(cx, name == "clipboard_write", frame, opaque)),
        "geolocation" => Some(device_state(cx, Permission::Geolocation, secure, frame, opaque)),
        "video_capture" => Some(device_state(cx, Permission::Camera, secure, frame, opaque)),
        "audio_capture" => Some(device_state(cx, Permission::Microphone, secure, frame, opaque)),
        _ => None,
    })
}

/// Ubicacion, camara y microfono: los rige la politica de permisos, y en un marco vale lo
/// decidido para la pestana.
fn device_state(cx: &Cx, what: Permission, secure: bool, frame: bool, opaque: bool) -> &'static str {
    // Un origen opaco no captura; la ubicacion la puede pedir su ventana superior.
    if !secure || (opaque && what != Permission::Geolocation) {
        return "denied";
    }
    let allowed = cx.host().permission_allowed(what);
    if allowed == Some(false) || (allowed.is_none() && frame) {
        return "denied";
    }
    match if opaque { None } else { cx.host().permission_state(what) } {
        Some(true) => "granted",
        Some(false) => "denied",
        None => "prompt",
    }
}

const PREFIX: &str = "Failed to execute 'query' on 'Permissions': ";

/// Nombres que conoce Chrome: (nombre de la pagina, `name` que devuelve Chrome, estado en la
/// ventana superior, estado en un marco).
const KNOWN: &[(&str, &str, &str, &str)] = &[
    ("geolocation", "geolocation", "prompt", "denied"),
    ("notifications", "notifications", "prompt", "denied"),
    ("push", "notifications", "prompt", "denied"),
    ("midi", "midi", "prompt", "denied"),
    ("camera", "video_capture", "prompt", "denied"),
    ("microphone", "audio_capture", "prompt", "denied"),
    ("background-fetch", "background_fetch", "granted", "prompt"),
    ("background-sync", "background_sync", "granted", "granted"),
    ("persistent-storage", "durable_storage", "prompt", "prompt"),
    ("accelerometer", "sensors", "granted", "granted"),
    ("gyroscope", "sensors", "granted", "granted"),
    ("magnetometer", "sensors", "granted", "granted"),
    ("clipboard-read", "clipboard_read", "prompt", "denied"),
    ("clipboard-write", "clipboard_write", "granted", "denied"),
    ("display-capture", "display_capture", "prompt", "denied"),
    ("screen-wake-lock", "screen_wake_lock", "granted", "denied"),
    ("idle-detection", "idle_detection", "prompt", "denied"),
    ("periodic-background-sync", "periodic_background_sync", "denied", "denied"),
    ("storage-access", "storage-access", "granted", "prompt"),
    ("window-management", "window-management", "prompt", "denied"),
    ("local-fonts", "local_fonts", "prompt", "denied"),
    ("payment-handler", "payment_handler", "granted", "granted"),
    ("captured-surface-control", "captured-surface-control", "prompt", "denied"),
    ("keyboard-lock", "keyboard-lock", "granted", "granted"),
    ("pointer-lock", "pointer-lock", "granted", "granted"),
    ("web-app-installation", "web-app-installation", "prompt", "denied"),
    ("local-network-access", "local-network-access", "prompt", "denied"),
    ("local-network", "local-network", "prompt", "denied"),
    ("loopback-network", "loopback-network", "prompt", "denied"),
    ("fullscreen", "fullscreen", "denied", "denied"),
];

/// Nombres validos que Chrome rechaza porque su API no esta activada.
const DISABLED: &[(&str, &str)] = &[
    ("speaker-selection", "The Speaker Selection API is not enabled."),
    ("ambient-light-sensor", "GenericSensorExtraClasses flag is not enabled."),
    ("nfc", "Web NFC is not enabled."),
    ("system-wake-lock", "System Wake Lock is not enabled."),
];

/// Lo que contesta `query` para un nombre: `Ok((name, state))` o el error con que se rechaza.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    Status(&'static str, &'static str),
    TypeError(String),
    NotSupported(&'static str),
}

/// Contexto de quien pregunta.
#[derive(Clone, Copy)]
struct Context {
    secure: bool,
    frame: bool,
    /// Origen opaco (p. ej. CSP `sandbox` sin `allow-same-origin`).
    opaque: bool,
    /// Solo en un marco: tiene acceso a sus cookies sin particionar (Storage Access).
    storage_access: bool,
}

/// `push` sin `userVisibleOnly` y `fullscreen` sin `allowWithoutGesture` no se admiten.
fn answer(name: &str, flag: bool, c: Context) -> Answer {
    if let Some((_, msg)) = DISABLED.iter().find(|(n, _)| *n == name) {
        return Answer::TypeError(format!("{PREFIX}{msg}"));
    }
    let Some(&(n, reported, top, framed)) = KNOWN.iter().find(|k| k.0 == name) else {
        return Answer::TypeError(format!(
            "{PREFIX}Failed to read the 'name' property from 'PermissionDescriptor': The provided value '{name}' is not a valid enum value of type PermissionName."
        ));
    };
    match n {
        "push" if !flag => return Answer::NotSupported("Push Permission without userVisibleOnly:true isn't supported yet."),
        "fullscreen" if !flag => return Answer::TypeError(format!("{PREFIX}Fullscreen Permission only supports allowWithoutGesture:true.")),
        _ => {}
    }
    let state = match (n, c.secure, c.frame) {
        // Un origen opaco no tiene almacenamiento ni puede notificar (como en Chrome).
        ("storage-access", _, _) if c.opaque => "prompt",
        ("notifications" | "push", true, false) if c.opaque => "denied",
        ("storage-access", false, _) => "prompt",
        ("storage-access", true, true) if c.storage_access => "granted",
        (_, false, _) => "denied",
        (_, true, false) => top,
        (_, true, true) => framed,
    };
    Answer::Status(reported, state)
}

/// `clipboard-read` y `clipboard-write` en un contexto seguro.
fn clipboard_state(cx: &Cx, write: bool, frame: bool, opaque: bool) -> &'static str {
    if opaque || !cx.host().clipboard_allowed(write) {
        return "denied";
    }
    if write {
        return "granted";
    }
    // Un marco no recibe la decision guardada de la ventana superior.
    let saved = if frame { None } else { cx.host().permission_state(Permission::ClipboardRead) };
    match saved {
        Some(true) => "granted",
        Some(false) => "denied",
        None => "prompt",
    }
}

fn settle(cx: &Cx, rt: &mut Runtime, r: Res<Value>) -> HostResult {
    let p = rt.create_promise();
    match r {
        Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

fn is_class(cx: &Cx, rt: &Runtime, v: Value, class: &str) -> bool {
    cx.own_data(rt, v).is_some_and(|(c, _)| c == cx.c().get(class))
}

fn query(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let r = (|| -> Res<Value> {
        if !is_class(cx, rt, call.this, "Permissions") {
            return Err(cx.type_error(rt, &format!("{PREFIX}Illegal invocation")));
        }
        if call.args.is_empty() {
            return Err(cx.type_error(rt, &format!("{PREFIX}1 argument required, but only 0 present.")));
        }
        let desc = call.arg(0);
        if !desc.is_object() {
            return Err(cx.type_error(rt, &format!("{PREFIX}parameter 1 is not of type 'object'.")));
        }
        let n = rt.get_property(desc, "name").map_err(|e| cx.jerr(e))?;
        if n.is_undefined() {
            return Err(cx.type_error(rt, &format!("{PREFIX}Failed to read the 'name' property from 'PermissionDescriptor': Required member is undefined.")));
        }
        let name = to_str(cx, rt, n)?;
        let flag = match name.as_str() {
            "push" => rt.get_property(desc, "userVisibleOnly").map_err(|e| cx.jerr(e))?,
            "fullscreen" => rt.get_property(desc, "allowWithoutGesture").map_err(|e| cx.jerr(e))?,
            _ => Value::UNDEFINED,
        };
        let flag = rt.to_boolean(flag);
        let secure = rsm_webapi_core::page::secure_context(cx);
        let (frame, opaque) = {
            let p = cx.page.borrow();
            (p.frame.depth > 0, p.origin().is_opaque())
        };
        // Lo mismo que `document.hasStorageAccess()`: solo se pregunta al host en un marco.
        let storage_access = frame && !opaque && name == "storage-access" && secure && cx.host().has_storage_access();
        match answer(&name, flag, Context { secure, frame, opaque, storage_access }) {
            Answer::Status(name, state) => {
                let live = live_state(cx, rt, name)?;
                let c = cx.c().get("PermissionStatus");
                let status = cx.new_obj(rt, c, ObjData::area_new(Status { name, state: live.unwrap_or(state) }))?;
                if let Some(now) = live {
                    track(cx, rt, status, name, now);
                }
                Ok(status)
            }
            Answer::TypeError(m) => Err(cx.type_error(rt, &m)),
            Answer::NotSupported(m) => Err(rsm_webapi_core::exc::dom_err(cx, rt, "NotSupportedError", &format!("{PREFIX}{m}"))),
        }
    })();
    settle(cx, rt, r)
}

fn track(cx: &Cx, rt: &mut Runtime, status: Value, name: &'static str, now: &'static str) {
    if tracked(cx, |t| t.0.len()) >= MAX_TRACKED {
        let held: Vec<Value> = tracked(cx, |t| t.0.iter().map(|(r, _, _)| r.get(rt)).collect());
        let idle = held.into_iter().position(|v| !rsm_webapi_core::events::has_listeners(cx, rt, v));
        tracked(cx, |t| drop(t.0.remove(idle.unwrap_or(0))));
    }
    let rooted = rt.root(status);
    tracked(cx, |t| t.0.push((rooted, name, now)));
}

/// Cambio lo decidido: `change` en los que pasen a decir otra cosa.
pub(crate) fn changed(cx: &Cx) {
    rsm_webapi_core::eventloop::queue_task(cx, Box::new(notify));
}

fn notify(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let held: Vec<(Value, &'static str, &'static str)> = tracked(cx, |t| t.0.iter().map(|(r, n, s)| (r.get(rt), *n, *s)).collect());
    let mut due = Vec::new();
    for (i, (status, name, last)) in held.into_iter().enumerate() {
        let Some(now) = live_state(cx, rt, name)? else { continue };
        if now != last {
            tracked(cx, |t| {
                if let Some(e) = t.0.get_mut(i) {
                    e.2 = now;
                }
            });
            // Con raiz propia: un oyente puede pedir otros y sacarlo de la lista.
            due.push(rt.root(status));
        }
    }
    for status in due {
        let status = status.get(rt);
        rsm_webapi_core::events::fire_at(cx, rt, status, "change", false, false)?;
    }
    Ok(())
}

/// `name` o `state` de un `PermissionStatus`.
fn field(cx: &Cx, rt: &mut Runtime, call: &CallInfo, state: bool) -> HostResult {
    let v = cx.own_data(rt, call.this).filter(|(c, _)| *c == cx.c().get("PermissionStatus")).and_then(|(_, d)| {
        let s = cx.s.borrow();
        s.objs.get(d).and_then(ObjData::area::<Status>).map(|s| (s.name, s.state))
    });
    let Some((name, first)) = v else { return Err(cx.type_error(rt, "Illegal invocation")) };
    if !state {
        return sv(rt, name);
    }
    let now = live_state(cx, rt, name)?;
    sv(rt, now.unwrap_or(first))
}

/// Registra `Permissions` y `PermissionStatus`.
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "Permissions").method("query", 1, query).obj(rt, reg);
    let st = Cls::new(cx, "PermissionStatus")
        .parent(reg.get("EventTarget"))
        .getter("name", |cx, rt, call| field(cx, rt, call, false))
        .getter("state", |cx, rt, call| field(cx, rt, call, true));
    rsm_webapi_core::events::handler_props(st, &["change"]).obj(rt, reg);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const TOP: Context = Context { secure: true, frame: false, opaque: false, storage_access: false };
    const FRAME: Context = Context { secure: true, frame: true, opaque: false, storage_access: false };
    const INSECURE: Context = Context { secure: false, frame: false, opaque: false, storage_access: false };

    #[test]
    fn known_names_answer_like_chrome() {
        assert_eq!(answer("geolocation", false, TOP), Answer::Status("geolocation", "prompt"));
        assert_eq!(answer("camera", false, TOP), Answer::Status("video_capture", "prompt"));
        assert_eq!(answer("push", true, TOP), Answer::Status("notifications", "prompt"));
        assert_eq!(answer("fullscreen", true, TOP), Answer::Status("fullscreen", "denied"));
        assert_eq!(answer("storage-access", false, TOP), Answer::Status("storage-access", "granted"));
        assert_eq!(answer("geolocation", false, FRAME), Answer::Status("geolocation", "denied"));
        assert_eq!(answer("storage-access", false, FRAME), Answer::Status("storage-access", "prompt"));
        let granted = Context { storage_access: true, ..FRAME };
        assert_eq!(answer("storage-access", false, granted), Answer::Status("storage-access", "granted"));
        assert_eq!(answer("background-sync", false, INSECURE), Answer::Status("background_sync", "denied"));
        assert_eq!(answer("storage-access", false, INSECURE), Answer::Status("storage-access", "prompt"));
        // Ventana superior de origen opaco: lo medido en Chrome.
        let opaque = Context { opaque: true, ..TOP };
        assert_eq!(answer("notifications", false, opaque), Answer::Status("notifications", "denied"));
        assert_eq!(answer("push", true, opaque), Answer::Status("notifications", "denied"));
        assert_eq!(answer("storage-access", false, opaque), Answer::Status("storage-access", "prompt"));
        assert_eq!(answer("geolocation", false, opaque), Answer::Status("geolocation", "prompt"));
        assert_eq!(answer("background-sync", false, opaque), Answer::Status("background_sync", "granted"));
    }

    #[test]
    fn unknown_and_unsupported_names_reject() {
        assert!(
            matches!(answer("bogus", false, TOP), Answer::TypeError(m) if m.ends_with("The provided value 'bogus' is not a valid enum value of type PermissionName."))
        );
        assert!(matches!(answer("Geolocation", false, TOP), Answer::TypeError(_)));
        assert!(matches!(answer("nfc", false, TOP), Answer::TypeError(m) if m.ends_with("Web NFC is not enabled.")));
        assert!(matches!(answer("push", false, TOP), Answer::NotSupported(_)));
        assert!(matches!(answer("fullscreen", false, TOP), Answer::TypeError(_)));
    }
}
