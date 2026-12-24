//! Enlace de `sw.js` con el navegador. La API esta en JavaScript y se instala la primera vez que
//! se toca (en una ventana, solo en contexto seguro y si el integrador ofrece service workers) o
//! al arrancar el hilo de un service worker. Este modulo le da lo que no puede hacer solo: mandar
//! y recibir mensajes de [`rsm_sw::op`], resolver URL, aplicar la CSP y lanzar eventos de
//! confianza.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::fetchobj;
use crate::net::{Body, Guard, HeadersData, RequestData};
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_js::{Runtime, Value, ValueType};
use rsm_sw::op;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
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
    /// `[id, script, estado]` de quien controla el documento, o `null`: lo ultimo que dijo el
    /// navegador, guardado aunque la pagina aun no use la API.
    controller: RefCell<Option<Item>>,
    /// Cuerpo de respuestas a `fetch` aun sin mandar, por evento.
    unsent: RefCell<HashMap<u64, Vec<u8>>>,
    /// Mensajes entregados a la pagina de los que aun no se aviso al navegador.
    delivered: Cell<u32>,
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
pub fn evaluated(cx: &Cx, rt: &mut Runtime, ok: bool) {
    let global = rt.global_object();
    let fetch = crate::events::anyone_listens(cx, rt, &[global], "fetch");
    send(cx, 0, &Item::List(vec![Item::Num(f64::from(op::EVALUATED)), Item::Bool(ok), Item::Bool(fetch)]));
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

/// Un mensaje llega a la pagina: el navegador, que limita lo que tiene en vuelo hacia ella,
/// recibe el aviso despues, uno por todos los que se entreguen hasta entonces.
fn acknowledge(cx: &Cx) {
    let s = state(cx);
    if s.delivered.replace(s.delivered.get().saturating_add(1)) != 0 {
        return;
    }
    crate::eventloop::queue_task(
        cx,
        Box::new(|cx, _| {
            let count = state(cx).delivered.replace(0);
            send(cx, 0, &Item::List(vec![Item::Num(f64::from(op::DELIVERED)), Item::Num(f64::from(count))]));
            Ok(())
        }),
    );
}

/// Mensajes del navegador para este contexto: cada uno en su tarea, en orden.
#[doc(hidden)] // interno de rsm-webapi
pub fn receive(cx: &Cx, _rt: &mut Runtime, data: &[u8]) -> Res<()> {
    let s = state(cx);
    if s.broken.get() {
        return Ok(());
    }
    let items = s.stream.borrow_mut().push(data);
    let Ok(items) = items else {
        s.broken.set(true);
        return Ok(());
    };
    for it in items {
        if matches!(op::code(&it), Some(op::CONTROLLER | op::CONTROLLER_STATE)) {
            *s.controller.borrow_mut() = it.list().and_then(|m| m.get(1)).cloned();
        }
        if !s.installed.get() {
            // Sin la API puesta nadie escucha; un mensaje, en cambio, espera a quien la use.
            let Some(me) = cx.me.borrow().upgrade().filter(|_| op::code(&it) == Some(op::MESSAGE)) else { continue };
            ensure(&me, _rt, Value::UNDEFINED)?;
        }
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let f = cx.misc(rt, "swReceive");
                if f.is_undefined() {
                    return Ok(());
                }
                let v = match it.list() {
                    Some(l) if op::code(&it) == Some(op::DISPATCH) && l.get(2).and_then(op::text).as_deref() == Some("fetch") => fetch_event(cx, rt, l)?,
                    _ => to_js(cx, rt, &it)?,
                };
                let keep = rt.root(v);
                let out = call(cx, rt, f, Value::UNDEFINED, &[v]);
                drop(keep);
                out.map(|_| ())
            }),
        );
    }
    Ok(())
}

/// Lo que se contesta a una peticion hecha desde el documento en blanco de un marco: aun no puede
/// registrar ninguno, ni ve los de su pagina. `ready` se queda esperando.
fn blank_reply(it: &Item) -> Option<Item> {
    let req = match it.list()?.get(1)? {
        Item::Num(n) => *n as u32,
        _ => return None,
    };
    Some(match op::code(it)? {
        op::REGISTER => op::error(req, "InvalidStateError", "Failed to register a ServiceWorker: not supported in the initial document of a frame."),
        op::GET_REGISTRATION => op::ok(req, Item::Null),
        op::GET_REGISTRATIONS => op::ok(req, Item::List(Vec::new())),
        op::PRELOAD => op::error(req, "InvalidStateError", "The registration does not have an active worker."),
        _ => return None,
    })
}

type Native = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>>;

/// Evalua `sw.js` y le da las primitivas; `start`, el primer mensaje del hilo de un service
/// worker (`undefined` en una ventana).
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime, start: Value) -> Res<()> {
    if state(cx).installed.replace(true) {
        return Ok(());
    }
    let init = rt.eval_internal(include_str!("sw.js"), "rsm:sw").map_err(|e| cx.jerr(e))?;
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
                // El documento en blanco de un marco no es un cliente para el navegador: lo que pide
                // no sale, y lo que espera respuesta la tiene aqui.
                if rsm_webapi_core::blank::is_blank_frame(cx) {
                    if let Some(reply) = blank_reply(&it) {
                        let mut bytes = Vec::new();
                        frame(&reply, &mut bytes);
                        receive(cx, rt, &bytes)?;
                    }
                } else {
                    send(cx, 0, &it);
                }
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
        // `[bytes]` de un mensaje, con los puertos que lleva detras si lleva alguno, o `null` si
        // no puede salir de este proceso.
        (
            "ser",
            2,
            Box::new(|cx, rt, call| {
                let items = rsm_webapi_core::worker::serialize(cx, rt, call.arg(0), call.arg(1))?;
                let Ok((bytes, ports)) = rsm_webapi_core::worker::sw_export(cx, items, op::MAX_MESSAGE) else { return Ok(Value::NULL) };
                if bytes.len() > op::MAX_MESSAGE {
                    return Ok(Value::NULL);
                }
                let data = rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))?;
                let keep = rt.root(data);
                let mut out = vec![data];
                if !ports.is_empty() {
                    out.push(rt.array_buffer(&op::ports_bytes(&ports)).map_err(|e| cx.jerr(e))?);
                }
                let out = rt.array(&out).map_err(|e| cx.jerr(e));
                drop(keep);
                out
            }),
        ),
        // `[valor, puertos]` de los bytes de un mensaje, o `null` si no se puede reconstruir aqui.
        (
            "de",
            2,
            Box::new(|cx, rt, call| {
                let Some(data) = rt.buffer_bytes(call.arg(0)).map(<[u8]>::to_vec) else { return Ok(Value::NULL) };
                let ports = ports_arg(rt, call.arg(1));
                match decode(cx, rt, &data, &ports)? {
                    Some((v, ports)) => {
                        let keep: Vec<_> = std::iter::once(&v).chain(&ports).map(|&x| rt.root(x)).collect();
                        let list = rt.array(&ports).map_err(|e| cx.jerr(e))?;
                        let held = rt.root(list);
                        let out = rt.array(&[v, list]).map_err(|e| cx.jerr(e));
                        drop((keep, held));
                        out
                    }
                    None => Ok(Value::NULL),
                }
            }),
        ),
        // Un mensaje para `ServiceWorkerContainer`, en su tarea.
        (
            "deliver",
            4,
            Box::new(|cx, rt, call| {
                let Some(data) = rt.buffer_bytes(call.arg(1)).map(<[u8]>::to_vec) else { return Ok(Value::UNDEFINED) };
                let ports = ports_arg(rt, call.arg(3));
                let (target, source) = (rt.root(call.arg(0)), rt.root(call.arg(2)));
                crate::eventloop::queue_task(
                    cx,
                    Box::new(move |cx, rt| {
                        acknowledge(cx);
                        let (t, s) = (target.get(rt), source.get(rt));
                        deliver(cx, rt, t, &data, &ports, s)
                    }),
                );
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "controller",
            0,
            Box::new(|cx, rt, _| {
                let desc = state(cx).controller.borrow().clone();
                match desc {
                    Some(desc) => to_js(cx, rt, &desc),
                    None => Ok(Value::NULL),
                }
            }),
        ),
        (
            "origin",
            0,
            Box::new(|cx, rt, _| {
                let origin = cx.page.borrow().origin().serialize();
                rt.string(&origin).map_err(|e| cx.jerr(e))
            }),
        ),
        // Los eventos de confianza nacen aqui: el guion no pasa uno suyo para que se marque (con
        // `super()` cambiado, la pagina elegiria que objeto es).
        (
            "fire",
            2,
            Box::new(|cx, rt, call| {
                let target = call.arg(0);
                let ty = arg_str(cx, rt, call, 1)?;
                if crate::events::own_object(cx, rt, target) {
                    crate::events::fire_at(cx, rt, target, &ty, false, false)?;
                }
                Ok(Value::UNDEFINED)
            }),
        ),
        // Uno para las clases escritas en el guion, que le pone su prototipo y sus datos:
        // (tipo, cancelable).
        (
            "event",
            2,
            Box::new(|cx, rt, call| {
                let ty = arg_str(cx, rt, call, 0)?;
                let cancelable = rt.to_boolean(call.arg(1));
                let (ev, _) = crate::events::new_trusted_event(cx, rt, "Event", &ty, false, cancelable)?;
                Ok(ev)
            }),
        ),
        // El de `event`, en el global del service worker. Falso si algun oyente lo cancelo.
        (
            "dispatch",
            1,
            Box::new(|cx, rt, call| {
                let g = rt.global_object();
                Ok(Value::boolean(crate::events::dispatch_trusted(cx, rt, g, call.arg(0))?))
            }),
        ),
    ];
    for (name, arity, f) in fns.into_iter().chain(answering()) {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rsm_webapi_core::bind::define_native(cx, rt, n, name, v, false)?;
    }
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals, start])?;
    let receive = get(cx, rt, api, "receive")?;
    cx.set_misc(rt, "swReceive", receive);
    drop((keep, keep_init));
    Ok(())
}

/// Los puertos de un mensaje, como los da el navegador (un `ArrayBuffer`, o nada).
fn ports_arg(rt: &mut Runtime, v: Value) -> Vec<(u64, u64)> {
    rt.buffer_bytes(v).and_then(op::ports_of).unwrap_or_default()
}

/// El valor de un mensaje en este contexto y los puertos que trae. `None`: no se puede
/// reconstruir.
fn decode(cx: &Cx, rt: &mut Runtime, data: &[u8], ports: &[(u64, u64)]) -> Res<Option<(Value, Vec<Value>)>> {
    let Some(items) = rsm_webapi_core::message::decode(data, ports) else { return Ok(None) };
    match rsm_webapi_core::worker::deserialize_ports(cx, rt, items) {
        Ok(got) => Ok(Some(got)),
        Err(e) if cx.is_term(e) => Err(e),
        Err(_) => Ok(None),
    }
}

/// `message` en el contenedor de la ventana, o `messageerror` si el valor no se puede
/// reconstruir.
fn deliver(cx: &Cx, rt: &mut Runtime, target: Value, data: &[u8], ports: &[(u64, u64)], source: Value) -> Res<()> {
    let origin = cx.page.borrow().origin().serialize();
    let value = decode(cx, rt, data, ports)?;
    let Some((v, ports)) = value else {
        let (ev, d) = crate::events::new_trusted_event(cx, rt, "MessageEvent", "messageerror", false, false)?;
        let keep = rt.root(ev);
        crate::events::with_event(cx, d, |e| {
            e.set_str("origin", Some(origin.as_str().into()));
        });
        cx.slot_set(rt, ev, "source", source)?;
        let t = crate::events::target_of(cx, rt, target)?;
        let out = crate::events::dispatch(cx, rt, t, target, ev, d);
        drop(keep);
        return out.map(|_| ());
    };
    let keep: Vec<_> = std::iter::once(&v).chain(&ports).map(|&x| rt.root(x)).collect();
    let out = crate::eventloop::deliver_message_ports(cx, rt, target, v, &origin, source, &ports);
    drop(keep);
    out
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

/// `[DISPATCH, evento, "fetch", peticion, clientId, resultingClientId]` como lo recibe `sw.js`: la
/// peticion, ya como `Request`.
fn fetch_event(cx: &Cx, rt: &mut Runtime, l: &[Item]) -> Res<Value> {
    let at = |l: &[Item], i: usize| l.get(i).and_then(op::text).unwrap_or_default();
    let parts = l.get(3).and_then(Item::list).unwrap_or(&[]);
    let pairs = parts.get(2).and_then(Item::list).unwrap_or(&[]).iter().filter_map(Item::list);
    let headers: Vec<(String, String)> = pairs.map(|h| (at(h, 0), at(h, 1))).collect();
    let data = || RequestData {
        url: at(parts, 0),
        method: at(parts, 1),
        body: match parts.get(3) {
            Some(Item::Bytes(b)) => Body::Bytes(b.to_vec().into()),
            _ => Body::None,
        },
        destination: at(parts, 4),
        mode: at(parts, 5),
        credentials: at(parts, 6),
        cache: at(parts, 7),
        redirect: at(parts, 8),
        referrer: at(parts, 9),
        referrer_policy: at(parts, 10),
        integrity: String::new(),
        keepalive: false,
        priority: Default::default(),
        used: false,
    };
    // Con precarga, la peticion que el hilo hace en cuanto llega el evento: la marca dice al
    // navegador que es la de su precarga, que ya esta en camino.
    let marked = l.get(6).and_then(Item::bool).unwrap_or(false).then(|| {
        let mut marked = headers.clone();
        marked.push((op::PRELOAD_HEADER.into(), "true".into()));
        marked
    });
    let request = fetchobj::request_object(cx, rt, data(), HeadersData { list: headers, guard: Guard::Immutable })?;
    let keep = rt.root(request);
    let preload = match marked {
        Some(list) => fetchobj::request_object(cx, rt, data(), HeadersData { list, guard: Guard::Immutable })?,
        None => Value::UNDEFINED,
    };
    let keep_preload = rt.root(preload);
    let mut out = Vec::with_capacity(7);
    let mut held = Vec::with_capacity(7);
    for i in 0..7 {
        let v = match i {
            3 => request,
            6 => preload,
            _ => to_js(cx, rt, l.get(i).unwrap_or(&Item::Undef))?,
        };
        held.push(rt.root(v));
        out.push(v);
    }
    let a = rt.array(&out).map_err(|e| cx.jerr(e));
    drop((held, keep, keep_preload));
    a
}

/// El primer argumento, un numero de evento.
fn event_of(call: &rsm_js::CallInfo) -> u64 {
    call.arg(0).as_number().unwrap_or(0.0).max(0.0) as u64
}

fn body(cx: &Cx, event: u64, bytes: Vec<u8>) {
    send(cx, 0, &Item::List(vec![Item::Num(f64::from(op::BODY)), Item::Num(event as f64), Item::Bytes(bytes)]));
}

/// Manda lo que quede del cuerpo de `event`.
fn flush(cx: &Cx, event: u64) {
    let left = state(cx).unsent.borrow_mut().remove(&event);
    if let Some(bytes) = left.filter(|b| !b.is_empty()) {
        body(cx, event, bytes);
    }
}

/// Anade al cuerpo de `event`. Sale en mensajes grandes, y lo que sobre al acabar la tarea: un
/// flujo de muchos trozos pequenos no puede ser un mensaje por trozo.
fn append(cx: &Cx, event: u64, bytes: &[u8]) {
    let (mut full, later) = {
        let mut unsent = state(cx).unsent.borrow_mut();
        let buffer = unsent.entry(event).or_default();
        let was_empty = buffer.is_empty();
        buffer.extend_from_slice(bytes);
        let mut full = Vec::new();
        while buffer.len() >= op::MAX_BODY_CHUNK {
            let rest = buffer.split_off(op::MAX_BODY_CHUNK);
            full.push(std::mem::replace(buffer, rest));
        }
        // Si ya habia algo, su tarea esta en la cola.
        let later = (was_empty || !full.is_empty()) && !buffer.is_empty();
        (full, later)
    };
    for bytes in full.drain(..) {
        body(cx, event, bytes);
    }
    if later {
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, _| {
                flush(cx, event);
                Ok(())
            }),
        );
    }
}

/// Manda `RESPOND` por una `Response`: `null` si no se puede dar; si no, si le sigue un cuerpo.
fn respond(cx: &Cx, rt: &mut Runtime, event: u64, response: Value) -> Res<Value> {
    let Some(p) = fetchobj::response_parts(cx, rt, response)? else { return Ok(Value::NULL) };
    if p.unusable || p.ty == "error" {
        return Ok(Value::NULL);
    }
    let pair = |(n, v): &(String, String)| Item::List(vec![Item::str(n), Item::str(v)]);
    let it = Item::List(vec![
        Item::Num(f64::from(op::RESPOND)),
        Item::Num(event as f64),
        Item::str(&p.ty),
        Item::Num(f64::from(p.status)),
        Item::str(&p.status_text),
        Item::str(&p.url),
        Item::Bool(p.redirected),
        Item::List(p.headers.iter().map(pair).collect()),
        Item::Bool(!p.null_body),
        Item::str(&p.marks.join(",")),
    ]);
    if op::check(&it).is_err() {
        return Ok(Value::NULL);
    }
    send(cx, 0, &it);
    Ok(Value::boolean(!p.null_body))
}

/// Las primitivas de las respuestas a `fetch`.
fn answering() -> Vec<(&'static str, u32, Native)> {
    vec![
        ("respond", 2, Box::new(|cx, rt, call| respond(cx, rt, event_of(call), call.arg(1)))),
        // Un lector del cuerpo que no pasa por nada de la pagina: cada llamada da el trozo
        // siguiente.
        ("reader", 1, Box::new(|cx, rt, call| rsm_webapi_core::data::stream_hook(cx, rt, "hostReader", &[call.arg(0)]))),
        ("cancel", 1, Box::new(|cx, rt, call| rsm_webapi_core::data::stream_hook(cx, rt, "hostCancel", &[call.arg(0)]))),
        // Bytes de un trozo, o -1 si no es un `Uint8Array`.
        (
            "length",
            1,
            Box::new(|_, rt, call| {
                let v = call.arg(0);
                let len = rt.buffer_bytes(v).filter(|_| rt.typed_array_type(v) == Some("Uint8Array")).map(<[u8]>::len);
                Ok(Value::number(len.map_or(-1.0, |n| n as f64)))
            }),
        ),
        // Toma de `chunk`, desde `from`, hasta `credit` bytes para mandar; devuelve cuantos.
        (
            "chunk",
            4,
            Box::new(|cx, rt, call| {
                let number = |i: usize| call.arg(i).as_number().unwrap_or(0.0).max(0.0) as usize;
                let (from, credit) = (number(2), number(3));
                let rest = rt.buffer_bytes(call.arg(1)).and_then(|b| b.get(from..)).unwrap_or(&[]);
                let bytes = rest[..rest.len().min(credit)].to_vec();
                append(cx, event_of(call), &bytes);
                Ok(Value::number(bytes.len() as f64))
            }),
        ),
        // El fin del cuerpo, detras de lo que quede.
        (
            "end",
            2,
            Box::new(|cx, rt, call| {
                let event = event_of(call);
                flush(cx, event);
                let ok = Item::Bool(rt.to_boolean(call.arg(1)));
                send(cx, 0, &Item::List(vec![Item::Num(f64::from(op::BODY_END)), Item::Num(event as f64), ok]));
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "abort",
            2,
            Box::new(|cx, rt, call| {
                let signal = cx.slot_get(rt, call.arg(0), "signal")?;
                crate::eventloop::signal_abort(cx, rt, signal, call.arg(1))?;
                Ok(Value::UNDEFINED)
            }),
        ),
    ]
}

/// Lo que manda `sw.js` (cadenas, numeros, booleanos, `null`, `undefined` y listas).
fn from_js(cx: &Cx, rt: &mut Runtime, v: Value, depth: u32) -> Res<Item> {
    Ok(match rt.type_of(v) {
        ValueType::Undefined => Item::Undef,
        ValueType::Null => Item::Null,
        ValueType::Boolean => Item::Bool(rt.to_boolean(v)),
        ValueType::Number => Item::Num(v.as_number().unwrap_or(f64::NAN)),
        ValueType::String => Item::Str(rt.value_to_utf16(v).map_err(|e| cx.jerr(e))?),
        ValueType::Object if rt.buffer_bytes(v).is_some_and(|b| b.len() <= op::MAX_MESSAGE) => {
            Item::Bytes(rt.buffer_bytes(v).map(<[u8]>::to_vec).unwrap_or_default())
        }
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
