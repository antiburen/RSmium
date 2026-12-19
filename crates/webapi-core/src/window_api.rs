//! `Window` y sus objetos: `location`, `history`, `navigator`, `screen`,
//! `matchMedia`, `performance`, `console`, dialogos, `btoa`/`atob` y `crypto`.
//!
//! Antihuellas: `navigator` da valores genericos; no se enumeran plugins, fuentes ni hardware
//! real. `screen` y la ventana (`outerWidth`, `screenX`...) son los reales que da el integrador,
//! como en Chrome, para que no contradigan al viewport; sin ellos, los del viewport.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use crate::host::{ConsoleLevel, NavigationRequest};
use crate::limits::TIMER_RESOLUTION_MS;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value, ValueType};
use rsm_url::Url;
use std::rc::Rc;

/// Agente de usuario generico: no identifica al usuario ni a la maquina. Es el mismo que manda la
/// red en `User-Agent` (una sola fuente: [`rsm_url::ua`]).
pub const USER_AGENT: &str = rsm_url::ua::USER_AGENT;
/// Nucleos que se declaran, sea cual sea la maquina.
pub const HARDWARE_CONCURRENCY: u32 = 4;
/// Si `window.chrome` existe (un objeto vacio) cuando el proceso no dice otra cosa.
pub const WINDOW_CHROME_DEFAULT: bool = true;

/// Identidad que anuncia este proceso: la fija una vez al arrancar quien lo lanza (el
/// navegador, con lo mismo que manda en la cabecera `User-Agent`), y vale para la ventana y
/// para sus workers.
static UA_OVERRIDE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// 0: lo que diga [`WINDOW_CHROME_DEFAULT`]; 1: no; 2: si.
static WINDOW_CHROME: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
/// Longitud maxima del agente de usuario que se acepta.
const MAX_USER_AGENT: usize = 256;

/// Fija el agente de usuario de `navigator` y si existe `window.chrome` en este proceso. El
/// agente solo se fija una vez y solo si es ASCII imprimible y corto; si no, sigue el generico.
pub fn set_identity(user_agent: Option<&str>, window_chrome: Option<bool>) {
    if let Some(ua) = user_agent.filter(|u| !u.is_empty() && u.len() <= MAX_USER_AGENT && u.bytes().all(|b| (0x20..0x7f).contains(&b))) {
        let _ = UA_OVERRIDE.set(ua.to_string());
    }
    if let Some(on) = window_chrome {
        WINDOW_CHROME.store(if on { 2 } else { 1 }, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Al terminar de registrar un realm: quita lo que es `[SecureContext]` fuera de un contexto
/// seguro (`deviceMemory`, `userAgentData`), y lo que el proceso no sabe o no anuncia.
pub(crate) fn finish_realm(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let secure = crate::page::secure_context(cx);
    let mut gone = Vec::new();
    if !secure || PHYSICAL_MEMORY_MB.load(std::sync::atomic::Ordering::Relaxed) == 0 {
        gone.push("deviceMemory");
    }
    let g = rt.global_object();
    // Su interfaz solo se registra si el proceso fijo los datos.
    let no_uad = !secure || !rt.has_property(g, "NavigatorUAData").map_err(|e| cx.jerr(e))?;
    if no_uad {
        gone.push("userAgentData");
    }
    for class in ["Navigator", "WorkerNavigator"] {
        let ctor = rt.get_property(g, class).map_err(|e| cx.jerr(e))?;
        if !ctor.is_object() {
            continue;
        }
        let proto = rt.get_property(ctor, "prototype").map_err(|e| cx.jerr(e))?;
        if proto.is_object() {
            for name in &gone {
                rt.delete_property(proto, name).map_err(|e| cx.jerr(e))?;
            }
        }
    }
    if no_uad {
        rt.delete_property(g, "NavigatorUAData").map_err(|e| cx.jerr(e))?;
    }
    Ok(())
}

/// Memoria fisica del equipo en MiB; la fija el proceso al arrancar (0: no se sabe).
static PHYSICAL_MEMORY_MB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
pub fn set_physical_memory_mb(mb: u64) {
    PHYSICAL_MEMORY_MB.store(mb, std::sync::atomic::Ordering::Relaxed);
}

/// `navigator.deviceMemory` como Chrome (`ApproximatedDeviceMemory`): la potencia de dos de MiB
/// mas cercana a la memoria real, en GiB y entre 0,25 y 8. Con 16 GiB o mas, 8.
pub fn approximated_device_memory(physical_mb: u64) -> f64 {
    let mb = physical_mb.clamp(1, 1 << 40);
    let power = 63 - mb.leading_zeros();
    let (lower, upper) = (1u64 << power, 2u64 << power);
    let near = if mb - lower <= upper - mb { lower } else { upper };
    (near as f64 / 1024.0).clamp(0.25, 8.0)
}

/// Agente de usuario que ven las paginas de este proceso.
pub fn user_agent() -> &'static str {
    UA_OVERRIDE.get().map_or(USER_AGENT, String::as_str)
}

fn window_chrome() -> bool {
    match WINDOW_CHROME.load(std::sync::atomic::Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => WINDOW_CHROME_DEFAULT,
    }
}

/// Reduce la resolucion de un instante (ms).
pub(crate) fn coarse(ms: f64) -> f64 {
    (ms / TIMER_RESOLUTION_MS).floor() * TIMER_RESOLUTION_MS
}
pub(crate) fn coarse_now(cx: &Cx) -> f64 {
    coarse(cx.now())
}
/// Numero como lo escribe JS (`ToString`) para los casos habituales.
pub(crate) fn fmt_num(v: f64) -> String {
    if v.is_nan() {
        return "NaN".into();
    }
    if v.is_infinite() {
        return if v > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if v == v.trunc() && v.abs() < 1e21 {
        return format!("{}", v as i64);
    }
    let s = format!("{v}");
    if s.contains('e') { s } else { s.trim_end_matches('0').trim_end_matches('.').to_string() }
}

fn plain(cx: &Cx, rt: &mut Runtime, class: &str, key: &'static str) -> HostResult {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, key)?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get(class);
    let o = cx.new_obj(rt, c, ObjData::Plain)?;
    cx.slot_set(rt, g, key, o)?;
    Ok(o)
}

// ---- navegacion ----

/// Navega (o cambia solo el fragmento en el mismo documento).
#[doc(hidden)] // interno de rsm-webapi
pub fn navigate_to(cx: &Cx, rt: &mut Runtime, url: Url, replace: bool, target: &str) -> Res<()> {
    if url.scheme() == "javascript" {
        // Las URL javascript: no se ejecutan desde navegaciones.
        cx.console(ConsoleLevel::Warn, "javascript: URL navigation is not supported");
        return Ok(());
    }
    let cur = crate::page::doc_url(cx);
    let same_doc = (target.is_empty() || target.eq_ignore_ascii_case("_self"))
        && url.fragment().is_some()
        && url.without_fragment().as_str() == cur.without_fragment().as_str();
    if same_doc {
        let old = cur.as_str().to_string();
        let new = url.as_str().to_string();
        // Volver al mismo fragmento no anade entrada (tampoco la anota el motor).
        history_entry(cx, rt, !replace && old != new, Value::NULL)?;
        cx.page.borrow_mut().url = url;
        cx.host().history_update(&new, replace);
        if old != new {
            let r = (old, new);
            crate::eventloop::queue_task(
                cx,
                Box::new(move |cx, rt| {
                    let (ev, d) = events::new_event(cx, rt, "HashChangeEvent", "hashchange", false, false)?;
                    events::with_event(cx, d, |e| {
                        e.trusted = true;
                        e.set_str("oldURL", Some(r.0.as_str().into()));
                        e.set_str("newURL", Some(r.1.as_str().into()));
                    });
                    let g = rt.global_object();
                    events::dispatch(cx, rt, Tgt::Window, g, ev, d)?;
                    Ok(())
                }),
            );
        }
        let _ = rt;
        return Ok(());
    }
    let user_gesture = cx.page.borrow().user_activation;
    cx.host().navigate(NavigationRequest {
        url: url.as_str().to_string(),
        method: "GET".into(),
        body: None,
        content_type: None,
        target: target.to_string(),
        user_gesture,
        replace,
    });
    Ok(())
}

pub(crate) fn loc_part(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, _| {
        let u = crate::page::doc_url(cx);
        let v = match which {
            "href" => u.as_str().to_string(),
            "origin" => u.origin().serialize(),
            "protocol" => u.protocol().to_string(),
            "host" => u.host_port(),
            "hostname" => u.hostname().to_string(),
            "port" => u.port_str(),
            "pathname" => u.pathname().to_string(),
            "search" => u.search().to_string(),
            _ => u.hash().to_string(),
        };
        sv(rt, &v)
    }
}
fn loc_set(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let v = arg_str(cx, rt, call, 0)?;
        let mut u = crate::page::doc_url(cx);
        if which == "href" {
            let Some(n) = crate::page::resolve(cx, &v) else {
                return Err(cx.type_error(rt, &format!("Failed to set the 'href' property on 'Location': '{v}' is not a valid URL.")));
            };
            navigate_to(cx, rt, n, false, "")?;
            return UNDEF;
        }
        match which {
            "protocol" => u.set_protocol(&v),
            "host" => u.set_host(&v),
            "hostname" => u.set_hostname(&v),
            "port" => u.set_port_str(&v),
            "pathname" => u.set_pathname(&v),
            "search" => u.set_search(&v),
            "hash" => {
                let h = if v.is_empty() || v.starts_with('#') { v.clone() } else { format!("#{v}") };
                u.set_hash(&h);
                if u.fragment().is_none() {
                    u.set_fragment(Some(""));
                }
            }
            _ => {}
        }
        navigate_to(cx, rt, u, false, "")?;
        UNDEF
    }
}

// ---- consola ----

fn format_args(cx: &Cx, rt: &mut Runtime, args: &[Value]) -> Res<String> {
    let inspect = cx.misc(rt, "inspect");
    let show = |rt: &mut Runtime, v: Value| -> Res<String> {
        if v.is_string() {
            return to_str(cx, rt, v);
        }
        let r = crate::bind::call(cx, rt, inspect, Value::UNDEFINED, &[v])?;
        to_str(cx, rt, r)
    };
    let mut out = String::new();
    let mut i = 0;
    if let Some(&first) = args.first()
        && first.is_string()
    {
        let fmt = to_str(cx, rt, first)?;
        i = 1;
        let mut chars = fmt.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '%'
                && let Some(&k) = chars.peek()
            {
                match k {
                    's' | 'd' | 'i' | 'f' | 'o' | 'O' | 'c' => {
                        chars.next();
                        if k == 'c' {
                            i += 1;
                            continue;
                        }
                        let Some(&v) = args.get(i) else {
                            out.push('%');
                            out.push(k);
                            continue;
                        };
                        i += 1;
                        let s = match k {
                            'd' | 'i' => {
                                let n = to_num(cx, rt, v)?;
                                fmt_num(n.trunc())
                            }
                            'f' => fmt_num(to_num(cx, rt, v)?),
                            's' if !v.is_object() => to_str(cx, rt, v)?,
                            _ => show(rt, v)?,
                        };
                        out.push_str(&s);
                        continue;
                    }
                    '%' => {
                        chars.next();
                        out.push('%');
                        continue;
                    }
                    _ => {}
                }
            }
            out.push(c);
        }
    }
    for &v in &args[i.min(args.len())..] {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&show(rt, v)?);
        if out.len() > 1 << 20 {
            out.truncate(1 << 20);
            break;
        }
    }
    Ok(out)
}
fn console_fn(level: ConsoleLevel) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let s = format_args(cx, rt, &call.args)?;
        let indent = "  ".repeat(cx.page.borrow().ev_group_depth() as usize);
        cx.console(level, &format!("{indent}{s}"));
        UNDEF
    }
}

impl crate::page::PageState {
    pub(crate) fn ev_group_depth(&self) -> u32 {
        self.console_group.min(32)
    }
}

// ---- base64 ----

const B64: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
pub(crate) fn base64_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for ch in bytes.chunks(3) {
        let b = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        out.push(B64[(n >> 18) as usize & 63] as char);
        out.push(B64[(n >> 12) as usize & 63] as char);
        out.push(if ch.len() > 1 { B64[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if ch.len() > 2 { B64[n as usize & 63] as char } else { '=' });
    }
    out
}
/// "forgiving-base64 decode".
pub(crate) fn base64_decode(s: &str) -> Option<Vec<u8>> {
    let mut data: Vec<u8> = s.bytes().filter(|b| !matches!(b, b'\t' | b'\n' | b'\x0c' | b'\r' | b' ')).collect();
    if data.len().is_multiple_of(4) {
        if data.ends_with(b"==") {
            data.truncate(data.len() - 2);
        } else if data.ends_with(b"=") {
            data.truncate(data.len() - 1);
        }
    }
    if data.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(data.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0;
    for b in data {
        let v = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        };
        buf = buf << 6 | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

// ---- crypto ----

fn get_random_values(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let v = call.arg(0);
    let f = cx.misc(rt, "intArrayKind");
    let ok = crate::bind::call(cx, rt, f, Value::UNDEFINED, &[v])?;
    if ok != Value::TRUE {
        return Err(dom_err(cx, rt, "TypeMismatchError", "The provided ArrayBufferView is of type which is not an integer array type."));
    }
    let len = rt.buffer_bytes(v).map_or(0, |b| b.len());
    if len > 65536 {
        return Err(dom_err(
            cx,
            rt,
            "QuotaExceededError",
            &format!("The ArrayBufferView's byte length ({len}) exceeds the number of bytes of entropy available via this API (65536)."),
        ));
    }
    let mut bytes = vec![0u8; len];
    cx.host().random_bytes(&mut bytes);
    let src = rt.array_buffer(&bytes).map_err(|e| cx.jerr(e))?;
    let copy = cx.misc(rt, "copyBytes");
    crate::bind::call(cx, rt, copy, Value::UNDEFINED, &[v, src])?;
    Ok(v)
}
fn random_uuid(cx: &Cx, rt: &mut Runtime, _call: &CallInfo) -> HostResult {
    let mut b = [0u8; 16];
    cx.host().random_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    let s = format!("{}-{}-{}-{}-{}", h[0..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..16].concat());
    sv(rt, &s)
}
// ---- matchMedia ----

#[doc(hidden)] // interno de rsm-webapi
pub struct MqlData {
    pub media: String,
    pub matches: bool,
}
fn mql_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Mql(_))).then_some(d)
}
fn match_media(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "matchMedia")?;
    let q = arg_str(cx, rt, call, 0)?;
    let media = normalize_media(&q);
    let matches = cx.host().media_matches(&media);
    let c = cx.c().get("MediaQueryList");
    let v = cx.new_obj(rt, c, ObjData::Mql(Box::new(MqlData { media, matches })))?;
    let d = cx.obj_data(rt, v).unwrap_or(0);
    let g = rt.global_object();
    let list = cx.slot_obj(rt, g, "mqls")?;
    let wr = cx.misc(rt, "weakRef");
    let r = crate::bind::call(cx, rt, wr, Value::UNDEFINED, &[v])?;
    define(cx, rt, list, &d.to_string(), r)?;
    Ok(v)
}
fn normalize_media(q: &str) -> String {
    let q = q.trim();
    if q.is_empty() {
        return String::new();
    }
    let l = rsm_css::MediaList::parse_str(q);
    let _ = l;
    q.split_whitespace().collect::<Vec<_>>().join(" ")
}
/// Reevalua las `MediaQueryList` vivas y dispara `change` donde cambien.
#[doc(hidden)] // interno de rsm-webapi
pub fn evaluate_media(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let list = cx.slot_obj(rt, g, "mqls")?;
    let keys = rt.own_property_names(list).map_err(|e| cx.jerr(e))?;
    let deref = cx.misc(rt, "weakDeref");
    for k in keys {
        let r = get(cx, rt, list, &k)?;
        let v = crate::bind::call(cx, rt, deref, Value::UNDEFINED, &[r])?;
        let Some(d) = mql_of(cx, rt, v) else {
            rt.delete_property(list, &k).map_err(|e| cx.jerr(e))?;
            continue;
        };
        let media = match cx.s.borrow().objs.get(d) {
            Some(ObjData::Mql(m)) => m.media.clone(),
            _ => continue,
        };
        let now = cx.host().media_matches(&media);
        let changed = match cx.s.borrow_mut().objs.get_mut(d) {
            Some(ObjData::Mql(m)) if m.matches != now => {
                m.matches = now;
                true
            }
            _ => false,
        };
        if changed {
            let (ev, ed) = events::new_event(cx, rt, "MediaQueryListEvent", "change", false, false)?;
            events::with_event(cx, ed, |e| {
                e.trusted = true;
                e.set_str("media", Some(media.as_str().into()));
                e.set_num("matches", if now { 1.0 } else { 0.0 });
            });
            let t = events::target_of(cx, rt, v)?;
            events::dispatch(cx, rt, t, v, ev, ed)?;
        }
    }
    Ok(())
}

// ---- performance ----

fn perf_entry(cx: &Cx, rt: &mut Runtime, class: &str, name: &str, ty: &str, start: f64, dur: f64, detail: Value) -> HostResult {
    let c = cx.c().get(class);
    let v = cx.new_obj(rt, c, ObjData::Plain)?;
    let n = rt.string(name)?;
    cx.slot_set(rt, v, "name", n)?;
    let t = rt.string(ty)?;
    cx.slot_set(rt, v, "entryType", t)?;
    cx.slot_set(rt, v, "startTime", Value::number(start))?;
    cx.slot_set(rt, v, "duration", Value::number(dur))?;
    cx.slot_set(rt, v, "detail", detail)?;
    Ok(v)
}
pub(crate) fn perf_entries(cx: &Cx, rt: &mut Runtime) -> Res<Value> {
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, "perfEntries")?;
    if v.is_object() {
        return Ok(v);
    }
    // La entrada de navegacion va siempre la primera.
    let nav = crate::extras::nav_entry(cx, rt)?;
    let a = array(rt, &[nav])?;
    cx.slot_set(rt, g, "perfEntries", a)?;
    Ok(a)
}
fn push_entry(cx: &Cx, rt: &mut Runtime, e: Value) -> Res<()> {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    if n >= 1 << 16 {
        return Ok(());
    }
    rt.define_property(list, &n.to_string(), e, true).map_err(|e| cx.jerr(e))?;
    crate::extras::perf_notify(cx, rt, e)
}
/// Atributos de `PerformanceTiming`.
const TIMING: &[&str] = &[
    "navigationStart",
    "unloadEventStart",
    "unloadEventEnd",
    "redirectStart",
    "redirectEnd",
    "fetchStart",
    "domainLookupStart",
    "domainLookupEnd",
    "connectStart",
    "connectEnd",
    "secureConnectionStart",
    "requestStart",
    "responseStart",
    "responseEnd",
    "domLoading",
    "domInteractive",
    "domContentLoadedEventStart",
    "domContentLoadedEventEnd",
    "domComplete",
    "loadEventStart",
    "loadEventEnd",
];

/// Un instante de `PerformanceTiming`, en ms desde el origen; 0 si no se conoce o no ha
/// llegado. De la red no se da nada: los scripts no la ven.
fn timing_value(cx: &Cx, name: &str) -> Option<f64> {
    if !TIMING.contains(&name) {
        return None;
    }
    Some(match name {
        "domInteractive" | "domContentLoadedEventStart" | "domContentLoadedEventEnd" => cx.ex.interactive.get(),
        "domComplete" | "loadEventStart" | "loadEventEnd" => cx.ex.complete.get(),
        _ => 0.0,
    })
}

/// Instantes de la peticion que, sin dato de la red, coinciden con el principio de la navegacion.
fn at_start(name: &str) -> bool {
    matches!(
        name,
        "navigationStart"
            | "fetchStart"
            | "domainLookupStart"
            | "domainLookupEnd"
            | "connectStart"
            | "connectEnd"
            | "requestStart"
            | "responseStart"
            | "responseEnd"
            | "domLoading"
    )
}

/// `performance.timing` y `performance.navigation`, en desuso pero aun muy consultados.
fn legacy_timing(cx: &Cx, rt: &mut Runtime) -> HostResult {
    let o = rt.object();
    let origin = coarse(cx.page.borrow().time_origin).floor();
    for k in TIMING {
        let v = timing_value(cx, k).unwrap_or(0.0);
        // Sin dato, los de la peticion coinciden con el principio y los demas son 0.
        let v = if v > 0.0 {
            origin + v.floor()
        } else if at_start(k) {
            origin
        } else {
            0.0
        };
        define(cx, rt, o, k, Value::number(v))?;
    }
    Ok(o)
}

fn find_mark(cx: &Cx, rt: &mut Runtime, name: &str) -> Res<Option<f64>> {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    for i in (0..n).rev() {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        if to_str(cx, rt, en)? == name && to_str(cx, rt, et)? == "mark" {
            return Ok(cx.slot_get(rt, e, "startTime")?.as_number());
        }
    }
    Ok(None)
}
fn filter_entries(cx: &Cx, rt: &mut Runtime, name: Option<&str>, ty: Option<&str>) -> HostResult {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut out = Vec::new();
    for i in 0..n {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        if name.is_some_and(|x| to_str(cx, rt, en).is_ok_and(|y| y != x)) {
            continue;
        }
        if ty.is_some_and(|x| to_str(cx, rt, et).is_ok_and(|y| y != x)) {
            continue;
        }
        out.push(e);
    }
    array(rt, &out)
}
fn clear_entries(cx: &Cx, rt: &mut Runtime, ty: &str, name: Option<String>) -> HostResult {
    let list = perf_entries(cx, rt)?;
    let n = get(cx, rt, list, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut keep = Vec::new();
    for i in 0..n {
        let e = rt.get_index(list, i).map_err(|e| cx.jerr(e))?;
        let en = cx.slot_get(rt, e, "name")?;
        let et = cx.slot_get(rt, e, "entryType")?;
        let matches = to_str(cx, rt, et)? == ty && name.as_deref().is_none_or(|x| to_str(cx, rt, en).is_ok_and(|y| y == x));
        if !matches {
            keep.push(e);
        }
    }
    let a = array(rt, &keep)?;
    let g = rt.global_object();
    cx.slot_set(rt, g, "perfEntries", a)?;
    UNDEF
}

fn entry_get(k: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| cx.slot_get(rt, call.this, k)
}

/// Pantalla, area de trabajo y ventana en px CSS (pixeles fisicos entre `devicePixelRatio`, como
/// Chrome). Sin datos del integrador: una pantalla del viewport redondeado hacia arriba a
/// multiplos de 100 y una ventana del tamano del viewport.
struct Geometry {
    screen: crate::host::Rect,
    avail: crate::host::Rect,
    window: crate::host::Rect,
}

fn geometry(cx: &Cx) -> Geometry {
    use crate::host::Rect;
    let vp = cx.host().viewport();
    let info = cx.host().screen_info();
    let dpr = if vp.device_pixel_ratio.is_finite() && vp.device_pixel_ratio > 0.0 { vp.device_pixel_ratio } else { 1.0 };
    let css =
        |r: Rect| Rect { x: (r.x / dpr).round(), y: (r.y / dpr).round(), width: (r.width / dpr).round().max(0.0), height: (r.height / dpr).round().max(0.0) };
    match info {
        Some(s) => Geometry { screen: css(s.screen), avail: css(s.avail), window: css(s.window) },
        None => {
            let r = |v: f64| ((v.max(1.0) / 100.0).ceil() * 100.0).min(7680.0);
            let screen = Rect { x: 0.0, y: 0.0, width: r(vp.width), height: r(vp.height) };
            Geometry { screen, avail: screen, window: Rect { x: 0.0, y: 0.0, width: vp.width.floor(), height: vp.height.floor() } }
        }
    }
}

fn screen_size(cx: &Cx) -> (f64, f64) {
    let s = geometry(cx).screen;
    (s.width, s.height)
}
pub(crate) fn rounded_dpr(v: f64) -> f64 {
    const STEPS: &[f64] = &[1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0];
    let v = if v.is_finite() && v > 0.0 { v } else { 1.0 };
    STEPS.iter().copied().min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs())).unwrap_or(1.0)
}

/// Lo que `Navigator` y `WorkerNavigator` tienen en comun: los mismos valores genericos.
pub(crate) fn navigator_common(c: Cls) -> Cls {
    c.getter("userAgent", |_, rt, _| sv(rt, user_agent()))
        .getter("appVersion", |_, rt, _| {
            let ua = user_agent();
            sv(rt, ua.strip_prefix("Mozilla/").unwrap_or(ua))
        })
        .getter("appName", |_, rt, _| sv(rt, "Netscape"))
        .getter("appCodeName", |_, rt, _| sv(rt, "Mozilla"))
        .getter("product", |_, rt, _| sv(rt, "Gecko"))
        .getter("productSub", |_, rt, _| sv(rt, "20030107"))
        .getter("vendor", |_, rt, _| sv(rt, ""))
        .getter("vendorSub", |_, rt, _| sv(rt, ""))
        .getter("platform", |_, rt, _| sv(rt, "Win32"))
        .getter("language", move |cx, rt, _| {
            let l = cx.page.borrow().languages.clone();
            sv(rt, l.first().map_or("en-US", |s| s.as_str()))
        })
        .getter("languages", |cx, rt, _| {
            let l = cx.page.borrow().languages.clone();
            let v: Vec<Value> = l.iter().map(|s| rt.string(s)).collect::<Result<_, _>>()?;
            let a = array(rt, &v)?;
            let f = cx.misc(rt, "freeze");
            crate::bind::call(cx, rt, f, Value::UNDEFINED, &[a])
        })
        .getter("onLine", |_, _, _| boolean(true))
        .getter("hardwareConcurrency", |_, _, _| num(HARDWARE_CONCURRENCY as f64))
        .getter("deviceMemory", |_, _, _| num(approximated_device_memory(PHYSICAL_MEMORY_MB.load(std::sync::atomic::Ordering::Relaxed))))
        .getter("userAgentData", win_obj("NavigatorUAData", "userAgentData"))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut loc = Cls::new(cx, "Location");
    for p in ["href", "protocol", "host", "hostname", "port", "pathname", "search", "hash"] {
        loc = loc.accessor(p, loc_part(p), loc_set(p));
    }
    loc.getter("origin", loc_part("origin"))
        .method("toString", 0, loc_part("href"))
        .method("assign", 1, |cx, rt, call| {
            let v = arg_str(cx, rt, call, 0)?;
            let Some(u) = crate::page::resolve(cx, &v) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("'{v}' is not a valid URL."))) };
            navigate_to(cx, rt, u, false, "")?;
            UNDEF
        })
        .method("replace", 1, |cx, rt, call| {
            let v = arg_str(cx, rt, call, 0)?;
            let Some(u) = crate::page::resolve(cx, &v) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("'{v}' is not a valid URL."))) };
            navigate_to(cx, rt, u, true, "")?;
            UNDEF
        })
        .method("reload", 0, |cx, _, _| {
            cx.host().reload();
            UNDEF
        })
        .obj(rt, reg);
    Cls::new(cx, "History")
        .getter("length", |cx, _, _| num(cx.host().history_length() as f64))
        .getter("state", |cx, rt, _| {
            let g = rt.global_object();
            let v = cx.slot_get(rt, g, "historyState")?;
            Ok(if v.is_undefined() { Value::NULL } else { v })
        })
        .accessor(
            "scrollRestoration",
            |cx, rt, _| {
                let m = cx.page.borrow().scroll_restoration_manual;
                sv(rt, if m { "manual" } else { "auto" })
            },
            |cx, rt, call| {
                let v = arg_str(cx, rt, call, 0)?;
                if v == "manual" || v == "auto" {
                    cx.page.borrow_mut().scroll_restoration_manual = v == "manual";
                }
                UNDEF
            },
        )
        .method("pushState", 2, |cx, rt, call| history_state(cx, rt, call, false))
        .method("replaceState", 2, |cx, rt, call| history_state(cx, rt, call, true))
        .method("go", 0, |cx, rt, call| {
            let d = to_i32(cx, rt, call.arg(0))?;
            if d == 0 {
                cx.host().reload();
            } else {
                cx.host().history_go(d);
            }
            UNDEF
        })
        .method("back", 0, |cx, _, _| {
            cx.host().history_go(-1);
            UNDEF
        })
        .method("forward", 0, |cx, _, _| {
            cx.host().history_go(1);
            UNDEF
        })
        .obj(rt, reg);
    navigator_common(Cls::new(cx, "Navigator"))
        .getter("cookieEnabled", |cx, _, _| boolean(crate::page::cookie_allowed(cx)))
        .getter("maxTouchPoints", |_, _, _| num(0.0))
        .getter("webdriver", |_, _, _| boolean(false))
        .getter("pdfViewerEnabled", |_, _, _| boolean(false))
        .getter("doNotTrack", |_, _, _| Ok(Value::NULL))
        .getter("plugins", |cx, rt, _| plain(cx, rt, "PluginArray", "plugins"))
        .getter("mimeTypes", |cx, rt, _| plain(cx, rt, "MimeTypeArray", "mimeTypes"))
        .method("javaEnabled", 0, |_, _, _| boolean(false))
        .obj(rt, reg);
    for name in ["PluginArray", "MimeTypeArray"] {
        let c = Cls::new(cx, name)
            .getter("length", |_, _, _| num(0.0))
            .method("item", 1, |_, _, _| Ok(Value::NULL))
            .method("namedItem", 1, |_, _, _| Ok(Value::NULL));
        let c = if name == "PluginArray" { c.method("refresh", 0, |_, _, _| UNDEF) } else { c };
        c.obj(rt, reg);
    }
    Cls::new(cx, "Screen")
        .getter("width", |cx, _, _| num(screen_size(cx).0))
        .getter("height", |cx, _, _| num(screen_size(cx).1))
        .getter("availWidth", |cx, _, _| num(geometry(cx).avail.width))
        .getter("availHeight", |cx, _, _| num(geometry(cx).avail.height))
        .getter("availLeft", |cx, _, _| num(geometry(cx).avail.x))
        .getter("availTop", |cx, _, _| num(geometry(cx).avail.y))
        .getter("colorDepth", |_, _, _| num(24.0))
        .getter("pixelDepth", |_, _, _| num(24.0))
        .getter("orientation", win_obj("ScreenOrientation", "screenOrientation"))
        .obj(rt, reg);
    // Orientacion de una pantalla de escritorio: la del viewport redondeado, sin giro ni bloqueo.
    let orientation = Cls::new(cx, "ScreenOrientation")
        .parent(reg.get("EventTarget"))
        .getter("type", |cx, rt, _| {
            let (w, h) = screen_size(cx);
            sv(rt, if w >= h { "landscape-primary" } else { "portrait-primary" })
        })
        .getter("angle", |_, _, _| num(0.0))
        .method("lock", 1, |cx, rt, _| {
            let p = rt.create_promise();
            let e = dom_err(cx, rt, "NotSupportedError", "screen.orientation.lock() is not available on this device.");
            rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            Ok(p)
        })
        .method("unlock", 0, |_, _, _| UNDEF);
    events::handler_props(orientation, &["change"]).obj(rt, reg);
    let mql = Cls::new(cx, "MediaQueryList")
        .parent(reg.get("EventTarget"))
        .getter("media", |cx, rt, call| {
            let d = mql_of(cx, rt, call.this);
            let m = d.and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::Mql(m)) => Some(m.media.clone()),
                _ => None,
            });
            sv(rt, &m.unwrap_or_default())
        })
        .getter("matches", |cx, rt, call| {
            let d = mql_of(cx, rt, call.this);
            let m = d.and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::Mql(m)) => Some(m.matches),
                _ => None,
            });
            boolean(m.unwrap_or(false))
        })
        .method("addListener", 1, |cx, rt, call| {
            let key = crate::cx::unpack(cx.obj_data(rt, call.this).unwrap_or(0));
            let _ = key;
            let d = cx.obj_data(rt, call.this).unwrap_or(0);
            events::add_listener(
                cx,
                rt,
                call.this,
                d,
                "change",
                call.arg(0),
                events::AddOptions { capture: false, once: false, passive: None, signal: Value::UNDEFINED },
            )?;
            UNDEF
        })
        .method("removeListener", 1, |cx, rt, call| {
            let f = crate::bind::get(cx, rt, call.this, "removeEventListener")?;
            let t = rt.string("change")?;
            crate::bind::call(cx, rt, f, call.this, &[t, call.arg(0)])?;
            UNDEF
        });
    events::handler_props(mql, &["change"]).obj(rt, reg);
    let entry = Cls::new(cx, "PerformanceEntry")
        .getter("name", entry_get("name"))
        .getter("entryType", entry_get("entryType"))
        .getter("startTime", entry_get("startTime"))
        .getter("duration", entry_get("duration"))
        .method("toJSON", 0, |cx, rt, call| {
            let o = rt.object();
            for k in ["name", "entryType", "startTime", "duration"] {
                let v = cx.slot_get(rt, call.this, k)?;
                define(cx, rt, o, k, v)?;
            }
            Ok(o)
        })
        .obj(rt, reg);
    Cls::new(cx, "PerformanceMark").parent(entry).getter("detail", entry_get("detail")).obj(rt, reg);
    Cls::new(cx, "PerformanceMeasure").parent(entry).getter("detail", entry_get("detail")).obj(rt, reg);
    let pn = Cls::new(cx, "PerformanceNavigation").getter("type", |_, _, _| num(0.0)).getter("redirectCount", |_, _, _| num(0.0)).obj(rt, reg);
    crate::classes::constants(rt, pn, &[("TYPE_NAVIGATE", 0), ("TYPE_RELOAD", 1), ("TYPE_BACK_FORWARD", 2), ("TYPE_RESERVED", 255)])?;
    let perf = Cls::new(cx, "Performance")
        .parent(reg.get("EventTarget"))
        .method("now", 0, |cx, _, _| num(coarse_now(cx)))
        .getter("timeOrigin", |cx, _, _| num(coarse(cx.page.borrow().time_origin)))
        .getter("timing", |cx, rt, _| legacy_timing(cx, rt))
        .getter("navigation", |cx, rt, _| {
            let c = cx.c().get("PerformanceNavigation");
            cx.new_obj(rt, c, ObjData::Plain)
        })
        .method("mark", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "mark")?;
            let name = arg_str(cx, rt, call, 0)?;
            let start = dict_num(cx, rt, call.arg(1), "startTime")?.unwrap_or_else(|| coarse_now(cx));
            if start < 0.0 {
                return Err(cx.type_error(rt, "'startTime' cannot be negative."));
            }
            let detail = dict_get(cx, rt, call.arg(1), "detail")?;
            let detail = if detail.is_undefined() { Value::NULL } else { crate::eventloop::structured_clone(cx, rt, detail, Value::UNDEFINED)? };
            let e = perf_entry(cx, rt, "PerformanceMark", &name, "mark", start, 0.0, detail)?;
            push_entry(cx, rt, e)?;
            Ok(e)
        })
        .method("measure", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "measure")?;
            let name = arg_str(cx, rt, call, 0)?;
            let now = coarse_now(cx);
            let resolve = |cx: &Cx, rt: &mut Runtime, v: Value| -> Res<Option<f64>> {
                if v.is_undefined() {
                    return Ok(None);
                }
                if let Some(n) = v.as_number() {
                    return Ok(Some(n));
                }
                let s = to_str(cx, rt, v)?;
                // Los instantes de `performance.timing` valen como marcas, salvo los que no
                // han llegado.
                if let Some(t) = timing_value(cx, &s) {
                    if t == 0.0 && !at_start(&s) {
                        return Err(dom_err(
                            cx,
                            rt,
                            "InvalidAccessError",
                            &format!("'{s}' is empty: either the event hasn't happened yet, or it would provide cross-origin timing information."),
                        ));
                    }
                    return Ok(Some(t));
                }
                match find_mark(cx, rt, &s)? {
                    Some(t) => Ok(Some(t)),
                    None => Err(dom_err(cx, rt, "SyntaxError", &format!("The mark '{s}' does not exist."))),
                }
            };
            let (start, end, detail) = if call.arg(1).is_object() {
                let s = dict_get(cx, rt, call.arg(1), "start")?;
                let e = dict_get(cx, rt, call.arg(1), "end")?;
                let det = dict_get(cx, rt, call.arg(1), "detail")?;
                (resolve(cx, rt, s)?, resolve(cx, rt, e)?, det)
            } else {
                (resolve(cx, rt, call.arg(1))?, resolve(cx, rt, call.arg(2))?, Value::NULL)
            };
            let start = start.unwrap_or(0.0);
            let end = end.unwrap_or(now);
            let detail = if detail.is_nullish() { Value::NULL } else { crate::eventloop::structured_clone(cx, rt, detail, Value::UNDEFINED)? };
            let e = perf_entry(cx, rt, "PerformanceMeasure", &name, "measure", start, end - start, detail)?;
            push_entry(cx, rt, e)?;
            Ok(e)
        })
        .method("getEntries", 0, |cx, rt, _| filter_entries(cx, rt, None, None))
        .method("getEntriesByName", 1, |cx, rt, call| {
            let n = arg_str(cx, rt, call, 0)?;
            let t = opt_str(cx, rt, call.arg(1))?;
            filter_entries(cx, rt, Some(&n), t.as_deref())
        })
        .method("getEntriesByType", 1, |cx, rt, call| {
            let t = arg_str(cx, rt, call, 0)?;
            filter_entries(cx, rt, None, Some(&t))
        })
        .method("clearMarks", 0, |cx, rt, call| {
            let n = opt_str(cx, rt, call.arg(0))?;
            clear_entries(cx, rt, "mark", n)
        })
        .method("clearMeasures", 0, |cx, rt, call| {
            let n = opt_str(cx, rt, call.arg(0))?;
            clear_entries(cx, rt, "measure", n)
        })
        .method("toJSON", 0, |cx, rt, _| {
            let o = rt.object();
            let t = Value::number(coarse(cx.page.borrow().time_origin));
            define(cx, rt, o, "timeOrigin", t)?;
            Ok(o)
        });
    perf.obj(rt, reg);
    let mut con = Cls::new(cx, "Console");
    for (name, level) in [
        ("log", ConsoleLevel::Log),
        ("info", ConsoleLevel::Info),
        ("warn", ConsoleLevel::Warn),
        ("error", ConsoleLevel::Error),
        ("debug", ConsoleLevel::Debug),
        ("trace", ConsoleLevel::Debug),
        ("dir", ConsoleLevel::Log),
        ("dirxml", ConsoleLevel::Log),
        ("table", ConsoleLevel::Log),
    ] {
        con = con.method(name, 0, console_fn(level));
    }
    con = con
        .method("assert", 0, |cx, rt, call| {
            if !to_bool(rt, call.arg(0)) {
                let s = format_args(cx, rt, &call.args[call.args.len().min(1)..])?;
                cx.console(ConsoleLevel::Error, &format!("Assertion failed{}{s}", if s.is_empty() { "" } else { ": " }));
            }
            UNDEF
        })
        .method("count", 0, |cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "default".into());
            let n = {
                let mut p = cx.page.borrow_mut();
                let c = p.console_counts.entry(label.clone()).or_insert(0);
                *c += 1;
                *c
            };
            cx.console(ConsoleLevel::Info, &format!("{label}: {n}"));
            UNDEF
        })
        .method("countReset", 0, |cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "default".into());
            cx.page.borrow_mut().console_counts.remove(&label);
            UNDEF
        })
        .method("group", 0, |cx, rt, call| {
            let s = format_args(cx, rt, &call.args)?;
            if !s.is_empty() {
                cx.console(ConsoleLevel::Log, &s);
            }
            cx.page.borrow_mut().console_group += 1;
            UNDEF
        })
        .method("groupCollapsed", 0, |cx, rt, call| {
            let s = format_args(cx, rt, &call.args)?;
            if !s.is_empty() {
                cx.console(ConsoleLevel::Log, &s);
            }
            cx.page.borrow_mut().console_group += 1;
            UNDEF
        })
        .method("groupEnd", 0, |cx, _, _| {
            let mut p = cx.page.borrow_mut();
            p.console_group = p.console_group.saturating_sub(1);
            UNDEF
        })
        .method("time", 0, |cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "default".into());
            let now = cx.now();
            cx.page.borrow_mut().console_timers.insert(label, now);
            UNDEF
        })
        .method("timeLog", 0, |cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "default".into());
            let start = cx.page.borrow().console_timers.get(&label).copied();
            if let Some(s) = start {
                let d = coarse(cx.now() - s);
                cx.console(ConsoleLevel::Info, &format!("{label}: {} ms", fmt_num(d)));
            }
            UNDEF
        })
        .method("timeEnd", 0, |cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "default".into());
            let start = cx.page.borrow_mut().console_timers.remove(&label);
            if let Some(s) = start {
                let d = coarse(cx.now() - s);
                cx.console(ConsoleLevel::Info, &format!("{label}: {} ms - timer ended", fmt_num(d)));
            }
            UNDEF
        })
        .method("clear", 0, |_, _, _| UNDEF);
    con.obj(rt, reg);
    (crate::areas::areas().crypto_register)(cx, rt, reg)?;
    (crate::areas::areas().uadata_register)(cx, rt, reg)?;
    Cls::new(cx, "Crypto")
        .method("getRandomValues", 1, get_random_values)
        .method("randomUUID", 0, random_uuid)
        .getter("subtle", |cx, rt, _| {
            if !crate::page::secure_context(cx) {
                return Ok(Value::UNDEFINED);
            }
            plain(cx, rt, "SubtleCrypto", "subtle")
        })
        .obj(rt, reg);
    register_window(cx, rt, reg)
}

/// Entradas del historial de un documento cuyo estado se recuerda.
const MAX_HISTORY_STATES: u32 = 256;

/// Pone el estado de la entrada actual o, con `push`, de una nueva tras ella (las que la
/// seguian dejan de existir).
pub(crate) fn history_entry(cx: &Cx, rt: &mut Runtime, push: bool, state: Value) -> Res<()> {
    let g = rt.global_object();
    let (pos, old_len) = {
        let mut p = cx.page.borrow_mut();
        let old = p.history_len;
        if push {
            p.history_pos = p.history_pos.saturating_add(1);
            p.history_len = p.history_pos + 1;
        }
        (p.history_pos, old)
    };
    for i in pos + 1..old_len.min(MAX_HISTORY_STATES) {
        cx.slot_set(rt, g, &format!("historyState#{i}"), Value::UNDEFINED)?;
    }
    cx.slot_set(rt, g, "historyState", state)?;
    if pos < MAX_HISTORY_STATES {
        cx.slot_set(rt, g, &format!("historyState#{pos}"), state)?;
    }
    Ok(())
}

fn history_state(cx: &Cx, rt: &mut Runtime, call: &CallInfo, replace: bool) -> HostResult {
    need(cx, rt, call, 2, if replace { "replaceState" } else { "pushState" })?;
    let state = crate::eventloop::structured_clone(cx, rt, call.arg(0), Value::UNDEFINED)?;
    let cur = crate::page::doc_url(cx);
    let url = match opt_str(cx, rt, call.arg(2))?.filter(|_| !call.arg(2).is_null()) {
        Some(s) => match crate::page::resolve(cx, &s) {
            Some(u) => u,
            None => return Err(dom_err(cx, rt, "SecurityError", "The URL is invalid.")),
        },
        None => cur.clone(),
    };
    let same = url.origin().same_origin(&cur.origin()) && url.username() == cur.username() && url.password() == cur.password();
    if !same || (url.path() != cur.path() && cur.scheme() == "file") {
        return Err(dom_err(cx, rt, "SecurityError", "A history state object with URL cannot be created in a document with a different origin."));
    }
    // Con la misma URL el motor no anota otra entrada: se trata como un reemplazo.
    history_entry(cx, rt, !replace && url != cur, state)?;
    let s = url.as_str().to_string();
    cx.page.borrow_mut().url = url;
    cx.host().history_update(&s, replace);
    UNDEF
}

fn dialog(kind: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let msg = if call.args.is_empty() { String::new() } else { arg_str(cx, rt, call, 0)? };
        match kind {
            0 => {
                cx.host().alert(&msg);
                UNDEF
            }
            1 => boolean(cx.host().confirm(&msg)),
            _ => {
                let def = opt_str(cx, rt, call.arg(1))?.unwrap_or_default();
                let r = cx.host().prompt(&msg, &def);
                match r {
                    Some(s) => sv(rt, &s),
                    None => Ok(Value::NULL),
                }
            }
        }
    }
}

pub(crate) fn win_obj(class: &'static str, key: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, _| plain(cx, rt, class, key)
}

pub(crate) fn btoa(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "btoa")?;
    let s = rt.value_to_utf16(call.arg(0)).map_err(|e| cx.jerr(e))?;
    if s.iter().any(|&c| c > 0xFF) {
        return Err(dom_err(cx, rt, "InvalidCharacterError", "The string to be encoded contains characters outside of the Latin1 range."));
    }
    let bytes: Vec<u8> = s.iter().map(|&c| c as u8).collect();
    sv(rt, &base64_encode(&bytes))
}
pub(crate) fn atob(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "atob")?;
    let s = arg_str(cx, rt, call, 0)?;
    match base64_decode(&s) {
        Some(b) => {
            let u: Vec<u16> = b.iter().map(|&x| x as u16).collect();
            Ok(rt.string_utf16(&u)?)
        }
        None => Err(dom_err(cx, rt, "InvalidCharacterError", "The string to be decoded is not correctly encoded.")),
    }
}

fn register_window(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let w = Cls::new(cx, "Window")
        .parent(reg.get("EventTarget"))
        .getter("window", |_, rt, _| Ok(rt.global_object()))
        .getter("self", |_, rt, _| Ok(rt.global_object()))
        .getter("frames", |_, rt, _| Ok(rt.global_object()))
        .getter("top", |cx, rt, _| crate::frames::top(cx, rt))
        .getter("parent", |cx, rt, _| crate::frames::parent(cx, rt))
        .getter("opener", |_, _, _| Ok(Value::NULL))
        .getter("frameElement", |cx, rt, _| crate::blank::frame_element(cx, rt))
        .getter("length", |cx, _, _| num(f64::from(crate::frames::frame_count(cx))))
        .getter("closed", |_, _, _| boolean(false))
        .accessor(
            "name",
            |cx, rt, _| {
                let n = cx.page.borrow().window_name.clone();
                sv(rt, &n)
            },
            |cx, rt, call| {
                let v = arg_str(cx, rt, call, 0)?;
                cx.page.borrow_mut().window_name = v;
                UNDEF
            },
        )
        .getter("document", |cx, rt, _| {
            let r = cx.doc().root();
            cx.wrap(rt, r)
        })
        .getter("location", win_obj("Location", "location"))
        .getter("history", win_obj("History", "history"))
        .getter("navigator", win_obj("Navigator", "navigator"))
        .getter("clientInformation", win_obj("Navigator", "navigator"))
        .getter("screen", win_obj("Screen", "screen"))
        .getter("performance", win_obj("Performance", "performance"))
        .getter("crypto", win_obj("Crypto", "crypto"))
        .getter("console", win_obj("Console", "console"))
        .getter("isSecureContext", |cx, _, _| boolean(crate::page::secure_context(cx)))
        .getter("crossOriginIsolated", |_, _, _| boolean(false))
        .getter("origin", |cx, rt, _| {
            let o = cx.page.borrow().origin().serialize();
            sv(rt, &o)
        })
        .getter("innerWidth", |cx, _, _| num(cx.host().viewport().width.floor()))
        .getter("innerHeight", |cx, _, _| num(cx.host().viewport().height.floor()))
        .getter("outerWidth", |cx, _, _| num(geometry(cx).window.width))
        .getter("outerHeight", |cx, _, _| num(geometry(cx).window.height))
        .getter("devicePixelRatio", |cx, _, _| num(rounded_dpr(cx.host().viewport().device_pixel_ratio)))
        .getter("screenX", |cx, _, _| num(geometry(cx).window.x))
        .getter("screenY", |cx, _, _| num(geometry(cx).window.y))
        .getter("screenLeft", |cx, _, _| num(geometry(cx).window.x))
        .getter("screenTop", |cx, _, _| num(geometry(cx).window.y))
        .getter("scrollX", |cx, _, _| num(cx.host().viewport().scroll_x))
        .getter("scrollY", |cx, _, _| num(cx.host().viewport().scroll_y))
        .getter("pageXOffset", |cx, _, _| num(cx.host().viewport().scroll_x))
        .getter("pageYOffset", |cx, _, _| num(cx.host().viewport().scroll_y))
        .method("scroll", 0, |cx, rt, call| crate::geometry::window_scroll(cx, rt, call, false))
        .method("scrollTo", 0, |cx, rt, call| crate::geometry::window_scroll(cx, rt, call, false))
        .method("scrollBy", 0, |cx, rt, call| crate::geometry::window_scroll(cx, rt, call, true))
        .method("alert", 0, dialog(0))
        .method("confirm", 0, dialog(1))
        .method("prompt", 0, dialog(2))
        .method("matchMedia", 1, match_media)
        .method("getSelection", 0, crate::range::get_selection)
        .method("getComputedStyle", 1, crate::cssom::get_computed_style)
        .method("focus", 0, |_, _, _| UNDEF)
        .method("blur", 0, |_, _, _| UNDEF)
        .method("close", 0, |_, _, _| UNDEF)
        .method("stop", 0, |_, _, _| UNDEF)
        .method("open", 0, |cx, rt, call| {
            let url = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
            let target = opt_str(cx, rt, call.arg(1))?.filter(|s| !s.is_empty()).unwrap_or_else(|| "_blank".into());
            let u = if url.is_empty() { Url::parse("about:blank").ok() } else { crate::page::resolve(cx, &url) };
            let Some(u) = u else { return Err(dom_err(cx, rt, "SyntaxError", &format!("Unable to open a window with invalid URL '{url}'."))) };
            navigate_to(cx, rt, u, false, &target)?;
            // Sin acceso a la otra ventana (como con `noopener`).
            Ok(Value::NULL)
        })
        .method("reportError", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "reportError")?;
            crate::events::report_exception(cx, rt, call.arg(0))?;
            UNDEF
        })
        .method("btoa", 1, btoa)
        .method("atob", 1, atob)
        .getter("localStorage", |cx, rt, _| crate::data::storage(cx, rt, crate::host::StorageKind::Local))
        .getter("sessionStorage", |cx, rt, _| crate::data::storage(cx, rt, crate::host::StorageKind::Session));
    let w = events::handler_props(w, events::GLOBAL_HANDLERS);
    let w = events::handler_props(w, events::WINDOW_HANDLERS);
    w.plain(rt, reg);
    // `window.chrome` como en Chrome fuera de las extensiones, pero vacio: ni `runtime`, ni
    // `loadTimes`, ni `csi`, ni `app`. Algunas paginas lo miran para creerse el agente de usuario.
    if window_chrome() {
        let g = rt.global_object();
        let o = rt.object();
        rt.define_property(g, "chrome", o, true).map_err(|e| cx.jerr(e))?;
    }
    let _ = ValueType::Undefined;
    Ok(())
}
