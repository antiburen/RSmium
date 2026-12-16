//! Ventanas de otros marcos: `parent`, `top`, `contentWindow` y `postMessage` entre ellas.
//!
//! Cada documento tiene su propio `Runtime`, tambien cuando dos marcos son del mismo origen
//! y comparten proceso. Por eso otra ventana se ve siempre como la veria un documento de otro
//! origen: un objeto con `postMessage`, `location` (solo para navegarla), `parent`, `top`,
//! `frames`, `closed`, `focus`, `blur` y `close`. No hay acceso sincrono al documento ni a
//! los globales de otra ventana (`contentDocument` es `null`).
//!
//! El mensaje viaja serializado ([`ENCODE`], clonado estructurado sobre JSON) por el
//! integrador, y es el navegador quien pone el origen del remitente y decide a quien llega:
//! este crate no puede elegir ninguna de las dos cosas.
//!
//! No soportado: transferir puertos (`MessagePort`) o buffers a otra ventana, `frames[i]` y
//! `length` de ventanas ajenas, `frameElement` (siempre `null`) y `window.open` con `opener`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::WindowRef;
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use std::rc::Rc;

/// Bytes de un mensaje serializado.
pub(crate) const MAX_MESSAGE: usize = 4 << 20;

/// Lo que el integrador dice de la ventana cuando es un marco.
#[derive(Default)]
pub(crate) struct FrameState {
    /// 0 en la ventana de nivel superior.
    pub depth: u8,
    /// Origen que fijo el navegador, si no es el de la URL (`about:srcdoc`, aislados).
    pub origin: Option<rsm_url::Origin>,
    /// URL base de un documento `about:`: la de quien lo contiene.
    pub base: Option<rsm_url::Url>,
    /// Objetos ya creados para otras ventanas: siempre el mismo para la misma ventana.
    pub remotes: Vec<(WindowRef, rsm_js::Rooted)>,
}

/// Clonado estructurado hacia y desde texto. Las referencias repetidas y los ciclos se
/// conservan; lo que no se puede clonar lanza `DataCloneError`.
const WIRE: &str = r#"(function (isHost, fail) {
'use strict';
const tag = v => Object.prototype.toString.call(v);
const hex = b => { const u = new Uint8Array(b); let s = ''; for (let i = 0; i < u.length; i++) s += (u[i] < 16 ? '0' : '') + u[i].toString(16); return s; };
const unhex = s => { const u = new Uint8Array(s.length >> 1); for (let i = 0; i < u.length; i++) u[i] = parseInt(s.substr(i * 2, 2), 16); return u.buffer; };
const views = { Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array };
const errors = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
function encode(v) {
  const seen = new Map();
  let count = 0;
  const go = (x, depth) => {
    if (++count > 1000000 || depth > 500) fail('Value too large or too deep to clone.');
    const t = typeof x;
    if (x === null || t === 'boolean' || t === 'string') return x;
    if (t === 'undefined') return ['u'];
    if (t === 'number') return Number.isFinite(x) && !Object.is(x, -0) ? x : ['n', Object.is(x, -0) ? '-0' : String(x)];
    if (t === 'bigint') return ['i', String(x)];
    if (t === 'symbol') fail('Symbol values cannot be cloned.');
    if (t === 'function') fail('Functions cannot be cloned.');
    if (seen.has(x)) return ['r', seen.get(x)];
    seen.set(x, seen.size);
    const k = tag(x);
    switch (k) {
      case '[object Boolean]': return ['B', Boolean.prototype.valueOf.call(x)];
      case '[object Number]': return ['N', go(Number.prototype.valueOf.call(x), depth + 1)];
      case '[object String]': return ['S', String.prototype.valueOf.call(x)];
      case '[object Date]': return ['d', go(Date.prototype.valueOf.call(x), depth + 1)];
      case '[object RegExp]': return ['x', x.source, x.flags];
      case '[object ArrayBuffer]': return ['b', hex(x)];
      case '[object DataView]': return ['v', go(x.buffer, depth + 1), x.byteOffset, x.byteLength];
      case '[object Map]': { const out = []; x.forEach((val, key) => { out.push(go(key, depth + 1), go(val, depth + 1)); }); return ['m', out]; }
      case '[object Set]': { const out = []; x.forEach(val => { out.push(go(val, depth + 1)); }); return ['s', out]; }
      case '[object Error]': {
        const name = String(x.name), md = Object.getOwnPropertyDescriptor(x, 'message'), sd = Object.getOwnPropertyDescriptor(x, 'stack');
        return ['e', name in errors ? name : 'Error', md && 'value' in md ? String(md.value) : null, sd && 'value' in sd ? String(sd.value) : null];
      }
      case '[object Array]': { const out = []; for (let i = 0; i < x.length; i++) out.push(i in x ? go(x[i], depth + 1) : ['h']); return ['a', out]; }
      case '[object Object]': {
        if (isHost(x)) fail('The object could not be cloned.');
        const out = [], keys = Object.keys(x);
        for (let i = 0; i < keys.length; i++) out.push(keys[i], go(x[keys[i]], depth + 1));
        return ['o', out];
      }
      default: {
        const name = k.slice(8, -1);
        if (name in views) return ['t', name, go(x.buffer, depth + 1), x.byteOffset, x.length];
        fail('The object could not be cloned.');
      }
    }
  };
  return JSON.stringify(go(v, 0));
}
function decode(text) {
  const refs = [];
  const keep = o => { refs.push(o); return o; };
  const go = j => {
    if (j === null || typeof j !== 'object') return j;
    switch (j[0]) {
      case 'u': return undefined;
      case 'h': return undefined;
      case 'n': return Number(j[1]);
      case 'i': return BigInt(j[1]);
      case 'r': return refs[j[1]];
      case 'B': return keep(new Boolean(j[1]));
      case 'N': { const at = refs.length; refs.push(null); return refs[at] = new Number(go(j[1])); }
      case 'S': return keep(new String(j[1]));
      case 'd': { const at = refs.length; refs.push(null); return refs[at] = new Date(go(j[1])); }
      case 'x': return keep(new RegExp(j[1], j[2]));
      case 'b': return keep(unhex(j[1]));
      case 'v': { const at = refs.length; refs.push(null); return refs[at] = new DataView(go(j[1]), j[2], j[3]); }
      case 'm': { const o = keep(new Map()); for (let i = 0; i + 1 < j[1].length; i += 2) { const key = go(j[1][i]); o.set(key, go(j[1][i + 1])); } return o; }
      case 's': { const o = keep(new Set()); for (let i = 0; i < j[1].length; i++) o.add(go(j[1][i])); return o; }
      case 'e': { const C = errors[j[1]] || Error, o = keep(j[2] === null ? new C() : new C(j[2])); if (j[3] !== null) Object.defineProperty(o, 'stack', { value: j[3], writable: true, configurable: true }); return o; }
      case 'a': { const o = keep([]); for (let i = 0; i < j[1].length; i++) { const e = j[1][i]; if (e !== null && typeof e === 'object' && e[0] === 'h') o.length = i + 1; else o[i] = go(e); } return o; }
      case 'o': { const o = keep({}); for (let i = 0; i + 1 < j[1].length; i += 2) Object.defineProperty(o, j[1][i], { value: go(j[1][i + 1]), writable: true, enumerable: true, configurable: true }); return o; }
      case 't': { const at = refs.length; refs.push(null); return refs[at] = new views[j[1]](go(j[2]), j[3], j[4]); }
    }
    throw new TypeError('bad message');
  };
  return go(JSON.parse(text));
}
function location(nav) {
  return Object.freeze({ __proto__: null, set href(u) { nav(String(u), false); }, assign(u) { nav(String(u), false); }, replace(u) { nav(String(u), true); } });
}
return { encode, decode, location };
})"#;

/// Funcion de [`WIRE`] con ese nombre; se compila la primera vez que hace falta.
fn wire(cx: &Cx, rt: &mut Runtime, name: &'static str) -> Res<Value> {
    let key = match name {
        "encode" => "wireEncode",
        "decode" => "wireDecode",
        _ => "wireLocation",
    };
    let f = cx.misc(rt, key);
    if f.is_object() {
        return Ok(f);
    }
    let make = rt.eval(WIRE, "rsm:frames").map_err(|e| cx.jerr(e))?;
    let c1 = cx.self_rc();
    let is_host = rt.new_function("", 1, move |rt, call| boolean(rt.host_data(call.arg(0)).is_some() || c1.node_of(rt, call.arg(0)).is_some()));
    let c2 = cx.self_rc();
    let fail = rt.new_function("", 1, move |rt, call| {
        let m = rt.value_to_string(call.arg(0)).unwrap_or_default();
        Err(dom_err(&c2, rt, "DataCloneError", &m))
    });
    let o = call(cx, rt, make, Value::UNDEFINED, &[is_host, fail])?;
    for (k, n) in [("wireEncode", "encode"), ("wireDecode", "decode"), ("wireLocation", "location")] {
        let v = get(cx, rt, o, n)?;
        cx.set_misc(rt, k, v);
    }
    Ok(cx.misc(rt, key))
}

/// Serializa un valor para otra ventana.
fn encode(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<u8>> {
    let f = wire(cx, rt, "encode")?;
    let s = call(cx, rt, f, Value::UNDEFINED, &[v])?;
    let s = to_str(cx, rt, s)?;
    if s.len() > MAX_MESSAGE {
        return Err(dom_err(cx, rt, "DataCloneError", "The message is too large."));
    }
    Ok(s.into_bytes())
}

fn depth(cx: &Cx) -> u8 {
    cx.page.borrow().frame.depth
}

/// La misma ventana vista siempre con la misma referencia: en un marco de primer nivel el
/// padre es la ventana superior. `None` es la propia ventana.
fn canonical(cx: &Cx, r: WindowRef) -> Option<WindowRef> {
    match (r, depth(cx)) {
        (WindowRef::Top | WindowRef::Parent, 0) => None,
        (WindowRef::Parent, 1) => Some(WindowRef::Top),
        _ => Some(r),
    }
}

/// Objeto de otra ventana; siempre el mismo para la misma ventana.
pub(crate) fn remote(cx: &Cx, rt: &mut Runtime, r: WindowRef) -> HostResult {
    let Some(r) = canonical(cx, r) else { return Ok(rt.global_object()) };
    if let Some(v) = cx.page.borrow().frame.remotes.iter().find(|x| x.0 == r).map(|x| x.1.get(rt)) {
        return Ok(v);
    }
    let c = cx.c().get("RsmWindowProxy");
    let v = cx.new_obj(rt, c, ObjData::Remote(r))?;
    let root = rt.root(v);
    let mut p = cx.page.borrow_mut();
    // Las de marcos que ya no existen se olvidan cuando la tabla crece.
    if p.frame.remotes.len() >= 4096 {
        p.frame.remotes.clear();
    }
    p.frame.remotes.push((r, root));
    Ok(v)
}

fn this_ref(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<WindowRef> {
    let d = cx.obj_data(rt, call.this);
    match d.and_then(|d| match cx.s.borrow().objs.get(d) {
        Some(ObjData::Remote(r)) => Some(*r),
        _ => None,
    }) {
        Some(r) => Ok(r),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// `window.parent` y `window.top`.
pub(crate) fn parent(cx: &Cx, rt: &mut Runtime) -> HostResult {
    remote(cx, rt, WindowRef::Parent)
}
pub(crate) fn top(cx: &Cx, rt: &mut Runtime) -> HostResult {
    remote(cx, rt, WindowRef::Top)
}

/// Clave con la que el integrador conoce al marco de un elemento.
pub fn frame_key(n: NodeId) -> u32 {
    n.index() as u32
}

fn is_frame_element(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    d.is_connected(n) && d.element(n).is_some_and(|e| e.is_html("iframe"))
}

/// `iframe.contentWindow`: la ventana del marco mientras el elemento esta en el documento.
pub(crate) fn content_window(cx: &Cx, rt: &mut Runtime, n: NodeId) -> HostResult {
    if !is_frame_element(cx, n) {
        return Ok(Value::NULL);
    }
    remote(cx, rt, WindowRef::Child(frame_key(n)))
}

/// `window.length`: marcos del documento.
pub(crate) fn frame_count(cx: &Cx) -> u32 {
    let d = cx.doc();
    d.descendants(d.root()).filter(|n| d.element(*n).is_some_and(|e| e.is_html("iframe"))).take(crate::limits::MAX_FRAMES).count() as u32
}

fn post(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let target = this_ref(cx, rt, call)?;
    need(cx, rt, call, 1, "postMessage")?;
    let (origin, transfer) = if call.arg(1).is_object() {
        (dict_str(cx, rt, call.arg(1), "targetOrigin")?.unwrap_or_else(|| "/".into()), dict_get(cx, rt, call.arg(1), "transfer")?)
    } else {
        (opt_str(cx, rt, call.arg(1))?.unwrap_or_else(|| "/".into()), call.arg(2))
    };
    if transfer.is_object() && !list_from(cx, rt, transfer, 1)?.is_empty() {
        return Err(dom_err(cx, rt, "DataCloneError", "Transferring objects to another window is not supported."));
    }
    let origin = match origin.as_str() {
        "*" => "*".to_string(),
        "/" => cx.page.borrow().origin().serialize(),
        o => match rsm_url::Url::parse(o) {
            Ok(u) => u.origin().serialize(),
            Err(_) => return Err(dom_err(cx, rt, "SyntaxError", "Invalid target origin in the call to 'postMessage'.")),
        },
    };
    let data = encode(cx, rt, call.arg(0))?;
    cx.host().post_message(target, &origin, data);
    UNDEF
}

fn navigate(cx: &Cx, target: WindowRef, url: &str, replace: bool) {
    if let Some(u) = crate::page::resolve(cx, url).filter(|u| matches!(u.scheme(), "http" | "https" | "about" | "data")) {
        let gesture = cx.page.borrow().user_activation;
        cx.host().navigate_window(target, u.as_str(), replace, gesture);
    }
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let me = |_: &Cx, _: &mut Runtime, call: &CallInfo| -> HostResult { Ok(call.this) };
    Cls::new(cx, "RsmWindowProxy")
        .method("postMessage", 1, post)
        .getter("window", me)
        .getter("self", me)
        .getter("frames", me)
        .getter("parent", |cx, rt, call| match this_ref(cx, rt, call)? {
            WindowRef::Child(_) => Ok(rt.global_object()),
            WindowRef::Top => Ok(call.this),
            _ => remote(cx, rt, WindowRef::Top),
        })
        .getter("top", |cx, rt, call| {
            this_ref(cx, rt, call)?;
            remote(cx, rt, WindowRef::Top)
        })
        .getter("opener", |_, _, _| Ok(Value::NULL))
        .getter("closed", |_, _, _| boolean(false))
        .getter("length", |_, _, _| num(0.0))
        .accessor(
            "location",
            |cx, rt, call| {
                let target = this_ref(cx, rt, call)?;
                let cached = cx.slot_get(rt, call.this, "location")?;
                if cached.is_object() {
                    return Ok(cached);
                }
                let c2 = cx.self_rc();
                let nav = rt.new_function("", 2, move |rt, call| {
                    let url = rt.value_to_string(call.arg(0)).map_err(|e| c2.jerr(e))?;
                    navigate(&c2, target, &url, to_bool(rt, call.arg(1)));
                    UNDEF
                });
                let make = wire(cx, rt, "location")?;
                let o = crate::bind::call(cx, rt, make, Value::UNDEFINED, &[nav])?;
                cx.slot_set(rt, call.this, "location", o)?;
                Ok(o)
            },
            |cx, rt, call| {
                let target = this_ref(cx, rt, call)?;
                let url = arg_str(cx, rt, call, 0)?;
                navigate(cx, target, &url, false);
                UNDEF
            },
        )
        .method("focus", 0, |_, _, _| UNDEF)
        .method("blur", 0, |_, _, _| UNDEF)
        .method("close", 0, |_, _, _| UNDEF)
        .obj(rt, reg);
    let g = rt.global_object();
    let _ = rt.delete_property(g, "RsmWindowProxy");
    Ok(())
}

/// Entrega un mensaje de otra ventana: evento `message` con el origen que dio el navegador.
pub(crate) fn receive(cx: &Cx, rt: &mut Runtime, source: WindowRef, origin: &str, data: &[u8]) -> Res<()> {
    let Ok(text) = std::str::from_utf8(data) else { return Ok(()) };
    if text.len() > MAX_MESSAGE {
        return Ok(());
    }
    let f = wire(cx, rt, "decode")?;
    let s = rt.string(text);
    // Un mensaje mal formado (solo puede venir de un renderer hostil) se descarta.
    let Ok(v) = call(cx, rt, f, Value::UNDEFINED, &[s]) else { return Ok(()) };
    let src = remote(cx, rt, source)?;
    let g = rt.global_object();
    crate::eventloop::deliver_message(cx, rt, g, v, origin, src)
}
