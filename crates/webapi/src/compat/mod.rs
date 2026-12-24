//! Lo que Chrome expone en una pagina y el nucleo no: `performance.memory`, `Notification`, lo
//! que le falta a `window.chrome` (`loadTimes`, `csi`, `app`) y lo antiguo (`legacy`). Todo
//! nativo (`[native code]`) y con los valores de Chrome en un equipo de sobremesa. Solo en
//! ventanas (salvo `DOMStringList`): en un worker las clases se quitan con el resto de lo que no
//! existe alli. Lo que cada cosa revela del usuario esta en
//! `docs/estado/webapi.md`.

mod chrome;
mod legacy;
mod memory;
mod notification;
mod shape;

pub(crate) use notification::{permission_reply, state as notification_state};

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

/// Clases (en el punto del registro general donde se llama al enganche).
pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    memory::register(cx, rt, reg)?;
    notification::register(cx, rt, reg)?;
    legacy::register(cx, rt, reg)?;
    Ok(())
}

/// Instala los atributos en `Navigator`, `Performance` y `window.chrome`, con el realm ya hecho.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime, worker: bool) -> Res<()> {
    if worker {
        crate::originals::install(cx, rt)?;
    } else {
        install_window(cx, rt)?;
    }
    shape::install(cx, rt, worker)?;
    // Lo ultimo, con todo instalado.
    crate::idl::apply(cx, rt)
}

fn install_window(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    // Se captura antes de que corra ningun script de la pagina.
    let def = rt
        .eval_internal("(d=>(o,n,g)=>d(o,n,{__proto__:null,get:g,enumerable:true,configurable:true}))(Object.defineProperty)", "rsm:compat")
        .map_err(|e| cx.jerr(e))?;
    let keep = rt.root(def);
    memory::install(cx, rt, def)?;
    chrome::install(cx, rt)?;
    legacy::install(cx, rt, def)?;
    crate::plugins::install(cx, rt)?;
    crate::clipboard::install(cx, rt)?;
    crate::editing::install(cx, rt)?;
    rsm_webapi_media::texttracks::install(cx, rt)?;
    // Despues de todo lo que sustituye funciones del DOM.
    crate::originals::install(cx, rt)?;
    drop(keep);
    Ok(())
}

/// Accesor de solo lectura `name` en `obj` (`get name`, nativo, enumerable y configurable).
pub(crate) fn getter(
    cx: &Rc<Cx>,
    rt: &mut Runtime,
    def: Value,
    obj: Value,
    name: &str,
    f: impl Fn(&Cx, &mut Runtime, Value) -> rsm_js::HostResult + 'static,
) -> Res<()> {
    let c = cx.clone();
    let g = rt.new_function(&format!("get {name}"), 0, move |rt, call| f(&c, rt, call.this));
    let k = rt.string(name)?;
    call(cx, rt, def, Value::UNDEFINED, &[obj, k, g])?;
    Ok(())
}

/// Metodo nativo `name` (no enumerable) en `obj`.
pub(crate) fn method(
    cx: &Rc<Cx>,
    rt: &mut Runtime,
    obj: Value,
    name: &str,
    arity: u32,
    f: impl Fn(&Cx, &mut Runtime, &rsm_js::CallInfo) -> rsm_js::HostResult + 'static,
) -> Res<()> {
    let c = cx.clone();
    let m = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
    rt.define_property(obj, name, m, false).map_err(|e| cx.jerr(e))
}

/// `v` es un objeto de la clase `class` de este realm (exactamente de esa clase).
pub(crate) fn is_class(cx: &Cx, rt: &Runtime, v: Value, class: &str) -> bool {
    cx.own_data(rt, v).is_some_and(|(c, _)| c == cx.c().get(class))
}

/// Array congelado.
pub(crate) fn frozen_array(cx: &Cx, rt: &mut Runtime, items: &[Value]) -> rsm_js::HostResult {
    let a = array(rt, items)?;
    let f = cx.misc(rt, "freeze");
    call(cx, rt, f, Value::UNDEFINED, &[a])
}
