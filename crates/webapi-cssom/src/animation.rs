//! Web Animations (`Element.animate()` y compania). La API y el reloj estan en
//! `animations.js`; aqui solo se pasa al integrador lo que hay que pintar.

use rsm_css::values::{AnimationDirection, AnimationFillMode};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_host::host::ScriptAnimation;
use std::rc::Rc;

/// Fotogramas clave por animacion y bytes de declaraciones por fotograma como maximo.
const MAX_KEYFRAMES: u32 = 256;
const MAX_KEYFRAME_TEXT: usize = 64 << 10;

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "RsmAnimHost")
        .static_method("set", 3, set)
        .static_method("frameTime", 0, frame_time)
        .static_method("onFrame", 1, on_frame)
        .static_method("task", 0, task)
        .plain(rt, reg);
    let setup = rt.eval_internal(include_str!("animations.js"), "rsm:animations").map_err(|e| cx.jerr(e))?;
    let natives = rsm_webapi_core::deferred::helpers(cx, rt);
    let bind = rt.call_raw(setup, Value::UNDEFINED, &natives)?;
    cx.set_misc(rt, "animBind", bind);
    Ok(())
}

fn prop(cx: &Cx, rt: &mut Runtime, o: Value, k: &str) -> Res<Value> {
    rt.get_property(o, k).map_err(|e| cx.jerr(e))
}
fn prop_num(cx: &Cx, rt: &mut Runtime, o: Value, k: &str) -> Res<f32> {
    let v = prop(cx, rt, o, k)?;
    Ok(to_num(cx, rt, v)? as f32)
}
fn prop_str(cx: &Cx, rt: &mut Runtime, o: Value, k: &str) -> Res<String> {
    let v = prop(cx, rt, o, k)?;
    Ok(opt_str(cx, rt, v)?.unwrap_or_default())
}

/// Entrega a `animations.js` los globales de la ventana, ya todos puestos y antes de la pagina.
#[doc(hidden)] // interno de rsm-webapi
pub fn bind_globals(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let f = cx.misc(rt, "animBind");
    rt.call_raw(f, Value::UNDEFINED, &[])?;
    Ok(())
}

/// `RsmAnimHost.frameTime()`: instante del fotograma de animacion en curso, o `null` fuera de el.
fn frame_time(cx: &Cx, _: &mut Runtime, _: &CallInfo) -> HostResult {
    Ok(cx.page.borrow().ev.frame_time.map_or(Value::NULL, Value::number))
}

/// `RsmAnimHost.task()`: numero de la tarea en curso.
fn task(_: &Cx, _: &mut Runtime, _: &CallInfo) -> HostResult {
    Ok(Value::number(rsm_webapi_core::eventloop::task_serial() as f64))
}

/// `RsmAnimHost.onFrame(f)`: `f` corre al empezar cada fotograma (ver `Ev::anim_hook`).
fn on_frame(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let f = call.arg(0);
    if rt.type_of(f) == rsm_js::ValueType::Function {
        let r = rt.root(f);
        cx.page.borrow_mut().ev.anim_hook = Some(r);
    }
    UNDEF
}

/// `RsmAnimHost.set(elemento, id, descripcion | null)`, solo para `animations.js`.
fn set(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(node) = cx.node_of(rt, call.arg(0)) else { return UNDEF };
    let id = to_num(cx, rt, call.arg(1))?;
    if id.is_nan() || id < 0.0 {
        return UNDEF;
    }
    let spec = call.arg(2);
    if !spec.is_object() {
        cx.with_host(|h, d| h.script_animation(d, node, id as u64, None));
        return UNDEF;
    }
    let list = prop(cx, rt, spec, "k")?;
    let len = prop_num(cx, rt, list, "length")?.clamp(0.0, MAX_KEYFRAMES as f32) as u32;
    let mut keyframes = Vec::with_capacity(len as usize);
    for i in 0..len {
        let f = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let at = rt.get_index(f, 0).map_err(|e| cx.jerr(e))?;
        let at = to_num(cx, rt, at)? as f32;
        let easing = rt.get_index(f, 1).map_err(|e| cx.jerr(e))?;
        let easing = if easing.is_nullish() { None } else { opt_str(cx, rt, easing)? };
        let css = rt.get_index(f, 2).map_err(|e| cx.jerr(e))?;
        let css = opt_str(cx, rt, css)?.unwrap_or_default();
        if !at.is_finite() || css.len() > MAX_KEYFRAME_TEXT || easing.as_ref().is_some_and(|e| e.len() > 1024) {
            continue;
        }
        keyframes.push((at, easing, css));
    }
    let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
    let anim = ScriptAnimation {
        keyframes,
        duration: finite(prop_num(cx, rt, spec, "d")?),
        delay: finite(prop_num(cx, rt, spec, "de")?),
        iterations: prop_num(cx, rt, spec, "it")?.max(0.0),
        direction: AnimationDirection::from_keyword(&prop_str(cx, rt, spec, "dir")?).unwrap_or(AnimationDirection::Normal),
        fill: AnimationFillMode::from_keyword(&prop_str(cx, rt, spec, "fill")?).unwrap_or(AnimationFillMode::None),
        easing: prop_str(cx, rt, spec, "e")?.chars().take(1024).collect(),
        current_time: finite(prop_num(cx, rt, spec, "t")?),
        rate: finite(prop_num(cx, rt, spec, "r")?),
        paused: {
            let p = prop(cx, rt, spec, "p")?;
            rt.to_boolean(p)
        },
    };
    cx.with_host(|h, d| h.script_animation(d, node, id as u64, Some(&anim)));
    UNDEF
}
