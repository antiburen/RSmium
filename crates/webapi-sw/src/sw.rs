//! Enlace de `sw.js` con el navegador. La API esta en JavaScript y se instala la primera vez que
//! se toca (en una ventana, solo en contexto seguro y si el integrador ofrece service workers) o
//! al arrancar el hilo de un service worker. Este modulo le da lo que no puede hacer solo: mandar
//! y recibir mensajes de [`rsm_sw::op`], resolver URL, aplicar la CSP y lanzar eventos de
//! confianza.

use crate::bind::*;
use crate::cx::{Cx, Res};
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_js::{Runtime, Value, ValueType};
use rsm_sw::op;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

/// Nombres globales que instalan la API la primera vez que se leen.
const NAMES: &[&str] = &["ServiceWorker", "ServiceWorkerContainer", "ServiceWorkerRegistration"];
/// Profundidad de las listas que manda `sw.js`.
const MAX_DEPTH: u32 = 4;

/// Estado de un contexto.
#[derive(Default)]
struct State {
    installed: Cell<bool>,
    stream: RefCell<Stream>,
    /// El navegador mando algo ilegible: se deja de escuchar.
    broken: Cell<bool>,
}

fn state(cx: &Cx) -> &State {
    cx.sw.get_or_init(|| Box::new(State::default())).downcast_ref::<State>().expect("estado de service workers")
}

/// `navigator.serviceWorker` y sus interfaces en una ventana de contexto seguro, si el integrador
/// los ofrece.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if !crate::page::secure_context(cx) || !cx.host().service_workers() {
        return Ok(());
    }
    let c = cx.clone();
    let inst = rt.new_function("", 0, move |rt, _| {
        ensure(&c, rt, Value::UNDEFINED)?;
        Ok(Value::UNDEFINED)
    });
    let boot = rt
        .eval(
            "(function (install, names) { 'use strict'; const g = globalThis, dp = Object.defineProperty, read = Reflect.get, p = Object.getPrototypeOf(g); if (p === null || p === Object.prototype) return;\
             for (let i = 0; i < names.length; i++) { const n = names[i];\
               dp(p, n, { get() { install(); return g[n]; }, set(v) { dp(g, n, { __proto__: null, value: v, writable: true, configurable: true }); }, configurable: true }); }\
             const nav = g.navigator, np = nav !== null && typeof nav === 'object' ? Object.getPrototypeOf(nav) : null;\
             if (np !== null) dp(np, 'serviceWorker', Object.getOwnPropertyDescriptor({ get serviceWorker() { install(); return read(np, 'serviceWorker', this); } }, 'serviceWorker')); })",
            "rsm:sw-boot",
        )
        .map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>().map_err(|e| cx.jerr(e))?;
    let arr = rt.array(&names).map_err(|e| cx.jerr(e))?;
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    Ok(())
}

/// El hilo de un service worker: su global y su primer mensaje (`START`), antes de su script.
#[doc(hidden)] // interno de rsm-webapi
pub fn scope(cx: &Rc<Cx>, rt: &mut Runtime, start: &[u8]) -> Res<()> {
    let Some(first) = Stream::default().push(start).ok().and_then(|l| l.into_iter().next()) else { return Ok(()) };
    let v = to_js(cx, rt, &first)?;
    let keep = rt.root(v);
    let out = ensure(cx, rt, v);
    drop(keep);
    out
}

/// El hilo de un service worker ya ejecuto su script principal.
#[doc(hidden)] // interno de rsm-webapi
pub fn evaluated(cx: &Cx, ok: bool) {
    send(cx, 0, &Item::List(vec![Item::Num(f64::from(op::EVALUATED)), Item::Bool(ok)]));
}

/// El hilo `ctx` de un service worker de esta ventana termino por su cuenta.
#[doc(hidden)] // interno de rsm-webapi
pub fn exited(cx: &Cx, ctx: u32) {
    send(cx, ctx, &Item::List(vec![Item::Num(f64::from(op::EXITED))]));
}

fn send(cx: &Cx, ctx: u32, it: &Item) {
    let mut bytes = Vec::new();
    frame(it, &mut bytes);
    cx.host().sw_send(ctx, bytes);
}

/// Mensajes del navegador para este contexto: cada uno en su tarea, en orden.
#[doc(hidden)] // interno de rsm-webapi
pub fn receive(cx: &Cx, _rt: &mut Runtime, data: &[u8]) -> Res<()> {
    let s = state(cx);
    if !s.installed.get() || s.broken.get() {
        return Ok(());
    }
    let items = s.stream.borrow_mut().push(data);
    let Ok(items) = items else {
        s.broken.set(true);
        return Ok(());
    };
    for it in items {
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let f = cx.misc(rt, "swReceive");
                if f.is_undefined() {
                    return Ok(());
                }
                let v = to_js(cx, rt, &it)?;
                let keep = rt.root(v);
                let out = call(cx, rt, f, Value::UNDEFINED, &[v]);
                drop(keep);
                out.map(|_| ())
            }),
        );
    }
    Ok(())
}

type Native = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>>;

/// Evalua `sw.js` y le da las primitivas; `start`, el primer mensaje del hilo de un service
/// worker (`undefined` en una ventana).
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime, start: Value) -> Res<()> {
    if state(cx).installed.replace(true) {
        return Ok(());
    }
    let init = rt.eval(include_str!("sw.js"), "rsm:sw").map_err(|e| cx.jerr(e))?;
    let keep_init = rt.root(init);
    let n = rt.object();
    let keep = rt.root(n);
    let fns: Vec<(&str, u32, Native)> = vec![
        (
            "send",
            1,
            Box::new(|cx, rt, call| {
                let it = from_js(cx, rt, call.arg(0), 0)?;
                if op::check(&it).is_err() {
                    return Err(cx.type_error(rt, "Failed to send a service worker message: invalid or too large."));
                }
                send(cx, 0, &it);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "resolve",
            1,
            Box::new(|cx, rt, call| {
                let s = rt.value_to_string(call.arg(0)).map_err(|e| cx.jerr(e))?;
                match crate::page::resolve(cx, &s) {
                    Some(u) => Ok(rt.string(u.as_str()).map_err(|e| cx.jerr(e))?),
                    None => Ok(Value::NULL),
                }
            }),
        ),
        (
            "allowed",
            0,
            // Un marco con `sandbox` sin `allow-same-origin` (origen opaco) no tiene service
            // workers.
            Box::new(|cx, _, _| Ok(Value::boolean(!cx.page.borrow().origin().is_opaque()))),
        ),
        (
            "workerAllowed",
            1,
            Box::new(|cx, rt, call| {
                let s = rt.value_to_string(call.arg(0)).map_err(|e| cx.jerr(e))?;
                let Some(url) = crate::page::resolve(cx, &s) else { return Ok(Value::FALSE) };
                let doc = crate::page::policy_url(cx);
                Ok(Value::boolean(rsm_webapi_core::csp::check(cx, "worker-src", url.as_str(), |p| p.allows_worker(&url, &doc))))
            }),
        ),
        ("react", 3, Box::new(|cx, rt, call| rt.react(call.arg(0), call.arg(1), call.arg(2)).map_err(|e| cx.jerr(e)))),
        (
            "fire",
            2,
            Box::new(|cx, rt, call| {
                let (target, event) = (call.arg(0), call.arg(1));
                let Some(d) = cx.obj_data(rt, event) else { return Err(cx.type_error(rt, "Illegal invocation")) };
                crate::events::with_event(cx, d, |e| e.trusted = true);
                let t = crate::events::target_of(cx, rt, target)?;
                crate::events::dispatch(cx, rt, t, target, event, d)?;
                Ok(Value::UNDEFINED)
            }),
        ),
    ];
    for (name, arity, f) in fns {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rt.define_property(n, name, v, false).map_err(|e| cx.jerr(e))?;
    }
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals, start])?;
    let receive = get(cx, rt, api, "receive")?;
    cx.set_misc(rt, "swReceive", receive);
    drop((keep, keep_init));
    Ok(())
}

/// Un elemento del navegador como valor de JavaScript.
fn to_js(cx: &Cx, rt: &mut Runtime, it: &Item) -> Res<Value> {
    Ok(match it {
        Item::Null => Value::NULL,
        Item::Bool(b) => Value::boolean(*b),
        Item::Num(x) => Value::number(*x),
        Item::Date(x) => Value::number(*x),
        Item::Str(s) => rt.string_utf16(s).map_err(|e| cx.jerr(e))?,
        Item::Bytes(b) => rt.array_buffer(b).map_err(|e| cx.jerr(e))?,
        Item::List(l) => {
            let mut vals = Vec::with_capacity(l.len());
            let mut keep = Vec::with_capacity(l.len());
            for x in l {
                let v = to_js(cx, rt, x)?;
                keep.push(rt.root(v));
                vals.push(v);
            }
            let a = rt.array(&vals).map_err(|e| cx.jerr(e))?;
            drop(keep);
            a
        }
        Item::Undef => Value::UNDEFINED,
    })
}

/// Lo que manda `sw.js` (cadenas, numeros, booleanos, `null`, `undefined` y listas).
fn from_js(cx: &Cx, rt: &mut Runtime, v: Value, depth: u32) -> Res<Item> {
    Ok(match rt.type_of(v) {
        ValueType::Undefined => Item::Undef,
        ValueType::Null => Item::Null,
        ValueType::Boolean => Item::Bool(rt.to_boolean(v)),
        ValueType::Number => Item::Num(v.as_number().unwrap_or(f64::NAN)),
        ValueType::String => Item::Str(rt.value_to_utf16(v).map_err(|e| cx.jerr(e))?),
        ValueType::Object if depth < MAX_DEPTH && rt.is_array_value(v) => {
            let len = get(cx, rt, v, "length")?.as_number().unwrap_or(0.0).clamp(0.0, 16.0) as u32;
            let mut l = Vec::new();
            for i in 0..len {
                let x = rt.get_index(v, i).map_err(|e| cx.jerr(e))?;
                l.push(from_js(cx, rt, x, depth + 1)?);
            }
            Item::List(l)
        }
        _ => return Err(cx.type_error(rt, "Illegal invocation")),
    })
}
