//! El portapapeles para las paginas: `navigator.clipboard` y `ClipboardItem` (`clipboard.js`) y
//! los eventos `copy`, `cut` y `paste`.
//!
//! Aqui se comprueba lo que Chrome comprueba en el renderer (contexto seguro, politica de
//! permisos, foco y, para escribir, una pulsacion reciente). Quien decide de verdad es el proceso
//! navegador, que no se fia de esto y vuelve a comprobarlo; el permiso de lectura lo pide el.

use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::events::{self, Tgt};
use rsm_webapi_host::host::{ClipboardData, ClipboardOutcome};
use std::rc::Rc;

/// Instala `navigator.clipboard` (solo en ventanas y contextos seguros).
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if !rsm_webapi_core::page::secure_context(cx) {
        return Ok(());
    }
    let init = rt.eval_internal(include_str!("clipboard.js"), "rsm:clipboard").map_err(|e| cx.jerr(e))?;
    let natives = rt.object();
    let keep = rt.root(natives);
    native(cx, rt, natives, "check", 1, check)?;
    native(cx, rt, natives, "write", 4, write)?;
    native(cx, rt, natives, "read", 2, read)?;
    // El saneado analiza HTML que no pone la pagina en ningun sumidero: sin Trusted Types.
    native(cx, rt, natives, "parse", 1, |cx, rt, call| {
        let html = arg_str(cx, rt, call, 0)?;
        let doc = rsm_webapi_dom::markup::parse_from_string(cx, rt, &html, "text/html")?;
        cx.wrap(rt, doc)
    })?;
    let [later, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    let reply = call(cx, rt, init, Value::UNDEFINED, &[natives, later, ran])?;
    cx.set_misc(rt, "clipReply", reply);
    drop(keep);
    Ok(())
}

pub(crate) fn native(
    cx: &Rc<Cx>,
    rt: &mut Runtime,
    obj: Value,
    name: &str,
    arity: u32,
    f: impl Fn(&Cx, &mut Runtime, &CallInfo) -> rsm_js::HostResult + 'static,
) -> Res<()> {
    let c = cx.clone();
    let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
    rt.define_property(obj, name, v, false).map_err(|e| cx.jerr(e))
}

/// Lo que impide `navigator.clipboard`: 0 nada, 1 la politica de permisos, 2 el foco, 3 (al
/// escribir) no hay una pulsacion reciente.
fn check(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> rsm_js::HostResult {
    let writing = to_bool(rt, call.arg(0));
    let code = if !cx.host().clipboard_allowed(writing) {
        1
    } else if !cx.host().has_focus() {
        2
    } else if writing && !rsm_webapi_core::page::transient_activation(cx) {
        3
    } else {
        0
    };
    num(f64::from(code))
}

fn optional(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<String>> {
    if v.is_undefined() { Ok(None) } else { to_str(cx, rt, v).map(Some) }
}

fn write(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> rsm_js::HostResult {
    let id = to_u32(cx, rt, call.arg(0))?;
    let text = optional(cx, rt, call.arg(1))?;
    let html = optional(cx, rt, call.arg(2))?;
    let png = rt.buffer_bytes(call.arg(3)).map(<[u8]>::to_vec);
    boolean(cx.host().clipboard_write(id, ClipboardData { text, html, png }))
}

fn read(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> rsm_js::HostResult {
    let id = to_u32(cx, rt, call.arg(0))?;
    let image = to_bool(rt, call.arg(1));
    boolean(cx.host().clipboard_read(id, image))
}

/// Contesta la peticion `id` de `navigator.clipboard`.
pub(crate) fn reply(cx: &Cx, rt: &mut Runtime, id: u32, outcome: ClipboardOutcome) -> Res<()> {
    let f = cx.misc(rt, "clipReply");
    if !is_callable(rt, f) {
        return Ok(());
    }
    let (status, data) = match outcome {
        ClipboardOutcome::Ok(d) => (0, d),
        ClipboardOutcome::Blocked => (1, ClipboardData::default()),
        ClipboardOutcome::NotAllowed => (2, ClipboardData::default()),
        ClipboardOutcome::NotFocused => (3, ClipboardData::default()),
        ClipboardOutcome::Failed => (4, ClipboardData::default()),
    };
    let mut args = [Value::number(f64::from(id)), Value::number(f64::from(status)), Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED];
    let mut keep = Vec::new();
    for (i, s) in [data.text, data.html].into_iter().enumerate() {
        if let Some(s) = s {
            args[2 + i] = rt.string(&s).map_err(|e| cx.jerr(e))?;
            keep.push(rt.root(args[2 + i]));
        }
    }
    if let Some(png) = data.png {
        args[4] = rt.array_buffer_from_vec(png).map_err(|e| cx.jerr(e))?;
        keep.push(rt.root(args[4]));
    }
    call(cx, rt, f, Value::UNDEFINED, &args)?;
    Ok(())
}

/// Un `copy`, `cut` o `paste` de confianza en `target` (sin el, el `<body>`). `data` es lo que
/// lleva el portapapeles al pegar. Devuelve si un oyente cancelo la accion por defecto y, en
/// `copy` y `cut` cancelados, lo que puso en `clipboardData`.
pub(crate) fn event(cx: &Cx, rt: &mut Runtime, target: Option<rsm_dom::NodeId>, kind: &str, data: &ClipboardData) -> Res<(bool, ClipboardData)> {
    let paste = kind == "paste";
    let node = {
        let d = cx.doc();
        target.filter(|&n| d.element(n).is_some()).or_else(|| rsm_webapi_core::document::body_of(&d, d.root())).or_else(|| d.document_element())
    };
    let (tv, tgt) = match node {
        Some(n) => (cx.wrap(rt, n)?, Tgt::Node(n)),
        None => (rt.global_object(), Tgt::Window),
    };
    let mut args = [Value::UNDEFINED, Value::UNDEFINED, Value::UNDEFINED, Value::boolean(paste)];
    let mut keep = Vec::new();
    for (i, s) in [&data.text, &data.html].into_iter().enumerate() {
        if let Some(s) = s {
            args[i] = rt.string(s).map_err(|e| cx.jerr(e))?;
            keep.push(rt.root(args[i]));
        }
    }
    if let Some(png) = &data.png {
        args[2] = rt.array_buffer(png).map_err(|e| cx.jerr(e))?;
        keep.push(rt.root(args[2]));
    }
    let make = cx.misc(rt, "clipMake");
    let transfer = call(cx, rt, make, Value::UNDEFINED, &args)?;
    keep.push(rt.root(transfer));
    let (ev, d) = events::new_event(cx, rt, "ClipboardEvent", kind, true, true)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.composed = true;
    });
    cx.slot_set(rt, ev, "clipboardData", transfer)?;
    let go = events::dispatch(cx, rt, tgt, tv, ev, d)?;
    let mut set = ClipboardData::default();
    if !go && !paste {
        let read = cx.misc(rt, "clipRead");
        let out = call(cx, rt, read, Value::UNDEFINED, &[transfer])?;
        keep.push(rt.root(out));
        let part = |rt: &mut Runtime, i: &str| -> Res<Option<String>> {
            let v = get(cx, rt, out, i)?;
            optional(cx, rt, v)
        };
        set.text = part(rt, "0")?;
        set.html = part(rt, "1")?;
    }
    let seal = cx.misc(rt, "clipSeal");
    call(cx, rt, seal, Value::UNDEFINED, &[transfer])?;
    Ok((!go, set))
}
