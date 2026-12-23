//! `navigator.permissions` (Permissions API), minimo y como en Chrome: `query({name})` resuelve
//! un `PermissionStatus` nuevo con `name`, `state` y `onchange`.
//!
//! El estado es el que da Chrome con un perfil sin decisiones, salvo el de `notifications`, que se
//! calcula como `Notification.permission` (la decision guardada del origen del documento, que el
//! navegador le manda al cargarlo; en un marco, la que ve ahi), y los del portapapeles, que miran
//! la politica de permisos y, para leer, la decision guardada. El resto no lo pide hoy ninguna
//! API de la pagina (la de Storage Access se contesta aparte); el que empiece a pedirse tendra
//! que leer tambien la decision guardada. El documento no recibe decisiones de otros origenes.
//!
//! En un marco se contesta como Chrome en uno de otro origen sin atributo `allow` (salvo con el
//! portapapeles, no se lee la politica de permisos del marco ni si es del mismo origen que la
//! ventana superior). En los workers no existe todavia.

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_host::host::Permission;
use std::rc::Rc;

/// Estado de un `PermissionStatus` (fijo: `change` no llega nunca).
struct Status {
    name: &'static str,
    state: &'static str,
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
                let state = match name {
                    "clipboard_read" | "clipboard_write" if secure => clipboard_state(cx, name == "clipboard_write", frame, opaque),
                    _ => state,
                };
                let c = cx.c().get("PermissionStatus");
                cx.new_obj(rt, c, ObjData::area_new(Status { name, state }))
            }
            Answer::TypeError(m) => Err(cx.type_error(rt, &m)),
            Answer::NotSupported(m) => Err(rsm_webapi_core::exc::dom_err(cx, rt, "NotSupportedError", &format!("{PREFIX}{m}"))),
        }
    })();
    settle(cx, rt, r)
}

/// `name` o `state` de un `PermissionStatus`. El estado de las notificaciones es el de ahora, el
/// mismo que `Notification.permission` ("prompt" donde este dice "default").
fn field(cx: &Cx, rt: &mut Runtime, call: &CallInfo, state: bool) -> HostResult {
    let v = cx.own_data(rt, call.this).filter(|(c, _)| *c == cx.c().get("PermissionStatus")).and_then(|(_, d)| {
        let s = cx.s.borrow();
        s.objs.get(d).and_then(ObjData::area::<Status>).map(|s| (if state { s.state } else { s.name }, state && s.name == "notifications"))
    });
    match v {
        Some((_, true)) => {
            let now = crate::compat::notification_state(cx, rt)?;
            sv(rt, if now == "default" { "prompt" } else { &now })
        }
        Some((v, _)) => sv(rt, v),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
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
