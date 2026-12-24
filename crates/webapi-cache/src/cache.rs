//! Cache Storage en la ventana: `caches`, `CacheStorage` y `Cache`.
//!
//! La API esta en JavaScript (`cache.js`) y se instala la primera vez que se toca uno de sus
//! nombres, solo en un contexto seguro. Los datos viven en el proceso navegador (`rsm-cache`), con
//! el que se habla con mensajes asincronos ([`crate::host::Host::cache_send`] y [`receive`]): cada
//! llamada es un elemento de `rsm_idb::tlv` con el formato de `rsm-cache-wire`, y la particion la
//! pone el navegador, no la pagina. Este modulo da al JavaScript lo que no puede hacer solo: leer
//! y crear `Request` y `Response` por dentro, construir las llamadas comprobando los limites del
//! formato (lo que no cabe se rechaza aqui: el navegador expulsa al renderer que se los salta) y
//! entregar las respuestas en una tarea, de una en una, con un punto de control de microtareas.
//!
//! Lo que un renderer tiene pendiente con el navegador esta acotado ([`MAX_IN_FLIGHT`] bytes de
//! llamadas sin respuesta, sumando sus documentos): lo que no cabe espera en la cola de su
//! documento, en orden, hasta que lleguen respuestas. La cuenta es del hilo, que en un renderer es
//! el de todas sus ventanas. Los workers (en sus hilos) tienen su propia API y su propia cuenta,
//! pero sus llamadas salen por la ventana que los creo ([`relay_up`]), que las cuenta con las suyas
//! antes de enviarlas: el total del renderer nunca pasa del tope.
//!
//! `navigator.storage` (`StorageManager`) va por el mismo canal: `estimate()` pregunta al
//! navegador el uso de la particion (IndexedDB y Cache Storage) y la cuota es la que da Chrome:
//! el uso mas 10 GiB, la misma en incognito.

use crate::bind::*;
use crate::cx::{Cx, Res};
use crate::exc::dom_err;
use rsm_cache_wire::{
    BatchOp, Call, Failure, Headers, MARK_EMBEDDABLE, MARK_NO_CREDENTIALS, MARK_PARKED, MAX_BATCH, MAX_BODY, MAX_CALL, MAX_HANDLES, MAX_HEADER_BYTES,
    MAX_HEADERS, MAX_IN_FLIGHT, MAX_METHOD, MAX_NAME, MAX_STATUS_TEXT, MAX_URL, Mode, Options, Outcome, Reply, Request, Response, ResponseType, Target,
};
use rsm_idb::tlv::{Item, Stream, frame};
use rsm_js::{Runtime, Value};
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::{Rc, Weak};

/// Respuestas que se entregan por tarea.
const REPLIES_PER_TASK: usize = 64;
/// Llamadas pequenas que se juntan en un mismo envio; las mayores van solas.
const COALESCE: usize = 64 << 10;

/// Nombres globales que instalan la API la primera vez que se leen.
const NAMES: &[&str] = &["caches", "CacheStorage", "Cache", "StorageManager"];

thread_local! {
    /// Bytes de llamadas enviadas al navegador y aun sin respuesta de las ventanas de este hilo
    /// (el navegador lleva la misma cuenta por renderer y expulsa al que pasa de [`MAX_IN_FLIGHT`]).
    static IN_FLIGHT: Cell<usize> = const { Cell::new(0) };
    /// Tope de [`IN_FLIGHT`]: [`MAX_IN_FLIGHT`], salvo en pruebas.
    static LIMIT: Cell<usize> = const { Cell::new(MAX_IN_FLIGHT) };
    /// Documentos de este hilo con llamadas esperando sitio en [`IN_FLIGHT`].
    static BLOCKED: RefCell<Vec<Weak<Cx>>> = const { RefCell::new(Vec::new()) };
}

/// Llamada lista para enviar.
struct Out {
    bytes: Vec<u8>,
    /// Identificador de su respuesta (`None`: `Release`, que no tiene).
    id: Option<u32>,
    open: bool,
}

/// Llamada enviada: cuenta en [`IN_FLIGHT`] hasta que llega su respuesta o la de una posterior
/// (el navegador atiende en orden las de cada documento).
struct Sent {
    id: Option<u32>,
    size: usize,
    open: bool,
}

/// Estado de Cache Storage de un contexto.
#[derive(Default)]
struct State {
    installed: Cell<bool>,
    out: RefCell<VecDeque<Out>>,
    sent: RefCell<VecDeque<Sent>>,
    /// Lo que este contexto suma en [`IN_FLIGHT`].
    in_flight: Cell<usize>,
    stream: RefCell<Stream>,
    inbox: RefCell<VecDeque<Item>>,
    /// Hay una tarea encolada que atiende `inbox`.
    queued: Cell<bool>,
    /// El navegador mando algo ilegible: Cache Storage deja de funcionar en esta pagina.
    broken: Cell<bool>,
    /// Manejadores abiertos o pedidos y aun no soltados.
    handles: Cell<usize>,
    /// Corrientes de los workers de esta ventana, por numero de worker.
    relays: RefCell<HashMap<u32, Relay>>,
}

/// Llamadas de un worker que la ventana reenvia (cuentan en su [`State::in_flight`]).
#[derive(Default)]
struct Relay {
    /// Trama del worker a medias.
    up: Vec<u8>,
    out: VecDeque<Out>,
    sent: VecDeque<Sent>,
    in_flight: usize,
    /// Respuestas: cabecera de la trama en curso y bytes que quedan de ella.
    head: Vec<u8>,
    skip: usize,
    /// Algo no cuadra: se deja de reenviar (el worker lo vera como falta de respuesta).
    broken: bool,
}

/// Bytes del principio de una trama con los que se lee su identificador.
const PEEK: usize = 14;

impl Drop for State {
    fn drop(&mut self) {
        // El documento se va: lo que tenia pendiente ya no cuenta (el navegador suelta su cola).
        let n = self.in_flight.get();
        let _ = IN_FLIGHT.try_with(|f| f.set(f.get() - n));
    }
}

fn state(cx: &Cx) -> &State {
    cx.cache.get_or_init(|| Box::new(State::default())).downcast_ref::<State>().expect("estado de Cache Storage")
}

fn state_if(cx: &Cx) -> Option<&State> {
    cx.cache.get().and_then(|b| b.downcast_ref::<State>())
}

// ---- instalacion ----

/// Accesores perezosos de los nombres globales, solo en un contexto seguro.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if !crate::page::secure_context(cx) {
        return Ok(());
    }
    let c = cx.clone();
    let inst = rt.new_function("", 0, move |rt, _| {
        ensure(&c, rt)?;
        Ok(Value::UNDEFINED)
    });
    let boot = rt
        .eval_internal(
            "(function (install, names) { 'use strict'; const g = globalThis, dp = Object.defineProperty, p = Object.getPrototypeOf(g); if (p === null || p === Object.prototype) return;\
             for (let i = 0; i < names.length; i++) { const n = names[i];\
               dp(p, n, { get() { install(); return g[n]; }, set(v) { dp(g, n, { __proto__: null, value: v, writable: true, configurable: true, enumerable: n === 'caches' }); },\
                 enumerable: n === 'caches', configurable: true }); }\
             const nav = g.navigator, np = nav !== null && typeof nav === 'object' ? Object.getPrototypeOf(nav) : null;\
             if (np !== null) dp(np, 'storage', Object.getOwnPropertyDescriptor({ get storage() { install(); return Reflect.get(np, 'storage', this); } }, 'storage')); })",
            "rsm:cache-boot",
        )
        .map_err(|e| cx.jerr(e))?;
    let names: Vec<Value> = NAMES.iter().map(|n| rt.string(n)).collect::<Result<_, _>>()?;
    let arr = rt.array(&names)?;
    call(cx, rt, boot, Value::UNDEFINED, &[inst, arr])?;
    Ok(())
}

type Native = Box<dyn Fn(&Rc<Cx>, &mut Runtime, &rsm_js::CallInfo) -> Res<Value>>;

/// Evalua `cache.js` y le da las primitivas.
fn ensure(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    if state(cx).installed.replace(true) {
        return Ok(());
    }
    let init = rt.eval_internal(include_str!("cache.js"), "rsm:cache").map_err(|e| cx.jerr(e))?;
    let n = rt.object();
    let keep = rt.root(n);
    let fns: Vec<(&str, u32, Native)> = vec![
        (
            "allowed",
            0,
            Box::new(|cx, _, _| {
                // El documento inicial en blanco de un marco no tiene canal propio con el navegador.
                let o = cx.page.borrow().origin();
                Ok(Value::boolean(!o.is_opaque() && !crate::blank::is_blank_frame(cx) && !cx.page.borrow().data_blocked))
            }),
        ),
        ("isRequest", 1, Box::new(|cx, rt, call| Ok(Value::boolean(crate::fetchobj::request_parts(cx, rt, call.arg(0))?.is_some())))),
        ("isResponse", 1, Box::new(|cx, rt, call| Ok(Value::boolean(crate::fetchobj::response_parts(cx, rt, call.arg(0))?.is_some())))),
        (
            "method",
            1,
            Box::new(|cx, rt, call| match crate::fetchobj::request_parts(cx, rt, call.arg(0))? {
                Some((_, m, _)) => Ok(rt.string(&m)?),
                None => Ok(Value::UNDEFINED),
            }),
        ),
        (
            "httpUrl",
            1,
            Box::new(|cx, rt, call| match crate::fetchobj::request_parts(cx, rt, call.arg(0))? {
                Some((u, _, _)) => Ok(Value::boolean(is_http(&u))),
                None => Ok(Value::FALSE),
            }),
        ),
        ("respInfo", 1, Box::new(resp_info)),
        // `parked(respuesta)`: una promesa si es una opaca cuyo cuerpo aun llega al navegador (se
        // cumple con si ha llegado entero); si no, `undefined`.
        ("parked", 1, Box::new(parked)),
        // El cuerpo y la peticion de `put`/`addAll`, sin pasar por promesas que la pagina pueda tocar.
        ("readBody", 1, Box::new(|cx, rt, call| (crate::areas::areas().net_read_boxed)(cx, rt, call.arg(0)))),
        ("fetch", 1, Box::new(|cx, rt, call| (crate::areas::areas().net_fetch_boxed)(cx, rt, call))),
        ("open", 2, Box::new(|cx, rt, call| storage_call(cx, rt, call, 0))),
        ("has", 2, Box::new(|cx, rt, call| storage_call(cx, rt, call, 1))),
        ("del", 2, Box::new(|cx, rt, call| storage_call(cx, rt, call, 2))),
        (
            "names",
            1,
            Box::new(|cx, rt, call| {
                let id = id_of(cx, rt, call.arg(0))?;
                push(cx, &Call::Names, Some(id), false);
                Ok(Value::UNDEFINED)
            }),
        ),
        (
            "estimate",
            1,
            Box::new(|cx, rt, call| {
                let id = id_of(cx, rt, call.arg(0))?;
                push(cx, &Call::Estimate, Some(id), false);
                Ok(Value::UNDEFINED)
            }),
        ),
        ("query", 9, Box::new(query)),
        ("batch", 3, Box::new(batch)),
        (
            "release",
            1,
            Box::new(|cx, _, call| {
                if let Some(h) = call.arg(0).as_number().filter(|h| *h >= 0.0 && *h <= f64::from(u32::MAX)) {
                    let s = state(cx);
                    s.handles.set(s.handles.get().saturating_sub(1));
                    push(cx, &Call::Release { handle: h as u32 }, None, false);
                }
                Ok(Value::UNDEFINED)
            }),
        ),
    ];
    for (name, arity, f) in fns {
        let c = cx.clone();
        let v = rt.new_function(name, arity, move |rt, call| f(&c, rt, call));
        rsm_webapi_core::bind::define_native(cx, rt, n, name, v, false)?;
    }
    let originals = cx.misc(rt, "originals");
    let originals = call(cx, rt, originals, Value::UNDEFINED, &[])?;
    let api = call(cx, rt, init, Value::UNDEFINED, &[n, originals])?;
    for (k, name) in [("receive", "cacheReceive"), ("broken", "cacheBroken")] {
        let v = get(cx, rt, api, k)?;
        cx.set_misc(rt, name, v);
    }
    drop(keep);
    Ok(())
}

// ---- de JavaScript a llamadas ----

fn id_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u32> {
    match v.as_number() {
        Some(n) if n >= 0.0 && n <= f64::from(u32::MAX) && n.fract() == 0.0 => Ok(n as u32),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn quota(cx: &Cx, rt: &mut Runtime, msg: &str) -> Value {
    dom_err(cx, rt, "QuotaExceededError", msg)
}

/// Nombre de una cache en UTF-16, con su limite.
fn cache_name(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<u16>> {
    let n = rt.value_to_utf16(v).map_err(|e| cx.jerr(e))?;
    if n.len() > MAX_NAME {
        return Err(cx.type_error(rt, "The cache name is too long."));
    }
    Ok(n)
}

/// `open`, `has` y `delete` de `CacheStorage`: `(id, nombre)`.
fn storage_call(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo, which: u8) -> Res<Value> {
    let id = id_of(cx, rt, call.arg(0))?;
    let name = cache_name(cx, rt, call.arg(1))?;
    let c = match which {
        0 => {
            let s = state(cx);
            if s.handles.get() >= MAX_HANDLES {
                return Err(quota(cx, rt, "Too many Cache objects are open; let some of them be garbage-collected first."));
            }
            s.handles.set(s.handles.get() + 1);
            Call::Open { name }
        }
        1 => Call::Has { name },
        _ => Call::Delete { name },
    };
    push(cx, &c, Some(id), which == 0);
    Ok(Value::UNDEFINED)
}

fn is_http(u: &str) -> bool {
    let lower = u.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
    (lower.starts_with("http://") || lower.starts_with("https://")) && u.len() <= MAX_URL && u.bytes().all(|c| c > 0x20 && c != 0x7F)
}

/// Cabeceras en la forma del mensaje (nombres en minusculas). `Err` con el nombre de la excepcion
/// y el motivo si no caben o no se pueden guardar.
fn wire_headers(list: Vec<(String, String)>) -> Result<Headers, (&'static str, &'static str)> {
    if list.len() > MAX_HEADERS {
        return Err(("QuotaExceededError", "Too many headers to store."));
    }
    let mut total = 0usize;
    let token = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&c);
    let mut out = Vec::with_capacity(list.len());
    for (n, v) in list {
        let n = n.to_ascii_lowercase();
        total += n.len() + v.len();
        if n.is_empty() || !n.bytes().all(token) || v.bytes().any(|c| c == 0 || c == b'\r' || c == b'\n') {
            return Err(("TypeError", "A header can not be stored."));
        }
        out.push((n, v));
    }
    if total > MAX_HEADER_BYTES {
        return Err(("QuotaExceededError", "The headers are too large to store."));
    }
    Ok(out)
}

fn header_err(cx: &Cx, rt: &mut Runtime, (name, msg): (&str, &str)) -> Value {
    if name == "TypeError" { cx.type_error(rt, msg) } else { quota(cx, rt, msg) }
}

/// Peticion de una entrada o consulta. `Ok(None)` si su URL no es http(s) (no puede estar en
/// ninguna cache).
fn wire_request(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<Request>> {
    let Some((url, method, headers)) = crate::fetchobj::request_parts(cx, rt, v)? else {
        return Err(cx.type_error(rt, "Illegal invocation"));
    };
    if !is_http(&url) {
        return Ok(None);
    }
    let method_ok = !method.is_empty() && method.len() <= MAX_METHOD && method.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c));
    if !method_ok {
        return Ok(None);
    }
    match wire_headers(headers) {
        Ok(headers) => Ok(Some(Request { url, method, headers })),
        Err(e) => Err(header_err(cx, rt, e)),
    }
}

/// `respInfo(respuesta)`: `[estado, cuerpo inservible, Vary con *, tipo, sin cuerpo]`.
fn resp_info(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let Some(p) = crate::fetchobj::response_parts(cx, rt, call.arg(0))? else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let vary_star = p.headers.iter().filter(|(n, _)| n.eq_ignore_ascii_case("vary")).any(|(_, v)| v.split(',').any(|x| x.trim() == "*"));
    let ty = rt.string(&p.ty)?;
    Ok(rt.array(&[Value::number(f64::from(p.status)), Value::boolean(p.unusable), Value::boolean(vary_star), ty, Value::boolean(p.null_body)])?)
}

fn parked(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let marks = crate::fetchobj::response_parts(cx, rt, call.arg(0))?.map_or(Vec::new(), |p| p.marks);
    let promise = rt.create_promise();
    let root = rt.root(promise);
    let mut page = cx.page.borrow_mut();
    let found = page.net.parking.iter_mut().find(|x| marks.contains(&x.mark));
    Ok(found.map_or(Value::UNDEFINED, |x| {
        x.waiters.push(root);
        promise
    }))
}

/// `query(id, manejador o -1, nombre de cache, peticion o null, ignoreSearch, ignoreMethod,
/// ignoreVary, modo, saltar)`: `false` si la consulta no puede encontrar nada (no se envia).
fn query(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let id = id_of(cx, rt, call.arg(0))?;
    let target = match call.arg(1).as_number() {
        Some(h) if h >= 0.0 => Target::Handle(id_of(cx, rt, call.arg(1))?),
        _ => Target::Storage { cache_name: if call.arg(2).is_nullish() { None } else { Some(cache_name(cx, rt, call.arg(2))?) } },
    };
    let q = if call.arg(3).is_nullish() {
        None
    } else {
        match wire_request(cx, rt, call.arg(3))? {
            Some(r) => Some(r),
            None => return Ok(Value::FALSE),
        }
    };
    let options = Options { ignore_search: rt.to_boolean(call.arg(4)), ignore_method: rt.to_boolean(call.arg(5)), ignore_vary: rt.to_boolean(call.arg(6)) };
    let mode = match call.arg(7).as_number() {
        Some(0.0) => Mode::First,
        Some(1.0) => Mode::All,
        _ => Mode::Keys,
    };
    let skip = id_of(cx, rt, call.arg(8))?;
    push(cx, &Call::Match { target, query: q, options, mode, skip }, Some(id), false);
    Ok(Value::TRUE)
}

fn response_type(ty: &str) -> Option<ResponseType> {
    Some(match ty {
        "basic" => ResponseType::Basic,
        "cors" => ResponseType::Cors,
        "default" => ResponseType::Default,
        "opaque" => ResponseType::Opaque,
        "opaqueredirect" => ResponseType::OpaqueRedirect,
        "error" => ResponseType::Error,
        _ => return None,
    })
}

/// Respuesta de una entrada, con el cuerpo ya leido por el JavaScript.
fn wire_response(cx: &Cx, rt: &mut Runtime, v: Value, body: Value) -> Res<Response> {
    let Some(p) = crate::fetchobj::response_parts(cx, rt, v)? else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let Some(kind) = response_type(&p.ty) else { return Err(cx.type_error(rt, "This response can not be stored.")) };
    if let Some(r) = hidden(kind, &p.marks) {
        return Ok(r);
    }
    if p.status_text.len() > MAX_STATUS_TEXT {
        return Err(cx.type_error(rt, "The status text is too long to store."));
    }
    let headers = wire_headers(p.headers).map_err(|e| header_err(cx, rt, e))?;
    let body = match rt.buffer_bytes(body) {
        Some(b) if b.len() > MAX_BODY => return Err(quota(cx, rt, "The response body is too large to store.")),
        Some(b) => b.to_vec(),
        None => Vec::new(),
    };
    // La lista de URL solo se ve por `url` (la ultima) y `redirected` (mas de una).
    let url_list = match (is_http(&p.url), p.redirected) {
        (false, _) => Vec::new(),
        (true, false) => vec![p.url],
        (true, true) => vec![p.url.clone(), p.url],
    };
    Ok(Response { kind, status: p.status.min(999), status_text: p.status_text, headers, url_list, body })
}

/// Lo que se manda de una respuesta opaca o de error: ni cuerpo, ni cabeceras, ni estado (la
/// pagina no puede verlos, y asi no los envia aunque los tuviera por dentro). `None` para las demas.
/// Una opaca lleva como unicas cabeceras las marcas que le puso el navegador: con su numero, el
/// navegador guarda lo demas.
fn hidden(kind: ResponseType, marks: &[String]) -> Option<Response> {
    let known = [MARK_EMBEDDABLE, MARK_NO_CREDENTIALS].into_iter().filter(|(name, _)| marks.iter().any(|m| m == name));
    // Y el numero con el que el navegador tiene su contenido.
    let parked = marks.iter().filter(|m| m.starts_with(MARK_PARKED)).map(|m| (m.as_str(), "1")).take(1);
    let headers = known.chain(parked).filter(|_| kind == ResponseType::Opaque).map(|(n, v)| (n.to_string(), v.to_string())).collect();
    (kind.is_opaque() || kind == ResponseType::Error).then(|| Response {
        kind,
        status: 0,
        status_text: String::new(),
        headers,
        url_list: Vec::new(),
        body: Vec::new(),
    })
}

/// `batch(id, manejador, operaciones)`: cada una `[0, peticion, respuesta, cuerpo]` (`put`) o
/// `[1, peticion, ignoreSearch, ignoreMethod, ignoreVary]` (`delete`).
fn batch(cx: &Rc<Cx>, rt: &mut Runtime, call: &rsm_js::CallInfo) -> Res<Value> {
    let id = id_of(cx, rt, call.arg(0))?;
    let handle = id_of(cx, rt, call.arg(1))?;
    let list = list_from(cx, rt, call.arg(2), MAX_BATCH + 1)?;
    if list.is_empty() {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    if list.len() > MAX_BATCH {
        return Err(quota(cx, rt, "Too many requests in one operation."));
    }
    let mut ops = Vec::with_capacity(list.len());
    for op in list {
        let kind = get(cx, rt, op, "0")?.as_number();
        let req = get(cx, rt, op, "1")?;
        let Some(r) = wire_request(cx, rt, req)? else {
            return Err(cx.type_error(rt, "Request scheme must be http or https."));
        };
        if kind == Some(0.0) {
            let resp = get(cx, rt, op, "2")?;
            let body = get(cx, rt, op, "3")?;
            ops.push(BatchOp::Put(r, wire_response(cx, rt, resp, body)?));
        } else {
            let mut o = [false; 3];
            for (i, x) in o.iter_mut().enumerate() {
                let v = get(cx, rt, op, &(i + 2).to_string())?;
                *x = rt.to_boolean(v);
            }
            ops.push(BatchOp::Delete(r, Options { ignore_search: o[0], ignore_method: o[1], ignore_vary: o[2] }));
        }
    }
    let item = Call::Batch { handle, ops }.encode(id);
    if !fits_decode(&item) {
        return Err(quota(cx, rt, "The operation is too large."));
    }
    let mut bytes = Vec::new();
    frame(&item, &mut bytes);
    drop(item);
    if bytes.len() > MAX_CALL {
        return Err(quota(cx, rt, "The operation is too large."));
    }
    state(cx).out.borrow_mut().push_back(Out { bytes, id: Some(id), open: false });
    Ok(Value::UNDEFINED)
}

/// El navegador puede leer la llamada sin pasarse de su memoria de estructura
/// (`rsm_idb::tlv::MAX_DECODED`, que cuenta cada elemento).
fn fits_decode(item: &Item) -> bool {
    fn count(i: &Item) -> usize {
        match i {
            Item::List(l) => 1 + l.iter().map(count).sum::<usize>(),
            _ => 1,
        }
    }
    count(item).saturating_mul(std::mem::size_of::<Item>()) <= rsm_idb::tlv::MAX_DECODED
}

// ---- envio ----

/// Encola una llamada pequena (todas menos los lotes, que se comprueban en [`batch`]).
fn push(cx: &Cx, c: &Call, id: Option<u32>, open: bool) {
    let mut bytes = Vec::new();
    frame(&c.encode(id.unwrap_or(0)), &mut bytes);
    state(cx).out.borrow_mut().push_back(Out { bytes, id, open });
}

/// Reserva sitio en [`IN_FLIGHT`].
fn reserve(n: usize) -> bool {
    let limit = LIMIT.with(Cell::get);
    IN_FLIGHT.with(|f| {
        // Sin nada pendiente cabe cualquier llamada valida (no pasa de `MAX_CALL`, menos que el tope).
        let ok = f.get() + n <= limit || f.get() == 0;
        if ok {
            f.set(f.get() + n);
        }
        ok
    })
}

/// Baja el tope de bytes sin respuesta de este hilo (solo para pruebas; `None` lo restablece).
#[doc(hidden)]
pub fn set_in_flight_limit_for_tests(limit: Option<usize>) {
    LIMIT.with(|l| l.set(limit.unwrap_or(MAX_IN_FLIGHT).min(MAX_IN_FLIGHT)));
}

/// Final de cada tarea: lo que cabe sale hacia el navegador, en orden.
#[doc(hidden)] // interno de rsm-webapi
pub fn after_task(cx: &Cx) {
    let Some(s) = state_if(cx) else { return };
    if s.broken.get() {
        s.out.borrow_mut().clear();
        return;
    }
    let mut small = Vec::new();
    loop {
        let o = {
            let mut out = s.out.borrow_mut();
            let Some(head) = out.front() else { break };
            if !reserve(head.bytes.len()) {
                drop(out);
                block(cx);
                break;
            }
            out.pop_front().expect("hay cabeza")
        };
        s.in_flight.set(s.in_flight.get() + o.bytes.len());
        s.sent.borrow_mut().push_back(Sent { id: o.id, size: o.bytes.len(), open: o.open });
        if o.bytes.len() >= COALESCE {
            if !small.is_empty() {
                cx.host().cache_send(0, std::mem::take(&mut small));
            }
            cx.host().cache_send(0, o.bytes);
        } else {
            small.extend_from_slice(&o.bytes);
            if small.len() >= COALESCE {
                cx.host().cache_send(0, std::mem::take(&mut small));
            }
        }
    }
    if !small.is_empty() {
        cx.host().cache_send(0, small);
    }
    relay_send(cx, s);
}

/// Lo que cabe de los workers sale hacia el navegador, en orden por worker.
fn relay_send(cx: &Cx, s: &State) {
    let mut relays = s.relays.borrow_mut();
    let mut ctxs: Vec<u32> = relays.keys().copied().collect();
    ctxs.sort_unstable();
    for ctx in ctxs {
        let r = relays.get_mut(&ctx).expect("existe");
        while let Some(head) = r.out.front() {
            if !reserve(head.bytes.len()) {
                block(cx);
                return;
            }
            let o = r.out.pop_front().expect("hay cabeza");
            let n = o.bytes.len();
            s.in_flight.set(s.in_flight.get() + n);
            r.in_flight += n;
            r.sent.push_back(Sent { id: o.id, size: n, open: false });
            cx.host().cache_send(ctx, o.bytes);
        }
    }
}

/// Llamadas del worker `ctx` (tramas completas o a medias): esperan su turno en la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub fn relay_up(cx: &Cx, ctx: u32, data: Vec<u8>) {
    let s = state(cx);
    {
        let mut relays = s.relays.borrow_mut();
        let r = relays.entry(ctx).or_default();
        if r.broken {
            return;
        }
        if r.up.is_empty() {
            r.up = data
        } else {
            r.up.extend_from_slice(&data)
        }
        let mut pos = 0;
        while let Some(h) = r.up.get(pos..pos + 4) {
            let n = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
            if !(PEEK..=MAX_CALL).contains(&n) {
                r.broken = true;
                break;
            }
            let Some(body) = r.up.get(pos + 4..pos + 4 + n) else { break };
            let Some(id) = rsm_cache_wire::peek_call_id(body) else {
                r.broken = true;
                break;
            };
            r.out.push_back(Out { bytes: r.up[pos..pos + 4 + n].to_vec(), id: (id != 0).then_some(id), open: false });
            pos += 4 + n;
        }
        if r.broken {
            r.up = Vec::new();
            r.out.clear();
        } else {
            r.up.drain(..pos);
        }
    }
    // Sale al final de una tarea.
    crate::eventloop::queue_task(cx, Box::new(|_, _| Ok(())));
}

/// Respuestas del navegador para el worker `ctx` (la ventana se las reenvia tal cual): se
/// descuentan sus llamadas.
#[doc(hidden)] // interno de rsm-webapi
pub fn relay_down(cx: &Cx, ctx: u32, mut data: &[u8]) {
    let Some(s) = state_if(cx) else { return };
    let mut relays = s.relays.borrow_mut();
    let Some(r) = relays.get_mut(&ctx) else { return };
    let mut freed = 0;
    while !data.is_empty() && !r.broken {
        if r.skip > 0 {
            let k = r.skip.min(data.len());
            r.skip -= k;
            data = &data[k..];
            continue;
        }
        let want = if r.head.len() < 4 { 4 } else { 4 + PEEK };
        let k = (want - r.head.len()).min(data.len());
        r.head.extend_from_slice(&data[..k]);
        data = &data[k..];
        if r.head.len() == 4 {
            let n = u32::from_le_bytes([r.head[0], r.head[1], r.head[2], r.head[3]]) as usize;
            if !(PEEK..=rsm_idb::tlv::MAX_FRAME).contains(&n) {
                r.broken = true;
            }
        } else if r.head.len() == 4 + PEEK {
            let n = u32::from_le_bytes([r.head[0], r.head[1], r.head[2], r.head[3]]) as usize;
            let id = rsm_cache_wire::peek_reply_id(&r.head[4..]);
            match id.and_then(|id| r.sent.iter().position(|x| x.id == Some(id))) {
                Some(pos) => {
                    for x in r.sent.drain(..=pos) {
                        freed += x.size;
                    }
                }
                None => r.broken = true,
            }
            r.skip = n - PEEK;
            r.head.clear();
        }
    }
    if r.broken {
        // Lo pendiente de este worker ya no se puede contar con certeza: se suelta y no se
        // reenvia nada mas suyo.
        freed += r.sent.drain(..).map(|x| x.size).sum::<usize>();
        r.out.clear();
    }
    if freed > 0 {
        r.in_flight -= freed;
        drop(relays);
        IN_FLIGHT.with(|f| f.set(f.get() - freed));
        s.in_flight.set(s.in_flight.get() - freed);
        unblock();
    }
}

/// El worker `ctx` termino: su cuenta se suelta y el navegador cierra su corriente.
#[doc(hidden)] // interno de rsm-webapi
pub fn relay_gone(cx: &Cx, ctx: u32) {
    let Some(s) = state_if(cx) else { return };
    let Some(r) = s.relays.borrow_mut().remove(&ctx) else { return };
    if r.in_flight > 0 {
        IN_FLIGHT.with(|f| f.set(f.get() - r.in_flight));
        s.in_flight.set(s.in_flight.get() - r.in_flight);
        unblock();
    }
    // Fuera de la cuenta: el navegador la suelta en cuanto lo lee.
    let mut b = Vec::new();
    frame(&Call::Gone.encode(0), &mut b);
    cx.host().cache_send(ctx, b);
}

/// Este documento espera sitio: se le avisara cuando otro lo libere.
fn block(cx: &Cx) {
    let me = cx.me.borrow().clone();
    BLOCKED.with(|b| {
        let mut b = b.borrow_mut();
        b.retain(|w| w.strong_count() > 0);
        if !b.iter().any(|w| w.ptr_eq(&me)) {
            b.push(me);
        }
    });
}

/// Se libero sitio: los documentos que esperaban lo intentan en su proxima tarea.
fn unblock() {
    let waiting = BLOCKED.with(|b| std::mem::take(&mut *b.borrow_mut()));
    for w in waiting {
        if let Some(cx) = w.upgrade() {
            crate::eventloop::queue_task(&cx, Box::new(|_, _| Ok(())));
        }
    }
}

/// Tiene llamadas sin respuesta (no puede entrar en la cache de ida y vuelta).
#[doc(hidden)] // interno de rsm-webapi
pub fn busy(cx: &Cx) -> bool {
    state_if(cx).is_some_and(|s| s.sent.borrow().iter().any(|x| x.id.is_some()) || s.out.borrow().iter().any(|x| x.id.is_some()))
}

// ---- respuestas ----

/// Bytes de respuestas del navegador.
#[doc(hidden)] // interno de rsm-webapi
pub fn receive(cx: &Cx, data: &[u8]) {
    let s = state(cx);
    if s.broken.get() {
        return;
    }
    let frames = s.stream.borrow_mut().push(data);
    match frames {
        Ok(f) => s.inbox.borrow_mut().extend(f),
        Err(_) => {
            s.broken.set(true);
            s.inbox.borrow_mut().clear();
        }
    }
    schedule(cx);
}

fn schedule(cx: &Cx) {
    let s = state(cx);
    if s.queued.get() || (s.inbox.borrow().is_empty() && !s.broken.get()) {
        return;
    }
    if cx.page.borrow().ev.tasks.len() >= crate::limits::MAX_TASKS {
        return;
    }
    s.queued.set(true);
    crate::eventloop::queue_task(cx, Box::new(drain));
}

/// Tarea: entrega respuestas, con microtareas entre ellas.
fn drain(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let r = drain_inner(cx, rt);
    let s = state(cx);
    s.queued.set(false);
    if !s.inbox.borrow().is_empty() {
        schedule(cx);
    }
    r
}

fn drain_inner(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let s = state(cx);
    let mut freed = false;
    for _ in 0..REPLIES_PER_TASK {
        if s.broken.get() {
            break;
        }
        let Some(it) = s.inbox.borrow_mut().pop_front() else { break };
        let Some(reply) = Reply::decode(&it).filter(|r| settle(s, r)) else {
            s.broken.set(true);
            break;
        };
        freed = true;
        let recv = cx.misc(rt, "cacheReceive");
        if recv.is_undefined() {
            continue;
        }
        let id = reply.id;
        let args = match reply_args(cx, rt, reply) {
            Ok(a) => a,
            Err(e) if cx.is_term(e) => return Err(e),
            // Sin memoria para crear los objetos: la peticion falla en vez de quedarse sin resolver.
            Err(_) => reply_args(cx, rt, Reply { id, outcome: Outcome::Failed(Failure::Unknown) })?,
        };
        let keep: Vec<_> = args.iter().map(|v| rt.root(*v)).collect();
        if let Err(e) = call(cx, rt, recv, Value::UNDEFINED, &args) {
            if cx.is_term(e) {
                return Err(e);
            }
            crate::events::report_exception(cx, rt, e)?;
        }
        drop(keep);
        if rt.has_pending_microtasks()
            && let Err(e) = rt.run_microtasks()
        {
            let v = cx.jerr(e);
            crate::events::report_exception(cx, rt, v)?;
        }
    }
    if s.broken.get() {
        s.inbox.borrow_mut().clear();
        cx.console(crate::host::ConsoleLevel::Error, "Cache Storage: malformed reply from the browser; Cache Storage stops working in this page.");
        let f = cx.misc(rt, "cacheBroken");
        if !f.is_undefined() {
            let _ = call(cx, rt, f, Value::UNDEFINED, &[]);
        }
    }
    if freed {
        unblock();
    }
    Ok(())
}

/// Cuenta la respuesta: suelta su llamada y las anteriores sin respuesta (`Release`). `false` si
/// no corresponde a ninguna llamada enviada.
fn settle(s: &State, r: &Reply) -> bool {
    let mut sent = s.sent.borrow_mut();
    let Some(pos) = sent.iter().position(|x| x.id == Some(r.id)) else { return false };
    for x in sent.drain(..=pos) {
        IN_FLIGHT.with(|f| f.set(f.get() - x.size));
        s.in_flight.set(s.in_flight.get() - x.size);
        if x.open && x.id == Some(r.id) && !matches!(r.outcome, Outcome::Handle(_)) {
            s.handles.set(s.handles.get().saturating_sub(1));
        }
    }
    true
}

/// Argumentos de `receive(id, codigo, a, b)` del JavaScript.
fn reply_args(cx: &Cx, rt: &mut Runtime, r: Reply) -> Res<Vec<Value>> {
    let id = Value::number(f64::from(r.id));
    let n = |x: u32| Value::number(f64::from(x));
    Ok(match r.outcome {
        Outcome::Handle(h) => vec![id, n(0), n(h)],
        Outcome::Bool(b) => vec![id, n(1), Value::boolean(b)],
        Outcome::Names(names) => {
            let mut vals = Vec::with_capacity(names.len());
            for x in &names {
                vals.push(rt.string_utf16(x)?);
            }
            vec![id, n(2), rt.array(&vals)?]
        }
        Outcome::Entries { entries, more } => {
            let mut vals = Vec::with_capacity(entries.len());
            let mut keep = Vec::with_capacity(entries.len() * 3);
            for (q, resp) in entries {
                let rq = crate::fetchobj::cached_request(cx, rt, &q.url, &q.method, q.headers)?;
                keep.push(rt.root(rq));
                let rs = match resp {
                    Some(p) => {
                        let v = cached_response(cx, rt, p)?;
                        keep.push(rt.root(v));
                        v
                    }
                    None => Value::NULL,
                };
                let pair = rt.array(&[rq, rs])?;
                keep.push(rt.root(pair));
                vals.push(pair);
            }
            let a = rt.array(&vals)?;
            drop(keep);
            vec![id, n(3), a, Value::boolean(more)]
        }
        Outcome::Batch(b) => {
            let vals: Vec<Value> = b.into_iter().map(Value::boolean).collect();
            vec![id, n(4), rt.array(&vals)?]
        }
        Outcome::Failed(f) => {
            let (name, msg) = match f {
                Failure::Quota => ("QuotaExceededError", "The quota has been exceeded."),
                Failure::InvalidState => ("InvalidStateError", "The operation is not valid in the current state."),
                Failure::Type => ("TypeError", "The operation failed."),
                Failure::Unknown => ("UnknownError", "The browser could not complete the operation."),
            };
            vec![id, n(5), rt.string(name)?, rt.string(msg)?]
        }
        Outcome::Usage { idb, cache } => vec![id, n(6), Value::number(idb as f64), Value::number(cache as f64)],
    })
}

/// `Response` de una entrada guardada.
fn cached_response(cx: &Cx, rt: &mut Runtime, p: Response) -> Res<Value> {
    let ty = match p.kind {
        ResponseType::Basic => "basic",
        ResponseType::Cors => "cors",
        ResponseType::Default => "default",
        ResponseType::Opaque => "opaque",
        ResponseType::OpaqueRedirect => "opaqueredirect",
        ResponseType::Error => "error",
    };
    let null_body = p.kind.is_opaque() || p.kind == ResponseType::Error || (p.body.is_empty() && matches!(p.status, 101 | 103 | 204 | 205 | 304));
    // Las cabeceras de una opaca son sus marcas: la pagina no las ve.
    let (headers, marks) = match p.kind.is_opaque() {
        true => (Vec::new(), p.headers.into_iter().map(|h| h.0).collect()),
        false => (p.headers, Vec::new()),
    };
    let parts = crate::fetchobj::ResponseParts {
        status: p.status,
        status_text: p.status_text,
        ty: ty.into(),
        url: p.url_list.last().cloned().unwrap_or_default(),
        redirected: p.url_list.len() > 1,
        headers,
        unusable: false,
        null_body,
        marks,
    };
    crate::fetchobj::cached_response(cx, rt, parts, (!null_body).then_some(p.body))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Las opacas y las de error se envian vacias; las demas, no por aqui.
    #[test]
    fn opacas_y_de_error_vacias() {
        for kind in [ResponseType::Opaque, ResponseType::OpaqueRedirect, ResponseType::Error] {
            let r = hidden(kind, &[]).expect("vacia");
            assert_eq!((r.kind, r.status, r.status_text.len(), r.headers.len(), r.url_list.len(), r.body.len()), (kind, 0, 0, 0, 0, 0));
        }
        for kind in [ResponseType::Basic, ResponseType::Cors, ResponseType::Default] {
            assert!(hidden(kind, &[]).is_none());
        }
        // Solo se guardan las marcas conocidas, con su valor, y solo en una opaca.
        let marks = [MARK_NO_CREDENTIALS.0.to_string(), "set-cookie".to_string()];
        let only = vec![(MARK_NO_CREDENTIALS.0.to_string(), MARK_NO_CREDENTIALS.1.to_string())];
        assert_eq!(hidden(ResponseType::Opaque, &marks).expect("vacia").headers, only);
        assert!(hidden(ResponseType::OpaqueRedirect, &marks).expect("vacia").headers.is_empty());
    }

    /// `fits_decode` acepta exactamente lo que el navegador decodifica con su presupuesto.
    #[test]
    fn fits_decode_igual_que_el_navegador() {
        let max = rsm_idb::tlv::MAX_DECODED / std::mem::size_of::<Item>();
        for (n, ok) in [(max, true), (max + 1, false)] {
            // La lista y sus `n - 1` elementos: `n` en total.
            let it = Item::List(vec![Item::Null; n - 1]);
            let mut enc = Vec::new();
            it.encode(&mut enc);
            assert_eq!(fits_decode(&it), ok, "{n}");
            assert_eq!(Item::decode_with_budget(&enc, rsm_idb::tlv::MAX_DECODED).is_some(), ok, "{n}");
        }
    }
}
