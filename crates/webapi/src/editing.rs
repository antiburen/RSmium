//! `document.execCommand` y `queryCommand*`. Las ordenes estan en `editing.js`, que se carga la
//! primera vez que se usan; aqui, lo que un script no puede hacer: los eventos `input`, `copy` y
//! `cut` de confianza y la escritura en el portapapeles.

use crate::clipboard::{self, native};
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::events::{self, Tgt};
use rsm_webapi_host::host::ClipboardData;
use std::rc::Rc;

/// (metodo de `Document`, funcion de `editing.js`).
const METHODS: &[(&str, &str)] = &[
    ("execCommand", "exec"),
    ("queryCommandSupported", "supported"),
    ("queryCommandEnabled", "enabled"),
    ("queryCommandState", "state"),
    ("queryCommandValue", "value"),
    ("queryCommandIndeterm", "indeterm"),
];

/// Instala los metodos en `Document` (solo en ventanas).
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let class = rt.get_property(g, "Document").map_err(|e| cx.jerr(e))?;
    if !class.is_object() {
        return Ok(());
    }
    let proto = rt.get_property(class, "prototype").map_err(|e| cx.jerr(e))?;
    for &(name, function) in METHODS {
        let c = cx.clone();
        let m = rt.new_function(name, 1, move |rt, call| run(&c, rt, call, name, function));
        rt.define_property(proto, name, m, false).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// `editing.js`, cargado una vez.
fn api(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<Value> {
    let loaded = cx.misc(rt, "editApi");
    if loaded.is_object() {
        return Ok(loaded);
    }
    let init = rt.eval(include_str!("editing.js"), "rsm:editing").map_err(|e| cx.jerr(e))?;
    let natives = rt.object();
    let keep = rt.root(natives);
    native(cx, rt, natives, "input", 3, input)?;
    native(cx, rt, natives, "canCopy", 0, |cx, _, _| boolean(rsm_webapi_core::page::transient_activation(cx)))?;
    native(cx, rt, natives, "clipboard", 3, copy)?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[natives])?;
    cx.set_misc(rt, "editApi", api);
    drop(keep);
    Ok(api)
}

fn run(cx: &Rc<Cx>, rt: &mut Runtime, call_: &CallInfo, name: &str, function: &str) -> rsm_js::HostResult {
    let Some(node) = cx.node_of(rt, call_.this).filter(|&n| cx.doc().get(n).is_some_and(|x| matches!(x.data, rsm_dom::NodeData::Document))) else {
        return Err(cx.type_error(rt, &format!("Failed to execute '{name}' on 'Document': Illegal invocation")));
    };
    need(cx, rt, call_, 1, name)?;
    let command = arg_str(cx, rt, call_, 0)?;
    let command = rt.string(&command).map_err(|e| cx.jerr(e))?;
    // Un documento sin ventana (`createHTMLDocument`) no admite ordenes.
    if node != cx.doc().root() {
        return if function == "value" { sv(rt, "") } else { boolean(false) };
    }
    // Ninguna orden admitida tiene estado indeterminado.
    if function == "indeterm" {
        return boolean(false);
    }
    let mut args = [command, Value::UNDEFINED];
    let keep = rt.root(command);
    if function == "exec" {
        // El segundo argumento (`showUI`) no tiene efecto, como en Chrome.
        let value = if call_.arg(2).is_undefined() { String::new() } else { arg_str(cx, rt, call_, 2)? };
        args[1] = rt.string(&value).map_err(|e| cx.jerr(e))?;
    }
    let keep_value = rt.root(args[1]);
    let api = api(cx, rt)?;
    let f = get(cx, rt, api, function)?;
    let out = call(cx, rt, f, Value::UNDEFINED, &args);
    drop((keep, keep_value));
    out
}

/// Un `input` de confianza en `target`: (nodo, `inputType`, `data`).
fn input(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let Some(n) = cx.node_of(rt, call_.arg(0)) else { return Ok(Value::UNDEFINED) };
    let kind = arg_str(cx, rt, call_, 1)?;
    let data = if call_.arg(2).is_null() { None } else { Some(arg_str(cx, rt, call_, 2)?) };
    let tv = call_.arg(0);
    let (ev, d) = events::new_event(cx, rt, "InputEvent", "input", true, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.composed = true;
        e.set_str("inputType", Some(kind.as_str().into()));
        e.set_str("data", data.as_deref().map(Into::into));
    });
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    events::dispatch(cx, rt, Tgt::Node(n), tv, ev, d)?;
    Ok(Value::UNDEFINED)
}

/// `execCommand('copy'|'cut')`: el evento en `target` y, segun lo que hagan sus oyentes, lo que se
/// escribe. Devuelve si lo cancelaron (no se borra nada al cortar).
fn copy(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let kind = if arg_str(cx, rt, call_, 0)? == "cut" { "cut" } else { "copy" };
    let target = cx.node_of(rt, call_.arg(1));
    let selected = arg_str(cx, rt, call_, 2)?;
    let (prevented, set) = clipboard::event(cx, rt, target, kind, &ClipboardData::default())?;
    let data = if prevented { set } else { ClipboardData { text: Some(selected).filter(|t| !t.is_empty()), ..ClipboardData::default() } };
    if data != ClipboardData::default() {
        cx.host().clipboard_write(0, data);
    }
    boolean(prevented)
}
