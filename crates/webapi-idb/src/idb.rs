//! IndexedDB en la ventana y en los workers.
//!
//! La API (las interfaces `IDB*`) esta en JavaScript (`idb.js`), con las primitivas capturadas
//! antes que la pagina, y se instala la primera vez que se toca uno de sus nombres. Los datos
//! no estan aqui: viven en el proceso navegador (`rsm-idb`), con el que se habla con mensajes
//! asincronos ([`crate::Host::idb_send`] y [`crate::Window::idb_message`]) en el formato de
//! `rsm_idb::tlv`. Este modulo da al JavaScript lo que no puede hacer solo:
//!
//! - pasar listas a bytes y al reves, y el clonado estructurado de los valores (los bytes de
//!   `message.rs`, con `Blob`, `ArrayBuffer`, `Date`, `Map`...);
//! - evaluar rutas de claves sobre el clon (lo mismo que hace el navegador para los indices:
//!   [`extractor`]);
//! - despachar eventos con la ruta peticion, transaccion y base de datos, sabiendo si un
//!   oyente lanzo una excepcion;
//! - el punto de limpieza de transacciones al final de cada tarea, y una tarea que entrega las
//!   respuestas de una en una con un punto de control de microtareas entre el evento y lo que
//!   sigue (asi una promesa resuelta en `onsuccess` aun ve activa la transaccion).
//!
//! En un worker, los mensajes suben a la ventana que lo creo, que los reenvia con el numero del
//! worker como contexto; las respuestas bajan por el mismo camino.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use crate::worker::{HostItem, Item as CItem};
use rsm_idb::tlv::{Item, frame};
use rsm_idb::{Extracted, Key, KeyPath};
use rsm_js::{Runtime, Value, ValueType};
use std::rc::Rc;

/// Bytes de un valor guardado como mucho (el clon ya en bytes).
pub const MAX_VALUE_BYTES: usize = rsm_idb::engine::MAX_VALUE;
/// Profundidad de listas al pasar de JavaScript a bytes.
const MAX_LIST_DEPTH: u32 = rsm_idb::tlv::MAX_DEPTH - 2;
/// Pasos (eventos) que se atienden por tarea.
const STEPS_PER_TASK: usize = 512;

/// Nombres globales que instalan la API la primera vez que se leen.
const NAMES: &[&str] = &[
    "indexedDB",
    "IDBFactory",
    "IDBRequest",
    "IDBOpenDBRequest",
    "IDBDatabase",
    "IDBTransaction",
    "IDBObjectStore",
    "IDBIndex",
    "IDBCursor",
    "IDBCursorWithValue",
    "IDBKeyRange",
    "IDBRecord",
];

/// Nombre global de IndexedDB (tambien existe en los workers).
#[doc(hidden)] // interno de rsm-webapi
pub fn is_global(name: &str) -> bool {
    NAMES.contains(&name) || name == "IDBVersionChangeEvent"
}

// ---- instalacion ----

/// Accesores perezosos de los nombres globales.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c = cx.clone();
    let inst = rt.new_function("", 0, move |rt, _| {
        ensure(&c, rt)?;
        Ok(Value::UNDEFINED)
    });
    let boot = rt
        .eval_internal(
            "(function (install, names) { 'use strict'; const g = globalThis, dp = Object.defineProperty, p = Object.getPrototypeOf(g); if (p === null || p === Object.prototype) return;\
             for (let i = 0; i < names.length; i++) { const n = names[i]; dp(p, n, { get() { install(); return g[n]; }, set(v) { dp(g, n, { __proto__: null, value: v, writable: true, configurable: true, enumerable: n === 'indexedDB' }); },\
                 enumerable: n === 'indexedDB', configurable: true }); } })",
            "rsm:idb-boot",
        )
        .map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    Ok(())
}

/// Evalua `idb.js` y le da las primitivas.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if cx.idb.installed.replace(true) {
        return Ok(());
    }
    let init = rt.eval_internal(include_str!("idb.js"), "rsm:idb").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    let fns: Vec<(&str, u32, Box<dyn Fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>>)> = vec![
        (
            "send",
            1,
            Box::new(|cx, rt, call| {
                let it = to_item(cx, rt, call.arg(0), 0)?;
                frame(&it, &mut cx.idb.out.borrow_mut());
                cx.idb.activity.set(true);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "ser",
            1,
            Box::new(|cx, rt, call| {
                let mut items = crate::worker::serialize(cx, rt, call.arg(0), Value::UNDEFINED)?;
                crate::message::materialize(cx, &mut items).map_err(|m| dom_err(cx, rt, "DataCloneError", m))?;
                let (bytes, ports) = crate::message::encode(&items, MAX_VALUE_BYTES).map_err(|m| dom_err(cx, rt, "DataCloneError", m))?;
                if !ports.is_empty() {
                    return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned."));
                }
                if bytes.len() > MAX_VALUE_BYTES {
                    return Err(dom_err(cx, rt, "DataCloneError", "The value is too large to be stored."));
                }
                rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))
            }),
        ),
        (
            "deser",
            1,
            Box::new(|cx, rt, call| {
                let Some(b) = rt.buffer_bytes(call.arg(0)).map(<[u8]>::to_vec) else { return Ok(Value::UNDEFINED) };
                let Some(items) = crate::message::decode(&b, &[]) else { return Err(dom_err(cx, rt, "DataCloneError", "The stored value could not be read.")) };
                let (v, _) = crate::worker::deserialize_ports(cx, rt, items)?;
                Ok(v)
            }),
        ),
        (
            "extract",
            2,
            Box::new(|cx, rt, call| {
                let Some(b) = rt.buffer_bytes(call.arg(0)).map(<[u8]>::to_vec) else { return Ok(Value::NULL) };
                let Some(path) = path_of(cx, rt, call.arg(1))? else { return Ok(Value::NULL) };
                match extract(&b, &path, false) {
                    Extracted::None => Ok(Value::UNDEFINED),
                    Extracted::Invalid => Ok(Value::NULL),
                    Extracted::Keys(k) => match k.first() {
                        Some(k) => from_item(cx, rt, &k.to_item()),
                        None => Ok(Value::NULL),
                    },
                }
            }),
        ),
        (
            "injectable",
            2,
            Box::new(|cx, rt, call| {
                let Some(b) = rt.buffer_bytes(call.arg(0)).map(<[u8]>::to_vec) else { return Ok(Value::FALSE) };
                let Some(KeyPath::String(p)) = path_of(cx, rt, call.arg(1))? else { return Ok(Value::FALSE) };
                Ok(Value::boolean(injectable(&b, &p)))
            }),
        ),
        (
            "binary",
            1,
            // Una clave binaria puede venir de un SharedArrayBuffer (como Chrome): se copia.
            Box::new(|cx, rt, call| match rt.allow_shared_bytes(call.arg(0)).map(|b| b.into_owned()) {
                Some(b) => rt.array_buffer(&b).map_err(|e| cx.jerr(e)),
                None => Ok(Value::NULL),
            }),
        ),
        ("dispatch", 8, Box::new(dispatch)),
        (
            "allowed",
            0,
            Box::new(|cx, _, _| {
                // El documento inicial en blanco de un marco no tiene canal propio con el navegador.
                let o = cx.page.borrow().origin();
                Ok(Value::boolean(!o.is_opaque() && !crate::blank::is_blank_frame(cx)))
            }),
        ),
        ("blocked", 0, Box::new(|cx, _, _| Ok(Value::boolean(cx.page.borrow().data_blocked)))),
        (
            "wake",
            0,
            Box::new(|cx, _, _| {
                cx.idb.woken.set(true);
                cx.idb.activity.set(true);
                schedule(cx);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "cleanupNeeded",
            0,
            Box::new(|cx, _, _| {
                cx.idb.cleanup.set(true);
                Ok(Value::UNDEFINED)
            }),
        ),
    ];
    for (name, arity, f) in fns {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rt.define_property(n, name, v, false).map_err(|e| cx.jerr(e))?;
    }
    // Las `DOMStringList` son las de la ventana (hay una sola interfaz).
    let list = cx.misc(rt, "stringList");
    rt.define_property(n, "stringList", list, false).map_err(|e| cx.jerr(e))?;
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals])?;
    for (k, name) in [("receive", "idbReceive"), ("step", "idbStep"), ("cleanup", "idbCleanup"), ("busy", "idbBusy")] {
        let v = get(cx, rt, api, k)?;
        cx.set_misc(rt, name, v);
    }
    drop(keep);
    Ok(())
}

/// Ruta de claves de JavaScript (cadena o array de cadenas).
fn path_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<KeyPath>> {
    let it = to_item(cx, rt, v, 0)?;
    Ok(KeyPath::from_item(&it).flatten())
}

// ---- listas de JavaScript <-> elementos ----

fn to_item(cx: &Cx, rt: &mut Runtime, v: Value, depth: u32) -> Res<Item> {
    Ok(match rt.type_of(v) {
        ValueType::Undefined => Item::Undef,
        ValueType::Null => Item::Null,
        ValueType::Boolean => Item::Bool(v == Value::TRUE),
        ValueType::Number => Item::Num(v.as_number().unwrap_or(0.0)),
        ValueType::String => Item::Str(rt.value_to_utf16(v).map_err(|e| cx.jerr(e))?),
        _ if rt.is_array_value(v) => {
            if depth >= MAX_LIST_DEPTH {
                return Err(dom_err(cx, rt, "DataError", "The key is nested too deeply."));
            }
            let n = get(cx, rt, v, "length")?.as_number().unwrap_or(0.0) as u32;
            let mut l = Vec::with_capacity((n as usize).min(1 << 16));
            for i in 0..n {
                let e = rt.get_index(v, i).map_err(|e| cx.jerr(e))?;
                l.push(to_item(cx, rt, e, depth + 1)?);
            }
            Item::List(l)
        }
        _ => match rt.buffer_bytes(v) {
            Some(b) => Item::Bytes(b.to_vec()),
            // Fecha de una clave: `{ d: milisegundos }`.
            None => Item::Date(get(cx, rt, v, "d")?.as_number().unwrap_or(f64::NAN)),
        },
    })
}

fn from_item(cx: &Cx, rt: &mut Runtime, it: &Item) -> Res<Value> {
    Ok(match it {
        Item::Undef => Value::UNDEFINED,
        Item::Null => Value::NULL,
        Item::Bool(b) => Value::boolean(*b),
        Item::Num(n) => Value::number(*n),
        Item::Date(n) => {
            let o = rt.object();
            rt.define_property(o, "d", Value::number(*n), true).map_err(|e| cx.jerr(e))?;
            o
        }
        Item::Str(s) => rt.string_utf16(s)?,
        Item::Bytes(b) => rt.array_buffer(b).map_err(|e| cx.jerr(e))?,
        Item::List(l) => {
            // Los elementos se crean como propios: sin pasar por setters del prototipo.
            let mut vals = Vec::with_capacity(l.len());
            let mut keep = Vec::with_capacity(l.len());
            for x in l {
                let v = from_item(cx, rt, x)?;
                keep.push(rt.root(v));
                vals.push(v);
            }
            let a = rt.array(&vals)?;
            drop(keep);
            a
        }
    })
}

// ---- eventos ----

/// `dispatch(objetivo, tipo, clase, burbujea, cancelable, padres, versionVieja, versionNueva)`:
/// bit 0 si se cancelo, bit 1 si algun oyente lanzo.
fn dispatch(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let target = call.arg(0);
    let ty = to_str(cx, rt, call.arg(1))?;
    let class = to_str(cx, rt, call.arg(2))?;
    let class = if class == "IDBVersionChangeEvent" { "IDBVersionChangeEvent" } else { "Event" };
    let (bubbles, cancelable) = (rt.to_boolean(call.arg(3)), rt.to_boolean(call.arg(4)));
    let parents = list_from(cx, rt, call.arg(5), 8)?;
    let mut path = vec![target];
    path.extend(parents);
    if !path.iter().all(|&v| crate::events::own_object(cx, rt, v)) || !crate::events::anyone_listens(cx, rt, &path, &ty) {
        return Ok(Value::number(0.0));
    }
    let (ev, d) = crate::events::new_event(cx, rt, class, &ty, bubbles, cancelable)?;
    let keep = rt.root(ev);
    crate::events::with_event(cx, d, |e| e.trusted = true);
    if class == "IDBVersionChangeEvent" {
        let old = call.arg(6).as_number().unwrap_or(0.0);
        crate::events::with_event(cx, d, |e| e.set_num("oldVersion", old));
        cx.slot_set(rt, ev, "newVersion", if call.arg(7).is_number() { call.arg(7) } else { Value::NULL })?;
    }
    let before = crate::events::reported();
    let ok = crate::events::dispatch_along(cx, rt, &path, ev, d)?;
    let threw = crate::events::reported() != before;
    drop(keep);
    Ok(Value::number(f64::from(u8::from(!ok) | (u8::from(threw) << 1))))
}

// ---- entrada y salida ----

/// Bytes de respuestas del navegador (o, en un worker, de la ventana).
#[doc(hidden)] // interno de rsm-webapi
pub fn receive(cx: &Cx, data: &[u8]) {
    if cx.idb.broken.get() {
        return;
    }
    let frames = cx.idb.stream.borrow_mut().push(data);
    match frames {
        Ok(f) => cx.idb.inbox.borrow_mut().extend(f),
        Err(_) => {
            cx.idb.broken.set(true);
            cx.console(crate::host::ConsoleLevel::Error, "IndexedDB: malformed reply from the browser; IndexedDB stops working in this page.");
            return;
        }
    }
    schedule(cx);
}

/// Encola la tarea que atiende las respuestas, si hace falta.
fn schedule(cx: &Cx) {
    if cx.idb.queued.get() || (cx.idb.inbox.borrow().is_empty() && !cx.idb.woken.get()) {
        return;
    }
    if cx.page.borrow().ev.tasks.len() >= crate::limits::MAX_TASKS {
        return;
    }
    cx.idb.queued.set(true);
    crate::eventloop::queue_task(cx, Box::new(drain));
}

/// Tarea: entrega respuestas y pasos del JavaScript, con microtareas entre ellos.
fn drain(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    cx.idb.woken.set(false);
    cx.idb.activity.set(true);
    let r = drain_inner(cx, rt);
    cx.idb.queued.set(false);
    schedule(cx);
    r
}

fn drain_inner(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let (recv, step) = (cx.misc(rt, "idbReceive"), cx.misc(rt, "idbStep"));
    if recv.is_undefined() {
        cx.idb.inbox.borrow_mut().clear();
        return Ok(());
    }
    let mut steps = 0;
    loop {
        // Primero lo que ya tiene pendiente el JavaScript; luego la siguiente respuesta.
        let more = match call(cx, rt, step, Value::UNDEFINED, &[]) {
            Ok(v) => v,
            Err(e) if cx.is_term(e) => return Err(e),
            Err(e) => {
                crate::events::report_exception(cx, rt, e)?;
                Value::TRUE
            }
        };
        if rt.has_pending_microtasks() {
            checkpoint(cx, rt)?;
        }
        steps += 1;
        if steps >= STEPS_PER_TASK {
            cx.idb.woken.set(true);
            break;
        }
        if rt.to_boolean(more) {
            continue;
        }
        let Some(it) = cx.idb.inbox.borrow_mut().pop_front() else { break };
        // Sin memoria para la respuesta: su peticion recibe un error (R_ERROR) y no se queda sin resolver.
        let v = match from_item(cx, rt, &it) {
            Err(e) if !cx.is_term(e) => from_item(
                cx,
                rt,
                &Item::List(vec![
                    Item::Num(105.0),
                    match &it {
                        Item::List(l) => l.get(1).cloned().unwrap_or(Item::Null),
                        _ => Item::Null,
                    },
                    Item::str("UnknownError"),
                    Item::str("Out of memory"),
                ]),
            )?,
            r => r?,
        };
        if let Err(e) = call(cx, rt, recv, Value::UNDEFINED, &[v]) {
            if cx.is_term(e) {
                return Err(e);
            }
            crate::events::report_exception(cx, rt, e)?;
        }
    }
    Ok(())
}

fn checkpoint(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    if let Err(e) = rt.run_microtasks() {
        let v = cx.jerr(e);
        crate::events::report_exception(cx, rt, v)?;
    }
    Ok(())
}

/// Final de cada tarea: transacciones creadas en ella pasan a inactivas (y quiza se
/// confirman), y lo escrito sale hacia el navegador.
#[doc(hidden)] // interno de rsm-webapi
pub fn after_task(cx: &Cx, rt: &mut Runtime) {
    if cx.idb.cleanup.replace(false) {
        cx.idb.activity.set(true);
        let f = cx.misc(rt, "idbCleanup");
        if !f.is_undefined() {
            let _ = cx.invoke(rt, f, Value::UNDEFINED, &[]);
        }
    }
    if cx.idb.installed.get() && cx.idb.activity.replace(false) {
        let f = cx.misc(rt, "idbBusy");
        let b = !f.is_undefined() && rt.call_function(f, Value::UNDEFINED, &[]).is_ok_and(|v| v == Value::TRUE);
        cx.idb.busy.set(b);
    }
    flush(cx);
    schedule(cx);
}

pub(crate) fn flush(cx: &Cx) {
    let out = std::mem::take(&mut *cx.idb.out.borrow_mut());
    if !out.is_empty() {
        cx.host().idb_send(0, out);
    }
}

// ---- rutas de claves sobre el clon ----

/// Funcion del motor del navegador para evaluar rutas sobre valores guardados.
pub fn extractor() -> rsm_idb::Extractor {
    std::sync::Arc::new(|v: &[u8], p: &KeyPath, multi: bool| extract(v, p, multi))
}

/// Funcion del motor del navegador para guardar las claves generadas dentro de los valores.
pub fn injector() -> rsm_idb::Injector {
    std::sync::Arc::new(|v: &[u8], p: &[u16], k: &Key| inject(v, p, k))
}

/// Profundidad maxima al recorrer un clon.
const MAX_WALK: u32 = 256;

/// Un clon en su forma plana (la del serializador de `worker.rs`).
struct Clone {
    items: Vec<CItem>,
    /// Numero de objeto -> posicion de su etiqueta.
    objs: Vec<usize>,
}

/// Valor alcanzado por una ruta.
enum Val {
    Node(usize),
    Num(f64),
    Str(Vec<u16>),
}

fn tag(items: &[CItem], pos: usize) -> Option<u32> {
    match items.get(pos)? {
        CItem::Num(n) => Some(*n as u32),
        _ => None,
    }
}

fn num_at(items: &[CItem], pos: usize) -> Option<f64> {
    match items.get(pos)? {
        CItem::Num(n) => Some(*n),
        _ => None,
    }
}

impl Clone {
    fn parse(bytes: &[u8]) -> Option<Clone> {
        let items = crate::message::decode(bytes, &[])?;
        let mut objs = Vec::new();
        let end = scan(&items, 0, 0, &mut Some(&mut objs))?;
        (end == items.len()).then_some(Clone { items, objs })
    }

    /// Sigue las referencias.
    fn deref(&self, pos: usize) -> Option<usize> {
        if tag(&self.items, pos)? == 7 {
            let i = num_at(&self.items, pos + 1)? as usize;
            return self.objs.get(i).copied();
        }
        Some(pos)
    }

    /// Propiedad propia de un objeto o array.
    fn prop(&self, pos: usize, name: &[u16]) -> Option<usize> {
        let t = tag(&self.items, pos)?;
        let start = match t {
            20 => pos + 3,
            21 => pos + 2,
            _ => return None,
        };
        let n = num_at(&self.items, start - 1)? as usize;
        let mut p = start;
        for _ in 0..n {
            if let Some(CItem::Str(k)) = self.items.get(p)
                && k.as_slice() == name
            {
                return Some(p + 1);
            }
            p = self.skip(p + 1)?;
        }
        None
    }

    fn skip(&self, pos: usize) -> Option<usize> {
        scan(&self.items, pos, 0, &mut None)
    }

    fn host(&self, pos: usize) -> Option<&HostItem> {
        match self.items.get(pos + 1)? {
            CItem::Host(h) => Some(h),
            _ => None,
        }
    }

    fn eval(&self, mut v: Val, ids: &[&[u16]]) -> Option<Val> {
        for id in ids {
            let len: &[u16] = &[108, 101, 110, 103, 116, 104];
            v = match v {
                Val::Str(s) if *id == len => Val::Num(s.len() as f64),
                Val::Num(_) | Val::Str(_) => return None,
                Val::Node(p) => {
                    let p = self.deref(p)?;
                    match tag(&self.items, p)? {
                        5 if *id == len => match self.items.get(p + 1)? {
                            CItem::Str(s) => Val::Num(s.len() as f64),
                            _ => return None,
                        },
                        0..=6 => return None,
                        20 if *id == len => Val::Num(num_at(&self.items, p + 1)?),
                        20 | 21 => Val::Node(self.prop(p, id)?),
                        22 | 26 => match self.host(p)? {
                            HostItem::Blob { bytes, ty, file } => {
                                let s = String::from_utf16(id).ok()?;
                                match (s.as_str(), file) {
                                    ("size", _) => Val::Num(bytes.len() as f64),
                                    ("type", _) => Val::Str(ty.encode_utf16().collect()),
                                    ("name", Some((n, _))) => Val::Str(n.encode_utf16().collect()),
                                    ("lastModified", Some((_, t))) => Val::Num(*t),
                                    _ => return None,
                                }
                            }
                            _ => return None,
                        },
                        _ => return None,
                    }
                }
            };
        }
        Some(v)
    }

    /// Convierte a clave (con `seen` para los ciclos de arrays).
    fn key(&self, v: &Val, seen: &mut Vec<usize>, depth: u32) -> Option<Key> {
        if depth > MAX_WALK {
            return None;
        }
        Some(match v {
            Val::Num(n) if !n.is_nan() => Key::Number(*n),
            Val::Num(_) => return None,
            Val::Str(s) => Key::String(s.clone()),
            Val::Node(p) => {
                let p = self.deref(*p)?;
                match tag(&self.items, p)? {
                    4 => {
                        let n = num_at(&self.items, p + 1)?;
                        if n.is_nan() {
                            return None;
                        }
                        Key::Number(if n == 0.0 { 0.0 } else { n })
                    }
                    5 => match self.items.get(p + 1)? {
                        CItem::Str(s) => Key::String(s.clone()),
                        _ => return None,
                    },
                    12 => {
                        let n = num_at(&self.items, p + 1)?;
                        if !n.is_finite() {
                            return None;
                        }
                        Key::Date(n)
                    }
                    14 | 29 => match self.items.get(p + 1)? {
                        CItem::Bytes(b) => Key::Binary(b.clone()),
                        _ => return None,
                    },
                    15 | 16 => {
                        let bpos = self.deref(if tag(&self.items, p)? == 15 { p + 2 } else { p + 1 })?;
                        let CItem::Bytes(b) = self.items.get(bpos + 1)? else { return None };
                        let after = self.skip(if tag(&self.items, p)? == 15 { p + 2 } else { p + 1 })?;
                        let off = num_at(&self.items, after)? as usize;
                        let size = if tag(&self.items, p)? == 15 {
                            let CItem::Str(name) = self.items.get(p + 1)? else { return None };
                            elem_size(&String::from_utf16_lossy(name))?
                        } else {
                            1
                        };
                        // Sin longitud, la vista sigue a su buffer hasta el final.
                        let len = match self.items.get(after + 1)? {
                            CItem::Undef => b.len().checked_sub(off)? / size,
                            _ => num_at(&self.items, after + 1)? as usize,
                        };
                        Key::Binary(b.get(off..off.checked_add(len.checked_mul(size)?)?)?.to_vec())
                    }
                    20 => {
                        if seen.contains(&p) {
                            return None;
                        }
                        seen.push(p);
                        let len = num_at(&self.items, p + 1)? as usize;
                        if len > (1 << 20) {
                            return None;
                        }
                        let mut out = Vec::with_capacity(len.min(1024));
                        for i in 0..len {
                            let name: Vec<u16> = i.to_string().encode_utf16().collect();
                            let e = self.prop(p, &name)?;
                            out.push(self.key(&Val::Node(e), seen, depth + 1)?);
                        }
                        seen.pop();
                        Key::Array(out)
                    }
                    _ => return None,
                }
            }
        })
    }

    fn root(&self) -> Val {
        Val::Node(0)
    }
}

/// Recorre un valor (registrando sus objetos si hay donde); devuelve la posicion siguiente.
fn scan(items: &[CItem], pos: usize, depth: u32, objs: &mut Option<&mut Vec<usize>>) -> Option<usize> {
    if depth > MAX_WALK {
        return None;
    }
    let t = tag(items, pos)?;
    if !matches!(t, 0..=7)
        && let Some(o) = objs.as_mut()
    {
        o.push(pos);
    }
    Some(match t {
        0..=3 => pos + 1,
        4..=12 | 14 | 22 | 25 | 26 => pos + 2,
        13 | 29 => pos + 3,
        15 => scan(items, pos + 2, depth + 1, objs)? + 2,
        16 => scan(items, pos + 1, depth + 1, objs)? + 2,
        17 | 18 => {
            let n = num_at(items, pos + 1)? as usize;
            let n = if t == 17 { n.checked_mul(2)? } else { n };
            let mut p = pos + 2;
            for _ in 0..n {
                p = scan(items, p, depth + 1, objs)?;
            }
            p
        }
        19 => pos + 4,
        32 => pos + 3,
        34 => pos + 4,
        35 => scan(items, pos + 4, depth + 1, objs)?,
        20 | 21 => {
            let start = if t == 20 { pos + 3 } else { pos + 2 };
            let n = num_at(items, start - 1)? as usize;
            let mut p = start;
            for _ in 0..n {
                p = scan(items, p + 1, depth + 1, objs)?;
            }
            p
        }
        _ => return None,
    })
}

fn elem_size(name: &str) -> Option<usize> {
    Some(match name {
        "Int8Array" | "Uint8Array" | "Uint8ClampedArray" => 1,
        "Int16Array" | "Uint16Array" | "Float16Array" => 2,
        "Int32Array" | "Uint32Array" | "Float32Array" => 4,
        "Float64Array" | "BigInt64Array" | "BigUint64Array" => 8,
        _ => return None,
    })
}

/// Evalua una ruta de claves sobre los bytes de un clon.
pub fn extract(value: &[u8], path: &KeyPath, multi: bool) -> Extracted {
    let Some(c) = Clone::parse(value) else { return Extracted::Invalid };
    let one = |s: &[u16]| -> Option<Option<Val>> {
        let ids = KeyPath::parts(s);
        Some(c.eval(c.root(), &ids))
    };
    match path {
        KeyPath::String(s) => {
            let Some(Some(v)) = one(s) else { return Extracted::None };
            if multi
                && let Val::Node(p) = &v
                && let Some(p) = c.deref(*p)
                && tag(&c.items, p) == Some(20)
            {
                let Some(len) = num_at(&c.items, p + 1) else { return Extracted::Invalid };
                let mut keys = Vec::new();
                for i in 0..(len as usize).min(1 << 20) {
                    let name: Vec<u16> = i.to_string().encode_utf16().collect();
                    if let Some(e) = c.prop(p, &name)
                        && let Some(k) = c.key(&Val::Node(e), &mut vec![p], 0)
                        && !keys.contains(&k)
                    {
                        keys.push(k);
                    }
                }
                return Extracted::Keys(keys);
            }
            match c.key(&v, &mut Vec::new(), 0) {
                Some(k) => Extracted::Keys(vec![k]),
                None => Extracted::Invalid,
            }
        }
        KeyPath::Array(parts) => {
            let mut out = Vec::with_capacity(parts.len());
            for s in parts {
                match one(s) {
                    Some(Some(v)) => match c.key(&v, &mut Vec::new(), 0) {
                        Some(k) => out.push(k),
                        None => return Extracted::Invalid,
                    },
                    _ => return Extracted::None,
                }
            }
            Extracted::Keys(vec![Key::Array(out)])
        }
    }
}

/// Posiciones de las referencias (etiqueta 7) de un clon.
fn refs(items: &[CItem], pos: usize, depth: u32, out: &mut Vec<usize>) -> Option<usize> {
    if depth > MAX_WALK {
        return None;
    }
    let t = tag(items, pos)?;
    if t == 7 {
        out.push(pos);
    }
    Some(match t {
        15 => refs(items, pos + 2, depth + 1, out)? + 2,
        16 => refs(items, pos + 1, depth + 1, out)? + 2,
        35 => refs(items, pos + 4, depth + 1, out)?,
        17 | 18 => {
            let n = num_at(items, pos + 1)? as usize;
            let n = if t == 17 { n.checked_mul(2)? } else { n };
            let mut p = pos + 2;
            for _ in 0..n {
                p = refs(items, p, depth + 1, out)?;
            }
            p
        }
        20 | 21 => {
            let start = if t == 20 { pos + 3 } else { pos + 2 };
            let n = num_at(items, start - 1)? as usize;
            let mut p = start;
            for _ in 0..n {
                p = refs(items, p + 1, depth + 1, out)?;
            }
            p
        }
        _ => scan(items, pos, depth, &mut None)?,
    })
}

/// "Inject a key into a value": la clave (un numero generado) pasa a estar en la ruta, creando
/// los objetos intermedios que falten. Devuelve los bytes nuevos del clon.
pub fn inject(value: &[u8], path: &[u16], key: &Key) -> Option<Vec<u8>> {
    let Key::Number(n) = key else { return None };
    let mut c = Clone::parse(value)?;
    let ids = KeyPath::parts(path);
    let (last, init) = ids.split_last()?;
    let mut pos = c.deref(0)?;
    let mut rest: &[&[u16]] = &[];
    for (i, id) in init.iter().enumerate() {
        if !matches!(tag(&c.items, pos)?, 20 | 21) {
            return None;
        }
        match c.prop(pos, id) {
            Some(v) => pos = c.deref(v)?,
            None => {
                rest = &init[i..];
                break;
            }
        }
    }
    if !matches!(tag(&c.items, pos)?, 20 | 21) {
        return None;
    }
    // Final de las propiedades del objeto y su contador.
    let count_at = if tag(&c.items, pos)? == 20 { pos + 2 } else { pos + 1 };
    let count = num_at(&c.items, count_at)? as usize;
    let mut end = count_at + 1;
    for _ in 0..count {
        end = c.skip(end + 1)?;
    }
    let mut add = Vec::new();
    let mut new_objs = 0;
    for id in rest {
        add.push(CItem::Str(id.to_vec()));
        add.push(CItem::Num(21.0));
        add.push(CItem::Num(1.0));
        new_objs += 1;
    }
    if rest.is_empty() && c.prop(pos, last).is_some() {
        return None;
    }
    add.push(CItem::Str(last.to_vec()));
    add.push(CItem::Num(4.0));
    add.push(CItem::Num(*n));
    // Los objetos que estaban detras de la insercion se numeran despues de los nuevos.
    if new_objs > 0 {
        let first_after = c.objs.iter().filter(|&&p| p < end).count() as f64;
        let mut rp = Vec::new();
        refs(&c.items, 0, 0, &mut rp)?;
        for r in rp {
            if let Some(CItem::Num(x)) = c.items.get_mut(r + 1)
                && *x >= first_after
            {
                *x += f64::from(new_objs);
            }
        }
    }
    c.items[count_at] = CItem::Num((count + 1) as f64);
    c.items.splice(end..end, add);
    let (bytes, _) = crate::message::encode(&c.items, MAX_VALUE_BYTES).ok()?;
    Some(bytes)
}

/// "Check that a key could be injected into a value": cada paso menos el ultimo es un objeto
/// o no existe, y el ultimo objeto alcanzado puede recibir la propiedad.
pub fn injectable(value: &[u8], path: &[u16]) -> bool {
    let Some(c) = Clone::parse(value) else { return false };
    let ids = KeyPath::parts(path);
    let Some((_, init)) = ids.split_last() else { return false };
    let mut v = c.root();
    for id in init {
        let Val::Node(p) = v else { return false };
        let Some(p) = c.deref(p) else { return false };
        if matches!(tag(&c.items, p), Some(0..=6) | None) {
            return false;
        }
        v = match c.eval(Val::Node(p), &[id]) {
            Some(x) => x,
            None => return true,
        };
    }
    match v {
        Val::Node(p) => c.deref(p).is_some_and(|p| !matches!(tag(&c.items, p), Some(0..=6) | None)),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> Vec<u16> {
        x.encode_utf16().collect()
    }

    fn bytes(items: Vec<CItem>) -> Vec<u8> {
        crate::message::encode(&items, 1 << 20).unwrap().0
    }

    #[test]
    fn extracts_from_clone() {
        // { a: { b: [1, "x"] }, s: "hola", d: Date(5) }
        let v = bytes(vec![
            CItem::Num(21.0),
            CItem::Num(3.0),
            CItem::Str(s("a")),
            CItem::Num(21.0),
            CItem::Num(1.0),
            CItem::Str(s("b")),
            CItem::Num(20.0),
            CItem::Num(2.0),
            CItem::Num(2.0),
            CItem::Str(s("0")),
            CItem::Num(4.0),
            CItem::Num(1.0),
            CItem::Str(s("1")),
            CItem::Num(5.0),
            CItem::Str(s("x")),
            CItem::Str(s("s")),
            CItem::Num(5.0),
            CItem::Str(s("hola")),
            CItem::Str(s("d")),
            CItem::Num(12.0),
            CItem::Num(5.0),
        ]);
        let p = |x: &str| KeyPath::String(s(x));
        assert_eq!(extract(&v, &p("a.b"), false), Extracted::Keys(vec![Key::Array(vec![Key::Number(1.0), Key::str("x")])]));
        assert_eq!(extract(&v, &p("a.b"), true), Extracted::Keys(vec![Key::Number(1.0), Key::str("x")]));
        assert_eq!(extract(&v, &p("s.length"), false), Extracted::Keys(vec![Key::Number(4.0)]));
        assert_eq!(extract(&v, &p("a.b.length"), false), Extracted::Keys(vec![Key::Number(2.0)]));
        assert_eq!(extract(&v, &p("d"), false), Extracted::Keys(vec![Key::Date(5.0)]));
        assert_eq!(extract(&v, &p("a"), false), Extracted::Invalid);
        assert_eq!(extract(&v, &p("zz"), false), Extracted::None);
        assert_eq!(extract(&v, &KeyPath::Array(vec![s("s"), s("d")]), false), Extracted::Keys(vec![Key::Array(vec![Key::str("hola"), Key::Date(5.0)])]));
        assert!(injectable(&v, &s("a.nuevo")));
        assert!(injectable(&v, &s("x.y")));
        assert!(!injectable(&v, &s("s.y")));
        assert_eq!(extract(b"basura", &p("a"), false), Extracted::Invalid);
        let v2 = inject(&v, &s("a.c.d"), &Key::Number(7.0)).unwrap();
        assert_eq!(extract(&v2, &p("a.c.d"), false), Extracted::Keys(vec![Key::Number(7.0)]));
        assert_eq!(extract(&v2, &p("s"), false), Extracted::Keys(vec![Key::str("hola")]));
        assert_eq!(extract(&v2, &p("d"), false), Extracted::Keys(vec![Key::Date(5.0)]));
        let v3 = inject(&v, &s("n"), &Key::Number(1.0)).unwrap();
        assert_eq!(extract(&v3, &p("n"), false), Extracted::Keys(vec![Key::Number(1.0)]));
        assert!(inject(&v, &s("s.x"), &Key::Number(1.0)).is_none());
    }
}
