//! Web Animations (`Element.animate()` y compania). La API y el reloj estan en
//! `animations.js`; aqui solo se pasa al integrador lo que hay que pintar.

use rsm_css::PseudoElement;
use rsm_css::values::{AnimationDirection, AnimationFillMode, CssValue};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_host::host::{CssAnimation, CssControl, ScriptAnimation};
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
        .static_method("computed", 2, computed)
        .static_method("list", 2, css_list)
        .static_method("get", 1, css_get)
        .static_method("eventId", 1, event_id)
        .static_method("frames", 1, css_frames)
        .static_method("control", 7, css_control)
        .static_method("onCss", 1, on_css)
        .static_method("pseudo", 1, pseudo_selector)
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

/// `RsmAnimHost.computed(elemento, propiedad)`: el valor computado, sin resolver contra la caja
/// como hace `getComputedStyle`; es lo que escribe `commitStyles`.
fn computed(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(node) = cx.node_of(rt, call.arg(0)) else { return UNDEF };
    let name = opt_str(cx, rt, call.arg(1))?.unwrap_or_default();
    let value = cx.with_host(|h, d| h.computed_style(d, node, None)).map(|s| s.resolved_value(&name)).unwrap_or_default();
    sv(rt, &value)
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

/// El pseudoelemento que nombra un `pseudoElement`; los antiguos valen tambien con un solo `:`.
fn pseudo_of(text: &str) -> Option<PseudoElement> {
    let (name, short) = match text.strip_prefix("::") {
        Some(name) => (name, false),
        None => (text.strip_prefix(':')?, true),
    };
    let p = PseudoElement::from_name(name)?;
    let old = matches!(p, PseudoElement::Before | PseudoElement::After | PseudoElement::FirstLine | PseudoElement::FirstLetter);
    (p != PseudoElement::Unknown && (!short || old)).then_some(p)
}

/// `RsmAnimHost.pseudo(texto)`: el `pseudoElement` normalizado, o `null` si no lo es.
fn pseudo_selector(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let text = to_str(cx, rt, call.arg(0))?;
    match pseudo_of(&text) {
        Some(p) => Ok(rt.string(&format!("::{}", p.name()))?),
        None => Ok(Value::NULL),
    }
}

fn number(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<f32> {
    let n = to_num(cx, rt, v)? as f32;
    Ok(if n.is_nan() { 0.0 } else { n })
}

/// Los campos de una transicion o animacion, en el orden en que los lee `animations.js`. Los
/// tiempos, en ms.
fn record(cx: &Cx, rt: &mut Runtime, a: &CssAnimation) -> Res<Value> {
    let ms = |s: f32| Value::number(f64::from(s) * 1000.0);
    let items = [
        Value::number(a.id as f64),
        cx.wrap(rt, a.node)?,
        match a.pseudo {
            Some(p) => rt.string(&format!("::{}", p.name()))?,
            None => Value::NULL,
        },
        Value::boolean(a.transition),
        rt.string(&a.name)?,
        ms(a.time),
        Value::boolean(a.paused),
        Value::number(f64::from(a.rate)),
        Value::number(f64::from(a.rev)),
        ms(a.delay),
        ms(a.duration),
        Value::number(f64::from(a.count)),
        rt.string(&a.direction.to_css())?,
        rt.string(&a.fill.to_css())?,
        rt.string(&a.easing.to_css())?,
        Value::boolean(a.finished),
        Value::boolean(a.cancelled),
        Value::boolean(a.removed),
    ];
    array(rt, &items)
}

/// `RsmAnimHost.list(elemento | null, subtree)`.
fn css_list(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let target = cx.node_of(rt, call.arg(0));
    if target.is_none() && !call.arg(0).is_nullish() {
        return array(rt, &[]);
    }
    let subtree = rt.to_boolean(call.arg(1));
    let list = cx.with_host(|h, d| h.css_animations(d, target, subtree));
    let mut out = Vec::with_capacity(list.len());
    for a in &list {
        out.push(record(cx, rt, a)?);
    }
    array(rt, &out)
}

/// `RsmAnimHost.get(id)`: como esta ahora, o `null` si ya no existe.
fn css_get(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_num(cx, rt, call.arg(0))? as u64;
    match cx.with_host(|h, d| h.css_animation(d, id)) {
        Some(a) => Ok(record(cx, rt, &a)?),
        None => Ok(Value::NULL),
    }
}

/// `RsmAnimHost.eventId(evento)`: la animacion de la que avisa un evento del motor, o 0.
fn event_id(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let v = cx.slot_get(rt, call.arg(0), "animationId")?;
    Ok(if v.is_undefined() { Value::number(0.0) } else { v })
}

/// `RsmAnimHost.frames(id)`: `[posicion, curva, [[propiedad, valor]...], composicion]` por
/// fotograma.
fn css_frames(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_num(cx, rt, call.arg(0))? as u64;
    let frames = cx.with_host(|h, d| h.css_keyframes(d, id));
    let mut out = Vec::with_capacity(frames.len());
    for f in frames {
        let mut values = Vec::with_capacity(f.values.len());
        for (name, value) in &f.values {
            let pair = [rt.string(name)?, rt.string(value)?];
            values.push(array(rt, &pair)?);
        }
        let composite = f.composite.map_or_else(|| "auto".to_string(), |c| c.to_css());
        let item = [Value::number(f64::from(f.offset)), rt.string(&f.easing.to_css())?, array(rt, &values)?, rt.string(&composite)?];
        out.push(array(rt, &item)?);
    }
    array(rt, &out)
}

/// `RsmAnimHost.control(id, orden, ...)`. Devuelve la revision, o `null` si ya no existe.
fn css_control(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = to_num(cx, rt, call.arg(0))? as u64;
    let what = to_str(cx, rt, call.arg(1))?;
    let control = match &*what {
        "cancel" => CssControl::Cancel,
        "detach" => CssControl::Detach,
        "playback" => CssControl::Playback {
            time: number(cx, rt, call.arg(2))? / 1000.0,
            rate: number(cx, rt, call.arg(3))?,
            paused: rt.to_boolean(call.arg(4)),
            own: rt.to_boolean(call.arg(5)),
        },
        _ => {
            // `null` es que el script no lo dio.
            let given = |cx: &Cx, rt: &mut Runtime, i: usize| -> Res<Option<f32>> {
                if call.arg(i).is_nullish() { Ok(None) } else { number(cx, rt, call.arg(i)).map(Some) }
            };
            let direction = opt_str(cx, rt, call.arg(5))?;
            let fill = opt_str(cx, rt, call.arg(6))?;
            CssControl::Timing {
                delay: given(cx, rt, 2)?.map(|v| v / 1000.0),
                duration: given(cx, rt, 3)?.map(|v| v / 1000.0),
                count: given(cx, rt, 4)?,
                direction: direction.and_then(|d| AnimationDirection::from_keyword(&d)),
                fill: fill.and_then(|f| AnimationFillMode::from_keyword(&f)),
            }
        }
    };
    Ok(cx.with_host(|h, d| h.css_control(d, id, control)).map_or(Value::NULL, |rev| Value::number(f64::from(rev))))
}

/// `RsmAnimHost.onCss(f)`: ver `Ev::css_anim_hook`.
fn on_css(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let f = call.arg(0);
    if rt.type_of(f) == rsm_js::ValueType::Function {
        let r = rt.root(f);
        cx.page.borrow_mut().ev.css_anim_hook = Some(r);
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
    let pseudo = prop_str(cx, rt, spec, "pe")?;
    let anim = ScriptAnimation {
        pseudo: pseudo_of(&pseudo),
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
