//! `fetch`, `Request`, `Response`, `Headers`, `XMLHttpRequest` y `navigator.sendBeacon`.
//!
//! Las peticiones salen por [`Host::fetch`](crate::host::Host::fetch); CORS, cookies y politicas
//! las decide el navegador. Aqui solo se niega antes lo que ya se sabe
//! prohibido (metodos y cabeceras prohibidos, esquemas no soportados).

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::data::{self, BlobData, FdValue};
use crate::events;
use crate::exc::dom_err;
use crate::host::{Destination, FetchRequest, Priority, RequestId, ResponseHead};
use crate::limits::MAX_BLOB_BYTES;
use crate::net::*;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};
use rsm_url::Url;
use rsm_webapi_host::files::{BlobBytes, FileSpan};
use std::rc::Rc;
use std::sync::Arc;

fn headers_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Headers(_))).then_some(d)
}
fn with_headers<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut HeadersData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Headers(h)) => Some(f(h)),
        _ => None,
    }
}
fn new_headers(cx: &Cx, rt: &mut Runtime, h: HeadersData) -> HostResult {
    let c = cx.c().get("Headers");
    cx.new_obj(rt, c, ObjData::Headers(Box::new(h)))
}
/// Rellena unas cabeceras con un `HeadersInit`.
fn fill_headers(cx: &Cx, rt: &mut Runtime, h: &mut HeadersData, init: Value) -> Res<()> {
    if init.is_undefined() {
        return Ok(());
    }
    if let Some(d) = headers_of(cx, rt, init) {
        let list = with_headers(cx, d, |x| x.list.clone()).unwrap_or_default();
        for (k, v) in list {
            h.append(&k, &v).map_err(|m| cx.type_error(rt, m))?;
        }
        return Ok(());
    }
    if !init.is_object() {
        return Err(cx.type_error(
            rt,
            "Failed to construct 'Headers': The provided value is not of type '(record<ByteString, ByteString> or sequence<sequence<ByteString>>)'.",
        ));
    }
    let iter = cx.misc(rt, "hasIterator");
    if call(cx, rt, iter, Value::UNDEFINED, &[init])? == Value::TRUE {
        for pair in list_from(cx, rt, init, 1 << 12)? {
            let p = list_from(cx, rt, pair, 3)?;
            if p.len() != 2 {
                return Err(cx.type_error(rt, "Failed to construct 'Headers': Invalid value"));
            }
            let k = to_str(cx, rt, p[0])?;
            let v = to_str(cx, rt, p[1])?;
            h.append(&k, &v).map_err(|m| cx.type_error(rt, m))?;
        }
    } else {
        for k in rt.own_property_names(init).map_err(|e| cx.jerr(e))? {
            let v = get(cx, rt, init, &k)?;
            let v = to_str(cx, rt, v)?;
            h.append(&k, &v).map_err(|m| cx.type_error(rt, m))?;
        }
    }
    Ok(())
}

fn extract_body(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<(BlobBytes, Option<String>)> {
    if v.is_string() {
        return Ok((to_str(cx, rt, v)?.into_bytes().into(), Some("text/plain;charset=UTF-8".into())));
    }
    if let Some(b) = data::blob_of(cx, rt, v) {
        return Ok((b.bytes, if b.ty.is_empty() { None } else { Some(b.ty) }));
    }
    // Como Chrome, que aqui se aparta de Web IDL: de una vista sobre memoria compartida se copian los
    // bytes, y un `SharedArrayBuffer` a secas es un objeto cualquiera (va como texto).
    if (!rt.is_shared_source(v) || rt.typed_array_type(v).is_some())
        && let Some(b) = rt.allow_shared_bytes(v)
    {
        return Ok((b.into_owned().into(), None));
    }
    if let Some(entries) = data::form_data_entries(cx, rt, v) {
        let mut r = [0u8; 12];
        cx.host().random_bytes(&mut r);
        let boundary = format!("----RsmFormBoundary{}", r.iter().map(|x| format!("{x:02x}")).collect::<String>());
        let list: Vec<(String, crate::forms::Entry)> = entries
            .into_iter()
            .map(|(k, v)| {
                (
                    k,
                    match v {
                        FdValue::Str(s) => crate::forms::Entry::Str(s),
                        FdValue::File(b) => crate::forms::Entry::File(b),
                    },
                )
            })
            .collect();
        let Some(body) = crate::forms::multipart(&list, &boundary, rsm_html::encoding::Encoding::Utf8) else {
            return Err(dom_err(cx, rt, "QuotaExceededError", "Request body too large."));
        };
        return Ok((body, Some(format!("multipart/form-data; boundary={boundary}"))));
    }
    let tag = cx.misc(rt, "tagOf");
    let t = call(cx, rt, tag, Value::UNDEFINED, &[v])?;
    if to_str(cx, rt, t)? == "[object URLSearchParams]" {
        let s = to_str(cx, rt, v)?;
        return Ok((s.into_bytes().into(), Some("application/x-www-form-urlencoded;charset=UTF-8".into())));
    }
    Ok((to_str(cx, rt, v)?.into_bytes().into(), Some("text/plain;charset=UTF-8".into())))
}

/// El cuerpo como viaja: los bytes en memoria y, aparte, los rangos de archivo que el navegador
/// pone en su sitio.
fn wire_body(body: Option<BlobBytes>) -> (Option<Arc<[u8]>>, Vec<FileSpan>) {
    match body.map(|b| b.body()) {
        Some((bytes, files)) => (Some(bytes), files),
        None => (None, Vec::new()),
    }
}

/// Numero de la peticion por la que llega el cuerpo de una respuesta.
const SLOT_REQUEST: &str = "netRequest";

/// Las marcas de `from` pasan a su copia.
fn copy_marks(cx: &Cx, rt: &mut Runtime, from: Value, to: Value) -> Res<()> {
    let marks = cx.slot_get(rt, from, SLOT_MARKS)?;
    if !marks.is_undefined() {
        cx.slot_set(rt, to, SLOT_MARKS, marks)?;
    }
    Ok(())
}

fn response_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Response(_))).then_some(d)
}
fn request_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Request(_))).then_some(d)
}
fn body_of(cx: &Cx, d: u64) -> Option<(Body, bool)> {
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Request(r)) => Some((r.body.clone(), r.used)),
        Some(ObjData::Response(r)) => Some((r.body.clone(), r.used)),
        _ => None,
    }
}
fn mark_used(cx: &Cx, d: u64) {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Request(r)) => r.used = true,
        Some(ObjData::Response(r)) => r.used = true,
        _ => {}
    }
}

/// Convierte bytes en el valor que pide el lector (0 texto, 1 buffer, 2 json, 3 blob, 4 bytes, 5 formData).
fn body_value(cx: &Cx, rt: &mut Runtime, this: Value, bytes: &[u8], how: u8) -> Res<Value> {
    match how {
        0 => Ok(rt.string(&data::utf8_decode(bytes))?),
        1 => rt.array_buffer(bytes).map_err(|e| cx.jerr(e)),
        BOXED => {
            let b = rt.array_buffer(bytes).map_err(|e| cx.jerr(e))?;
            boxed(cx, rt, b)
        }
        2 => {
            let s = rt.string(&data::utf8_decode(bytes))?;
            let f = cx.misc(rt, "jsonParse");
            call(cx, rt, f, Value::UNDEFINED, &[s])
        }
        3 => {
            let h = cx.slot_get(rt, this, "headers")?;
            let ty = headers_of(cx, rt, h).and_then(|d| with_headers(cx, d, |x| x.get("content-type"))).flatten().unwrap_or_default();
            data::new_blob(cx, rt, BlobData { bytes: bytes.to_vec().into(), ty: ty.to_ascii_lowercase(), file: None, path: None })
        }
        4 => data::uint8(cx, rt, bytes),
        _ => {
            let h = cx.slot_get(rt, this, "headers")?;
            let ty = headers_of(cx, rt, h).and_then(|d| with_headers(cx, d, |x| x.get("content-type"))).flatten().unwrap_or_default();
            if !ty.to_ascii_lowercase().starts_with("application/x-www-form-urlencoded") {
                return Err(cx.type_error(rt, "Failed to fetch: only urlencoded form data bodies are supported."));
            }
            let c = rt.class_constructor(cx.c().get("FormData"));
            let fd = rt.construct_object(c, &[]).map_err(|e| cx.jerr(e))?;
            let app = get(cx, rt, fd, "append")?;
            for (k, v) in rsm_url::form_urlencoded::parse(bytes) {
                let kv = rt.string(&k)?;
                let vv = rt.string(&v)?;
                call(cx, rt, app, fd, &[kv, vv])?;
            }
            Ok(fd)
        }
    }
}

/// Flujo que la pagina tomo del cuerpo (`body`), si lo hizo, y si ya no sirve para leerlo
/// otra vez: bloqueado por un lector o con algo leido o cancelado. Mirar `body` no gasta nada.
fn taken_stream(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<Option<(Value, bool)>> {
    let s = cx.slot_get(rt, this, "stream")?;
    if !s.is_object() {
        return Ok(None);
    }
    let (locked, disturbed) = data::stream_usage(cx, rt, s)?;
    Ok(Some((s, locked || disturbed)))
}

/// Flujo por el que llega de la red el cuerpo de una respuesta cuya `body` ya se tomo.
fn net_stream(cx: &Cx, rt: &mut Runtime, resp: Value) -> Res<Value> {
    cx.slot_get(rt, resp, "netStream")
}

/// `how` de [`consume`] para [`read_boxed`]: un `ArrayBuffer` en una caja.
const BOXED: u8 = 6;

/// Caja sin prototipo `{ v }`: una promesa que se cumple con ella no consulta ningun `then` que la
/// pagina haya podido poner (ni en `Object.prototype` ni en el prototipo de lo que lleva dentro).
fn boxed(cx: &Cx, rt: &mut Runtime, v: Value) -> HostResult {
    let f = cx.misc(rt, "box");
    crate::bind::call(cx, rt, f, Value::UNDEFINED, &[v])
}

/// Para Cache Storage: el cuerpo entero de `resp` (que queda usada), como `arrayBuffer()` pero la
/// promesa se cumple con `{ v: ArrayBuffer }` sin prototipo. La pagina no debe ver la promesa.
#[doc(hidden)] // interno de rsm-webapi
pub fn read_boxed(cx: &Cx, rt: &mut Runtime, resp: Value) -> HostResult {
    consume(cx, rt, resp, BOXED)
}

fn consume(cx: &Cx, rt: &mut Runtime, this: Value, how: u8) -> HostResult {
    let Some(d) = cx.obj_data(rt, this).filter(|&d| body_of(cx, d).is_some()) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let (body, used) = body_of(cx, d).unwrap_or((Body::None, false));
    let taken = taken_stream(cx, rt, this)?;
    if used || taken.is_some_and(|t| t.1) {
        let e = cx.type_error(rt, "Failed to execute: body stream already read");
        return data::resolved(cx, rt, Err(e));
    }
    mark_used(cx, d);
    if let Some((s, _)) = taken {
        // Se lee el flujo entero; el resultado sale como el de una respuesta con esos bytes.
        if how == BOXED {
            return data::stream_hook(cx, rt, "boxStream", &[s]);
        }
        let m = rt.string(["text", "arrayBuffer", "json", "blob", "bytes", "formData"][usize::from(how.min(5))])?;
        let h = cx.slot_get(rt, this, "headers")?;
        return data::stream_hook(cx, rt, "consumeStream", &[s, m, h]);
    }
    match body {
        Body::None => {
            let r = body_value(cx, rt, this, &[], how);
            data::resolved(cx, rt, r)
        }
        Body::Bytes(b) => match b.mem() {
            Some(m) => {
                let r = body_value(cx, rt, this, m, how);
                data::resolved(cx, rt, r)
            }
            None => {
                let me = rt.root(this);
                data::read_promise(cx, rt, b, move |cx, rt, bytes| {
                    let v = me.get(rt);
                    body_value(cx, rt, v, bytes, how)
                })
            }
        },
        Body::Failed => {
            let e = cx.type_error(rt, "Failed to fetch");
            data::resolved(cx, rt, Err(e))
        }
        Body::Pending => {
            let p = rt.create_promise();
            let me = rt.root(this);
            let pr = rt.root(p);
            cx.page.borrow_mut().net.waiters.push((me, pr, how));
            if let Some(id) = cx.slot_get(rt, this, SLOT_REQUEST)?.as_number() {
                body_wanted(cx, id as RequestId);
            }
            Ok(p)
        }
    }
}

fn body_mixin(c: Cls) -> Cls {
    c.method("text", 0, |cx, rt, call| consume(cx, rt, call.this, 0))
        .method("arrayBuffer", 0, |cx, rt, call| consume(cx, rt, call.this, 1))
        .method("json", 0, |cx, rt, call| consume(cx, rt, call.this, 2))
        .method("blob", 0, |cx, rt, call| consume(cx, rt, call.this, 3))
        .method("bytes", 0, |cx, rt, call| consume(cx, rt, call.this, 4))
        .method("formData", 0, |cx, rt, call| consume(cx, rt, call.this, 5))
        .getter("bodyUsed", |cx, rt, call| {
            let d = cx.obj_data(rt, call.this).and_then(|d| body_of(cx, d));
            let s = cx.slot_get(rt, call.this, "stream")?;
            let disturbed = s.is_object() && data::stream_usage(cx, rt, s)?.1;
            boolean(d.is_some_and(|x| x.1) || disturbed)
        })
        .getter("body", |cx, rt, call| {
            let Some(d) = cx.obj_data(rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let Some((body, _)) = body_of(cx, d) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            if matches!(body, Body::None) {
                return Ok(Value::NULL);
            }
            let cached = cx.slot_get(rt, call.this, "stream")?;
            if cached.is_object() {
                return Ok(cached);
            }
            let s = data::host_stream(cx, rt)?;
            cx.slot_set(rt, call.this, "stream", s)?;
            cx.slot_set(rt, call.this, "netStream", s)?;
            if matches!(body, Body::Pending) {
                // Antes de encolar lo que ya habia llegado, para que tambien cuente.
                let request = cx.slot_get(rt, call.this, SLOT_REQUEST)?;
                if !request.is_undefined() {
                    data::host_paced(cx, rt, s, request)?;
                }
            }
            match body {
                Body::Bytes(b) => data::fill_stream(cx, rt, s, b)?,
                Body::Pending => {
                    let partial = match cx.s.borrow_mut().objs.get_mut(d) {
                        Some(ObjData::Response(r)) => std::mem::take(&mut r.partial),
                        _ => Vec::new(),
                    };
                    if !partial.is_empty() {
                        let ch = data::uint8(cx, rt, &partial)?;
                        data::stream_enqueue(cx, rt, s, ch)?;
                    }
                }
                Body::Failed => {
                    let e = cx.type_error(rt, "Failed to fetch");
                    data::stream_error(cx, rt, s, e)?;
                }
                Body::None => {}
            }
            Ok(s)
        })
}

// ---- Request ----

fn normalize_method(m: &str) -> Option<String> {
    if !valid_name(m) {
        return None;
    }
    let u = m.to_ascii_uppercase();
    Some(if matches!(u.as_str(), "DELETE" | "GET" | "HEAD" | "OPTIONS" | "POST" | "PUT") { u } else { m.to_string() })
}

fn build_request(cx: &Cx, rt: &mut Runtime, input: Value, init: Value, call_info: Option<&CallInfo>) -> HostResult {
    let mut req = RequestData {
        url: String::new(),
        method: "GET".into(),
        mode: "cors".into(),
        credentials: "same-origin".into(),
        cache: "default".into(),
        redirect: "follow".into(),
        referrer: "about:client".into(),
        referrer_policy: String::new(),
        integrity: String::new(),
        destination: String::new(),
        keepalive: false,
        priority: Priority::Auto,
        body: Body::None,
        used: false,
    };
    let mut headers = HeadersData { list: Vec::new(), guard: Guard::Request };
    let mut signal = Value::UNDEFINED;
    if let Some(d) = request_of(cx, rt, input) {
        if let Some(ObjData::Request(r)) = cx.s.borrow().objs.get(d) {
            if r.used {
                return Err(cx.type_error(rt, "Cannot construct a Request with a Request object that has already been used."));
            }
            req = RequestData {
                url: r.url.clone(),
                method: r.method.clone(),
                mode: r.mode.clone(),
                credentials: r.credentials.clone(),
                cache: r.cache.clone(),
                redirect: r.redirect.clone(),
                referrer: r.referrer.clone(),
                referrer_policy: r.referrer_policy.clone(),
                integrity: r.integrity.clone(),
                // No es de las cosas que el constructor copia (`clone` si).
                destination: String::new(),
                keepalive: r.keepalive,
                priority: r.priority,
                body: r.body.clone(),
                used: false,
            };
        }
        let h = cx.slot_get(rt, input, "headers")?;
        if let Some(hd) = headers_of(cx, rt, h) {
            headers.list = with_headers(cx, hd, |x| x.list.clone()).unwrap_or_default();
        }
        signal = cx.slot_get(rt, input, "signal")?;
    } else {
        let s = to_str(cx, rt, input)?;
        let u = match crate::page::resolve_utf8(cx, &s) {
            Some(u) => u,
            None => return Err(cx.type_error(rt, &format!("Failed to construct 'Request': Failed to parse URL from {s}"))),
        };
        if u.has_credentials() {
            return Err(cx.type_error(rt, &format!("Failed to construct 'Request': Request cannot be constructed from a URL that includes credentials: {s}")));
        }
        req.url = u.without_fragment().as_str().to_string();
    }
    if init.is_object() {
        if let Some(m) = dict_str(cx, rt, init, "method")? {
            let Some(m) = normalize_method(&m) else {
                return Err(cx.type_error(rt, &format!("Failed to construct 'Request': '{m}' is not a valid HTTP method.")));
            };
            if matches!(m.to_ascii_uppercase().as_str(), "CONNECT" | "TRACE" | "TRACK") {
                return Err(cx.type_error(rt, &format!("Failed to construct 'Request': '{m}' HTTP method is unsupported.")));
            }
            req.method = m;
        }
        for (k, field) in [("mode", 0), ("credentials", 1), ("cache", 2), ("redirect", 3), ("referrerPolicy", 4), ("integrity", 5)] {
            if let Some(v) = dict_str(cx, rt, init, k)? {
                let ok = match field {
                    0 => matches!(v.as_str(), "cors" | "no-cors" | "same-origin"),
                    1 => matches!(v.as_str(), "omit" | "same-origin" | "include"),
                    2 => matches!(v.as_str(), "default" | "no-store" | "reload" | "no-cache" | "force-cache" | "only-if-cached"),
                    3 => matches!(v.as_str(), "follow" | "error" | "manual"),
                    _ => true,
                };
                if !ok {
                    return Err(
                        cx.type_error(rt, &format!("Failed to construct 'Request': The provided value '{v}' is not a valid enum value of type Request{k}."))
                    );
                }
                match field {
                    0 => req.mode = v,
                    1 => req.credentials = v,
                    2 => req.cache = v,
                    3 => req.redirect = v,
                    4 => req.referrer_policy = v,
                    _ => req.integrity = v,
                }
            }
        }
        if let Some(r) = dict_str(cx, rt, init, "referrer")? {
            req.referrer = if r.is_empty() { "no-referrer".into() } else { r };
        }
        req.keepalive = dict_bool(cx, rt, init, "keepalive", req.keepalive)?;
        if let Some(v) = dict_str(cx, rt, init, "priority")? {
            req.priority = match v.as_str() {
                "auto" => Priority::Auto,
                "low" => Priority::Low,
                "high" => Priority::High,
                _ => return Err(cx.type_error(rt, "Failed to construct 'Request': member priority is not a valid enum value of type RequestPriority.")),
            };
        }
        let s = dict_get(cx, rt, init, "signal")?;
        if !s.is_undefined() {
            if !s.is_null() && !crate::eventloop::is_signal(cx, rt, s) {
                return Err(cx.type_error(rt, "Failed to construct 'Request': member signal is not of type AbortSignal."));
            }
            signal = s;
        }
        let h = dict_get(cx, rt, init, "headers")?;
        if !h.is_undefined() {
            headers.list.clear();
        }
        if req.mode == "no-cors" {
            if !matches!(req.method.as_str(), "GET" | "HEAD" | "POST") {
                return Err(cx.type_error(rt, "Failed to construct 'Request': 'no-cors' mode requires a CORS-safelisted method."));
            }
            headers.guard = Guard::NoCors;
        }
        fill_headers(cx, rt, &mut headers, h)?;
        let b = dict_get(cx, rt, init, "body")?;
        let duplex = dict_str(cx, rt, init, "duplex")?;
        if let Some(d) = duplex.as_deref().filter(|d| *d != "half") {
            return Err(cx.type_error(
                rt,
                &format!("Failed to construct 'Request': Failed to read the 'duplex' property from 'RequestInit': The provided value '{d}' is not a valid enum value of type RequestDuplex."),
            ));
        }
        if !b.is_nullish() {
            if matches!(req.method.as_str(), "GET" | "HEAD") {
                return Err(cx.type_error(rt, "Failed to construct 'Request': Request with GET/HEAD method cannot have body."));
            }
            // Un `ReadableStream` (tambien el `body` de otro `Request` pasado como init) no se
            // convierte en texto: como Chrome, sin `duplex: 'half'` es un TypeError y, con el, la
            // peticion existe pero enviarla falla (Chrome solo sube flujos por HTTP/2).
            let tag = cx.misc(rt, "tagOf");
            let t = call(cx, rt, tag, Value::UNDEFINED, &[b])?;
            if to_str(cx, rt, t)? == "[object ReadableStream]" {
                if duplex.is_none() {
                    return Err(cx.type_error(rt, "Failed to construct 'Request': The `duplex` member must be specified for a request with a streaming body"));
                }
                req.body = Body::Failed;
                // `request.body` es el flujo que se dio (Fetch, "extract"): las bibliotecas lo
                // cancelan para probar si hay cuerpos en flujo (axios, al cargarse).
                let stream = rt.root(b);
                let v = finish_request(cx, rt, req, headers, signal, call_info)?;
                let s = stream.get(rt);
                cx.slot_set(rt, v, "stream", s)?;
                return Ok(v);
            }
            let (bytes, ct) = extract_body(cx, rt, b)?;
            // Lo que esta en disco no pasa por aqui y no cuenta.
            if bytes.resident() > MAX_BLOB_BYTES {
                return Err(dom_err(cx, rt, "QuotaExceededError", "Request body too large."));
            }
            req.body = Body::Bytes(bytes);
            if let Some(ct) = ct
                && headers.get("content-type").is_none()
            {
                let _ = headers.append("content-type", &ct);
            }
        }
    }
    finish_request(cx, rt, req, headers, signal, call_info)
}

fn finish_request(cx: &Cx, rt: &mut Runtime, req: RequestData, headers: HeadersData, signal: Value, call_info: Option<&CallInfo>) -> HostResult {
    let class = cx.c().get("Request");
    let v = match call_info {
        Some(c) => cx.new_obj_for(rt, c, class, ObjData::Request(Box::new(req)))?,
        None => cx.new_obj(rt, class, ObjData::Request(Box::new(req)))?,
    };
    let hv = new_headers(cx, rt, headers)?;
    cx.slot_set(rt, v, "headers", hv)?;
    // Senal propia que sigue a la del init.
    let sc = cx.c().get("AbortController");
    let ctor = rt.class_constructor(sc);
    let ac = rt.construct_object(ctor, &[]).map_err(|e| cx.jerr(e))?;
    // De su hueco: el lector del prototipo puede ser el de la pagina.
    let own = cx.slot_get(rt, ac, "signal")?;
    if signal.is_object() {
        if crate::eventloop::signal_aborted(cx, rt, signal) {
            let r = cx.slot_get(rt, signal, "reason")?;
            crate::eventloop::signal_abort(cx, rt, own, r)?;
        } else {
            let r = rt.root(own);
            crate::eventloop::add_algo(cx, rt, signal, crate::eventloop::Algo::Dependent(r));
        }
    }
    cx.slot_set(rt, v, "signal", own)?;
    Ok(v)
}

fn req_field(which: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let Some(d) = request_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
        let v = match cx.s.borrow().objs.get(d) {
            Some(ObjData::Request(r)) => match which {
                0 => r.url.clone(),
                1 => r.method.clone(),
                2 => r.mode.clone(),
                3 => r.credentials.clone(),
                4 => r.cache.clone(),
                5 => r.redirect.clone(),
                6 => r.referrer.clone(),
                7 => r.referrer_policy.clone(),
                8 => r.integrity.clone(),
                _ => r.destination.clone(),
            },
            _ => String::new(),
        };
        sv(rt, &v)
    }
}

// ---- Response ----

fn new_response(cx: &Cx, rt: &mut Runtime, r: ResponseData, headers: HeadersData, call_info: Option<&CallInfo>) -> HostResult {
    let class = cx.c().get("Response");
    let v = match call_info {
        Some(c) => cx.new_obj_for(rt, c, class, ObjData::Response(Box::new(r)))?,
        None => cx.new_obj(rt, class, ObjData::Response(Box::new(r)))?,
    };
    let h = new_headers(cx, rt, headers)?;
    cx.slot_set(rt, v, "headers", h)?;
    Ok(v)
}
fn resp_field(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match response_of(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn with_resp<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut ResponseData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Response(r)) => Some(f(r)),
        _ => None,
    }
}
fn response_init(cx: &Cx, rt: &mut Runtime, init: Value) -> Res<(u16, String, HeadersData)> {
    let status = match dict_num(cx, rt, init, "status")? {
        Some(s) => s as i64,
        None => 200,
    };
    if !(200..=599).contains(&status) {
        return Err(cx.range_error(rt, &format!("Failed to construct 'Response': The status provided ({status}) is outside the range [200, 599].")));
    }
    let st = dict_str(cx, rt, init, "statusText")?.unwrap_or_default();
    if st.contains(['\r', '\n']) || st.chars().any(|c| c as u32 > 0xFF) {
        return Err(cx.type_error(rt, "Failed to construct 'Response': Invalid statusText."));
    }
    let mut h = HeadersData { list: Vec::new(), guard: Guard::Response };
    let hv = dict_get(cx, rt, init, "headers")?;
    fill_headers(cx, rt, &mut h, hv)?;
    Ok((status as u16, st, h))
}

// ---- fetch ----

fn network_error(cx: &Cx, rt: &mut Runtime) -> Value {
    cx.type_error(rt, "Failed to fetch")
}

fn csp_error(cx: &Cx, rt: &mut Runtime) -> Value {
    cx.type_error(rt, CSP_FETCH_ERROR)
}

fn fetch(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    start_fetch(cx, rt, call, false)
}

/// Para Cache Storage (`add`, `addAll`): `fetch()` cuya promesa se cumple con `{ v: Response }`
/// sin prototipo, para que un `then` de la pagina no cambie la respuesta que se guarda. La pagina
/// no debe ver la promesa.
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_boxed(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    start_fetch(cx, rt, call, true)
}

fn start_fetch(cx: &Cx, rt: &mut Runtime, call: &CallInfo, in_box: bool) -> HostResult {
    let p = rt.create_promise();
    let req = match build_request(cx, rt, call.arg(0), call.arg(1), None) {
        Ok(r) => r,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => {
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            return Ok(p);
        }
    };
    let signal = cx.slot_get(rt, req, "signal")?;
    if crate::eventloop::signal_aborted(cx, rt, signal) {
        let r = cx.slot_get(rt, signal, "reason")?;
        rt.reject_promise_with(p, r).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let Some(d) = request_of(cx, rt, req) else { return Ok(p) };
    let (url, method, mode, credentials, cache, redirect, rp, integrity, keepalive, priority, body) = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Request(r)) => {
            r.used = !matches!(r.body, Body::None);
            (
                r.url.clone(),
                r.method.clone(),
                r.mode.clone(),
                r.credentials.clone(),
                r.cache.clone(),
                r.redirect.clone(),
                r.referrer_policy.clone(),
                r.integrity.clone(),
                r.keepalive,
                r.priority,
                r.body.clone(),
            )
        }
        _ => return Ok(p),
    };
    let hv = cx.slot_get(rt, req, "headers")?;
    let headers = headers_of(cx, rt, hv).and_then(|hd| with_headers(cx, hd, |x| x.list.clone())).unwrap_or_default();
    // Cuerpo en flujo: no se sube (ver `build_request`).
    if matches!(body, Body::Failed) {
        let e = network_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let Ok(u) = Url::parse(&url) else {
        let e = network_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    };
    // CSP `connect-src` (tambien para `data:` y `blob:`): negada, error de red. La recogida de una
    // precarga de navegacion no es una peticion del service worker: no la mira (el navegador, que
    // sabe si la precarga existe, lo vuelve a decidir). Es `rsm_sw::op::PRELOAD_HEADER`.
    let pickup = mode == "navigate" && headers.iter().any(|h| h.0.eq_ignore_ascii_case("service-worker-navigation-preload"));
    let mark = crate::csp::mark(cx);
    let allowed = pickup || crate::csp::check_connect(cx, &u);
    crate::csp::locate(cx, rt, mark);
    if !allowed {
        let e = csp_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    if matches!(u.scheme(), "data" | "blob") {
        let r = local_response(cx, rt, &u)?;
        match r {
            Some((bytes, mime)) if method == "GET" => {
                let h = HeadersData { list: vec![("content-type".into(), mime)], guard: Guard::Immutable };
                let resp = new_response(
                    cx,
                    rt,
                    ResponseData {
                        status: 200,
                        status_text: "OK".into(),
                        ty: "basic".into(),
                        url: url.clone(),
                        redirected: false,
                        body: Body::Bytes(bytes.into()),
                        used: false,
                        partial: Vec::new(),
                    },
                    h,
                    None,
                )?;
                let rr = rt.root(resp);
                let pr = rt.root(p);
                crate::eventloop::queue_task(
                    cx,
                    Box::new(move |cx, rt| {
                        let (p, mut r) = (pr.get(rt), rr.get(rt));
                        if in_box {
                            r = boxed(cx, rt, r)?;
                        }
                        rt.fulfill_promise(p, r).map_err(|e| cx.jerr(e))
                    }),
                );
            }
            _ => {
                let e = network_error(cx, rt);
                rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            }
        }
        return Ok(p);
    }
    if !matches!(u.scheme(), "http" | "https") {
        let e = network_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let body = match body {
        Body::Bytes(b) => Some(b),
        _ => None,
    };
    let kept = if keepalive { body.as_ref().map_or(0, |b| usize::try_from(b.len()).unwrap_or(usize::MAX)) } else { 0 };
    if keepalive && !cx.page.borrow().net.keepalive_fits(kept) {
        let e = network_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    }
    let (body, files) = wire_body(body);
    let id = cx.host().fetch(FetchRequest {
        url,
        method,
        headers,
        body,
        files,
        mode,
        credentials,
        cache,
        redirect,
        referrer_policy: rp,
        integrity,
        keepalive,
        destination: Destination::Empty,
        csp_src: crate::csp::source_lists(cx, crate::csp::CONNECT),
        paced: true,
        priority,
        progress: false,
    });
    let Some(id) = id else {
        let e = network_error(cx, rt);
        rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
        return Ok(p);
    };
    (crate::areas::areas().perf_request)(cx, rt, id, u.as_str(), "fetch")?;
    let sr = rt.root(signal);
    let pr = rt.root(p);
    cx.page.borrow_mut().net.inflight.insert(
        id,
        Inflight {
            promise: Some(pr),
            response: None,
            xhr: None,
            signal: Some(sr),
            clones: Vec::new(),
            url: u.as_str().to_string(),
            boxed: in_box,
            keepalive: kept,
            received: 0,
            acked: 0,
        },
    );
    let cx2 = cx.self_rc();
    let _ = cx2;
    crate::eventloop::add_algo(
        cx,
        rt,
        signal,
        crate::eventloop::Algo::Callback(Box::new(move |cx, rt| {
            cx.host().abort_fetch(id);
            abort_inflight(cx, rt, id)
        })),
    );
    Ok(p)
}

/// La opaca `id` ya esta entera en el navegador, o no va a estarlo: se avisa a quien la espera.
fn settle_parked(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<()> {
    let done = {
        let mut p = cx.page.borrow_mut();
        let at = p.net.parking.iter().position(|x| x.id == id);
        at.map(|at| p.net.parking.swap_remove(at))
    };
    for w in done.iter().flat_map(|x| &x.waiters) {
        let w = w.get(rt);
        rt.fulfill_promise(w, Value::boolean(ok)).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Abortada por su senal: se rechaza la promesa o se corta el cuerpo.
fn abort_inflight(cx: &Cx, rt: &mut Runtime, id: RequestId) -> Res<()> {
    settle_parked(cx, rt, id, false)?;
    let Some(inf) = cx.page.borrow_mut().net.inflight.remove(&id) else { return Ok(()) };
    let reason = match &inf.signal {
        Some(s) => {
            let s = s.get(rt);
            cx.slot_get(rt, s, "reason")?
        }
        None => dom_err(cx, rt, "AbortError", "The operation was aborted."),
    };
    if let Some(p) = inf.promise {
        let p = p.get(rt);
        rt.reject_promise_with(p, reason).map_err(|e| cx.jerr(e))?;
    }
    for r in inf.response.iter().chain(&inf.clones) {
        let r = r.get(rt);
        fail_body(cx, rt, r, reason)?;
    }
    Ok(())
}

fn fail_body(cx: &Cx, rt: &mut Runtime, resp: Value, reason: Value) -> Res<()> {
    if let Some(d) = response_of(cx, rt, resp) {
        with_resp(cx, d, |r| r.body = Body::Failed);
    }
    let s = net_stream(cx, rt, resp)?;
    if s.is_object() {
        data::stream_error(cx, rt, s, reason)?;
    }
    let waiters: Vec<(Rooted, Rooted, u8)> = {
        let mut p = cx.page.borrow_mut();
        let all = std::mem::take(&mut p.net.waiters);
        let (mine, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|w| rt.strict_equals(w.0.get(rt), resp));
        p.net.waiters = rest;
        mine
    };
    for (_, pr, _) in waiters {
        let p = pr.get(rt);
        rt.reject_promise_with(p, reason).map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// `window.stop()` abandona la peticion `id`: un XHR la da por abortada (`abort` y `loadend`,
/// como Chrome) y devuelve `true`; lo demas es un fallo de red, que reparte quien llama.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_stopped(cx: &Cx, rt: &mut Runtime, id: RequestId) -> Res<bool> {
    cx.page.borrow_mut().net.stops += 1;
    let xhr = cx.page.borrow().net.inflight.get(&id).and_then(|i| i.xhr.as_ref().map(|x| x.get(rt)));
    let Some(x) = xhr else { return Ok(false) };
    cx.page.borrow_mut().net.inflight.remove(&id);
    if let Some(d) = xhr_of(cx, rt, x) {
        with_xhr(cx, d, |r| {
            (r.send_flag, r.request, r.status) = (false, None, 0);
            r.status_text.clear();
            r.body.clear();
            r.response_headers.clear();
        });
        set_state(cx, rt, x, 4)?;
        xhr_upload_failed(cx, rt, x, d, "abort")?;
        xhr_progress(cx, rt, x, "abort", 0, 0)?;
        xhr_progress(cx, rt, x, "loadend", 0, 0)?;
    }
    Ok(true)
}

#[doc(hidden)] // interno de rsm-webapi
pub fn on_response(cx: &Cx, rt: &mut Runtime, id: RequestId, head: &ResponseHead) -> Res<()> {
    // Redirigida a un destino que `connect-src` niega: error de red, sin cabecera ni cuerpo.
    let requested = cx.page.borrow().net.inflight.get(&id).map(|i| i.url.clone());
    if head.redirected && requested.as_ref().is_some_and(|r| !redirect_allowed(cx, &head.url, r)) {
        cx.host().abort_fetch(id);
        return fail_by_csp(cx, rt, id);
    }
    let (promise, xhr, in_box) = {
        let mut p = cx.page.borrow_mut();
        let Some(inf) = p.net.inflight.get_mut(&id) else { return Ok(()) };
        (inf.promise.take(), inf.xhr.as_ref().map(|x| x.get(rt)), inf.boxed)
    };
    if let Some(x) = xhr {
        return xhr_response(cx, rt, x, head);
    }
    let Some(pr) = promise else { return Ok(()) };
    let error = head.response_type == "error";
    let p = pr.get(rt);
    if error {
        cx.page.borrow_mut().net.inflight.remove(&id);
        let e = network_error(cx, rt);
        return rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e));
    }
    let opaque = head.response_type == "opaque" || head.response_type == "opaqueredirect";
    let headers = HeadersData {
        list: if opaque { Vec::new() } else { head.headers.iter().map(|(k, v)| (k.to_ascii_lowercase(), v.clone())).collect() },
        guard: Guard::Immutable,
    };
    let rd = ResponseData {
        status: if opaque { 0 } else { head.status },
        status_text: if opaque { String::new() } else { head.status_text.clone() },
        ty: head.response_type.clone(),
        url: if opaque { String::new() } else { head.url.clone() },
        redirected: head.redirected,
        body: if opaque { Body::None } else { Body::Pending },
        used: false,
        partial: Vec::new(),
    };
    let resp = new_response(cx, rt, rd, headers, None)?;
    if opaque && !head.headers.is_empty() {
        let keep = rt.root(resp);
        let names: Vec<&str> = head.headers.iter().map(|(k, _)| k.as_str()).collect();
        let marks = rt.string(&names.join(","))?;
        cx.slot_set(rt, resp, SLOT_MARKS, marks)?;
        drop(keep);
    }
    if opaque {
        let mut p = cx.page.borrow_mut();
        p.net.inflight.remove(&id);
        // Su cuerpo se queda en el navegador (`rsm-parked-N`); el fin dice cuando esta entero.
        if let Some((mark, _)) = head.headers.iter().find(|(k, _)| k.starts_with("rsm-parked-")) {
            p.net.parking.push(Parking { id, mark: mark.clone(), waiters: Vec::new() });
        }
    } else {
        // Su cuerpo se cuenta como consumido segun se lee (ver `note_read`).
        cx.slot_set(rt, resp, SLOT_REQUEST, Value::number(id as f64))?;
        if let Some(inf) = cx.page.borrow_mut().net.inflight.get_mut(&id) {
            inf.response = Some(rt.root(resp));
        }
    }
    let value = if in_box { boxed(cx, rt, resp)? } else { resp };
    rt.fulfill_promise(p, value).map_err(|e| cx.jerr(e))
}

/// La peticion `id` falla por la CSP: error de red (con el mensaje que distingue `EventSource`).
fn fail_by_csp(cx: &Cx, rt: &mut Runtime, id: RequestId) -> Res<()> {
    let Some(inf) = cx.page.borrow_mut().net.inflight.remove(&id) else { return Ok(()) };
    if let Some(x) = inf.xhr {
        let x = x.get(rt);
        return xhr_done(cx, rt, x, false);
    }
    if let Some(p) = inf.promise {
        let (p, e) = (p.get(rt), csp_error(cx, rt));
        return rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e));
    }
    Ok(())
}

/// El integrador no siguio una redireccion de la peticion `id` porque `connect-src` niega su
/// destino (`blocked`, solo su origen): se avisa y la peticion falla.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_blocked(cx: &Cx, rt: &mut Runtime, id: RequestId, blocked: &str) -> Res<()> {
    let beacon = {
        let mut p = cx.page.borrow_mut();
        let i = p.net.beacons.iter().position(|b| b.0 == id);
        i.and_then(|i| p.net.beacons.remove(i)).is_some()
    };
    if beacon {
        crate::csp::report_redirect_blocked(cx, blocked);
        return Ok(());
    }
    if !cx.page.borrow().net.inflight.contains_key(&id) {
        // Un script (o un modulo) de la pagina: se avisa con su directiva; su error llega con el
        // fin de la peticion, que sigue.
        let script = cx.page.borrow().scripts.fetches.contains_key(&id);
        match crate::modules::transfer_is_json(cx, id) {
            Some(true) => crate::csp::report_redirect_blocked(cx, blocked),
            Some(false) => crate::csp::report_blocked_as(cx, blocked, "script-src-elem", crate::csp::SCRIPT),
            None if script => crate::csp::report_blocked_as(cx, blocked, "script-src-elem", crate::csp::SCRIPT),
            None => crate::worker::report_blocked(cx, id, blocked),
        }
        return Ok(());
    }
    crate::csp::report_redirect_blocked(cx, blocked);
    fail_by_csp(cx, rt, id)
}

/// El destino final de una peticion redirigida cumple `connect-src` (si no, lo avisa). Una URL
/// vacia (respuesta opaca) no se puede comprobar aqui.
fn redirect_allowed(cx: &Cx, url: &str, requested: &str) -> bool {
    Url::parse(url).map_or(true, |u| crate::csp::check_redirect(cx, &u, requested))
}

#[doc(hidden)] // interno de rsm-webapi
pub fn on_data(cx: &Cx, rt: &mut Runtime, id: RequestId, bytes: &[u8]) -> Res<()> {
    let (resp, xhr, clones) = {
        let mut p = cx.page.borrow_mut();
        let Some(inf) = p.net.inflight.get_mut(&id) else { return Ok(()) };
        inf.received += bytes.len();
        (inf.response.as_ref().map(|r| r.get(rt)), inf.xhr.as_ref().map(|r| r.get(rt)), inf.clones.iter().map(|r| r.get(rt)).collect::<Vec<_>>())
    };
    if let Some(x) = xhr {
        return xhr_data(cx, rt, x, bytes);
    }
    let Some(resp) = resp else { return Ok(()) };
    for r in std::iter::once(resp).chain(clones) {
        if cx.page.borrow().net.inflight.contains_key(&id) {
            data_for(cx, rt, id, r, bytes)?;
        }
    }
    Ok(())
}

/// Del cuerpo de la peticion `id` ya se leyeron `position` bytes: avisa al integrador de lo nuevo.
/// Mientras la pagina no lo lea, no se le entrega mucho mas ([`FetchRequest::paced`]).
fn note_read(cx: &Cx, id: RequestId, position: usize) {
    let n = {
        let mut p = cx.page.borrow_mut();
        let Some(inf) = p.net.inflight.get_mut(&id) else { return };
        let n = position.min(inf.received).saturating_sub(inf.acked);
        inf.acked += n;
        n
    };
    if n > 0 {
        cx.host().net_read(id, n);
    }
}

/// Se espera el cuerpo entero de la peticion `id`: ya no hay que frenar su llegada.
fn body_wanted(cx: &Cx, id: RequestId) {
    let first = cx.page.borrow_mut().net.inflight.get_mut(&id).is_some_and(|i| std::mem::replace(&mut i.acked, usize::MAX) != usize::MAX);
    if first {
        cx.host().net_read(id, usize::MAX);
    }
}

/// La pagina cancelo el flujo del cuerpo: si no hay copias que lo esperen, la descarga se corta.
fn body_cancelled(cx: &Cx, id: RequestId) {
    let alone = cx.page.borrow().net.inflight.get(&id).is_some_and(|i| i.clones.is_empty());
    if alone {
        cx.host().abort_fetch(id);
        cx.page.borrow_mut().net.inflight.remove(&id);
    }
}

/// Bytes del cuerpo para una de las respuestas de la peticion `id`.
fn data_for(cx: &Cx, rt: &mut Runtime, id: RequestId, resp: Value, bytes: &[u8]) -> Res<()> {
    let s = net_stream(cx, rt, resp)?;
    if s.is_object() {
        let ch = data::uint8(cx, rt, bytes)?;
        return data::stream_enqueue(cx, rt, s, ch);
    }
    if let Some(d) = response_of(cx, rt, resp) {
        let too_big = with_resp(cx, d, |r| {
            if r.partial.len() + bytes.len() > MAX_BLOB_BYTES {
                true
            } else {
                r.partial.extend_from_slice(bytes);
                false
            }
        });
        if too_big == Some(true) {
            cx.host().abort_fetch(id);
            let e = network_error(cx, rt);
            cx.page.borrow_mut().net.inflight.remove(&id);
            fail_body(cx, rt, resp, e)?;
        }
    }
    Ok(())
}

#[doc(hidden)] // interno de rsm-webapi
pub fn on_finished(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<()> {
    settle_parked(cx, rt, id, ok)?;
    // Una baliza que termina libera sus bytes.
    cx.page.borrow_mut().net.beacons.retain(|b| b.0 != id);
    let Some(inf) = cx.page.borrow_mut().net.inflight.remove(&id) else { return Ok(()) };
    if let Some(x) = inf.xhr {
        let x = x.get(rt);
        return xhr_done(cx, rt, x, ok);
    }
    if let Some(p) = inf.promise {
        // Termino sin cabecera: error de red.
        let p = p.get(rt);
        let e = network_error(cx, rt);
        return rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e));
    }
    let Some(r) = inf.response else { return Ok(()) };
    let resp = r.get(rt);
    let clones: Vec<Value> = inf.clones.iter().map(|c| c.get(rt)).collect();
    for r in std::iter::once(resp).chain(clones) {
        finish_one(cx, rt, r, ok)?;
    }
    Ok(())
}

/// Cierra el cuerpo de una respuesta y atiende a quien lo esperaba.
fn finish_one(cx: &Cx, rt: &mut Runtime, resp: Value, ok: bool) -> Res<()> {
    if !ok {
        let e = network_error(cx, rt);
        return fail_body(cx, rt, resp, e);
    }
    let Some(d) = response_of(cx, rt, resp) else { return Ok(()) };
    let bytes: Arc<[u8]> = with_resp(cx, d, |r| {
        let b: Arc<[u8]> = std::mem::take(&mut r.partial).into();
        r.body = Body::Bytes(b.clone().into());
        b
    })
    .unwrap_or_else(|| Arc::from(&[][..]));
    let s = net_stream(cx, rt, resp)?;
    if s.is_object() {
        data::stream_close(cx, rt, s)?;
    }
    let waiters: Vec<(Rooted, Rooted, u8)> = {
        let mut p = cx.page.borrow_mut();
        let all = std::mem::take(&mut p.net.waiters);
        let (mine, rest): (Vec<_>, Vec<_>) = all.into_iter().partition(|w| rt.strict_equals(w.0.get(rt), resp));
        p.net.waiters = rest;
        mine
    };
    for (_, pr, how) in waiters {
        let p = pr.get(rt);
        match body_value(cx, rt, resp, &bytes, how) {
            Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
            Err(e) if cx.is_term(e) => return Err(e),
            Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
        }
    }
    Ok(())
}

fn xhr_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Xhr(_))).then_some(d)
}
fn with_xhr<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut XhrData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Xhr(x)) => Some(f(x)),
        _ => None,
    }
}
fn this_xhr(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match xhr_of(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn xhr_progress(cx: &Cx, rt: &mut Runtime, x: Value, ty: &str, loaded: usize, total: usize) -> Res<()> {
    let (ev, d) = events::new_trusted_event(cx, rt, "ProgressEvent", ty, false, false)?;
    events::with_event(cx, d, |e| {
        e.set_num("loaded", loaded as f64);
        e.set_num("total", total as f64);
        e.set_num("lengthComputable", (total > 0) as u8 as f64);
    });
    let t = events::target_of(cx, rt, x)?;
    events::dispatch(cx, rt, t, x, ev, d)?;
    Ok(())
}
fn set_state(cx: &Cx, rt: &mut Runtime, x: Value, s: u8) -> Res<()> {
    if let Some(d) = xhr_of(cx, rt, x) {
        with_xhr(cx, d, |r| r.state = s);
    }
    events::fire_at(cx, rt, x, "readystatechange", false, false)?;
    Ok(())
}
fn xhr_response(cx: &Cx, rt: &mut Runtime, x: Value, head: &ResponseHead) -> Res<()> {
    let Some(d) = xhr_of(cx, rt, x) else { return Ok(()) };
    if head.response_type == "error" || head.response_type == "opaque" {
        with_xhr(cx, d, |r| r.error = true);
        return Ok(());
    }
    with_xhr(cx, d, |r| {
        r.status = head.status;
        r.status_text = head.status_text.clone();
        r.response_url = head.url.clone();
        r.response_headers = head
            .headers
            .iter()
            .filter(|h| !h.0.eq_ignore_ascii_case("set-cookie") && !h.0.eq_ignore_ascii_case("set-cookie2"))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
    });
    // Con la respuesta, la subida termino: entera o hasta donde el servidor la dejo.
    if let Some((total, sent)) = with_xhr(cx, d, |r| r.upload.take()).flatten() {
        xhr_upload_end(cx, rt, x, "load", if sent == 0 { total } else { sent }, total)?;
    }
    set_state(cx, rt, x, 2)?;
    Ok(())
}
/// Los ultimos eventos de `upload`: en `load`, lo enviado; si fallo, ceros.
fn xhr_upload_end(cx: &Cx, rt: &mut Runtime, x: Value, ty: &str, sent: u64, total: u64) -> Res<()> {
    let upload = cx.slot_get(rt, x, "upload")?;
    let (sent, total) = if ty == "load" { (sent as usize, total as usize) } else { (0, 0) };
    if ty == "load" {
        xhr_progress(cx, rt, upload, "progress", sent, total)?;
    }
    xhr_progress(cx, rt, upload, ty, sent, total)?;
    xhr_progress(cx, rt, upload, "loadend", sent, total)
}
/// Si la subida no habia terminado, falla con `ty` (`abort`, `error` o `timeout`).
fn xhr_upload_failed(cx: &Cx, rt: &mut Runtime, x: Value, d: u64, ty: &str) -> Res<()> {
    match with_xhr(cx, d, |r| r.upload.take()).flatten() {
        Some(_) => xhr_upload_end(cx, rt, x, ty, 0, 0),
        None => Ok(()),
    }
}

/// Van enviados `sent` bytes del cuerpo de la peticion `id`.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_upload(cx: &Cx, rt: &mut Runtime, id: RequestId, sent: u64) -> Res<()> {
    let xhr = cx.page.borrow().net.inflight.get(&id).and_then(|i| i.xhr.as_ref().map(|x| x.get(rt)));
    let Some(x) = xhr else { return Ok(()) };
    let Some(d) = xhr_of(cx, rt, x) else { return Ok(()) };
    // Un reenvio (307, reintento) vuelve a empezar: la pagina no lo ve retroceder.
    let step = with_xhr(cx, d, |r| match r.upload {
        Some((total, last)) if sent > last => {
            r.upload = (sent < total).then_some((total, sent));
            Some(total)
        }
        _ => None,
    })
    .flatten();
    match step {
        Some(total) if sent < total => {
            let upload = cx.slot_get(rt, x, "upload")?;
            xhr_progress(cx, rt, upload, "progress", sent as usize, total as usize)
        }
        Some(total) => xhr_upload_end(cx, rt, x, "load", total, total),
        None => Ok(()),
    }
}
fn xhr_data(cx: &Cx, rt: &mut Runtime, x: Value, bytes: &[u8]) -> Res<()> {
    let Some(d) = xhr_of(cx, rt, x) else { return Ok(()) };
    let (first, len, over) = with_xhr(cx, d, |r| {
        let first = r.body.is_empty();
        let over = r.body.len() + bytes.len() > MAX_BLOB_BYTES;
        if !over {
            r.body.extend_from_slice(bytes);
        }
        (first, r.body.len(), over)
    })
    .unwrap_or((false, 0, false));
    if over {
        if let Some(id) = with_xhr(cx, d, |r| r.request).flatten() {
            cx.host().abort_fetch(id);
        }
        return xhr_done(cx, rt, x, false);
    }
    if first {
        set_state(cx, rt, x, 3)?;
    } else {
        events::fire_at(cx, rt, x, "readystatechange", false, false)?;
    }
    xhr_progress(cx, rt, x, "progress", len, 0)
}
fn xhr_done(cx: &Cx, rt: &mut Runtime, x: Value, ok: bool) -> Res<()> {
    let Some(d) = xhr_of(cx, rt, x) else { return Ok(()) };
    let (err, len) = with_xhr(cx, d, |r| {
        r.send_flag = false;
        r.request = None;
        (r.error || !ok, r.body.len())
    })
    .unwrap_or((true, 0));
    if err {
        with_xhr(cx, d, |r| {
            r.status = 0;
            r.status_text.clear();
            r.body.clear();
            r.response_headers.clear();
        });
        set_state(cx, rt, x, 4)?;
        xhr_upload_failed(cx, rt, x, d, "error")?;
        xhr_progress(cx, rt, x, "error", 0, 0)?;
        return xhr_progress(cx, rt, x, "loadend", 0, 0);
    }
    set_state(cx, rt, x, 4)?;
    xhr_progress(cx, rt, x, "load", len, len)?;
    xhr_progress(cx, rt, x, "loadend", len, len)
}

/// Espera maxima de un XHR sincrono sin `timeout` propio.
const MAX_SYNC_XHR_WAIT: std::time::Duration = std::time::Duration::from_secs(60);

/// `send()` sincrono en un worker: bloquea su hilo hasta el final. Sin eventos intermedios (ni
/// `loadstart` ni `progress`); un fallo de red o el limite de espera lanzan, como en el estandar.
#[allow(clippy::too_many_arguments)]
fn xhr_send_sync(
    cx: &Cx,
    rt: &mut Runtime,
    x: Value,
    d: u64,
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<BlobBytes>,
    creds: bool,
    timeout: u32,
) -> HostResult {
    let fail = |cx: &Cx, rt: &mut Runtime, name: &str, msg: &str| {
        with_xhr(cx, d, |r| {
            r.state = 4;
            r.send_flag = false;
            r.status = 0;
            r.status_text.clear();
            r.body.clear();
            r.response_headers.clear();
        });
        Err(dom_err(cx, rt, name, msg))
    };
    let u = Url::parse(&url).ok();
    let mark = crate::csp::mark(cx);
    let refused = u.as_ref().is_some_and(|u| !crate::csp::check_connect(cx, u));
    crate::csp::locate(cx, rt, mark);
    if refused {
        return fail(cx, rt, "NetworkError", &format!("Failed to execute 'send' on 'XMLHttpRequest': Failed to load '{url}'."));
    }
    let (head, bytes, ok) = if let Some(u) = u.as_ref().filter(|u| matches!(u.scheme(), "data" | "blob")) {
        match local_response(cx, rt, u)? {
            Some((bytes, mime)) => (
                Some(ResponseHead {
                    url: url.clone(),
                    status: 200,
                    status_text: "OK".into(),
                    headers: vec![("content-type".into(), mime)],
                    response_type: "basic".into(),
                    redirected: false,
                }),
                bytes.to_vec(),
                true,
            ),
            None => (None, Vec::new(), false),
        }
    } else if u.as_ref().is_some_and(|u| matches!(u.scheme(), "http" | "https")) {
        let (body, files) = wire_body(body);
        let req = FetchRequest {
            url: url.clone(),
            method,
            headers,
            body,
            files,
            mode: "cors".into(),
            credentials: if creds { "include".into() } else { "same-origin".into() },
            cache: "default".into(),
            redirect: "follow".into(),
            referrer_policy: String::new(),
            integrity: String::new(),
            keepalive: false,
            destination: Destination::Empty,
            csp_src: crate::csp::source_lists(cx, crate::csp::CONNECT),
            paced: false,
            priority: Priority::Auto,
            progress: false,
        };
        let limit = if timeout > 0 { std::time::Duration::from_millis(u64::from(timeout)).min(MAX_SYNC_XHR_WAIT) } else { MAX_SYNC_XHR_WAIT };
        let Some(r) = crate::worker::fetch_blocking(cx, req, limit, MAX_BLOB_BYTES) else {
            return fail(cx, rt, "NetworkError", "Failed to execute 'send' on 'XMLHttpRequest'.");
        };
        if r.timed_out {
            return fail(cx, rt, "TimeoutError", "Failed to execute 'send' on 'XMLHttpRequest': the request timed out.");
        }
        (r.head, r.body, r.ok)
    } else {
        (None, Vec::new(), false)
    };
    // Tras una redireccion, el destino tambien tiene que estar permitido.
    let redirect_ok = head.as_ref().is_none_or(|h| !h.redirected || redirect_allowed(cx, &h.url, &url));
    let usable = ok && redirect_ok && head.as_ref().is_some_and(|h| h.response_type != "error" && h.response_type != "opaque");
    let Some(head) = head.filter(|_| usable) else {
        return fail(cx, rt, "NetworkError", &format!("Failed to execute 'send' on 'XMLHttpRequest': Failed to load '{url}'."));
    };
    with_xhr(cx, d, |r| {
        r.status = head.status;
        r.status_text = head.status_text.clone();
        r.response_url = head.url.clone();
        r.response_headers = head
            .headers
            .iter()
            .filter(|h| !h.0.eq_ignore_ascii_case("set-cookie") && !h.0.eq_ignore_ascii_case("set-cookie2"))
            .map(|(k, v)| (k.to_ascii_lowercase(), v.clone()))
            .collect();
        r.body = bytes;
    });
    xhr_done(cx, rt, x, true)?;
    UNDEF
}

fn xhr_open(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_xhr(cx, rt, call)?;
    need(cx, rt, call, 2, "open")?;
    let m = arg_str(cx, rt, call, 0)?;
    let Some(method) = normalize_method(&m) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("'{m}' is not a valid HTTP method."))) };
    if matches!(method.to_ascii_uppercase().as_str(), "CONNECT" | "TRACE" | "TRACK") {
        return Err(dom_err(cx, rt, "SecurityError", &format!("'{method}' HTTP method is unsupported.")));
    }
    let s = arg_str(cx, rt, call, 1)?;
    let Some(u) = crate::page::resolve(cx, &s) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("Invalid URL '{s}'"))) };
    let sync = call.args.len() > 2 && !to_bool(rt, call.arg(2));
    // En la ventana bloquearia la pagina entera: solo los workers lo admiten.
    if sync && !crate::worker::is_worker(cx) {
        return Err(dom_err(cx, rt, "InvalidAccessError", "Synchronous XMLHttpRequest is not supported."));
    }
    let old = with_xhr(cx, d, |r| {
        let old = r.request.take();
        r.state = 1;
        r.method = method;
        r.url = u.without_fragment().as_str().to_string();
        r.headers = HeadersData { list: Vec::new(), guard: Guard::Request };
        r.send_flag = false;
        r.status = 0;
        r.status_text.clear();
        r.body.clear();
        r.response_headers.clear();
        r.error = false;
        r.sync = sync;
        r.upload = None;
        old
    })
    .flatten();
    if let Some(id) = old {
        cx.host().abort_fetch(id);
        cx.page.borrow_mut().net.inflight.remove(&id);
    }
    events::fire_at(cx, rt, call.this, "readystatechange", false, false)?;
    UNDEF
}
fn xhr_send(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_xhr(cx, rt, call)?;
    let (state, sent) = with_xhr(cx, d, |r| (r.state, r.send_flag)).unwrap_or((0, false));
    if state != 1 || sent {
        return Err(dom_err(cx, rt, "InvalidStateError", "The object's state must be OPENED."));
    }
    let method = with_xhr(cx, d, |r| r.method.clone()).unwrap_or_default();
    let mut body = None;
    if !call.arg(0).is_nullish() && !matches!(method.as_str(), "GET" | "HEAD") {
        data::reject_shared(cx, rt, call.arg(0), "Failed to execute 'send' on 'XMLHttpRequest'")?;
        let (b, ct) = extract_body(cx, rt, call.arg(0))?;
        with_xhr(cx, d, |r| {
            if let Some(ct) = ct
                && r.headers.get("content-type").is_none()
            {
                let _ = r.headers.append("content-type", &ct);
            }
        });
        body = Some(b);
    }
    let (url, headers, creds, timeout, sync) = with_xhr(cx, d, |r| {
        r.send_flag = true;
        (r.url.clone(), r.headers.list.clone(), r.with_credentials, r.timeout, r.sync)
    })
    .unwrap_or_default();
    if sync {
        return xhr_send_sync(cx, rt, call.this, d, url, method, headers, body, creds, timeout);
    }
    // Quien escucha `upload` antes de `send` ve avanzar la subida.
    let length = body.as_ref().map(|b| b.len());
    let upload = cx.slot_get(rt, call.this, "upload")?;
    let listening = length.filter(|_| events::has_listeners(cx, rt, upload));
    with_xhr(cx, d, |r| r.upload = listening.map(|total| (total, 0)));
    xhr_progress(cx, rt, call.this, "loadstart", 0, 0)?;
    if let Some(total) = listening {
        // El oyente de `loadstart` puede haberlo abandonado o reabierto.
        if !with_xhr(cx, d, |r| r.state == 1 && r.send_flag && r.upload.is_some()).unwrap_or(false) {
            return UNDEF;
        }
        xhr_progress(cx, rt, upload, "loadstart", 0, total as usize)?;
        if !with_xhr(cx, d, |r| r.state == 1 && r.send_flag && r.upload.is_some()).unwrap_or(false) {
            return UNDEF;
        }
    }
    let u = Url::parse(&url).ok();
    // CSP `connect-src`: negada, error de red (como una URL que no se puede pedir).
    let mark = crate::csp::mark(cx);
    let u = u.filter(|u| crate::csp::check_connect(cx, u));
    crate::csp::locate(cx, rt, mark);
    if let Some(u) = u.as_ref().filter(|u| matches!(u.scheme(), "data" | "blob")) {
        let r = local_response(cx, rt, u)?;
        let me = rt.root(call.this);
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let x = me.get(rt);
                match r {
                    Some((bytes, mime)) => {
                        let head = ResponseHead {
                            url,
                            status: 200,
                            status_text: "OK".into(),
                            headers: vec![("content-type".into(), mime)],
                            response_type: "basic".into(),
                            redirected: false,
                        };
                        xhr_response(cx, rt, x, &head)?;
                        xhr_data(cx, rt, x, &bytes)?;
                        xhr_done(cx, rt, x, true)
                    }
                    None => xhr_done(cx, rt, x, false),
                }
            }),
        );
        return UNDEF;
    }
    let id = if u.as_ref().is_some_and(|u| matches!(u.scheme(), "http" | "https")) {
        let (body, files) = wire_body(body);
        cx.host().fetch(FetchRequest {
            url,
            method,
            headers,
            body,
            files,
            mode: "cors".into(),
            credentials: if creds { "include".into() } else { "same-origin".into() },
            cache: "default".into(),
            redirect: "follow".into(),
            referrer_policy: String::new(),
            integrity: String::new(),
            keepalive: false,
            destination: Destination::Empty,
            csp_src: crate::csp::source_lists(cx, crate::csp::CONNECT),
            paced: false,
            priority: Priority::Auto,
            progress: listening.is_some(),
        })
    } else {
        None
    };
    let Some(id) = id else {
        let me = rt.root(call.this);
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let x = me.get(rt);
                xhr_done(cx, rt, x, false)
            }),
        );
        return UNDEF;
    };
    if let Some(u) = &u {
        (crate::areas::areas().perf_request)(cx, rt, id, u.as_str(), "xmlhttprequest")?;
    }
    with_xhr(cx, d, |r| r.request = Some(id));
    let me = rt.root(call.this);
    cx.page.borrow_mut().net.inflight.insert(
        id,
        Inflight {
            promise: None,
            response: None,
            xhr: Some(me),
            signal: None,
            clones: Vec::new(),
            url: u.as_ref().map(|u| u.as_str().to_string()).unwrap_or_default(),
            boxed: false,
            keepalive: 0,
            received: 0,
            acked: 0,
        },
    );
    if timeout > 0 {
        let me = rt.root(call.this);
        let c2 = cx.self_rc();
        let f = rt.new_function("", 0, move |rt, _| {
            let x = me.get(rt);
            let Some(d) = xhr_of(&c2, rt, x) else { return UNDEF };
            let live = with_xhr(&c2, d, |r| r.request == Some(id)).unwrap_or(false);
            if live {
                c2.host().abort_fetch(id);
                c2.page.borrow_mut().net.inflight.remove(&id);
                with_xhr(&c2, d, |r| {
                    r.request = None;
                    r.send_flag = false;
                    r.status = 0;
                    r.body.clear();
                });
                set_state(&c2, rt, x, 4)?;
                xhr_upload_failed(&c2, rt, x, d, "timeout")?;
                xhr_progress(&c2, rt, x, "timeout", 0, 0)?;
                xhr_progress(&c2, rt, x, "loadend", 0, 0)?;
            }
            UNDEF
        });
        let cb = rt.root(f);
        let args = rt.array(&[])?;
        let args = rt.root(args);
        let now = cx.now();
        cx.page.borrow_mut().ev.add_timer(now, now + timeout as f64, None, 0, cb, args);
    }
    UNDEF
}
/// "Text response": el `charset` de `overrideMimeType` o de la respuesta, y si no UTF-8; la BOM manda.
fn xhr_body_text(cx: &Cx, d: u64) -> String {
    use rsm_html::encoding::{Encoding, decode_bytes};
    with_xhr(cx, d, |r| {
        let ct = r.mime_override.clone().or_else(|| r.response_headers.iter().find(|h| h.0 == "content-type").map(|h| h.1.clone()));
        let charset = ct.as_deref().and_then(|t| {
            t.split(';').skip(1).find_map(|p| p.split_once('=').filter(|(k, _)| k.trim().eq_ignore_ascii_case("charset")).map(|(_, v)| v.trim()))
        });
        let enc = charset.and_then(|c| Encoding::for_label(c.trim_matches('"').as_bytes())).unwrap_or(Encoding::Utf8);
        decode_bytes(&r.body, enc).0
    })
    .unwrap_or_default()
}

#[doc(hidden)] // para la fachada
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let hcls = Cls::new(cx, "Headers")
        .ctor(|cx, rt, call| {
            let mut h = HeadersData { list: Vec::new(), guard: Guard::None };
            fill_headers(cx, rt, &mut h, call.arg(0))?;
            let c = cx.c().get("Headers");
            cx.new_obj_for(rt, call, c, ObjData::Headers(Box::new(h)))
        })
        .method("append", 2, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            need(cx, rt, call, 2, "append")?;
            let (k, v) = (arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?);
            if let Some(Err(m)) = with_headers(cx, d, |h| h.append(&k, &v)) {
                return Err(cx.type_error(rt, m));
            }
            UNDEF
        })
        .method("set", 2, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            need(cx, rt, call, 2, "set")?;
            let (k, v) = (arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?);
            if let Some(Err(m)) = with_headers(cx, d, |h| h.set(&k, &v)) {
                return Err(cx.type_error(rt, m));
            }
            UNDEF
        })
        .method("delete", 1, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let k = arg_str(cx, rt, call, 0)?;
            if !valid_name(&k) {
                return Err(cx.type_error(rt, "Invalid header name."));
            }
            let r = with_headers(cx, d, |h| {
                if h.guard == Guard::Immutable {
                    return Err("Headers are immutable.");
                }
                if h.guard == Guard::Request && forbidden_request_header(&k) {
                    return Ok(());
                }
                let n = k.to_ascii_lowercase();
                h.list.retain(|x| x.0 != n);
                Ok(())
            });
            if let Some(Err(m)) = r {
                return Err(cx.type_error(rt, m));
            }
            UNDEF
        })
        .method("get", 1, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let k = arg_str(cx, rt, call, 0)?;
            if !valid_name(&k) {
                return Err(cx.type_error(rt, "Invalid header name."));
            }
            match with_headers(cx, d, |h| h.get(&k)).flatten() {
                Some(v) => sv(rt, &v),
                None => Ok(Value::NULL),
            }
        })
        .method("getSetCookie", 0, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let v: Vec<String> = with_headers(cx, d, |h| h.list.iter().filter(|x| x.0 == "set-cookie").map(|x| x.1.clone()).collect()).unwrap_or_default();
            let vals: Vec<Value> = v.iter().map(|s| rt.string(s)).collect::<Result<_, _>>()?;
            array(rt, &vals)
        })
        .method("has", 1, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let k = arg_str(cx, rt, call, 0)?;
            if !valid_name(&k) {
                return Err(cx.type_error(rt, "Invalid header name."));
            }
            boolean(with_headers(cx, d, |h| h.get(&k).is_some()).unwrap_or(false))
        })
        .method("__pairs", 0, |cx, rt, call| {
            let Some(d) = headers_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let pairs = with_headers(cx, d, |h| h.sorted()).unwrap_or_default();
            let mut out = Vec::new();
            for (k, v) in pairs {
                let kv = rt.string(&k)?;
                let vv = rt.string(&v)?;
                out.push(array(rt, &[kv, vv])?);
            }
            array(rt, &out)
        });
    hcls.obj(rt, reg);
    let req = Cls::new(cx, "Request")
        .ctor(|cx, rt, call| {
            need(cx, rt, call, 1, "Request")?;
            build_request(cx, rt, call.arg(0), call.arg(1), Some(call))
        })
        .getter("url", req_field(0))
        .getter("method", req_field(1))
        .getter("mode", req_field(2))
        .getter("credentials", req_field(3))
        .getter("cache", req_field(4))
        .getter("redirect", req_field(5))
        .getter("referrer", req_field(6))
        .getter("referrerPolicy", req_field(7))
        .getter("integrity", req_field(8))
        .getter("destination", req_field(9))
        // Siempre `half`: la unica que hay (Chrome igual).
        .getter("duplex", |cx, rt, call| {
            request_of(cx, rt, call.this).ok_or_else(|| cx.type_error(rt, "Illegal invocation"))?;
            sv(rt, "half")
        })
        .getter("keepalive", |cx, rt, call| {
            let Some(d) = request_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            boolean(matches!(cx.s.borrow().objs.get(d), Some(ObjData::Request(r)) if r.keepalive))
        })
        .getter("headers", |cx, rt, call| cx.slot_get(rt, call.this, "headers"))
        .getter("signal", |cx, rt, call| cx.slot_get(rt, call.this, "signal"))
        .method("clone", 0, |cx, rt, call| {
            let Some(d) = request_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let copy = build_request(cx, rt, call.this, Value::UNDEFINED, None)?;
            let destination = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Request(r)) => r.destination.clone(),
                _ => String::new(),
            };
            if let Some(c) = request_of(cx, rt, copy)
                && let Some(ObjData::Request(r)) = cx.s.borrow_mut().objs.get_mut(c)
            {
                r.destination = destination;
            }
            Ok(copy)
        });
    body_mixin(req).obj(rt, reg);
    let resp = Cls::new(cx, "Response")
        .ctor(|cx, rt, call| {
            let (status, st, mut h) = response_init(cx, rt, call.arg(1))?;
            let mut body = Body::None;
            // Cuerpo que es un `ReadableStream`: se lee entero al consumirlo (como el de una
            // respuesta cuya `body` ya se tomo).
            let tag = cx.misc(rt, "tagOf");
            let t = crate::bind::call(cx, rt, tag, Value::UNDEFINED, &[call.arg(0)])?;
            if to_str(cx, rt, t)? == "[object ReadableStream]" {
                let r = new_response(
                    cx,
                    rt,
                    ResponseData {
                        status,
                        status_text: st,
                        ty: "default".into(),
                        url: String::new(),
                        redirected: false,
                        body: Body::Bytes(BlobBytes::default()),
                        used: false,
                        partial: Vec::new(),
                    },
                    h,
                    Some(call),
                )?;
                cx.slot_set(rt, r, "stream", call.arg(0))?;
                return Ok(r);
            }
            if !call.arg(0).is_nullish() {
                if matches!(status, 101 | 103 | 204 | 205 | 304) {
                    return Err(cx.type_error(rt, "Failed to construct 'Response': Response with null body status cannot have body"));
                }
                let (b, ct) = extract_body(cx, rt, call.arg(0))?;
                if let Some(ct) = ct
                    && h.get("content-type").is_none()
                {
                    let _ = h.append("content-type", &ct);
                }
                body = Body::Bytes(b);
            }
            new_response(
                cx,
                rt,
                ResponseData { status, status_text: st, ty: "default".into(), url: String::new(), redirected: false, body, used: false, partial: Vec::new() },
                h,
                Some(call),
            )
        })
        .getter("status", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            num(with_resp(cx, d, |r| r.status).unwrap_or(0) as f64)
        })
        .getter("ok", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            boolean(with_resp(cx, d, |r| (200..300).contains(&r.status)).unwrap_or(false))
        })
        .getter("statusText", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            let s = with_resp(cx, d, |r| r.status_text.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("type", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            let s = with_resp(cx, d, |r| r.ty.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("url", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            let s = with_resp(cx, d, |r| r.url.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("redirected", |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            boolean(with_resp(cx, d, |r| r.redirected).unwrap_or(false))
        })
        .getter("headers", |cx, rt, call| cx.slot_get(rt, call.this, "headers"))
        .method("clone", 0, |cx, rt, call| {
            let d = resp_field(cx, rt, call)?;
            let (used, body) = with_resp(cx, d, |r| (r.used, r.body.clone())).unwrap_or((true, Body::None));
            let taken = taken_stream(cx, rt, call.this)?;
            if used || taken.is_some_and(|t| t.1) {
                return Err(cx.type_error(rt, "Failed to execute 'clone' on 'Response': Response body is already used"));
            }
            if let Some((s, _)) = taken {
                // Ya se tomo `body` sin leerlo: el flujo se bifurca, como dice el estandar.
                let pair = data::stream_hook(cx, rt, "tee", &[s])?;
                let (a, b) = (get(cx, rt, pair, "0")?, get(cx, rt, pair, "1")?);
                cx.slot_set(rt, call.this, "stream", a)?;
                let rd = with_resp(cx, d, |r| ResponseData {
                    status: r.status,
                    status_text: r.status_text.clone(),
                    ty: r.ty.clone(),
                    url: r.url.clone(),
                    redirected: r.redirected,
                    body: r.body.clone(),
                    used: false,
                    partial: Vec::new(),
                });
                let h = cx.slot_get(rt, call.this, "headers")?;
                let hd =
                    headers_of(cx, rt, h).and_then(|x| with_headers(cx, x, |y| y.clone())).unwrap_or(HeadersData { list: Vec::new(), guard: Guard::Immutable });
                let Some(rd) = rd else { return Ok(Value::NULL) };
                let copy = new_response(cx, rt, rd, hd, None)?;
                cx.slot_set(rt, copy, "stream", b)?;
                copy_marks(cx, rt, call.this, copy)?;
                return Ok(copy);
            }
            // Con el cuerpo aun llegando, la copia se apunta a la misma peticion.
            let request = if matches!(body, Body::Pending) {
                let cands: Vec<(RequestId, Value)> = {
                    let p = cx.page.borrow();
                    p.net.inflight.iter().flat_map(|(id, inf)| inf.response.iter().chain(&inf.clones).map(|r| (*id, r.get(rt)))).collect()
                };
                let found = cands.into_iter().find(|(_, v)| rt.strict_equals(*v, call.this)).map(|(id, _)| id);
                match found {
                    Some(id) => Some(id),
                    None => return Err(cx.type_error(rt, "Failed to execute 'clone' on 'Response': Response body is already used")),
                }
            } else {
                None
            };
            let rd = with_resp(cx, d, |r| ResponseData {
                status: r.status,
                status_text: r.status_text.clone(),
                ty: r.ty.clone(),
                url: r.url.clone(),
                redirected: r.redirected,
                body: r.body.clone(),
                used: false,
                partial: r.partial.clone(),
            });
            let h = cx.slot_get(rt, call.this, "headers")?;
            let hd =
                headers_of(cx, rt, h).and_then(|x| with_headers(cx, x, |y| y.clone())).unwrap_or(HeadersData { list: Vec::new(), guard: Guard::Immutable });
            let copy = match rd {
                Some(rd) => new_response(cx, rt, rd, hd, None)?,
                None => return Ok(Value::NULL),
            };
            copy_marks(cx, rt, call.this, copy)?;
            if let Some(id) = request {
                cx.slot_set(rt, copy, SLOT_REQUEST, Value::number(id as f64))?;
                let root = rt.root(copy);
                if let Some(inf) = cx.page.borrow_mut().net.inflight.get_mut(&id) {
                    inf.clones.push(root);
                }
            }
            Ok(copy)
        })
        .static_method("error", 0, |cx, rt, _| {
            new_response(
                cx,
                rt,
                ResponseData {
                    status: 0,
                    status_text: String::new(),
                    ty: "error".into(),
                    url: String::new(),
                    redirected: false,
                    body: Body::None,
                    used: false,
                    partial: Vec::new(),
                },
                HeadersData { list: Vec::new(), guard: Guard::Immutable },
                None,
            )
        })
        .static_method("redirect", 1, |cx, rt, call| {
            let s = arg_str(cx, rt, call, 0)?;
            let Some(u) = crate::page::resolve_utf8(cx, &s) else {
                return Err(cx.type_error(rt, &format!("Failed to execute 'redirect' on 'Response': Invalid URL '{s}'")));
            };
            let status = if call.arg(1).is_undefined() { 302 } else { to_u16(cx, rt, call.arg(1))? };
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return Err(cx.range_error(rt, "Failed to execute 'redirect' on 'Response': Invalid status code"));
            }
            let h = HeadersData { list: vec![("location".into(), u.as_str().to_string())], guard: Guard::Immutable };
            new_response(
                cx,
                rt,
                ResponseData {
                    status,
                    status_text: String::new(),
                    ty: "default".into(),
                    url: String::new(),
                    redirected: false,
                    body: Body::None,
                    used: false,
                    partial: Vec::new(),
                },
                h,
                None,
            )
        })
        .static_method("json", 1, |cx, rt, call| {
            let f = cx.misc(rt, "jsonStringify");
            let s = call_fn(cx, rt, f, call.arg(0))?;
            if s.is_undefined() {
                return Err(cx.type_error(rt, "Failed to execute 'json' on 'Response': The data is not JSON serializable"));
            }
            let text = to_str(cx, rt, s)?;
            let (status, st, mut h) = response_init(cx, rt, call.arg(1))?;
            if h.get("content-type").is_none() {
                let _ = h.append("content-type", "application/json");
            }
            new_response(
                cx,
                rt,
                ResponseData {
                    status,
                    status_text: st,
                    ty: "default".into(),
                    url: String::new(),
                    redirected: false,
                    body: Body::Bytes(text.into_bytes().into()),
                    used: false,
                    partial: Vec::new(),
                },
                h,
                None,
            )
        });
    body_mixin(resp).obj(rt, reg);
    let et = reg.get("EventTarget");
    let upload = Cls::new(cx, "XMLHttpRequestEventTarget").parent(et);
    let upload = events::handler_props(upload, &["loadstart", "progress", "abort", "error", "load", "timeout", "loadend"]).plain(rt, reg);
    Cls::new(cx, "XMLHttpRequestUpload").parent(upload).obj(rt, reg);
    let xhr = Cls::new(cx, "XMLHttpRequest")
        .parent(upload)
        .ctor(|cx, rt, call| {
            let c = cx.c().get("XMLHttpRequest");
            let v = cx.new_obj_for(
                rt,
                call,
                c,
                ObjData::Xhr(Box::new(XhrData {
                    state: 0,
                    method: String::new(),
                    url: String::new(),
                    headers: HeadersData { list: Vec::new(), guard: Guard::Request },
                    send_flag: false,
                    status: 0,
                    status_text: String::new(),
                    response_url: String::new(),
                    response_headers: Vec::new(),
                    body: Vec::new(),
                    response_type: String::new(),
                    with_credentials: false,
                    timeout: 0,
                    request: None,
                    error: false,
                    mime_override: None,
                    sync: false,
                    upload: None,
                })),
            )?;
            let uc = cx.c().get("XMLHttpRequestUpload");
            let up = cx.new_obj(rt, uc, ObjData::Plain)?;
            cx.slot_set(rt, v, "upload", up)?;
            Ok(v)
        })
        .method("open", 2, xhr_open)
        .method("setRequestHeader", 2, |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            need(cx, rt, call, 2, "setRequestHeader")?;
            let (k, v) = (arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?);
            let (state, sent) = with_xhr(cx, d, |r| (r.state, r.send_flag)).unwrap_or((0, false));
            if state != 1 || sent {
                return Err(dom_err(cx, rt, "InvalidStateError", "The object's state must be OPENED."));
            }
            if let Some(Err(m)) = with_xhr(cx, d, |r| r.headers.append(&k, &v)) {
                return Err(dom_err(cx, rt, "SyntaxError", m));
            }
            UNDEF
        })
        .method("send", 0, xhr_send)
        .method("abort", 0, |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let (id, state, sent) = with_xhr(cx, d, |r| (r.request.take(), r.state, r.send_flag)).unwrap_or((None, 0, false));
            if let Some(id) = id {
                cx.host().abort_fetch(id);
                cx.page.borrow_mut().net.inflight.remove(&id);
            }
            with_xhr(cx, d, |r| {
                r.send_flag = false;
                r.status = 0;
                r.body.clear();
                r.response_headers.clear();
            });
            if (state == 1 && sent) || state == 2 || state == 3 {
                set_state(cx, rt, call.this, 4)?;
                xhr_upload_failed(cx, rt, call.this, d, "abort")?;
                xhr_progress(cx, rt, call.this, "abort", 0, 0)?;
                xhr_progress(cx, rt, call.this, "loadend", 0, 0)?;
            }
            if with_xhr(cx, d, |r| r.state).unwrap_or(0) == 4 {
                with_xhr(cx, d, |r| r.state = 0);
            }
            UNDEF
        })
        .getter("readyState", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            num(with_xhr(cx, d, |r| r.state).unwrap_or(0) as f64)
        })
        .getter("status", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            num(with_xhr(cx, d, |r| r.status).unwrap_or(0) as f64)
        })
        .getter("statusText", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let s = with_xhr(cx, d, |r| r.status_text.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("responseURL", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let s = with_xhr(cx, d, |r| r.response_url.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("responseText", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let ty = with_xhr(cx, d, |r| r.response_type.clone()).unwrap_or_default();
            if !ty.is_empty() && ty != "text" {
                return Err(dom_err(cx, rt, "InvalidStateError", "The value is only accessible if the object's 'responseType' is '' or 'text'."));
            }
            let s = xhr_body_text(cx, d);
            sv(rt, &s)
        })
        .getter("response", |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let (ty, state, body) = with_xhr(cx, d, |r| (r.response_type.clone(), r.state, r.body.clone())).unwrap_or_default();
            if ty.is_empty() || ty == "text" {
                return sv(rt, &xhr_body_text(cx, d));
            }
            if state != 4 {
                return Ok(Value::NULL);
            }
            match ty.as_str() {
                "arraybuffer" => rt.array_buffer(&body).map_err(|e| cx.jerr(e)),
                "blob" => {
                    let ct =
                        with_xhr(cx, d, |r| r.mime_override.clone().or_else(|| r.response_headers.iter().find(|h| h.0 == "content-type").map(|h| h.1.clone())))
                            .flatten()
                            .unwrap_or_default();
                    data::new_blob(cx, rt, BlobData { bytes: body.into(), ty: ct.to_ascii_lowercase(), file: None, path: None })
                }
                "json" => {
                    let s = rt.string(&data::utf8_decode(&body))?;
                    let f = cx.misc(rt, "jsonParse");
                    match rt.call_raw(f, Value::UNDEFINED, &[s]) {
                        Ok(v) => Ok(v),
                        Err(e) if cx.is_term(e) => Err(e),
                        Err(_) => Ok(Value::NULL),
                    }
                }
                _ => Ok(Value::NULL),
            }
        })
        .accessor(
            "responseType",
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                let s = with_xhr(cx, d, |r| r.response_type.clone()).unwrap_or_default();
                sv(rt, &s)
            },
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                if !matches!(v.as_str(), "" | "text" | "arraybuffer" | "blob" | "json") {
                    return UNDEF;
                }
                if with_xhr(cx, d, |r| r.state).unwrap_or(0) >= 3 {
                    return Err(dom_err(cx, rt, "InvalidStateError", "The response type cannot be set if the object's state is LOADING or DONE."));
                }
                with_xhr(cx, d, |r| r.response_type = v);
                UNDEF
            },
        )
        .accessor(
            "timeout",
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                num(with_xhr(cx, d, |r| r.timeout).unwrap_or(0) as f64)
            },
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                let v = to_u32(cx, rt, call.arg(0))?;
                with_xhr(cx, d, |r| r.timeout = v);
                UNDEF
            },
        )
        .accessor(
            "withCredentials",
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                boolean(with_xhr(cx, d, |r| r.with_credentials).unwrap_or(false))
            },
            |cx, rt, call| {
                let d = this_xhr(cx, rt, call)?;
                let v = to_bool(rt, call.arg(0));
                if with_xhr(cx, d, |r| r.state > 1 || r.send_flag).unwrap_or(false) {
                    return Err(dom_err(cx, rt, "InvalidStateError", "The value may only be set if the object's state is UNSENT or OPENED."));
                }
                with_xhr(cx, d, |r| r.with_credentials = v);
                UNDEF
            },
        )
        .method("getResponseHeader", 1, |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?.to_ascii_lowercase();
            let v: Vec<String> = with_xhr(cx, d, |r| r.response_headers.iter().filter(|h| h.0 == k).map(|h| h.1.clone()).collect()).unwrap_or_default();
            if v.is_empty() { Ok(Value::NULL) } else { sv(rt, &v.join(", ")) }
        })
        .method("getAllResponseHeaders", 0, |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let list = with_xhr(cx, d, |r| r.response_headers.clone()).unwrap_or_default();
            let h = HeadersData { list, guard: Guard::None };
            let s: String = h.sorted().iter().map(|(k, v)| format!("{k}: {v}\r\n")).collect();
            sv(rt, &s)
        })
        .method("overrideMimeType", 1, |cx, rt, call| {
            let d = this_xhr(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            with_xhr(cx, d, |r| r.mime_override = Some(v));
            UNDEF
        })
        .getter("upload", |cx, rt, call| cx.slot_get(rt, call.this, "upload"));
    let xhr = events::handler_props(xhr, &["readystatechange"]).obj(rt, reg);
    crate::classes::constants(rt, xhr, &[("UNSENT", 0), ("OPENED", 1), ("HEADERS_RECEIVED", 2), ("LOADING", 3), ("DONE", 4)])?;
    Ok(())
}

fn call_fn(cx: &Cx, rt: &mut Runtime, f: Value, a: Value) -> HostResult {
    call(cx, rt, f, Value::UNDEFINED, &[a])
}

/// `fetch` global e iteradores de `Headers`.
#[doc(hidden)] // para la fachada
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let c = cx.clone();
    rt.register_function("fetch", 1, move |rt, call| fetch(&c, rt, call));
    let f = rt
        .eval_internal(
            "(() => { 'use strict'; const d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: typeof k === 'string' }); const apply = Reflect.apply;\
             const p = Headers.prototype, pairs = p.__pairs; delete p.__pairs;\
             const it = function* (k) { const a = apply(pairs, this, []); for (let i = 0; i < a.length; i++) yield k === 0 ? a[i][0] : k === 1 ? a[i][1] : a[i]; };\
             d(p, 'entries', function entries() { return apply(it, this, [2]); }); d(p, 'keys', function keys() { return apply(it, this, [0]); }); d(p, 'values', function values() { return apply(it, this, [1]); });\
             d(p, Symbol.iterator, p.entries); d(p, 'forEach', function forEach(cb, thisArg) { const a = apply(pairs, this, []); for (let i = 0; i < a.length; i++) apply(cb, thisArg, [a[i][1], a[i][0], this]); });\
             const parse = JSON.parse, str = JSON.stringify, toStr = Object.prototype.toString;\
             return { jsonParse: s => apply(parse, JSON, [s]), jsonStringify: v => apply(str, JSON, [v]), tagOf: v => apply(toStr, v, []) }; })()",
            "rsm:net",
        )
        .map_err(|e| cx.jerr(e))?;
    for name in ["jsonParse", "jsonStringify", "tagOf"] {
        let v = rt.get_property(f, name).map_err(|e| cx.jerr(e))?;
        cx.set_misc(rt, name, v);
    }
    // Lo que cuentan los flujos de los cuerpos (`data::host_paced`); la pagina no ve estas funciones.
    let c = cx.clone();
    let taken = rt.new_function("", 2, move |_, call| {
        let id = call.arg(0).as_number().unwrap_or(0.0) as RequestId;
        note_read(&c, id, call.arg(1).as_number().unwrap_or(0.0) as usize);
        UNDEF
    });
    cx.set_misc(rt, "netTaken", taken);
    let c = cx.clone();
    let cancelled = rt.new_function("", 1, move |_, call| {
        body_cancelled(&c, call.arg(0).as_number().unwrap_or(0.0) as RequestId);
        UNDEF
    });
    cx.set_misc(rt, "netCancelled", cancelled);
    (crate::areas::areas().eventsource_install)(cx, rt)?;
    Ok(())
}

// ---- sendBeacon ----

#[doc(hidden)] // para la fachada
pub fn send_beacon(cx: &Cx, rt: &mut Runtime, c: &CallInfo) -> HostResult {
    need(cx, rt, c, 1, "sendBeacon")?;
    let s = arg_str(cx, rt, c, 0)?;
    // Beacon: el parser de URL, siempre en UTF-8 (no la codificacion del documento).
    let Some(url) = crate::page::resolve_utf8(cx, &s) else {
        return Err(crate::exc::dom_err(cx, rt, "TypeError", &format!("Failed to execute 'sendBeacon' on 'Navigator': Invalid URL '{s}'.")));
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(cx.type_error(rt, "Failed to execute 'sendBeacon' on 'Navigator': Beacons are only supported over HTTP(S)."));
    }
    let data = c.arg(1);
    crate::data::reject_shared(cx, rt, data, "Failed to execute 'sendBeacon' on 'Navigator'")?;
    // El cuerpo y su tipo, como en `fetch`; un flujo no se puede enviar.
    let (body, ctype): (Option<BlobBytes>, Option<String>) = if data.is_nullish() {
        (None, None)
    } else {
        let tag = cx.misc(rt, "tagOf");
        let t = call(cx, rt, tag, Value::UNDEFINED, &[data])?;
        if to_str(cx, rt, t)? == "[object ReadableStream]" {
            return Err(cx.type_error(rt, "Failed to execute 'sendBeacon' on 'Navigator': sendBeacon cannot have a ReadableStream body."));
        }
        let (bytes, ctype) = extract_body(cx, rt, data)?;
        (Some(bytes), ctype)
    };
    let size = body.as_ref().map_or(0, |b| usize::try_from(b.len()).unwrap_or(usize::MAX));
    // Ni sola ni con lo que el documento tiene en vuelo pasa de 64 KiB.
    if !cx.page.borrow().net.keepalive_fits(size) {
        return boolean(false);
    }
    // CSP `connect-src`: no sale, pero se acepto (como en el estandar, la negativa llega despues).
    let mark = crate::csp::mark(cx);
    let allowed = crate::csp::check_connect(cx, &url);
    crate::csp::locate(cx, rt, mark);
    if !allowed {
        return boolean(true);
    }
    // Con un tipo fuera de la lista segura de CORS, pide permiso antes (con preflight).
    let safe = ctype.as_deref().is_none_or(|t| {
        let essence = t.split(';').next().unwrap_or_default().trim().to_ascii_lowercase();
        matches!(essence.as_str(), "application/x-www-form-urlencoded" | "multipart/form-data" | "text/plain")
    });
    let mut headers = Vec::new();
    if let Some(t) = ctype {
        headers.push(("content-type".to_string(), t));
    }
    let (body, files) = wire_body(body);
    let req = FetchRequest {
        url: url.as_str().to_string(),
        method: "POST".into(),
        headers,
        body,
        files,
        mode: if safe { "no-cors" } else { "cors" }.into(),
        credentials: "include".into(),
        cache: "default".into(),
        redirect: "follow".into(),
        referrer_policy: String::new(),
        integrity: String::new(),
        keepalive: true,
        destination: Destination::Empty,
        csp_src: crate::csp::source_lists(cx, crate::csp::CONNECT),
        paced: false,
        priority: Priority::Auto,
        progress: false,
    };
    // La respuesta no le llega a nadie: la ventana ignora las de peticiones que no conoce. Se
    // recuerda solo para avisar si una redireccion suya choca con la CSP.
    let id = cx.host().fetch(req);
    if let Some(id) = id {
        let mut p = cx.page.borrow_mut();
        if p.net.beacons.len() >= MAX_BEACONS {
            p.net.beacons.pop_front();
        }
        p.net.beacons.push_back((id, size));
    }
    boolean(id.is_some())
}
