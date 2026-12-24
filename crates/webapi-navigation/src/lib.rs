//! El historial del documento (`history`, fragmentos, `navigate`) y la Navigation API
//! (`navigation`, `intercept()`) sobre el. La logica de la API esta en `navigation.js`, que se
//! evalua al primer uso; aqui, lo que solo puede hacer el anfitrion.
//!
//! Interno de rsm-webapi.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::arg_str;
use rsm_webapi_core::events;
use rsm_webapi_core::{HistoryCommand, HistoryScroll, NavigationRequest, bind, cx, page};
use std::rc::Rc;

#[doc(hidden)]
pub mod document;
#[doc(hidden)]
pub mod history;
mod location;

use history::{Announce, Commit, NavKind, Outcome};

/// Interfaces globales del area.
const CLASSES: &[&str] = &[
    "NavigateEvent",
    "Navigation",
    "NavigationActivation",
    "NavigationCurrentEntryChangeEvent",
    "NavigationDestination",
    "NavigationHistoryEntry",
    "NavigationPrecommitController",
    "NavigationTransition",
];

/// Primitivas que usa `navigation.js`, tomadas antes de que corra la pagina.
const VALUES: &[(&str, &str)] = &[
    ("Promise", "Promise"),
    ("TypeError", "TypeError"),
    ("DOMException", "DOMException"),
    ("Map", "Map"),
    ("mapGet", "Map.prototype.get"),
    ("mapSet", "Map.prototype.set"),
    ("mapDelete", "Map.prototype.delete"),
    ("WeakMap", "WeakMap"),
    ("wmGet", "WeakMap.prototype.get"),
    ("wmSet", "WeakMap.prototype.set"),
    ("defineProperty", "Object.defineProperty"),
    ("gopd", "Object.getOwnPropertyDescriptor"),
    ("ownKeys", "Reflect.ownKeys"),
    ("apply", "Reflect.apply"),
    ("construct", "Reflect.construct"),
    ("setPrototypeOf", "Object.setPrototypeOf"),
    ("toStringTag", "Symbol.toStringTag"),
    ("EventTarget", "EventTarget"),
    ("Event", "Event"),
    ("listen", "EventTarget.prototype.addEventListener"),
    ("preventDefault", "Event.prototype.preventDefault"),
    ("AbortController", "AbortController"),
    ("abort", "AbortController.prototype.abort"),
    ("FormData", "FormData"),
    ("append", "FormData.prototype.append"),
];

/// Accesores globales que cargan el modulo al primer uso. `navigation` es `[Replaceable]`.
const BOOT: &str = r#"(function (load, names) {
'use strict';
const g = globalThis, dp = Object.defineProperty;
for (let i = 0; i < names.length; i++) {
  const n = names[i];
  dp(g, n, { get() { return load().classes[n]; }, set(value) { dp(g, n, { __proto__: null, value, writable: true, enumerable: false, configurable: true }); }, enumerable: false, configurable: true });
}
const d = { get navigation() { return load().navigation; }, set navigation(value) { dp(g, 'navigation', { __proto__: null, value, writable: true, enumerable: true, configurable: true }); } };
dp(g, 'navigation', Object.getOwnPropertyDescriptor(d, 'navigation'));
})"#;

fn path(cx: &cx::Cx, rt: &mut Runtime, path: &str) -> cx::Res<Value> {
    let mut v = rt.global_object();
    for part in path.split('.') {
        v = bind::get(cx, rt, v, part)?;
    }
    Ok(v)
}

/// Pone `navigation` y sus interfaces en una ventana.
pub fn install(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<()> {
    let intrinsics = rt.object();
    let keep = rt.root(intrinsics);
    for (name, from) in VALUES {
        let v = path(cx, rt, from)?;
        bind::define(cx, rt, intrinsics, name, v)?;
    }
    let gopd = path(cx, rt, "Object.getOwnPropertyDescriptor")?;
    for (name, from, property) in [("ctlSignal", "AbortController.prototype", "signal"), ("defaultPrevented", "Event.prototype", "defaultPrevented")] {
        let object = path(cx, rt, from)?;
        let property = rt.string(property).map_err(|e| cx.jerr(e))?;
        let descriptor = bind::call(cx, rt, gopd, Value::UNDEFINED, &[object, property])?;
        let getter = bind::get(cx, rt, descriptor, "get")?;
        bind::define(cx, rt, intrinsics, name, getter)?;
    }
    cx.set_misc(rt, "navigationIntrinsics", intrinsics);
    drop(keep);
    let c = cx.clone();
    let loader = rt.new_function("", 0, move |rt, _| load(&c, rt));
    let boot = rt.eval_internal(BOOT, "rsm:navigation-boot").map_err(|e| cx.jerr(e))?;
    let names = CLASSES.iter().map(|n| rt.string(n)).collect::<Result<Vec<_>, _>>().map_err(|e| cx.jerr(e))?;
    let names = rt.array(&names).map_err(|e| cx.jerr(e))?;
    bind::call(cx, rt, boot, Value::UNDEFINED, &[loader, names])?;
    Ok(())
}

/// Evalua `navigation.js` la primera vez que hace falta.
fn load(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<Value> {
    let loaded = cx.misc(rt, "navigationModule");
    if !loaded.is_undefined() {
        return Ok(loaded);
    }
    history::ensure(cx);
    let native = natives(cx, rt)?;
    let factory = rt.eval_internal(include_str!("navigation.js"), "rsm:navigation").map_err(|e| cx.jerr(e))?;
    let intrinsics = cx.misc(rt, "navigationIntrinsics");
    let module = bind::call(cx, rt, factory, Value::UNDEFINED, &[native, intrinsics])?;
    cx.set_misc(rt, "navigationModule", module);
    Ok(module)
}

/// El enganche del modulo, si ya se cargo (si no, nadie escucha nada).
fn hook(cx: &cx::Cx, rt: &mut Runtime, name: &str) -> cx::Res<Option<(Value, Value)>> {
    let module = cx.misc(rt, "navigationModule");
    if module.is_undefined() {
        return Ok(None);
    }
    Ok(Some((module, bind::get(cx, rt, module, name)?)))
}

fn number(v: u64) -> Value {
    Value::number(v as f64)
}

fn kind_number(kind: NavKind) -> Value {
    number(match kind {
        NavKind::Push => 0,
        NavKind::Replace => 1,
        NavKind::Reload => 2,
        NavKind::Traverse => 3,
    })
}

/// `navigate` de una navegacion del documento o del motor.
fn announce(cx: &cx::Cx, rt: &mut Runtime, a: &Announce) -> cx::Res<Outcome> {
    let Some((module, f)) = hook(cx, rt, "announce")? else { return Ok(Outcome::Proceed) };
    let url = rt.string(a.url).map_err(|e| cx.jerr(e))?;
    let keep_url = rt.root(url);
    let key = rt.string(a.destination.as_ref().map_or("", |e| &e.key)).map_err(|e| cx.jerr(e))?;
    let keep_key = rt.root(key);
    let state = buffer_or_undefined(cx, rt, a.state)?;
    let keep_state = rt.root(state);
    let source = match a.source {
        Some(n) => cx.wrap(rt, n)?,
        None => Value::NULL,
    };
    let keep_source = rt.root(source);
    let form = match a.form {
        Some(pairs) => {
            let out = rt.array(&[]).map_err(|e| cx.jerr(e))?;
            let keep = rt.root(out);
            for (i, (name, value)) in pairs.iter().enumerate() {
                let name = rt.string(name).map_err(|e| cx.jerr(e))?;
                let value = rt.string(value).map_err(|e| cx.jerr(e))?;
                let pair = rt.array(&[name, value]).map_err(|e| cx.jerr(e))?;
                put(cx, rt, out, i, pair)?;
            }
            drop(keep);
            out
        }
        None => Value::NULL,
    };
    let keep_form = rt.root(form);
    let keep_value = rt.root(a.held.value);
    let bytes = buffer_or_undefined(cx, rt, a.held.bytes)?;
    let keep_bytes = rt.root(bytes);
    let args = [
        kind_number(a.kind),
        url,
        Value::boolean(a.same_document),
        Value::boolean(a.hash_change),
        Value::boolean(a.user_initiated),
        Value::boolean(a.cancelable),
        Value::boolean(a.can_intercept),
        key,
        state,
        source,
        form,
        number(u64::from(a.held.index)),
        Value::boolean(a.held.popstate),
        a.held.value,
        bytes,
    ];
    let r = bind::call(cx, rt, f, module, &args)?;
    drop((keep_url, keep_key, keep_state, keep_source, keep_form, keep_value, keep_bytes));
    Ok(match r.as_number().unwrap_or(0.0) as u32 {
        1 => Outcome::Cancel,
        2 => Outcome::Intercept,
        3 => Outcome::Deferred,
        _ => Outcome::Proceed,
    })
}

/// `window.stop()`: sin la interfaz instalada no hay nada en curso.
fn stop(cx: &cx::Cx, rt: &mut Runtime) -> cx::Res<()> {
    let Some((module, f)) = hook(cx, rt, "stop")? else { return Ok(()) };
    bind::call(cx, rt, f, module, &[])?;
    Ok(())
}

/// La entrada actual cambio: `currententrychange`, `dispose` y lo interceptado.
/// Devuelve si el cambio es el de una navegacion interceptada.
fn changed(cx: &cx::Cx, rt: &mut Runtime, kind: NavKind) -> cx::Res<bool> {
    let Some((module, f)) = hook(cx, rt, "changed")? else { return Ok(false) };
    Ok(bind::call(cx, rt, f, module, &[kind_number(kind)])? == Value::TRUE)
}

fn buffer_or_undefined(cx: &cx::Cx, rt: &mut Runtime, bytes: &[u8]) -> cx::Res<Value> {
    if bytes.is_empty() {
        return Ok(Value::UNDEFINED);
    }
    rt.array_buffer(bytes).map_err(|e| cx.jerr(e))
}

/// Los bytes de un estado serializado que viene del modulo (`undefined`: ninguno).
fn state_bytes(rt: &Runtime, v: Value) -> Vec<u8> {
    if v.is_undefined() { Vec::new() } else { rt.buffer_bytes(v).map(<[u8]>::to_vec).unwrap_or_default() }
}

/// Origen opaco o `about:blank` inicial: la Navigation API no ve entradas.
fn disabled(cx: &cx::Cx) -> bool {
    let p = cx.page.borrow();
    p.origin().is_opaque() || p.url.as_str() == "about:blank"
}

/// Pone un elemento de un array para el modulo definiendolo, no asignandolo (un setter que la
/// pagina ponga en `Array.prototype` no lo recibe).
fn put(cx: &cx::Cx, rt: &mut Runtime, array: Value, index: usize, value: Value) -> cx::Res<()> {
    bind::define(cx, rt, array, &index.to_string(), value)
}

/// Una entrada como la recibe el modulo: clave, identificador, URL, mismo documento y estado.
fn entry_array(cx: &cx::Cx, rt: &mut Runtime, e: &history::HistoryEntry) -> cx::Res<Value> {
    let out = rt.array(&[]).map_err(|e| cx.jerr(e))?;
    let keep = rt.root(out);
    for (i, s) in [&e.key, &e.id, &e.url].into_iter().enumerate() {
        let v = rt.string(s).map_err(|e| cx.jerr(e))?;
        put(cx, rt, out, i, v)?;
    }
    put(cx, rt, out, 3, Value::boolean(e.same_document))?;
    let state = buffer_or_undefined(cx, rt, &e.state)?;
    put(cx, rt, out, 4, state)?;
    drop(keep);
    Ok(out)
}

fn string(cx: &cx::Cx, rt: &mut Runtime, s: &str) -> HostResult {
    rt.string(s).map_err(|e| cx.jerr(e))
}

fn text(cx: &cx::Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> cx::Res<String> {
    bind::to_str(cx, rt, call.arg(i))
}

fn url_arg(cx: &cx::Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> cx::Res<rsm_url::Url> {
    let s = text(cx, rt, call, i)?;
    rsm_url::Url::parse(&s).map_err(|_| cx.type_error(rt, "Invalid URL"))
}

fn kind_arg(call: &CallInfo, i: usize) -> NavKind {
    match call.arg(i).as_number().unwrap_or(0.0) as u32 {
        1 => NavKind::Replace,
        2 => NavKind::Reload,
        3 => NavKind::Traverse,
        _ => NavKind::Push,
    }
}

fn request(cx: &cx::Cx, url: String, replace: bool) -> NavigationRequest {
    NavigationRequest {
        url,
        method: "GET".into(),
        body: None,
        files: Vec::new(),
        content_type: None,
        target: String::new(),
        user_gesture: page::transient_activation(cx),
        replace,
        form: false,
        source: None,
    }
}

type Native = fn(&cx::Cx, &mut Runtime, &CallInfo) -> HostResult;

const NATIVES: &[(&str, Native)] = &[
    ("version", |cx, _, _| Ok(number(cx.page.borrow().history.version()))),
    ("disabled", |cx, _, _| Ok(Value::boolean(disabled(cx)))),
    ("snapshot", |cx, rt, _| {
        let (current, entries) = {
            let p = cx.page.borrow();
            (p.history.current_index(), p.history.slots().iter().map(|s| s.entry.clone()).collect::<Vec<_>>())
        };
        let items = rt.array(&[]).map_err(|e| cx.jerr(e))?;
        let keep = rt.root(items);
        for (i, e) in entries.iter().enumerate() {
            let v = entry_array(cx, rt, e)?;
            put(cx, rt, items, i, v)?;
        }
        let out = rt.array(&[number(current as u64), items]).map_err(|e| cx.jerr(e));
        drop(keep);
        out
    }),
    ("activation", |cx, rt, _| {
        let Some(a) = cx.page.borrow().history.activation().cloned() else { return Ok(Value::UNDEFINED) };
        let entry = entry_array(cx, rt, &a.entry)?;
        let keep = rt.root(entry);
        let from = match &a.from {
            Some(f) => entry_array(cx, rt, f)?,
            None => Value::NULL,
        };
        let keep_from = rt.root(from);
        let out = rt.array(&[entry, from, number(u64::from(a.kind))]).map_err(|e| cx.jerr(e));
        drop((keep, keep_from));
        out
    }),
    ("loaded", |cx, _, _| Ok(Value::boolean(cx.page.borrow().completely_loaded))),
    ("url", |cx, rt, _| {
        let url = page::doc_url(cx);
        string(cx, rt, url.as_str())
    }),
    ("origin", |cx, rt, _| {
        let origin = cx.page.borrow().origin().serialize();
        string(cx, rt, &origin)
    }),
    ("resolve", |cx, rt, call| {
        let s = text(cx, rt, call, 0)?;
        match page::resolve(cx, &s) {
            Some(u) => string(cx, rt, u.as_str()),
            None => Ok(Value::NULL),
        }
    }),
    ("scheme", |cx, rt, call| {
        let u = url_arg(cx, rt, call, 0)?;
        string(cx, rt, u.scheme())
    }),
    ("rewritable", |cx, rt, call| {
        let u = url_arg(cx, rt, call, 0)?;
        Ok(Value::boolean(history::rewritable(&page::doc_url(cx), &u)))
    }),
    ("sameButFragment", |cx, rt, call| {
        let (a, b) = (url_arg(cx, rt, call, 0)?, url_arg(cx, rt, call, 1)?);
        Ok(Value::boolean(a.fragment().is_some() && a.without_fragment() == b.without_fragment()))
    }),
    ("serialize", |cx, rt, call| {
        let bytes = history::serialize(cx, rt, call.arg(0))?;
        rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))
    }),
    ("deserialize", |cx, rt, call| {
        let bytes = state_bytes(rt, call.arg(0));
        history::deserialize(cx, rt, &bytes, Value::UNDEFINED)
    }),
    ("commit", |cx, rt, call| {
        let kind = kind_arg(call, 0);
        let url = url_arg(cx, rt, call, 1)?;
        let state = state_bytes(rt, call.arg(2));
        let scroll = call.arg(3) == Value::TRUE;
        // Lo de un `pushState` aplazado.
        let held = (!call.arg(5).is_nullish() || !call.arg(6).is_undefined()).then(|| (state_bytes(rt, call.arg(6)), call.arg(5)));
        let (history_state, history_value) = match kind {
            // Al recargar, `history.state` se conserva.
            NavKind::Reload => (cx.page.borrow().history.current().history_state.clone(), history::state_value(cx, rt)?),
            _ => held.unwrap_or((Vec::new(), Value::NULL)),
        };
        let old = page::doc_url(cx);
        let commit = Commit { kind, url: url.clone(), state, history_state, history_value, scroll };
        history::commit(cx, rt, commit)?;
        // A un fragmento: `popstate` y `hashchange`, como `location.hash`.
        if scroll {
            history::popstate(cx, rt, Value::NULL)?;
            history::hash_changed(cx, &old, &url);
        } else if call.arg(4) == Value::TRUE {
            history::popstate(cx, rt, Value::NULL)?;
        }
        Ok(Value::UNDEFINED)
    }),
    // El recorrido aplazado, ya hecho: la copia del documento y la vista del motor.
    ("traversed", |cx, rt, call| {
        let url = text(cx, rt, call, 0)?;
        let index = call.arg(1).as_number().unwrap_or(0.0) as u32;
        history::traversed(cx, rt, &url, index, None)?;
        cx.host().history_command(HistoryCommand::Traversed { url, index });
        Ok(Value::UNDEFINED)
    }),
    ("cancelTraverse", |cx, rt, call| {
        let key = text(cx, rt, call, 0)?;
        cx.host().history_command(HistoryCommand::CancelTraverse { key });
        Ok(Value::UNDEFINED)
    }),
    // Mensaje, fichero, linea y columna de `navigateerror`, como Chrome.
    ("describe", |cx, rt, call| {
        let (error, own) = (call.arg(0), call.arg(1) == Value::TRUE);
        let (message, source, line, column) = location::describe(cx, rt, error, own);
        let message = string(cx, rt, &message)?;
        let keep = rt.root(message);
        let source = string(cx, rt, &source)?;
        let keep_source = rt.root(source);
        let out = rt.array(&[message, source, number(u64::from(line)), number(u64::from(column))]).map_err(|e| cx.jerr(e));
        drop((keep, keep_source));
        out
    }),
    ("cross", |cx, rt, call| {
        let url = text(cx, rt, call, 0)?;
        let replace = call.arg(1) == Value::TRUE;
        let state = state_bytes(rt, call.arg(2));
        if !state.is_empty() {
            cx.host().history_command(HistoryCommand::NavigationState { state });
        }
        let request = request(cx, url, replace);
        cx.host().navigate(request);
        Ok(Value::UNDEFINED)
    }),
    ("reload", |cx, rt, call| {
        let state = state_bytes(rt, call.arg(0));
        if !state.is_empty() {
            cx.host().history_command(HistoryCommand::NavigationState { state });
        }
        cx.host().reload();
        Ok(Value::UNDEFINED)
    }),
    ("setState", |cx, rt, call| {
        let state = state_bytes(rt, call.arg(0));
        history::update_state(cx, state);
        Ok(Value::UNDEFINED)
    }),
    ("traverse", |cx, rt, call| {
        let key = text(cx, rt, call, 0)?;
        cx.host().history_command(HistoryCommand::Traverse { key });
        Ok(Value::UNDEFINED)
    }),
    ("scroll", |cx, _, call| {
        let how = match kind_arg(call, 0) {
            NavKind::Traverse => Some(HistoryScroll::Restore),
            NavKind::Push | NavKind::Replace => Some(HistoryScroll::Fragment),
            NavKind::Reload => None,
        };
        if let Some(how) = how {
            cx.host().history_command(HistoryCommand::Scroll(how));
        }
        Ok(Value::UNDEFINED)
    }),
    ("focus", |cx, _, _| Ok(cx.page.borrow().focused.map_or(Value::NULL, |n| number(n.index() as u64)))),
    ("resetFocus", |cx, rt, call| {
        let now = cx.page.borrow().focused.map_or(Value::NULL, |n| number(n.index() as u64));
        // Solo si la pagina no movio el foco entretanto.
        if !now.is_null() && now == call.arg(0) {
            rsm_webapi_core::focus::set_focus(cx, rt, None, true)?;
        }
        Ok(Value::UNDEFINED)
    }),
    ("react", |cx, rt, call| rt.react(call.arg(0), call.arg(1), call.arg(2)).map_err(|e| cx.jerr(e))),
    // Una promesa ya cumplida o rechazada.
    ("settled", |_, rt, call| Ok(Value::boolean(rt.promise_state(call.arg(0)).is_some()))),
    // Los eventos de la navegacion nacen aqui, de confianza: (tipo, cancelable). El guion les pone
    // despues su prototipo y sus datos; nunca pasa un objeto suyo para que se marque.
    ("event", |cx, rt, call| {
        let ty = arg_str(cx, rt, call, 0)?;
        let cancelable = rt.to_boolean(call.arg(1));
        let (ev, _) = events::new_trusted_event(cx, rt, "Event", &ty, false, cancelable)?;
        Ok(ev)
    }),
    // `navigateerror`: (error, mensaje, fichero, linea, columna).
    ("errorEvent", |cx, rt, call| {
        let message = arg_str(cx, rt, call, 1)?;
        let file = arg_str(cx, rt, call, 2)?;
        let (line, column) = (call.arg(3).as_number().unwrap_or(0.0), call.arg(4).as_number().unwrap_or(0.0));
        let (ev, d) = events::new_trusted_event(cx, rt, "ErrorEvent", "navigateerror", false, false)?;
        events::with_event(cx, d, |e| {
            e.set_str("message", Some(message.as_str().into()));
            e.set_str("filename", Some(file.as_str().into()));
            e.set_num("lineno", line);
            e.set_num("colno", column);
        });
        cx.slot_set(rt, ev, "error", call.arg(0))?;
        Ok(ev)
    }),
    // Despacha en la navegacion o en una de sus entradas un evento de `event` o `errorEvent`.
    // Falso si algun oyente lo cancelo.
    ("dispatch", |cx, rt, call| {
        let target = call.arg(0);
        if !events::own_object(cx, rt, target) {
            return Ok(Value::TRUE);
        }
        Ok(Value::boolean(events::dispatch_trusted(cx, rt, target, call.arg(1))?))
    }),
];

fn natives(cx: &Rc<cx::Cx>, rt: &mut Runtime) -> cx::Res<Value> {
    let native = rt.object();
    let keep = rt.root(native);
    for &(name, f) in NATIVES {
        let c = cx.clone();
        let v = rt.new_function(name, 1, move |rt, call| f(&c, rt, call));
        rsm_webapi_core::bind::define_native(cx, rt, native, name, v, true)?;
    }
    drop(keep);
    Ok(native)
}
