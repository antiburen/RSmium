//! Dispositivos del equipo para scripts: `navigator.geolocation`, solo en ventanas.
//!
//! La API esta en JavaScript (`geolocation.js`), con las primitivas capturadas antes que la
//! pagina, y se instala la primera vez que se toca uno de sus nombres. La pagina solo dice lo que
//! quiere ([`rsm_webapi_host::host::Host::device_send`]): quien puede tenerlo, el permiso y la
//! posicion son del navegador, cuyas novedades se atienden aqui ([`receive`]) en tareas.
//!
//! Interno de rsm-webapi: la fachada lo engancha y lo registra.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::{call, get};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_host::devices::{DeviceEvent, DeviceOp, LocationError};
use std::collections::VecDeque;
use std::rc::Rc;

/// Novedades que se atienden por tarea.
const STEPS_PER_TASK: usize = 64;
/// Novedades sin atender como mucho: el navegador ya limita lo que envia.
const MAX_INBOX: usize = 4096;

/// Nombres globales que instalan la API la primera vez que se leen.
const NAMES: [&str; 4] = ["Geolocation", "GeolocationCoordinates", "GeolocationPosition", "GeolocationPositionError"];

#[derive(Default)]
struct State {
    inbox: VecDeque<DeviceEvent>,
    /// Hay una tarea encolada que atiende `inbox`.
    queued: bool,
    /// Peticiones sin acabar: el documento no se congela.
    busy: bool,
}

fn with<R>(cx: &Cx, f: impl FnOnce(&mut State) -> R) -> R {
    let mut slot = cx.devices.borrow_mut();
    if slot.as_ref().is_none_or(|b| !b.is::<State>()) {
        *slot = Some(Box::new(State::default()));
    }
    let mut fallback = State::default();
    let s = slot.as_mut().and_then(|b| b.downcast_mut::<State>()).unwrap_or(&mut fallback);
    f(s)
}

/// Tiene peticiones sin acabar (la cache de ida y vuelta no lo guarda).
#[doc(hidden)]
pub fn busy(cx: &Cx) -> bool {
    with(cx, |s| s.busy)
}

/// Los nombres globales y `navigator.geolocation`, en las ventanas cuyo integrador da acceso a
/// los dispositivos. No evalua ni crea nada hasta que se usan.
#[doc(hidden)]
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if rsm_webapi_core::worker::is_worker(cx) || !cx.host().devices() {
        return Ok(());
    }
    let global = rt.global_object();
    for name in NAMES {
        let c = cx.clone();
        rt.define_lazy_property(global, name, false, move |rt, _| {
            let api = ensure(&c, rt)?;
            get(&c, rt, api, name)
        })
        .map_err(|e| cx.jerr(e))?;
    }
    let c = cx.clone();
    rt.when_built(cx.c().get("Navigator"), move |rt, _, proto| {
        let c = c.clone();
        // En un prototipo recien hecho no puede fallar.
        let _ = rt.define_getter(proto, "geolocation", move |rt, call| {
            let navigator = c.c().get("Navigator");
            if c.own_data(rt, call.this).is_none_or(|(class, _)| class != navigator) {
                return Err(c.type_error(rt, "Illegal invocation"));
            }
            let api = ensure(&c, rt)?;
            get(&c, rt, api, "geolocation")
        });
    });
    Ok(())
}

/// Evalua `geolocation.js` (una vez) y devuelve su objeto con la API.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<Value> {
    let done = cx.misc(rt, "devicesApi");
    if !done.is_undefined() {
        return Ok(done);
    }
    let init = rt.eval_internal(include_str!("geolocation.js"), "rsm:geolocation").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    type Native = fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>;
    let natives: [(&str, u32, Native); 6] =
        [("locate", 4, locate), ("stop", 1, stop), ("deadline", 2, deadline), ("fail", 1, fail), ("busy", 1, set_busy), ("gone", 0, gone)];
    for (name, arity, f) in natives {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rt.define_property(n, name, v, false).map_err(|e| cx.jerr(e))?;
    }
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals])?;
    for name in NAMES {
        let class = get(cx, rt, api, name)?;
        rt.shape_interface(class).map_err(|e| cx.jerr(e))?;
    }
    cx.set_misc(rt, "devicesApi", api);
    drop(keep);
    Ok(api)
}

/// Un entero sin signo que eligio `geolocation.js`, que ya lo convirtio.
fn num(v: Value) -> u32 {
    v.as_number().filter(|n| n.is_finite() && *n >= 0.0 && *n <= f64::from(u32::MAX)).map_or(0, |n| n as u32)
}

fn send(cx: &Cx, op: DeviceOp) {
    cx.with_host(|h, _| h.device_send(op));
}

fn locate(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let id = num(call.arg(0));
    // El documento en blanco de un marco no tiene canal con el navegador.
    if rsm_webapi_core::blank::is_blank_frame(cx) {
        receive(cx, DeviceEvent::LocationFailed { id, error: LocationError::Unavailable });
    } else {
        let (high_accuracy, watch) = (rt.to_boolean(call.arg(1)), rt.to_boolean(call.arg(2)));
        send(cx, DeviceOp::Locate { id, high_accuracy, watch, maximum_age_ms: num(call.arg(3)) });
    }
    Ok(Value::UNDEFINED)
}

/// El marco del documento se quito.
fn gone(cx: &Rc<Cx>, _: &mut Runtime, _: &rsm_js::CallInfo) -> Res<Value> {
    Ok(Value::boolean(cx.dead.get() || rsm_webapi_core::blank::is_retired(cx)))
}

fn stop(cx: &Rc<Cx>, _: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    send(cx, DeviceOp::StopLocating { id: num(call.arg(0)) });
    Ok(Value::UNDEFINED)
}

/// Peticion que no sale del renderer (hay demasiadas): su error llega en una tarea, como los demas.
fn fail(cx: &Rc<Cx>, _: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    receive(cx, DeviceEvent::LocationFailed { id: num(call.arg(0)), error: LocationError::Unavailable });
    Ok(Value::UNDEFINED)
}

/// El plazo de la peticion `id`: a los `ms` milisegundos llama a `expire(id)`.
fn deadline(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let (id, ms) = (num(call.arg(0)), f64::from(num(call.arg(1))));
    let c = cx.clone();
    let f = rt.new_function("", 0, move |rt, _| {
        let api = c.misc(rt, "devicesApi");
        let f = get(&c, rt, api, "expire")?;
        rsm_webapi_core::bind::call(&c, rt, f, Value::UNDEFINED, &[Value::number(f64::from(id))])
    });
    let cb = rt.root(f);
    let args = rt.array(&[]).map_err(|e| cx.jerr(e))?;
    let args = rt.root(args);
    let now = cx.now();
    cx.page.borrow_mut().ev.add_timer(now, now + ms, None, 0, cb, args);
    Ok(Value::UNDEFINED)
}

fn set_busy(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let busy = rt.to_boolean(call.arg(0));
    with(cx, |s| s.busy = busy);
    Ok(Value::UNDEFINED)
}

/// Novedad del navegador.
#[doc(hidden)]
pub fn receive(cx: &Cx, ev: DeviceEvent) {
    with(cx, |s| {
        if s.inbox.len() < MAX_INBOX {
            s.inbox.push_back(ev);
        }
    });
    schedule(cx);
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
    let api = cx.misc(rt, "devicesApi");
    for _ in 0..STEPS_PER_TASK {
        let Some(ev) = with(cx, |s| s.inbox.pop_front()) else { break };
        // Sin API cargada no hay peticiones que atender.
        if api.is_undefined() {
            continue;
        }
        let r = deliver(cx, rt, api, ev);
        settle(cx, rt, r)?;
    }
    Ok(())
}

fn deliver(cx: &Cx, rt: &mut Runtime, api: Value, ev: DeviceEvent) -> Res<()> {
    let number = |v: f64| Value::number(v);
    let optional = |v: Option<f64>| v.map_or(Value::NULL, Value::number);
    let (name, args) = match ev {
        DeviceEvent::Locating { id } => ("locating", vec![number(f64::from(id))]),
        DeviceEvent::Position { id, fix } => (
            "position",
            vec![
                number(f64::from(id)),
                number(fix.latitude),
                number(fix.longitude),
                optional(fix.altitude),
                number(fix.accuracy),
                optional(fix.altitude_accuracy),
                optional(fix.heading),
                optional(fix.speed),
                number(fix.timestamp_ms as f64),
            ],
        ),
        DeviceEvent::LocationFailed { id, error } => {
            let (code, message) = match error {
                LocationError::Denied => (1, "User denied Geolocation"),
                LocationError::Insecure => (1, "Only secure origins are allowed (see: https://goo.gl/Y0ZkNV)."),
                LocationError::Policy => (1, "Geolocation has been disabled in this document by permissions policy."),
                LocationError::Unavailable => (2, "Position update is unavailable"),
            };
            let message = rt.string(message).map_err(|e| cx.jerr(e))?;
            ("failed", vec![number(f64::from(id)), number(f64::from(code)), message])
        }
    };
    let f = get(cx, rt, api, name)?;
    call(cx, rt, f, Value::UNDEFINED, &args)?;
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
