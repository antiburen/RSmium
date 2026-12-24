//! `Request` y `Response` por dentro, para las areas que los guardan o los reciben del navegador
//! (Cache Storage y el evento `fetch` de un service worker): lo que se saca de ellos y como se
//! crean sin pasar por nada de la pagina.

use crate::bind::to_str;
use crate::cx::{Cx, Res};
use crate::net::{Body, Guard, HeadersData, RequestData, ResponseData, SLOT_MARKS};
use crate::obj::ObjData;
use rsm_js::{Runtime, Value};

fn request_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Request(_))).then_some(d)
}

fn response_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Response(_))).then_some(d)
}

/// Lista de las cabeceras (`Headers`) que cuelgan de `v`.
fn headers_list(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<(String, String)>> {
    let h = cx.slot_get(rt, v, "headers")?;
    let Some(d) = cx.obj_data(rt, h) else { return Ok(Vec::new()) };
    Ok(match cx.s.borrow().objs.get(d) {
        Some(ObjData::Headers(x)) => x.list.clone(),
        _ => Vec::new(),
    })
}

/// Pone a `v` unas cabeceras nuevas.
fn set_headers(cx: &Cx, rt: &mut Runtime, v: Value, h: HeadersData) -> Res<()> {
    let hv = cx.new_obj(rt, cx.c().get("Headers"), ObjData::Headers(Box::new(h)))?;
    cx.slot_set(rt, v, "headers", hv)
}

/// URL, metodo y cabeceras de un `Request`.
#[doc(hidden)] // interno de rsm-webapi
pub type RequestParts = (String, String, Vec<(String, String)>);

/// Lo que Cache Storage guarda de un `Request`: URL, metodo y cabeceras. `None` si no lo es.
#[doc(hidden)] // interno de rsm-webapi
pub fn request_parts(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<RequestParts>> {
    let Some(d) = request_of(cx, rt, v) else { return Ok(None) };
    let (url, method) = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Request(r)) => (r.url.clone(), r.method.clone()),
        _ => return Ok(None),
    };
    Ok(Some((url, method, headers_list(cx, rt, v)?)))
}

/// Lo que Cache Storage guarda de una `Response` (sin el cuerpo).
#[doc(hidden)] // interno de rsm-webapi
pub struct ResponseParts {
    pub status: u16,
    pub status_text: String,
    pub ty: String,
    pub url: String,
    pub redirected: bool,
    pub headers: Vec<(String, String)>,
    /// El cuerpo ya se leyo, o su flujo esta bloqueado o alterado.
    pub unusable: bool,
    /// No tiene cuerpo (`body` es `null`).
    pub null_body: bool,
    /// Nombres de las marcas de una opaca ([`SLOT_MARKS`]).
    pub marks: Vec<String>,
}

/// Partes de una `Response`. `None` si no lo es.
#[doc(hidden)] // interno de rsm-webapi
pub fn response_parts(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<ResponseParts>> {
    let Some(d) = response_of(cx, rt, v) else { return Ok(None) };
    let (status, status_text, ty, url, redirected, used, none) = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Response(r)) => (r.status, r.status_text.clone(), r.ty.clone(), r.url.clone(), r.redirected, r.used, matches!(r.body, Body::None)),
        _ => return Ok(None),
    };
    // Flujo que la pagina tomo del cuerpo (`body`): no sirve si tiene lector o algo leido.
    let s = cx.slot_get(rt, v, "stream")?;
    let taken = s.is_object() && (cx.slot_get(rt, s, "reader")?.is_object() || cx.slot_get(rt, s, "disturbed")? == Value::TRUE);
    let headers = headers_list(cx, rt, v)?;
    let marks = cx.slot_get(rt, v, SLOT_MARKS)?;
    let marks = if marks.is_undefined() { Vec::new() } else { to_str(cx, rt, marks)?.split(',').map(str::to_string).collect() };
    Ok(Some(ResponseParts { status, status_text, ty, url, redirected, headers, unusable: used || taken, null_body: none && !s.is_object(), marks }))
}

/// Un `Request` con estos datos y cabeceras, sin volver a validar lo que el constructor de la pagina
/// no deja poner (un modo `navigate`, una cabecera prohibida).
#[doc(hidden)] // interno de rsm-webapi
pub fn request_object(cx: &Cx, rt: &mut Runtime, data: RequestData, headers: HeadersData) -> Res<Value> {
    let u = rt.string(&data.url)?;
    let keep = rt.root(u);
    let ctor = rt.class_constructor(cx.c().get("Request"));
    let v = rt.construct_object(ctor, &[u]).map_err(|e| cx.jerr(e))?;
    drop(keep);
    let keep = rt.root(v);
    if let Some(d) = request_of(cx, rt, v)
        && let Some(ObjData::Request(r)) = cx.s.borrow_mut().objs.get_mut(d)
    {
        **r = data;
    }
    set_headers(cx, rt, v, headers)?;
    drop(keep);
    Ok(v)
}

/// `Request` de una entrada guardada, con cabeceras inmutables.
#[doc(hidden)] // interno de rsm-webapi
pub fn cached_request(cx: &Cx, rt: &mut Runtime, url: &str, method: &str, headers: Vec<(String, String)>) -> Res<Value> {
    // Lo demas, como `new Request(url)`.
    let text = str::to_string;
    let data = RequestData {
        url: text(url),
        method: text(method),
        mode: text("cors"),
        credentials: text("same-origin"),
        cache: text("default"),
        redirect: text("follow"),
        referrer: text("about:client"),
        referrer_policy: String::new(),
        integrity: String::new(),
        destination: String::new(),
        keepalive: false,
        priority: Default::default(),
        body: Body::None,
        used: false,
    };
    request_object(cx, rt, data, HeadersData { list: headers, guard: Guard::Immutable })
}

/// `Response` de una entrada guardada, con cabeceras inmutables. Sin cuerpo (`None`), `body` es
/// `null`.
#[doc(hidden)] // interno de rsm-webapi
pub fn cached_response(cx: &Cx, rt: &mut Runtime, parts: ResponseParts, body: Option<Vec<u8>>) -> Res<Value> {
    let r = ResponseData {
        status: parts.status,
        status_text: parts.status_text,
        ty: parts.ty,
        url: parts.url,
        redirected: parts.redirected,
        body: body.map_or(Body::None, |b| Body::Bytes(b.into())),
        used: false,
        partial: Vec::new(),
    };
    let v = cx.new_obj(rt, cx.c().get("Response"), ObjData::Response(Box::new(r)))?;
    let keep = rt.root(v);
    set_headers(cx, rt, v, HeadersData { list: parts.headers, guard: Guard::Immutable })?;
    if !parts.marks.is_empty() {
        let marks = rt.string(&parts.marks.join(","))?;
        cx.slot_set(rt, v, SLOT_MARKS, marks)?;
    }
    drop(keep);
    Ok(v)
}
