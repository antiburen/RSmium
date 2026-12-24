//! Planificacion y avisos para scripts, en la ventana y en los workers:
//! `scheduler.postTask`/`yield` con `TaskController` y `TaskSignal` (`scheduler.js`),
//! `Observable`, `Subscriber` y `EventTarget.when` (`observable.js`) y `ReportingObserver` con los
//! informes de la CSP (`reporting.js`). En un worker dedicado, ademas, `requestAnimationFrame`.
//!
//! Cada guion esta en JavaScript, con las primitivas capturadas antes que la pagina, y no se carga
//! hasta que se usa algo suyo: `window.scheduler` y `EventTarget.when`, que la pagina puede leer al
//! recorrer lo que hay, son del navegador y llaman al guion al usarse. Aqui van las pocas primitivas que necesitan: las colas por
//! prioridad del bucle de eventos, las senales de aborto y los eventos de confianza.
//!
//! Interno de rsm-webapi: la fachada lo engancha.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::{Cls, Reg, array, call, get};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::eventloop::{self, Algo, Lane};
use rsm_webapi_core::events;
use rsm_webapi_core::obj::ObjData;
use std::rc::Rc;

mod frames;
pub use frames::dedicated_worker;

/// Informes guardados para los observadores que piden los anteriores (`buffered`), como mucho.
const MAX_REPORTS: u32 = 100;

#[derive(Clone, Copy)]
enum Script {
    Frames,
    Scheduler,
    Observable,
    Reporting,
}

/// Los nombres globales y el guion que los trae.
const NAMES: &[(&str, Script)] = &[
    ("TaskController", Script::Scheduler),
    ("TaskSignal", Script::Scheduler),
    ("TaskPriorityChangeEvent", Script::Scheduler),
    ("Observable", Script::Observable),
    ("Subscriber", Script::Observable),
    ("ReportingObserver", Script::Reporting),
    ("ReportBody", Script::Reporting),
    ("CSPViolationReportBody", Script::Reporting),
];

/// Nombre global de esta area (tambien existen en los workers).
#[doc(hidden)]
pub fn is_global(name: &str) -> bool {
    name == "scheduler" || name == "Scheduler" || NAMES.iter().any(|(n, _)| *n == name)
}

/// La clase `Scheduler`: el objeto es del navegador y lo que hace lo pone el guion.
#[doc(hidden)]
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut c = Cls::new(cx, "Scheduler");
    for (name, arity) in [("postTask", 1), ("yield", 0)] {
        c = c.method(name, arity, move |cx, rt, c| forward(&cx.self_rc(), rt, Script::Scheduler, name, c));
    }
    c.obj(rt, reg);
    Ok(())
}

/// Llama a la funcion `name` del guion con lo mismo que llego.
fn forward(cx: &Rc<Cx>, rt: &mut Runtime, script: Script, name: &str, c: &CallInfo) -> HostResult {
    let api = ensure(cx, rt, script)?;
    let f = get(cx, rt, api, name)?;
    call(cx, rt, f, c.this, &c.args)
}

/// El `scheduler` de esta ventana o worker.
fn scheduler(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let held = cx.misc(rt, "scheduler");
    if held.is_object() {
        return Ok(held);
    }
    let class = cx.c().get("Scheduler");
    let made = cx.new_obj(rt, class, ObjData::Plain)?;
    cx.set_misc(rt, "scheduler", made);
    Ok(made)
}

/// Deja los nombres en el global y `when` en `EventTarget`, sin cargar nada.
#[doc(hidden)]
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let global = rt.global_object();
    for &(name, script) in NAMES {
        let c = cx.clone();
        rt.define_lazy_property(global, name, false, move |rt, _| {
            let api = ensure(&c, rt, script)?;
            get(&c, rt, api, name)
        })
        .map_err(|e| cx.jerr(e))?;
    }
    // `scheduler` es reemplazable: un accesor cuyo escritor lo convierte en una propiedad.
    let c = cx.clone();
    let read = rt.new_function("get scheduler", 0, move |rt, _| scheduler(&c, rt));
    let c = cx.clone();
    let write = rt.new_function("set scheduler", 1, move |rt, call| {
        let g = rt.global_object();
        rt.define_property(g, "scheduler", call.arg(0), true).map_err(|e| c.jerr(e))?;
        Ok(Value::UNDEFINED)
    });
    rt.define_accessor(global, "scheduler", read, write).map_err(|e| cx.jerr(e))?;
    let c = cx.clone();
    let when = rt.new_function("when", 1, move |rt, call| forward(&c, rt, Script::Observable, "when", call));
    let keep = rt.root(when);
    let target = cx.c().get("EventTarget");
    rt.when_built(target, move |rt, _, proto| {
        let when = keep.get(rt);
        // En el prototipo de una clase recien hecha no puede fallar.
        let _ = rt.define_property(proto, "when", when, true);
    });
    Ok(())
}

/// Evalua el guion (una vez por ventana o worker) y devuelve su objeto con lo que define.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime, script: Script) -> Res<Value> {
    let (key, source, name) = match script {
        Script::Frames => ("framesApi", include_str!("frames.js"), "rsm:worker-frames"),
        Script::Scheduler => ("schedulerApi", include_str!("scheduler.js"), "rsm:scheduler"),
        Script::Observable => ("observableApi", include_str!("observable.js"), "rsm:observable"),
        Script::Reporting => ("reportingApi", include_str!("reporting.js"), "rsm:reporting"),
    };
    let api = cx.misc(rt, key);
    if api.is_object() {
        return Ok(api);
    }
    let init = rt.eval_internal(source, name).map_err(|e| cx.jerr(e))?;
    let n = natives(cx, rt)?;
    let keep = rt.root(n);
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let helpers = rsm_webapi_core::deferred::helpers(cx, rt);
    let completers = rsm_webapi_core::deferred::completers(cx, rt);
    let args = [n, originals, helpers[1], completers[0]];
    let api = call(cx, rt, init, Value::UNDEFINED, &args)?;
    cx.set_misc(rt, key, api);
    drop(keep);
    Ok(api)
}

type Native = fn(&Rc<Cx>, &mut Runtime, &CallInfo) -> HostResult;

/// Lo que reciben los guiones: solo lo que JavaScript no puede hacer por si mismo.
fn natives(cx: &Rc<Cx>, rt: &mut Runtime) -> HostResult {
    const LIST: &[(&str, u32, Native)] = &[
        ("signal", 0, |cx, rt, _| eventloop::new_signal(cx, rt)),
        ("signalOf", 1, |cx, rt, c| cx.slot_get(rt, c.arg(0), "signal")),
        ("isSignal", 1, |cx, rt, c| Ok(Value::boolean(eventloop::is_signal(cx, rt, c.arg(0))))),
        ("aborted", 1, |cx, rt, c| Ok(Value::boolean(eventloop::signal_aborted(cx, rt, c.arg(0))))),
        ("reason", 1, |cx, rt, c| cx.slot_get(rt, c.arg(0), "reason")),
        ("abort", 2, |cx, rt, c| eventloop::signal_abort(cx, rt, c.arg(0), c.arg(1)).map(|()| Value::UNDEFINED)),
        // `f(motivo)` cuando aborte la senal, antes de su evento `abort`.
        ("onAbort", 2, |cx, rt, c| {
            let (signal, f) = (rt.root(c.arg(0)), rt.root(c.arg(1)));
            let algo = Algo::Callback(Box::new(move |cx, rt| {
                let (signal, f) = (signal.get(rt), f.get(rt));
                let reason = cx.slot_get(rt, signal, "reason")?;
                cx.invoke(rt, f, Value::UNDEFINED, &[reason]).map(drop)
            }));
            eventloop::add_algo(cx, rt, c.arg(0), algo);
            Ok(Value::UNDEFINED)
        }),
        // La segunda senal aborta cuando lo haga la primera.
        ("depend", 2, |cx, rt, c| {
            let (source, signal) = (c.arg(0), c.arg(1));
            if eventloop::signal_aborted(cx, rt, source) {
                let reason = cx.slot_get(rt, source, "reason")?;
                eventloop::signal_abort(cx, rt, signal, reason)?;
            } else {
                let r = rt.root(signal);
                eventloop::add_algo(cx, rt, source, Algo::Dependent(r));
            }
            Ok(Value::UNDEFINED)
        }),
        ("report", 1, |cx, rt, c| events::report_exception(cx, rt, c.arg(0)).map(|()| Value::UNDEFINED)),
        // `prioritychange`, creado aqui y de confianza; `scheduler.js` le pone su prototipo y la
        // prioridad anterior. El guion nunca pasa un objeto suyo para que se marque.
        ("event", 0, |cx, rt, _| {
            let (ev, _) = events::new_trusted_event(cx, rt, "Event", "prioritychange", false, false)?;
            Ok(ev)
        }),
        // Despacha el de `event` en su senal.
        ("fire", 2, |cx, rt, c| {
            if events::own_object(cx, rt, c.arg(0)) {
                events::dispatch_trusted(cx, rt, c.arg(0), c.arg(1))?;
            }
            Ok(Value::UNDEFINED)
        }),
        // Una tarea que llama a `f(numero)`: 0 antes que las demas, 1 como ellas, 2 despues.
        ("queue", 3, |cx, rt, c| {
            let lane = match c.arg(0).as_number() {
                Some(0.0) => Lane::First,
                Some(2.0) => Lane::Last,
                _ => Lane::Normal,
            };
            let (f, n) = (rt.root(c.arg(1)), c.arg(2).as_number().unwrap_or(0.0));
            eventloop::queue_ranked(
                cx,
                lane,
                Box::new(move |cx, rt| {
                    let f = f.get(rt);
                    cx.invoke(rt, f, Value::UNDEFINED, &[Value::number(n)]).map(drop)
                }),
            );
            Ok(Value::UNDEFINED)
        }),
        // `f()` pasados `ms`, con un temporizador que la pagina no puede cancelar.
        ("delay", 2, |cx, rt, c| {
            let ms = c.arg(0).as_number().unwrap_or(0.0).max(0.0);
            let args = array(rt, &[])?;
            let (f, args) = (rt.root(c.arg(1)), rt.root(args));
            let now = cx.now();
            cx.page.borrow_mut().ev.add_timer(now, now + ms, None, 0, f, args);
            Ok(Value::UNDEFINED)
        }),
        ("scheduler", 0, |cx, rt, _| scheduler(cx, rt)),
        ("isPromise", 1, |_, rt, c| Ok(Value::boolean(rt.is_promise_value(c.arg(0))))),
        // El reloj de `performance.now()`.
        ("now", 0, |cx, _, _| Ok(Value::number(rsm_webapi_core::window_api::coarse_now(cx)))),
        ("task", 0, |_, _, _| Ok(Value::number(eventloop::task_serial() as f64))),
        ("reports", 0, |cx, rt, _| {
            let held = held_reports(cx, rt)?;
            let list = rsm_webapi_core::bind::own_list(cx, rt, held)?;
            array(rt, &list)
        }),
    ];
    let n = rt.object();
    let keep = rt.root(n);
    for &(name, arity, f) in LIST {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rsm_webapi_core::bind::define_native(cx, rt, n, name, v, false)?;
    }
    drop(keep);
    Ok(n)
}

fn held_reports(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "reports")?;
    if v.is_object() {
        return Ok(v);
    }
    let a = array(rt, &[])?;
    cx.slot_set(rt, g, "reports", a)?;
    Ok(a)
}

/// Guarda `record` entre los `MAX_REPORTS` ultimos. No llama a ningun metodo del array: serian
/// los que la pagina haya puesto y recibirian la lista.
fn keep_report(cx: &Cx, rt: &mut Runtime, record: Value) -> Res<()> {
    let held = held_reports(cx, rt)?;
    let mut list = rsm_webapi_core::bind::own_list(cx, rt, held)?;
    if list.len() < MAX_REPORTS as usize {
        return rt.define_property(held, &list.len().to_string(), record, true).map_err(|e| cx.jerr(e));
    }
    // Se descarta el mas antiguo y la lista se rehace.
    list.remove(0);
    list.push(record);
    let next = array(rt, &list)?;
    let g = rt.global_object();
    cx.slot_set(rt, g, "reports", next)
}

/// Un informe para `ReportingObserver`: su tipo, la URL del documento y los campos de su cuerpo,
/// en el orden en que los da `toJSON`. Se guarda para los observadores que aun no existen.
#[doc(hidden)] // interno de rsm-webapi
pub fn report(cx: &Cx, rt: &mut Runtime, ty: &str, url: &str, body: &[(&str, Value)]) -> Res<()> {
    let data = rt.object();
    let keep = rt.root(data);
    for &(name, v) in body {
        rt.define_property(data, name, v, true).map_err(|e| cx.jerr(e))?;
    }
    let record = rt.object();
    keep_report(cx, rt, record)?;
    let t = rt.string(ty)?;
    rt.define_property(record, "type", t, true).map_err(|e| cx.jerr(e))?;
    let u = rt.string(url)?;
    rt.define_property(record, "url", u, true).map_err(|e| cx.jerr(e))?;
    rt.define_property(record, "body", data, true).map_err(|e| cx.jerr(e))?;
    drop(keep);
    let api = cx.misc(rt, "reportingApi");
    if api.is_object() {
        let deliver = get(cx, rt, api, "deliver")?;
        call(cx, rt, deliver, Value::UNDEFINED, &[record])?;
    }
    Ok(())
}
