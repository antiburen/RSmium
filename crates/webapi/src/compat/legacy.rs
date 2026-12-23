//! Lo antiguo que Chrome conserva: `webkitURL` y `WebKitMutationObserver`, `styleMedia`,
//! `window.external`, `offscreenBuffering` y `location.ancestorOrigins` con su `DOMStringList`,
//! que es tambien la de IndexedDB. Formas y valores de Chrome 159.

use super::{getter, is_class};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::blank::{as_owner, is_retired};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

/// Las cadenas de una `DOMStringList`, en UTF-16: los nombres de IndexedDB pueden llevar pares
/// sueltos.
struct Strings(Vec<Vec<u16>>);

fn strings<R>(cx: &Cx, d: u64, f: impl FnOnce(&[Vec<u16>]) -> R) -> Option<R> {
    cx.s.borrow().objs.get(d).and_then(|o| o.area::<Strings>()).map(|s| f(&s.0))
}

/// El estado de `this`, que ha de ser una `DOMStringList`.
fn list_of(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<u64> {
    match cx.obj_data(rt, this).filter(|&d| strings(cx, d, |_| ()).is_some()) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn string_list(cx: &Cx, rt: &mut Runtime, items: Vec<Vec<u16>>) -> HostResult {
    let class = cx.c().get("DOMStringList");
    cx.new_obj(rt, class, ObjData::area_new(Strings(items)))
}

fn text(cx: &Cx, rt: &mut Runtime, s: &[u16]) -> HostResult {
    rt.string_utf16(s).map_err(|e| cx.jerr(e))
}

fn brand(cx: &Cx, rt: &mut Runtime, v: Value, class: &str) -> Res<()> {
    if is_class(cx, rt, v, class) { Ok(()) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

/// Clases: `DOMStringList` (ventanas y workers), `StyleMedia` y `External`.
pub(super) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let list = Cls::new(cx, "DOMStringList")
        .indexed(
            |cx, rt, d, i| match strings(cx, d, |s| s.get(i as usize).cloned()).flatten() {
                Some(s) => text(cx, rt, &s).map(Some),
                None => Ok(None),
            },
            |cx, _, d| strings(cx, d, |s| s.len() as u32).unwrap_or(0),
        )
        // Escribir en un indice no hace nada.
        .indexed_setter(|_, _, _, _, _| Ok(true))
        .getter("length", |cx, rt, call| {
            let d = list_of(cx, rt, call.this)?;
            num(strings(cx, d, |s| s.len() as f64).unwrap_or(0.0))
        })
        .method("contains", 1, |cx, rt, call| {
            let d = list_of(cx, rt, call.this)?;
            need(cx, rt, call, 1, "contains")?;
            let s = rt.value_to_utf16(call.arg(0)).map_err(|e| cx.jerr(e))?;
            boolean(strings(cx, d, |l| l.contains(&s)).unwrap_or(false))
        })
        .method("item", 1, |cx, rt, call| {
            let d = list_of(cx, rt, call.this)?;
            need(cx, rt, call, 1, "item")?;
            let i = to_u32(cx, rt, call.arg(0))?;
            match strings(cx, d, |s| s.get(i as usize).cloned()).flatten() {
                Some(s) => text(cx, rt, &s),
                None => Ok(Value::NULL),
            }
        })
        .obj(rt, reg);
    // Se recorre como un array, con su mismo iterador (el de fabrica: aun no ha corrido nada).
    let iterable = rt
        .eval_internal(
            "(p=>{Object.defineProperty(p,Symbol.iterator,{__proto__:null,value:[][Symbol.iterator],writable:true,configurable:true})})",
            "rsm:compat",
        )
        .map_err(|e| cx.jerr(e))?;
    let proto = rt.class_prototype(list);
    call(cx, rt, iterable, Value::UNDEFINED, &[proto])?;
    // IndexedDB hace sus listas con esta.
    let c = cx.clone();
    let make = rt.new_function("", 1, move |rt, call| {
        let items = call.arg(0);
        let n = get(&c, rt, items, "length")?.as_number().unwrap_or(0.0) as u32;
        let mut out = Vec::new();
        for i in 0..n {
            let v = rt.get_index(items, i).map_err(|e| c.jerr(e))?;
            out.push(rt.value_to_utf16(v).map_err(|e| c.jerr(e))?);
        }
        string_list(&c, rt, out)
    });
    cx.set_misc(rt, "stringList", make);

    Cls::new(cx, "StyleMedia")
        .getter("type", |cx, rt, call| {
            brand(cx, rt, call.this, "StyleMedia")?;
            sv(rt, "screen")
        })
        .method("matchMedium", 0, |cx, rt, call| {
            brand(cx, rt, call.this, "StyleMedia")?;
            // Sin argumento es "undefined", como en Chrome.
            let q = arg_str(cx, rt, call, 0)?;
            let matches = cx.host().media_matches(&q);
            boolean(matches)
        })
        .obj(rt, reg);
    // La interfaz no es un global.
    let g = rt.global_object();
    let _ = rt.delete_property(g, "StyleMedia");

    // Sus dos metodos no hacen nada tampoco en Chrome: quedan para las paginas que los llaman.
    let mut external = Cls::new(cx, "External");
    for name in ["AddSearchProvider", "IsSearchProviderInstalled"] {
        external = external.method(name, 0, |cx, rt, call| {
            brand(cx, rt, call.this, "External")?;
            Ok(Value::UNDEFINED)
        });
    }
    external.obj(rt, reg);
    Ok(())
}

/// Los miembros en la ventana y en `Location`.
pub(super) fn install(cx: &Rc<Cx>, rt: &mut Runtime, def: Value) -> Res<()> {
    let g = rt.global_object();
    for (alias, name) in [("webkitURL", "URL"), ("WebKitMutationObserver", "MutationObserver")] {
        let v = get(cx, rt, g, name)?;
        rt.define_property(g, alias, v, false).map_err(|e| cx.jerr(e))?;
    }

    let accessor = rt
        .eval_internal("(d=>(o,n,g,s,e)=>d(o,n,{__proto__:null,get:g,set:s,enumerable:e,configurable:true}))(Object.defineProperty)", "rsm:compat")
        .map_err(|e| cx.jerr(e))?;
    let keep = rt.root(accessor);
    for (name, class) in [("styleMedia", "StyleMedia"), ("external", "External")] {
        let class = cx.c().get(class);
        let v = cx.new_obj(rt, class, ObjData::Plain)?;
        cx.set_misc(rt, name, v);
    }
    cx.set_misc(rt, "offscreenBuffering", Value::TRUE);
    // (nombre, se enumera, [Replaceable]: asignarlo lo sustituye por una propiedad de datos).
    for (name, enumerable, replaceable) in [("styleMedia", true, false), ("external", true, true), ("offscreenBuffering", false, true)] {
        let c = cx.clone();
        let get = rt.new_function(&format!("get {name}"), 0, move |rt, call| {
            window_this(&c, rt, call)?;
            Ok(c.misc(rt, name))
        });
        let set = if replaceable {
            let c = cx.clone();
            rt.new_function(&format!("set {name}"), 1, move |rt, call| {
                window_this(&c, rt, call)?;
                let window = rt.global_object();
                rt.define_property(window, name, call.arg(0), true).map_err(|e| c.jerr(e))?;
                Ok(Value::UNDEFINED)
            })
        } else {
            Value::UNDEFINED
        };
        let k = rt.string(name)?;
        call(cx, rt, accessor, Value::UNDEFINED, &[g, k, get, set, Value::boolean(enumerable)])?;
    }
    drop(keep);

    let location = rt.class_prototype(cx.c().get("Location"));
    getter(cx, rt, def, location, "ancestorOrigins", |cx, rt, this| as_owner(&cx.self_rc(), rt, this, |cx, rt| ancestor_origins(cx, rt, this)))
}

/// `this` es la ventana (o se llamo sin `this`).
fn window_this(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<()> {
    if call.this.is_nullish() || call.this == rt.global_object() { Ok(()) } else { Err(cx.type_error(rt, "Illegal invocation")) }
}

/// Los origenes de quienes contienen al documento, del mas cercano a la pestana, como los dijo el
/// navegador. Siempre la misma lista; la de un documento retirado es una vacia.
fn ancestor_origins(cx: &Cx, rt: &mut Runtime, this: Value) -> HostResult {
    brand(cx, rt, this, "Location")?;
    if is_retired(cx) {
        return string_list(cx, rt, Vec::new());
    }
    let known = cx.slot_get(rt, this, "ancestorOrigins")?;
    if known.is_object() {
        return Ok(known);
    }
    let items = cx.page.borrow().frame.ancestor_origins.iter().map(|o| o.encode_utf16().collect()).collect();
    let list = string_list(cx, rt, items)?;
    cx.slot_set(rt, this, "ancestorOrigins", list)?;
    Ok(list)
}
