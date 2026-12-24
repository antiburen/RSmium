//! `WebSocket`: la interfaz de la pagina. La conexion la abre el integrador (en el navegador,
//! nunca en el proceso de la pagina) con [`Host::ws_open`]; aqui solo estan los estados, los
//! eventos y las comprobaciones previas (sintaxis de la URL, subprotocolos, contenido mixto,
//! puertos vetados y CSP `connect-src`). El navegador las vuelve a hacer: lo de aqui solo niega.

use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::data::{self, BlobData};
use rsm_webapi_core::events;
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::obj::ObjData;
use rsm_webapi_core::websocket::WsData;
use rsm_webapi_host::host::{WsData as WsPayload, WsId, WsNotice, WsOpen};

/// Conexiones vivas por documento.
const MAX_PER_DOCUMENT: usize = 200;
/// Bytes enviados y aun sin salir con los que la conexion se da por fallida.
const MAX_BUFFERED: usize = 8 << 20;
/// Subprotocolos que se pueden pedir.
const MAX_PROTOCOLS: usize = 32;
/// Bytes maximos del motivo de cierre (lo que cabe en una trama de control).
const MAX_REASON: usize = 123;

/// Puertos que nunca se abren (los de Fetch).
const BAD_PORTS: &[u16] = &[
    0, 1, 7, 9, 11, 13, 15, 17, 19, 20, 21, 22, 23, 25, 37, 42, 43, 53, 69, 77, 79, 87, 95, 101, 102, 103, 104, 109, 110, 111, 113, 115, 117, 119, 123, 135,
    137, 139, 143, 161, 179, 389, 427, 465, 512, 513, 514, 515, 526, 530, 531, 532, 540, 548, 554, 556, 563, 587, 601, 636, 989, 990, 993, 995, 1719, 1720,
    1723, 2049, 3659, 4045, 4190, 5060, 5061, 6000, 6566, 6665, 6666, 6667, 6668, 6669, 6679, 6697, 10080,
];

fn ws_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Ws(_))).then_some(d)
}
fn with_ws<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut WsData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Ws(w)) => Some(f(w)),
        _ => None,
    }
}
fn this_ws(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match ws_of(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Subprotocolo valido: un `token` de RFC 2616.
fn valid_protocol(p: &str) -> bool {
    !p.is_empty() && p.bytes().all(|b| (0x21..=0x7E).contains(&b) && !b"()<>@,;:\\\"/[]?={}".contains(&b))
}

fn is_iterable(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<bool> {
    let f = cx.misc(rt, "hasIterator");
    let r = call(cx, rt, f, Value::UNDEFINED, &[v])?;
    Ok(rt.to_boolean(r))
}

fn fire_plain(cx: &Cx, rt: &mut Runtime, obj: Value, ty: &str) -> Res<()> {
    events::fire_at(cx, rt, obj, ty, false, false)?;
    Ok(())
}

fn fire_close(cx: &Cx, rt: &mut Runtime, obj: Value, code: u16, reason: &str, clean: bool) -> Res<()> {
    let (ev, d) = events::new_event(cx, rt, "CloseEvent", "close", false, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.set_num("wasClean", clean as u8 as f64);
        e.set_num("code", code as f64);
        e.set_str("reason", Some(reason.into()));
    });
    let t = events::target_of(cx, rt, obj)?;
    events::dispatch(cx, rt, t, obj, ev, d)?;
    Ok(())
}

pub(crate) fn fire_message(cx: &Cx, rt: &mut Runtime, obj: Value, ty: &str, data: Value, origin: &str, last_id: &str) -> Res<()> {
    let (ev, d) = events::new_event(cx, rt, "MessageEvent", ty, false, false)?;
    events::with_event(cx, d, |e| {
        e.trusted = true;
        e.set_str("origin", Some(origin.into()));
        e.set_str("lastEventId", Some(last_id.into()));
    });
    cx.slot_set(rt, ev, "data", data)?;
    cx.slot_set(rt, ev, "source", Value::NULL)?;
    let ports = rt.array(&[])?;
    let f = cx.misc(rt, "freeze");
    let ports = call(cx, rt, f, Value::UNDEFINED, &[ports])?;
    cx.slot_set(rt, ev, "ports", ports)?;
    let t = events::target_of(cx, rt, obj)?;
    events::dispatch(cx, rt, t, obj, ev, d)?;
    Ok(())
}

/// Quita la conexion de las vivas.
fn forget(cx: &Cx, id: WsId) {
    cx.page.borrow_mut().ws.socks.remove(&id);
}

/// Fallo antes o durante la conexion: `error` y `close` (1006) en una tarea.
fn fail_later(cx: &Cx, rt: &mut Runtime, obj: Value) {
    let me = rt.root(obj);
    rsm_webapi_core::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let o = me.get(rt);
            let Some(d) = ws_of(cx, rt, o) else { return Ok(()) };
            let (id, was_closed) = with_ws(cx, d, |w| (w.id, std::mem::replace(&mut w.ready, 3) == 3)).unwrap_or((None, true));
            if let Some(id) = id {
                forget(cx, id);
            }
            if was_closed {
                return Ok(());
            }
            fire_plain(cx, rt, o, "error")?;
            fire_close(cx, rt, o, 1006, "", false)
        }),
    );
}

fn construct(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    if call.new_target.is_none() {
        return Err(
            cx.type_error(rt, "Failed to construct 'WebSocket': Please use the 'new' operator, this DOM object constructor cannot be called as a function.")
        );
    }
    need(cx, rt, call, 1, "WebSocket")?;
    let raw = arg_str(cx, rt, call, 0)?;
    // WebSocket: el parser de URL, siempre en UTF-8 (no la codificacion del documento).
    let Some(mut url) = rsm_webapi_core::page::resolve_utf8(cx, &raw) else {
        return Err(dom_err(cx, rt, "SyntaxError", &format!("The URL '{raw}' is invalid.")));
    };
    match url.scheme() {
        "http" => {
            let _ = url.set_scheme("ws");
        }
        "https" => {
            let _ = url.set_scheme("wss");
        }
        _ => {}
    }
    if !matches!(url.scheme(), "ws" | "wss") {
        return Err(dom_err(cx, rt, "SyntaxError", &format!("The URL's scheme must be either 'ws' or 'wss'. '{}' is not allowed.", url.scheme())));
    }
    if url.fragment().is_some() {
        return Err(dom_err(
            cx,
            rt,
            "SyntaxError",
            &format!("The URL contains a fragment identifier ('{}'). Fragment identifiers are not allowed in WebSocket URLs.", url.fragment().unwrap_or("")),
        ));
    }
    let mut protocols: Vec<String> = Vec::new();
    let p = call.arg(1);
    if !p.is_undefined() {
        if p.is_object() && is_iterable(cx, rt, p)? {
            for v in list_from(cx, rt, p, MAX_PROTOCOLS + 1)? {
                protocols.push(to_str(cx, rt, v)?);
            }
        } else {
            protocols.push(to_str(cx, rt, p)?);
        }
    }
    for (i, s) in protocols.iter().enumerate() {
        if !valid_protocol(s) {
            return Err(dom_err(cx, rt, "SyntaxError", &format!("The subprotocol '{s}' is invalid.")));
        }
        if protocols[..i].contains(s) {
            return Err(dom_err(cx, rt, "SyntaxError", &format!("The subprotocol '{s}' is duplicated.")));
        }
    }
    if protocols.len() > MAX_PROTOCOLS {
        return Err(dom_err(cx, rt, "SyntaxError", "Too many subprotocols."));
    }
    let doc = rsm_webapi_core::page::policy_url(cx);
    if doc.scheme() == "https" && url.scheme() == "ws" && !url.is_potentially_trustworthy() {
        return Err(dom_err(
            cx,
            rt,
            "SecurityError",
            &format!("An insecure WebSocket connection may not be initiated from a page loaded over HTTPS. The URL is '{}'.", url.as_str()),
        ));
    }
    if url.port().is_some_and(|p| BAD_PORTS.contains(&p)) {
        return Err(dom_err(cx, rt, "SecurityError", &format!("The port {} is not allowed.", url.port().unwrap_or(0))));
    }
    let mark = rsm_webapi_core::csp::mark(cx);
    let allowed = rsm_webapi_core::csp::check_connect(cx, &url);
    rsm_webapi_core::csp::locate(cx, rt, mark);
    let c = cx.c().get("WebSocket");
    let origin = {
        let o = url.origin().serialize();
        if o == "null" { String::new() } else { o }
    };
    let obj = cx.new_obj_for(
        rt,
        call,
        c,
        ObjData::Ws(Box::new(WsData {
            id: None,
            url: url.as_str().to_string(),
            origin,
            ready: 0,
            protocol: String::new(),
            extensions: String::new(),
            blob: true,
            buffered: 0,
        })),
    )?;
    let d = ws_of(cx, rt, obj).unwrap_or(0);
    if !allowed || cx.page.borrow().ws.socks.len() >= MAX_PER_DOCUMENT {
        fail_later(cx, rt, obj);
        return Ok(obj);
    }
    let id = cx.host().ws_open(WsOpen { worker: 0, url: url.as_str().to_string(), protocols });
    match id {
        Some(id) => {
            with_ws(cx, d, |w| w.id = Some(id));
            let root = rt.root(obj);
            cx.page.borrow_mut().ws.socks.insert(id, root);
        }
        None => fail_later(cx, rt, obj),
    }
    Ok(obj)
}

/// Lo que el integrador cuenta de una conexion.
#[doc(hidden)] // interno de rsm-webapi
pub fn on_notice(cx: &Cx, rt: &mut Runtime, id: WsId, n: WsNotice) -> Res<()> {
    let Some(root) = cx.page.borrow().ws.socks.get(&id).map(|r| r.get(rt)) else { return Ok(()) };
    let Some(d) = ws_of(cx, rt, root) else { return Ok(()) };
    let Some((ready, blob, origin)) = with_ws(cx, d, |w| (w.ready, w.blob, w.origin.clone())) else { return Ok(()) };
    match n {
        WsNotice::Opened { protocol, extensions } => {
            if ready != 0 {
                return Ok(());
            }
            with_ws(cx, d, |w| {
                w.ready = 1;
                w.protocol = protocol;
                w.extensions = extensions;
            });
            fire_plain(cx, rt, root, "open")
        }
        WsNotice::Text(s) => {
            if ready != 1 {
                return Ok(());
            }
            let Ok(v) = rt.string(&s) else { return fire_plain(cx, rt, root, "error") };
            fire_message(cx, rt, root, "message", v, &origin, "")
        }
        WsNotice::Binary(b) => {
            if ready != 1 {
                return Ok(());
            }
            let v = if blob {
                data::new_blob(cx, rt, BlobData { bytes: b.into(), ty: String::new(), file: None, path: None })?
            } else {
                rt.array_buffer(&b).map_err(|e| cx.jerr(e))?
            };
            fire_message(cx, rt, root, "message", v, &origin, "")
        }
        WsNotice::Sent(n) => {
            with_ws(cx, d, |w| w.buffered = w.buffered.saturating_sub(n));
            Ok(())
        }
        WsNotice::Error => {
            if ready == 3 {
                return Ok(());
            }
            fire_plain(cx, rt, root, "error")
        }
        WsNotice::Closed { code, reason, clean } => {
            forget(cx, id);
            if with_ws(cx, d, |w| std::mem::replace(&mut w.ready, 3)).unwrap_or(3) == 3 {
                return Ok(());
            }
            fire_close(cx, rt, root, code, &reason, clean)
        }
    }
}

fn send(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ws(cx, rt, call)?;
    need(cx, rt, call, 1, "send")?;
    data::reject_shared(cx, rt, call.arg(0), "Failed to execute 'send' on 'WebSocket'")?;
    let (ready, id) = with_ws(cx, d, |w| (w.ready, w.id)).unwrap_or((3, None));
    if ready == 0 {
        return Err(dom_err(cx, rt, "InvalidStateError", "Still in CONNECTING state."));
    }
    let v = call.arg(0);
    let payload = if let Some(b) = data::blob_of(cx, rt, v) {
        // Los mensajes salen en orden: un archivo se lee aqui.
        match rsm_webapi_core::files::read_now(cx, &b.bytes) {
            Some(x) => WsPayload::Binary(x.to_vec()),
            None => return Err(dom_err(cx, rt, "NotReadableError", "The requested file could not be read.")),
        }
    } else if let Some(b) = rt.buffer_bytes(v) {
        WsPayload::Binary(b.to_vec())
    } else {
        WsPayload::Text(to_str(cx, rt, v)?)
    };
    let n = match &payload {
        WsPayload::Text(s) => s.len(),
        WsPayload::Binary(b) => b.len(),
    };
    let over = with_ws(cx, d, |w| {
        w.buffered = w.buffered.saturating_add(n);
        w.buffered > MAX_BUFFERED
    })
    .unwrap_or(false);
    if ready != 1 {
        return UNDEF;
    }
    if over {
        // La pagina envia mas deprisa de lo que sale: la conexion se da por fallida.
        if let Some(id) = id {
            cx.host().ws_abort(id);
        }
        with_ws(cx, d, |w| w.ready = 2);
        fail_later(cx, rt, call.this);
        return UNDEF;
    }
    if let Some(id) = id {
        cx.host().ws_send(id, payload);
    }
    UNDEF
}

fn close(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this_ws(cx, rt, call)?;
    let mut code = None;
    if !call.arg(0).is_undefined() {
        let n = to_num(cx, rt, call.arg(0))?;
        let c = if n.is_finite() { n.trunc().rem_euclid(65536.0) as u16 } else { 0 };
        if !(c == 1000 || (3000..=4999).contains(&c)) {
            return Err(dom_err(cx, rt, "InvalidAccessError", &format!("The code must be either 1000, or between 3000 and 4999. {c} is neither.")));
        }
        code = Some(c);
    }
    let reason = if call.arg(1).is_undefined() { String::new() } else { arg_str(cx, rt, call, 1)? };
    if reason.len() > MAX_REASON {
        return Err(dom_err(cx, rt, "SyntaxError", "The message must not be greater than 123 bytes."));
    }
    let (ready, id) = with_ws(cx, d, |w| (w.ready, w.id)).unwrap_or((3, None));
    match ready {
        2 | 3 => {}
        0 => {
            // Cierre antes de abrir: la conexion falla.
            if let Some(id) = id {
                cx.host().ws_abort(id);
            }
            with_ws(cx, d, |w| w.ready = 2);
            fail_later(cx, rt, call.this);
        }
        _ => {
            with_ws(cx, d, |w| w.ready = 2);
            if let Some(id) = id {
                cx.host().ws_close(id, code, &reason);
            }
        }
    }
    UNDEF
}

#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &std::rc::Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let et = reg.get("EventTarget");
    let ws = Cls::new(cx, "WebSocket")
        .parent(et)
        .ctor(construct)
        .method("send", 1, send)
        .method("close", 0, close)
        .getter("url", |cx, rt, call| {
            let d = this_ws(cx, rt, call)?;
            let s = with_ws(cx, d, |w| w.url.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("readyState", |cx, rt, call| {
            let d = this_ws(cx, rt, call)?;
            num(with_ws(cx, d, |w| w.ready).unwrap_or(3) as f64)
        })
        .getter("bufferedAmount", |cx, rt, call| {
            let d = this_ws(cx, rt, call)?;
            num(with_ws(cx, d, |w| w.buffered).unwrap_or(0) as f64)
        })
        .getter("extensions", |cx, rt, call| {
            let d = this_ws(cx, rt, call)?;
            let s = with_ws(cx, d, |w| w.extensions.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .getter("protocol", |cx, rt, call| {
            let d = this_ws(cx, rt, call)?;
            let s = with_ws(cx, d, |w| w.protocol.clone()).unwrap_or_default();
            sv(rt, &s)
        })
        .accessor(
            "binaryType",
            |cx, rt, call| {
                let d = this_ws(cx, rt, call)?;
                let blob = with_ws(cx, d, |w| w.blob).unwrap_or(true);
                sv(rt, if blob { "blob" } else { "arraybuffer" })
            },
            |cx, rt, call| {
                let d = this_ws(cx, rt, call)?;
                let v = arg_str(cx, rt, call, 0)?;
                match v.as_str() {
                    "blob" => {
                        with_ws(cx, d, |w| w.blob = true);
                    }
                    "arraybuffer" => {
                        with_ws(cx, d, |w| w.blob = false);
                    }
                    _ => {}
                }
                UNDEF
            },
        );
    let ws = events::handler_props(ws, &["open", "error", "close", "message"]).obj(rt, reg);
    rsm_webapi_core::classes::constants(rt, ws, &[("CONNECTING", 0), ("OPEN", 1), ("CLOSING", 2), ("CLOSED", 3)])?;
    Ok(())
}
