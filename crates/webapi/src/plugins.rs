//! `navigator.plugins` y `navigator.mimeTypes` (HTML, «PDF viewing support»).
//!
//! Con el visor de PDF activado, las listas son las fijas que define HTML: cinco
//! `Plugin` con los mismos dos `MimeType` (`application/pdf` y `text/pdf`), iguales en todos los
//! navegadores para no dar huella. Sin visor (el usuario descarga los PDF), las dos listas
//! estan vacias y `navigator.pdfViewerEnabled` es `false`. Los objetos son siempre los mismos
//! en una ventana. Vive fuera del nucleo: el nucleo lo registra por `areas`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Nombres de los plugins, en el orden de HTML.
pub const PLUGIN_NAMES: [&str; 5] = ["PDF Viewer", "Chrome PDF Viewer", "Chromium PDF Viewer", "Microsoft Edge PDF Viewer", "WebKit built-in PDF"];
/// Tipos que anuncia el visor, en el orden de HTML.
pub const MIME_TYPES: [&str; 2] = ["application/pdf", "text/pdf"];
const DESCRIPTION: &str = "Portable Document Format";
const FILENAME: &str = "internal-pdf-viewer";
const SUFFIXES: &str = "pdf";

/// Si la ventana anuncia el visor de PDF.
pub fn enabled(cx: &Cx) -> bool {
    cx.page.borrow().pdf_viewer
}

/// Objetos `Plugin` y `MimeType` de la ventana, creados la primera vez; vacios sin visor.
fn objects(cx: &Cx, rt: &mut Runtime) -> Res<(Vec<Value>, Vec<Value>)> {
    if !enabled(cx) {
        return Ok((Vec::new(), Vec::new()));
    }
    let g = rt.global_object();
    let mut plugins = Vec::with_capacity(PLUGIN_NAMES.len());
    let mut mimes = Vec::with_capacity(MIME_TYPES.len());
    for (list, class, n, prefix) in [(&mut plugins, "Plugin", PLUGIN_NAMES.len(), "pdfPlugin"), (&mut mimes, "MimeType", MIME_TYPES.len(), "pdfMimeType")] {
        for i in 0..n {
            let key = format!("{prefix}{i}");
            let mut v = cx.slot_get(rt, g, &key)?;
            if !v.is_object() {
                let c = cx.c().get(class);
                v = cx.new_obj(rt, c, ObjData::Plain)?;
                cx.slot_set(rt, g, &key, v)?;
            }
            list.push(v);
        }
    }
    Ok((plugins, mimes))
}

fn plugins(cx: &Cx, rt: &mut Runtime) -> Res<Vec<Value>> {
    Ok(objects(cx, rt)?.0)
}

fn mime_types(cx: &Cx, rt: &mut Runtime) -> Res<Vec<Value>> {
    Ok(objects(cx, rt)?.1)
}

/// Posicion de `this` en `list` (el `Plugin` o `MimeType` sobre el que se llama).
fn position(rt: &mut Runtime, list: &[Value], this: Value) -> Option<usize> {
    list.iter().position(|v| rt.strict_equals(*v, this))
}

fn nth(list: &[Value], i: f64) -> Value {
    if i >= 0.0 && i < list.len() as f64 { list[i as usize] } else { Value::NULL }
}

/// `item(index)`: `unsigned long`, null fuera de rango.
fn item(cx: &Cx, rt: &mut Runtime, call: &CallInfo, list: &[Value]) -> HostResult {
    need(cx, rt, call, 1, "item")?;
    let i = to_u32(cx, rt, call.arg(0))?;
    Ok(nth(list, f64::from(i)))
}

/// `namedItem(name)`: el elemento cuyo nombre (o tipo) es `name`, o null.
fn named(cx: &Cx, rt: &mut Runtime, call: &CallInfo, list: &[Value], names: &[&str]) -> HostResult {
    need(cx, rt, call, 1, "namedItem")?;
    let n = arg_str(cx, rt, call, 0)?;
    Ok(names.iter().position(|x| *x == n).map_or(Value::NULL, |i| nth(list, i as f64)))
}

fn by_name(cx: &Cx, rt: &mut Runtime, name: &str, mimes: bool) -> Result<Option<Value>, Value> {
    let (p, m) = objects(cx, rt)?;
    let (list, names): (&[Value], &[&str]) = if mimes { (&m, &MIME_TYPES) } else { (&p, &PLUGIN_NAMES) };
    Ok(names.iter().position(|x| *x == name).and_then(|i| list.get(i).copied()))
}

/// Las tres listas son iterables: con propiedades indexadas y `length`, WebIDL les da el iterador
/// de `Array.prototype`.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    rt.eval_internal(
        "(() => { const v = Array.prototype.values; for (const C of [PluginArray, MimeTypeArray, Plugin]) Object.defineProperty(C.prototype, Symbol.iterator, { value: v, writable: true, configurable: true }); })()",
        "rsm:plugins",
    )
    .map_err(|e| cx.jerr(e))?;
    Ok(())
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "PluginArray")
        .getter("length", |cx, rt, _| num(plugins(cx, rt)?.len() as f64))
        .method("item", 1, |cx, rt, call| {
            let l = plugins(cx, rt)?;
            item(cx, rt, call, &l)
        })
        .method("namedItem", 1, |cx, rt, call| {
            let l = plugins(cx, rt)?;
            named(cx, rt, call, &l, &PLUGIN_NAMES)
        })
        .method("refresh", 0, |_, _, _| UNDEF)
        .indexed(|cx, rt, _, i| Ok(plugins(cx, rt)?.get(i as usize).copied()), |cx, _, _| if enabled(cx) { PLUGIN_NAMES.len() as u32 } else { 0 })
        .named_getter(|cx, rt, _, name| by_name(cx, rt, name, false))
        .obj(rt, reg);
    Cls::new(cx, "MimeTypeArray")
        .getter("length", |cx, rt, _| num(mime_types(cx, rt)?.len() as f64))
        .method("item", 1, |cx, rt, call| {
            let l = mime_types(cx, rt)?;
            item(cx, rt, call, &l)
        })
        .method("namedItem", 1, |cx, rt, call| {
            let l = mime_types(cx, rt)?;
            named(cx, rt, call, &l, &MIME_TYPES)
        })
        .indexed(|cx, rt, _, i| Ok(mime_types(cx, rt)?.get(i as usize).copied()), |cx, _, _| if enabled(cx) { MIME_TYPES.len() as u32 } else { 0 })
        .named_getter(|cx, rt, _, name| by_name(cx, rt, name, true))
        .obj(rt, reg);
    // Cada `Plugin` contiene los dos `MimeType` del visor.
    Cls::new(cx, "Plugin")
        .getter("name", |cx, rt, call| {
            let l = plugins(cx, rt)?;
            match position(rt, &l, call.this) {
                Some(i) => sv(rt, PLUGIN_NAMES[i]),
                None => Err(cx.type_error(rt, "Illegal invocation")),
            }
        })
        .getter("description", |_, rt, _| sv(rt, DESCRIPTION))
        .getter("filename", |_, rt, _| sv(rt, FILENAME))
        .getter("length", |cx, rt, _| num(mime_types(cx, rt)?.len() as f64))
        .method("item", 1, |cx, rt, call| {
            let l = mime_types(cx, rt)?;
            item(cx, rt, call, &l)
        })
        .method("namedItem", 1, |cx, rt, call| {
            let l = mime_types(cx, rt)?;
            named(cx, rt, call, &l, &MIME_TYPES)
        })
        .indexed(|cx, rt, _, i| Ok(mime_types(cx, rt)?.get(i as usize).copied()), |cx, _, _| if enabled(cx) { MIME_TYPES.len() as u32 } else { 0 })
        .named_getter(|cx, rt, _, name| by_name(cx, rt, name, true))
        .obj(rt, reg);
    Cls::new(cx, "MimeType")
        .getter("type", |cx, rt, call| {
            let l = mime_types(cx, rt)?;
            match position(rt, &l, call.this) {
                Some(i) => sv(rt, MIME_TYPES[i]),
                None => Err(cx.type_error(rt, "Illegal invocation")),
            }
        })
        .getter("description", |_, rt, _| sv(rt, DESCRIPTION))
        .getter("suffixes", |_, rt, _| sv(rt, SUFFIXES))
        // El primer plugin, «PDF Viewer».
        .getter("enabledPlugin", |cx, rt, _| Ok(plugins(cx, rt)?.first().copied().unwrap_or(Value::NULL)))
        .obj(rt, reg);
    Ok(())
}
