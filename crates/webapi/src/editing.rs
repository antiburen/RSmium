//! `document.execCommand`, `queryCommand*` y lo que el usuario escribe en un `contenteditable`.
//! Las ordenes estan en `editing.js`, que se carga la primera vez que se usan; aqui, lo que un
//! script no puede hacer: los eventos de confianza (`beforeinput`, `input`, los de composicion,
//! `copy`, `cut`) y la escritura en el portapapeles. Tambien `designMode` y
//! `InputEvent.getTargetRanges`.

use crate::clipboard::{self, native};
use rsm_dom::NodeId;
use rsm_js::{CallInfo, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::blank::in_realm;
use rsm_webapi_core::csp::{Trusted, trusted_text};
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
    install_design_mode(cx, rt, proto)?;
    crate::shadow_selection::install(cx, rt)?;
    let class = rt.get_property(g, "InputEvent").map_err(|e| cx.jerr(e))?;
    if class.is_object() {
        let proto = rt.get_property(class, "prototype").map_err(|e| cx.jerr(e))?;
        let c = cx.clone();
        let m = rt.new_function("getTargetRanges", 0, move |rt, call| target_ranges(&c, rt, call));
        rt.define_property(proto, "getTargetRanges", m, false).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// `document.designMode`.
fn install_design_mode(cx: &Rc<Cx>, rt: &mut Runtime, proto: Value) -> Res<()> {
    let c = cx.clone();
    let get = rt.new_function("get designMode", 0, move |rt, _| {
        let on = c.doc().design_mode;
        sv(rt, if on { "on" } else { "off" })
    });
    let keep = rt.root(get);
    let c = cx.clone();
    let set = rt.new_function("set designMode", 1, move |rt, call| {
        let v = arg_str(&c, rt, call, 0)?;
        match v.to_ascii_lowercase().as_str() {
            "on" => c.doc_mut().design_mode = true,
            "off" => c.doc_mut().design_mode = false,
            _ => {}
        }
        Ok(Value::UNDEFINED)
    });
    let keep_set = rt.root(set);
    let define = rt
        .eval_internal("((p, get, set) => Object.defineProperty(p, 'designMode', { get, set, enumerable: true, configurable: true }))", "rsm:editing")
        .map_err(|e| cx.jerr(e))?;
    call(cx, rt, define, Value::UNDEFINED, &[proto, get, set])?;
    drop((keep, keep_set));
    Ok(())
}

/// Los rangos que el `beforeinput` de una edicion del usuario dijo que iba a tocar. Como Chrome,
/// ninguno para quien escucha desde donde no se ven sus nodos.
fn target_ranges(cx: &Rc<Cx>, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let list = cx.slot_get(rt, call_.this, "targetRanges")?;
    let mut ranges = Vec::new();
    if list.is_object() {
        let current = rsm_webapi_core::events::current_target_of_event(cx, rt, call_.this);
        let from = cx.node_of(rt, current).unwrap_or_else(|| cx.doc().root());
        let length = get(cx, rt, list, "length")?;
        for i in 0..to_u32(cx, rt, length)? {
            let range = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
            for end in ["ks", "ke"] {
                let node = cx.slot_get(rt, range, end)?;
                if let Some(n) = cx.node_of(rt, node)
                    && crate::shadow_selection::retarget(&cx.doc(), n, from) != n
                {
                    return rt.array(&[]).map_err(|e| cx.jerr(e));
                }
            }
            ranges.push(range);
        }
    }
    rt.array(&ranges).map_err(|e| cx.jerr(e))
}

/// `editing.js`, cargado una vez en un realm propio: la pagina no alcanza sus prototipos ni, por
/// tanto, ve lo que hace con ellos. Del DOM solo usa las funciones de `originals.rs`.
fn api(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<Value> {
    // En una ranura del documento: en la ventana en blanco de un marco una raiz no sostendria el
    // realm retirado.
    let root = cx.doc().root();
    let holder = cx.wrap(rt, root)?;
    let loaded = cx.slot_get(rt, holder, "editApi")?;
    if loaded.is_object() {
        return Ok(loaded);
    }
    let Some(realm) = rt.create_realm() else {
        return Err(cx.type_error(rt, "Too many windows to edit this document."));
    };
    let init = in_realm(rt, realm, |rt| rt.eval_internal(include_str!("editing.js"), "rsm:editing")).map_err(|e| cx.jerr(e))?;
    let keep_init = rt.root(init);
    let natives = rt.object();
    let keep = rt.root(natives);
    let range_at = crate::shadow_selection::raw_get_range_at(cx, rt);
    rsm_webapi_core::bind::define_native(cx, rt, natives, "getRangeAt", range_at, false)?;
    native(cx, rt, natives, "input", 3, input)?;
    native(cx, rt, natives, "before", 6, before)?;
    native(cx, rt, natives, "composition", 3, composition)?;
    native(cx, rt, natives, "transfer", 2, transfer)?;
    native(cx, rt, natives, "focused", 0, |cx, rt, _| {
        let f = cx.page.borrow().focused.filter(|&f| cx.doc().is_connected(f));
        cx.wrap_opt(rt, f)
    })?;
    native(cx, rt, natives, "canCopy", 0, |cx, _, _| boolean(rsm_webapi_core::page::transient_activation(cx)))?;
    native(cx, rt, natives, "clipboard", 3, copy)?;
    let originals = crate::originals::table(cx, rt)?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[natives, originals])?;
    cx.slot_set(rt, holder, "editApi", api)?;
    // La ventana en blanco de un marco se descarta con el: el realm de edicion, con ella.
    if cx.page.borrow().frame.depth > 0 {
        rt.remove_realm(realm);
    }
    drop((keep, keep_init));
    Ok(api)
}

/// Un error nacido en el realm de edicion no sale de el: la pagina recibe uno suyo con su mensaje.
fn own_error(cx: &Cx, rt: &mut Runtime, e: Value) -> Value {
    if cx.is_term(e) || rt.realm_of(e).is_none_or(|r| r == rt.current_realm()) {
        return e;
    }
    let keep = rt.root(e);
    let message = rt.get_property(e, "message").ok().and_then(|m| rt.value_to_string(m).ok()).unwrap_or_default();
    drop(keep);
    cx.type_error(rt, &message)
}

fn run(cx: &Rc<Cx>, rt: &mut Runtime, call_: &CallInfo, name: &str, function: &str) -> rsm_js::HostResult {
    let Some(node) = cx.node_of(rt, call_.this).filter(|&n| cx.doc().get(n).is_some_and(|x| matches!(x.data, rsm_dom::NodeData::Document))) else {
        return Err(cx.type_error(rt, &format!("Failed to execute '{name}' on 'Document': Illegal invocation")));
    };
    need(cx, rt, call_, 1, name)?;
    let command_name = arg_str(cx, rt, call_, 0)?;
    let command = rt.string(&command_name).map_err(|e| cx.jerr(e))?;
    // El valor se lee (y pasa por Trusted Types) antes de mirar de que documento es.
    let value = if function == "exec" {
        // El segundo argumento (`showUI`) no tiene efecto, como en Chrome.
        let given = call_.arg(2);
        if command_name.eq_ignore_ascii_case("inserthtml") {
            // `insertHTML` es un sumidero de Trusted Types.
            let given = if given.is_undefined() { rt.string("")? } else { given };
            Some(trusted_text(cx, rt, given, Trusted::Html, "Document execCommand")?)
        } else if given.is_undefined() {
            Some(String::new())
        } else {
            Some(arg_str(cx, rt, call_, 2)?)
        }
    } else {
        None
    };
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
    if let Some(value) = value {
        args[1] = rt.string(&value).map_err(|e| cx.jerr(e))?;
    }
    let keep_value = rt.root(args[1]);
    let api = api(cx, rt)?;
    let f = get(cx, rt, api, function)?;
    let out = if function == "exec" { edit_command(cx, rt, |rt| call(cx, rt, f, Value::UNDEFINED, &args)) } else { call(cx, rt, f, Value::UNDEFINED, &args) };
    drop((keep, keep_value));
    out.map_err(|e| own_error(cx, rt, e))
}

/// Lo que el usuario pide cambiar en un editable.
pub struct UserEdit {
    /// `inputType` del cambio.
    pub kind: &'static str,
    /// Texto que se escribe o se pega.
    pub data: Option<String>,
    /// `text/html` que se pega.
    pub html: Option<String>,
    /// Lo que se va a borrar o sustituir; sin el, la seleccion.
    pub target: Option<((NodeId, u32), (NodeId, u32))>,
}

fn text(cx: &Cx, rt: &mut Runtime, s: Option<&str>) -> Res<Value> {
    match s {
        Some(s) => rt.string(s).map_err(|e| cx.jerr(e)),
        None => Ok(Value::NULL),
    }
}

/// Corre `f` como una orden de edicion: mientras dura, y solo entonces, las nativas de
/// `editing.js` despachan eventos de confianza. Se cierra tambien si la orden lanza.
fn edit_command<R>(cx: &Cx, rt: &mut Runtime, f: impl FnOnce(&mut Runtime) -> R) -> R {
    cx.page.borrow_mut().editing += 1;
    let out = f(rt);
    cx.page.borrow_mut().editing -= 1;
    out
}

fn editing(cx: &Cx) -> bool {
    cx.page.borrow().editing > 0
}

/// Una edicion del usuario (teclado, pegar, deshacer).
pub(crate) fn user(cx: &Rc<Cx>, rt: &mut Runtime, edit: &UserEdit) -> Res<()> {
    let api = api(cx, rt)?;
    let f = get(cx, rt, api, "user")?;
    let kind = rt.string(edit.kind).map_err(|e| cx.jerr(e))?;
    let keep_kind = rt.root(kind);
    let data = text(cx, rt, edit.data.as_deref())?;
    let keep_data = rt.root(data);
    let html = text(cx, rt, edit.html.as_deref())?;
    let keep_html = rt.root(html);
    let mut target = Value::NULL;
    if let Some((a, z)) = edit.target {
        let (first, second) = (cx.wrap(rt, a.0)?, cx.wrap(rt, z.0)?);
        target = rt.array(&[first, Value::number(f64::from(a.1)), second, Value::number(f64::from(z.1))]).map_err(|e| cx.jerr(e))?;
    }
    let keep_target = rt.root(target);
    edit_command(cx, rt, |rt| call(cx, rt, f, Value::UNDEFINED, &[kind, data, html, target])).map_err(|e| own_error(cx, rt, e))?;
    drop((keep_kind, keep_data, keep_html, keep_target));
    Ok(())
}

/// Composicion con IME: el texto provisional o, con `done`, el definitivo.
pub(crate) fn compose(cx: &Rc<Cx>, rt: &mut Runtime, value: &str, done: bool) -> Res<()> {
    let api = api(cx, rt)?;
    let f = get(cx, rt, api, "compose")?;
    let value = rt.string(value).map_err(|e| cx.jerr(e))?;
    let keep = rt.root(value);
    edit_command(cx, rt, |rt| call(cx, rt, f, Value::UNDEFINED, &[value, Value::boolean(done)])).map_err(|e| own_error(cx, rt, e))?;
    drop(keep);
    Ok(())
}

/// `input`: (nodo, `inputType`, `data`, `isComposing`, `dataTransfer`).
fn input(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let composing = rt.to_boolean(call_.arg(3));
    input_event(cx, rt, call_, "input", false, composing, call_.arg(4))
}

/// `beforeinput`: (nodo, `inputType`, `data`, cancelable, rangos, `dataTransfer`). `false` si lo
/// cancelaron.
fn before(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let cancelable = rt.to_boolean(call_.arg(3));
    // Solo la composicion no se puede cancelar.
    input_event(cx, rt, call_, "beforeinput", cancelable, !cancelable, call_.arg(5))
}

/// Un `InputEvent` de confianza. Devuelve `false` si lo cancelaron.
fn input_event(cx: &Cx, rt: &mut Runtime, call_: &CallInfo, name: &str, cancelable: bool, composing: bool, transfer: Value) -> rsm_js::HostResult {
    // Fuera de una orden, como cancelado: no se toca nada.
    if !editing(cx) {
        return boolean(false);
    }
    let Some(n) = cx.node_of(rt, call_.arg(0)) else { return boolean(true) };
    let kind = arg_str(cx, rt, call_, 1)?;
    let data = if call_.arg(2).is_null() || call_.arg(2).is_undefined() { None } else { Some(arg_str(cx, rt, call_, 2)?) };
    let (ev, d) = events::new_trusted_event(cx, rt, "InputEvent", name, true, cancelable)?;
    events::with_event(cx, d, |e| {
        e.composed = true;
        e.set_str("inputType", Some(kind.as_str().into()));
        e.set_str("data", data.as_deref().map(Into::into));
        e.set_num("isComposing", if composing { 1.0 } else { 0.0 });
    });
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    if transfer.is_object() {
        cx.slot_set(rt, ev, "dataTransfer", transfer)?;
    }
    if name == "beforeinput" && call_.arg(4).is_object() {
        cx.slot_set(rt, ev, "targetRanges", call_.arg(4))?;
    }
    Ok(Value::boolean(events::dispatch(cx, rt, Tgt::Node(n), call_.arg(0), ev, d)?))
}

/// Un evento de composicion: (nodo, nombre, `data`).
fn composition(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    if !editing(cx) {
        return Ok(Value::UNDEFINED);
    }
    let Some(n) = cx.node_of(rt, call_.arg(0)) else { return Ok(Value::UNDEFINED) };
    let name = arg_str(cx, rt, call_, 1)?;
    let value = arg_str(cx, rt, call_, 2)?;
    let (ev, d) = events::new_trusted_event(cx, rt, "CompositionEvent", &name, true, name == "compositionstart")?;
    events::with_event(cx, d, |e| {
        e.composed = true;
        e.set_str("data", Some(value.as_str().into()));
    });
    let g = rt.global_object();
    cx.slot_set(rt, ev, "view", g)?;
    events::dispatch(cx, rt, Tgt::Node(n), call_.arg(0), ev, d)?;
    Ok(Value::UNDEFINED)
}

/// El `DataTransfer` de solo lectura de un pegado: (texto, html).
fn transfer(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    let make = cx.misc(rt, "clipMake");
    call(cx, rt, make, Value::UNDEFINED, &[call_.arg(0), call_.arg(1), Value::UNDEFINED, Value::boolean(true)])
}

/// `execCommand('copy'|'cut')`: el evento en `target` y, segun lo que hagan sus oyentes, lo que se
/// escribe. Devuelve si lo cancelaron (no se borra nada al cortar).
fn copy(cx: &Cx, rt: &mut Runtime, call_: &CallInfo) -> rsm_js::HostResult {
    if !editing(cx) {
        return boolean(true);
    }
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
