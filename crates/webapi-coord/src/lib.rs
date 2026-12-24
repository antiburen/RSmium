//! Coordinacion entre pestanas para scripts: `BroadcastChannel` y Web Locks
//! (`navigator.locks`), en la ventana y en los workers dedicados.
//!
//! La API esta en JavaScript (`coord.js`), con las primitivas capturadas antes que la pagina, y
//! se instala la primera vez que se toca uno de sus nombres. Lo compartido entre documentos (los
//! canales abiertos, los locks y sus colas) vive en el proceso navegador, que fija el ambito de
//! cada documento (su origen y la particion de `localStorage`): aqui solo se le mandan ordenes
//! ([`rsm_webapi_host::host::Host::coord_send`]) y se atienden sus novedades ([`receive`]), de una
//! en una en tareas, con un punto de control de microtareas entre cada una.
//!
//! En un worker, las ordenes suben a la ventana que lo creo, que las reenvia con el numero del
//! worker; las novedades bajan por el mismo camino.
//!
//! Interno de rsm-webapi: la fachada lo engancha y lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{array, call, get, sv};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_host::host::{CoordEvent, CoordOp, LockEntry};
use std::collections::VecDeque;
use std::rc::Rc;

/// Bytes del nombre de un canal o de un lock (el mismo tope que pone el navegador).
pub const MAX_NAME: usize = 1024;
/// Canales abiertos por ventana o worker (el mismo tope que el navegador); los siguientes no
/// oyen nada.
pub const MAX_CHANNELS: u32 = 1000;
/// Bytes de un mensaje ya serializado: el mismo tope que `postMessage` entre ventanas.
pub const MAX_MESSAGE: usize = rsm_webapi_core::limits::MAX_WINDOW_MESSAGE;
/// Novedades que se atienden por tarea.
const STEPS_PER_TASK: usize = 256;
/// Novedades sin atender como mucho: el navegador ya limita lo que envia; esto es un tope de
/// seguridad.
const MAX_INBOX: usize = 1 << 16;

/// Nombres globales que instalan la API la primera vez que se leen.
const NAMES: &[&str] = &["BroadcastChannel", "LockManager", "Lock"];

#[derive(Default)]
struct State {
    inbox: VecDeque<CoordEvent>,
    /// Hay una tarea encolada que atiende `inbox`.
    queued: bool,
    installed: bool,
    /// Canales abiertos, locks o peticiones: el documento no se congela.
    busy: bool,
}

fn with<R>(cx: &Cx, f: impl FnOnce(&mut State) -> R) -> R {
    let mut slot = cx.coord.borrow_mut();
    if slot.as_ref().is_none_or(|b| !b.is::<State>()) {
        *slot = Some(Box::new(State::default()));
    }
    let mut fallback = State::default();
    let s = slot.as_mut().and_then(|b| b.downcast_mut::<State>()).unwrap_or(&mut fallback);
    f(s)
}

/// Nombre global de esta area (tambien existen en los workers).
#[doc(hidden)]
pub fn is_global(name: &str) -> bool {
    NAMES.contains(&name)
}

/// Tiene canales abiertos, locks o peticiones (la cache de ida y vuelta no lo guarda).
#[doc(hidden)]
pub fn busy(cx: &Cx) -> bool {
    with(cx, |s| s.busy)
}

/// Accesores perezosos: los nombres globales y `navigator.locks` (estos, solo en contextos
/// seguros, como manda Web Locks).
#[doc(hidden)]
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c = cx.clone();
    let inst = rt.new_function("", 0, move |rt, _| ensure(&c, rt));
    let boot = rt
        .eval_internal(
            "(function (install, names, secure) { 'use strict'; const g = globalThis, dp = Object.defineProperty, p = Object.getPrototypeOf(g); if (p === null || p === Object.prototype) return;\
             for (let i = 0; i < names.length; i++) { const n = names[i]; if (!secure && n !== 'BroadcastChannel') continue;\
               dp(p, n, { get() { const a = install(); return a === undefined ? undefined : a[n]; }, set(v) { dp(g, n, { __proto__: null, value: v, writable: true, configurable: true }); }, configurable: true }); }\
             if (!secure) return;\
             for (const c of ['Navigator', 'WorkerNavigator']) { const C = g[c]; if (typeof C !== 'function') continue;\
               dp(C.prototype, 'locks', Object.getOwnPropertyDescriptor({ get locks() { const a = install(); return a === undefined ? undefined : a.locks; } }, 'locks')); } })",
            "rsm:coord-boot",
        )
        .map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    let secure = Value::boolean(rsm_webapi_core::page::secure_context(cx));
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr, secure])?;
    Ok(())
}

/// Evalua `coord.js` (una vez) y devuelve su objeto con la API.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<Value> {
    if with(cx, |s| std::mem::replace(&mut s.installed, true)) {
        return Ok(cx.misc(rt, "coordApi"));
    }
    let init = rt.eval_internal(include_str!("coord.js"), "rsm:coord").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    type Native = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>>;
    let fns: Vec<(&str, u32, Native)> = vec![
        // Bit 0: hay canal con el navegador (no es el documento inicial en blanco de un marco);
        // bit 1: origen opaco.
        (
            "env",
            0,
            Box::new(|cx, _, _| {
                let opaque = cx.page.borrow().origin().is_opaque();
                let linked = !rsm_webapi_core::blank::is_blank_frame(cx);
                Ok(Value::number(f64::from(u8::from(linked) | (u8::from(opaque) << 1))))
            }),
        ),
        // El usuario bloqueo las cookies y datos del sitio.
        ("blocked", 0, Box::new(|cx, _, _| Ok(Value::boolean(cx.page.borrow().data_blocked)))),
        (
            "open",
            2,
            Box::new(|cx, rt, call| {
                let name = wire_name(&rt.value_to_utf16(call.arg(1)).map_err(|e| cx.jerr(e))?);
                if name.len() > MAX_NAME {
                    return Ok(Value::FALSE);
                }
                send(cx, CoordOp::Open { channel: num(call.arg(0)), name });
                Ok(Value::TRUE)
            }),
        ),
        (
            "close",
            1,
            Box::new(|cx, _, call| {
                send(cx, CoordOp::Close { channel: num(call.arg(0)) });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "ser",
            1,
            Box::new(|cx, rt, call| {
                let mut items = rsm_webapi_core::worker::serialize(cx, rt, call.arg(0), Value::UNDEFINED)?;
                rsm_webapi_core::message::materialize(cx, &mut items).map_err(|m| dom_err(cx, rt, "DataCloneError", m))?;
                let (bytes, ports) = rsm_webapi_core::message::encode(&items, MAX_MESSAGE).map_err(|m| dom_err(cx, rt, "DataCloneError", m))?;
                if !ports.is_empty() || bytes.len() > MAX_MESSAGE {
                    return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned."));
                }
                rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))
            }),
        ),
        (
            "post",
            2,
            Box::new(|cx, rt, call| {
                if let Some(data) = rt.buffer_bytes(call.arg(1)).map(<[u8]>::to_vec) {
                    send(cx, CoordOp::Post { channel: num(call.arg(0)), data });
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "request",
            5,
            Box::new(|cx, rt, call| {
                let name = wire_name(&rt.value_to_utf16(call.arg(1)).map_err(|e| cx.jerr(e))?);
                if name.len() > MAX_NAME {
                    return Ok(Value::FALSE);
                }
                let (exclusive, if_available, steal) = (rt.to_boolean(call.arg(2)), rt.to_boolean(call.arg(3)), rt.to_boolean(call.arg(4)));
                send(cx, CoordOp::Request { id: num(call.arg(0)), name, exclusive, if_available, steal });
                Ok(Value::TRUE)
            }),
        ),
        (
            "release",
            1,
            Box::new(|cx, _, call| {
                send(cx, CoordOp::Release { id: num(call.arg(0)) });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "query",
            1,
            Box::new(|cx, _, call| {
                send(cx, CoordOp::Query { id: num(call.arg(0)) });
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "busy",
            1,
            Box::new(|cx, rt, call| {
                let b = rt.to_boolean(call.arg(0));
                with(cx, |s| s.busy = b);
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
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals])?;
    cx.set_misc(rt, "coordApi", api);
    drop(keep);
    Ok(api)
}

/// Numero de canal o de peticion que eligio el JavaScript.
fn num(v: Value) -> u32 {
    v.as_number().filter(|n| n.is_finite() && *n >= 0.0 && *n <= f64::from(u32::MAX)).map_or(0, |n| n as u32)
}

fn send(cx: &Cx, op: CoordOp) {
    cx.with_host(|h, _| h.coord_send(0, op));
}

// ---- entrada ----

/// Novedad del navegador (o, en un worker, de la ventana).
#[doc(hidden)]
pub fn receive(cx: &Cx, ev: CoordEvent) {
    let dropped = with(cx, |s| {
        if s.inbox.len() >= MAX_INBOX {
            return Some(ev);
        }
        s.inbox.push_back(ev);
        None
    });
    if let Some(ev) = dropped {
        ack(cx, &ev);
        cx.console(rsm_webapi_host::host::ConsoleLevel::Warn, "BroadcastChannel/Web Locks: too many pending notifications; some were dropped.");
    }
    schedule(cx);
}

/// Lo que el navegador cuenta como pendiente y no se va a procesar (bandeja llena o sin API):
/// se le dice igual, para que no deje de enviar a este cliente.
fn ack(cx: &Cx, ev: &CoordEvent) {
    match ev {
        CoordEvent::Message { data, .. } => send(cx, CoordOp::Delivered { bytes: data.len() as u64 }),
        CoordEvent::Snapshot { .. } => send(cx, CoordOp::SnapshotRead),
        _ => {}
    }
}

/// Encola la tarea que atiende las novedades, si hace falta.
fn schedule(cx: &Cx) {
    let go = with(cx, |s| !s.queued && !s.inbox.is_empty());
    if !go || cx.page.borrow().ev.tasks.len() >= rsm_webapi_core::limits::MAX_TASKS {
        return;
    }
    with(cx, |s| s.queued = true);
    rsm_webapi_core::eventloop::queue_task(cx, Box::new(drain));
}

fn drain(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let r = drain_inner(cx, rt);
    with(cx, |s| s.queued = false);
    schedule(cx);
    r
}

fn drain_inner(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let api = cx.misc(rt, "coordApi");
    for _ in 0..STEPS_PER_TASK {
        let Some(ev) = with(cx, |s| s.inbox.pop_front()) else { break };
        if api.is_undefined() {
            ack(cx, &ev);
            continue;
        }
        let r = match ev {
            CoordEvent::Message { channels, data } => {
                for ch in channels {
                    let r = deliver(cx, rt, api, ch, &data);
                    settle(cx, rt, r)?;
                }
                // La pagina ya proceso el mensaje: el navegador deja de contarlo.
                send(cx, CoordOp::Delivered { bytes: data.len() as u64 });
                continue;
            }
            CoordEvent::Granted(id) => lock(cx, rt, api, 1, id),
            CoordEvent::NotAvailable(id) => lock(cx, rt, api, 2, id),
            CoordEvent::Stolen(id) => lock(cx, rt, api, 3, id),
            CoordEvent::Failed(id) => lock(cx, rt, api, 4, id),
            CoordEvent::Snapshot { id, held, pending } => {
                send(cx, CoordOp::SnapshotRead);
                snapshot(cx, rt, api, id, &held, &pending)
            }
        };
        settle(cx, rt, r)?;
    }
    Ok(())
}

/// Tras cada novedad: la excepcion (si la hubo) se informa y se vacian las microtareas.
fn settle(cx: &Cx, rt: &mut Runtime, r: Res<()>) -> Res<()> {
    if let Err(e) = r {
        if cx.is_term(e) {
            return Err(e);
        }
        rsm_webapi_core::events::report_exception(cx, rt, e)?;
    }
    if rt.has_pending_microtasks()
        && let Err(e) = rt.run_microtasks()
    {
        let v = cx.jerr(e);
        rsm_webapi_core::events::report_exception(cx, rt, v)?;
    }
    Ok(())
}

/// `message` (o `messageerror`, si no se puede reconstruir el valor) en el canal `ch`, si sigue
/// abierto.
fn deliver(cx: &Cx, rt: &mut Runtime, api: Value, ch: u32, data: &[u8]) -> Res<()> {
    let f = get(cx, rt, api, "chan")?;
    let target = call(cx, rt, f, Value::UNDEFINED, &[Value::number(f64::from(ch))])?;
    if !target.is_object() {
        return Ok(());
    }
    let keep = rt.root(target);
    let origin = cx.page.borrow().origin().serialize();
    let value = match rsm_webapi_core::message::decode(data, &[]) {
        Some(items) => match rsm_webapi_core::worker::deserialize_ports(cx, rt, items) {
            Ok((v, _)) => Some(v),
            Err(e) if cx.is_term(e) => return Err(e),
            Err(_) => None,
        },
        None => None,
    };
    let r = match value {
        Some(v) => rsm_webapi_core::eventloop::deliver_message_ports(cx, rt, target, v, &origin, Value::NULL, &[]),
        None => message_error(cx, rt, target, &origin),
    };
    drop(keep);
    r
}

fn message_error(cx: &Cx, rt: &mut Runtime, target: Value, origin: &str) -> Res<()> {
    use rsm_webapi_core::events;
    let (ev, d) = events::new_event(cx, rt, "MessageEvent", "messageerror", false, false)?;
    let keep = rt.root(ev);
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.set_str("origin", Some(origin.into()));
        e.set_str("lastEventId", Some("".into()));
    });
    cx.slot_set(rt, ev, "data", Value::NULL)?;
    cx.slot_set(rt, ev, "source", Value::NULL)?;
    let ports = array(rt, &[])?;
    let freeze = cx.misc(rt, "freeze");
    let ports = call(cx, rt, freeze, Value::UNDEFINED, &[ports])?;
    cx.slot_set(rt, ev, "ports", ports)?;
    let t = events::target_of(cx, rt, target)?;
    events::dispatch(cx, rt, t, target, ev, d)?;
    drop(keep);
    Ok(())
}

/// Novedad de una peticion: 1 concedida, 2 no disponible, 3 robada, 4 fallida.
fn lock(cx: &Cx, rt: &mut Runtime, api: Value, kind: u8, id: u32) -> Res<()> {
    let f = get(cx, rt, api, "lock")?;
    call(cx, rt, f, Value::UNDEFINED, &[Value::number(f64::from(kind)), Value::number(f64::from(id))])?;
    Ok(())
}

/// Nombre de canal o de lock para el navegador. Los nombres son cadenas de JavaScript y pueden
/// llevar sustitutos sueltos, que en UTF-8 no caben: esos, y los que empiezan por `-` (para que no
/// choquen), van como `-` y sus unidades UTF-16 en hexadecimal. Un lock nunca empieza por `-`
/// (lo rechaza `coord.js`), asi que en los locks `-` solo marca nombres codificados.
#[doc(hidden)] // interno de rsm-webapi
pub fn wire_name(units: &[u16]) -> String {
    match String::from_utf16(units) {
        Ok(s) if !s.starts_with('-') => s,
        _ => {
            let mut s = String::with_capacity(1 + units.len() * 4);
            s.push('-');
            for u in units {
                s.push_str(&format!("{u:04x}"));
            }
            s
        }
    }
}

/// Lo contrario de [`wire_name`]: las unidades de un nombre codificado, o `None` si va tal cual.
#[doc(hidden)] // interno de rsm-webapi
pub fn unwire_name(s: &str) -> Option<Vec<u16>> {
    let hex = s.strip_prefix('-')?;
    if hex.len() % 4 != 0 {
        return None;
    }
    (0..hex.len()).step_by(4).map(|i| hex.get(i..i + 4).and_then(|h| u16::from_str_radix(h, 16).ok())).collect()
}

fn snapshot(cx: &Cx, rt: &mut Runtime, api: Value, id: u32, held: &[LockEntry], pending: &[LockEntry]) -> Res<()> {
    let mut keep = Vec::new();
    let mut lists = Vec::with_capacity(2);
    for l in [held, pending] {
        let mut items = Vec::with_capacity(l.len());
        for e in l {
            let name = match unwire_name(&e.name) {
                Some(units) => rt.string_utf16(&units).map_err(|e| cx.jerr(e))?,
                None => sv(rt, &e.name)?,
            };
            let client = sv(rt, &e.client)?;
            let a = array(rt, &[name, Value::boolean(e.exclusive), client])?;
            keep.push(rt.root(a));
            items.push(a);
        }
        let a = array(rt, &items)?;
        keep.push(rt.root(a));
        lists.push(a);
    }
    let f = get(cx, rt, api, "snapshot")?;
    call(cx, rt, f, Value::UNDEFINED, &[Value::number(f64::from(id)), lists[0], lists[1]])?;
    drop(keep);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los nombres con sustitutos sueltos no se confunden con U+FFFD ni con nombres que empiezan
    /// por `-`, y vuelven igual.
    #[test]
    fn names_with_lone_surrogates_round_trip() {
        let cases: [&[u16]; 6] = [&[0xd800], &[0xfffd], &[0xdc00, 0xd800], &[0x2d, 0x64, 0x38, 0x30, 0x30], &[0x61, 0x2d], &[]];
        let wired: Vec<String> = cases.iter().map(|c| wire_name(c)).collect();
        for (c, w) in cases.iter().zip(&wired) {
            match unwire_name(w) {
                Some(u) => assert_eq!(&u[..], *c),
                None => assert_eq!(w.encode_utf16().collect::<Vec<_>>(), *c),
            }
        }
        let mut uniq = wired.clone();
        uniq.sort();
        uniq.dedup();
        assert_eq!(uniq.len(), wired.len(), "{wired:?}");
        assert_eq!(wired[1], "\u{fffd}");
        assert_eq!(wired[4], "a-");
    }
}
