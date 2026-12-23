//! `Window` y sus objetos: `location`, `history`, `navigator`, `screen`,
//! `matchMedia`, `performance`, `console`, dialogos, `btoa`/`atob` y `crypto`.
//!
//! Antihuellas: `navigator` da valores genericos; no se enumeran fuentes ni hardware, y los
//! plugins son solo la lista fija del visor de PDF que define HTML
//! real. `screen` y la ventana (`outerWidth`, `screenX`...) son los reales que da el integrador,
//! como en Chrome, para que no contradigan al viewport; sin ellos, los del viewport.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::events;
use crate::exc::dom_err;
use crate::history::{self, Announce, Commit, NavKind, Outcome};
use crate::host::{ConsoleLevel, NavigationRequest};
use crate::limits::{ISOLATED_TIMER_RESOLUTION_MS, TIMER_RESOLUTION_MS};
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
    // Sin su area, `navigator.permissions` no existe.
    if !rt.has_property(g, "Permissions").map_err(|e| cx.jerr(e))? {
        gone.push("permissions");
    }
    // Solo en contextos seguros y si el integrador ofrece claves de acceso.
    if !rt.has_property(g, "CredentialsContainer").map_err(|e| cx.jerr(e))? {
        gone.push("credentials");
    }
    // Lo registra el area de medios: sin ella, no existe.
    if !rt.has_property(g, "MediaCapabilities").map_err(|e| cx.jerr(e))? {
        gone.push("mediaCapabilities");
    }
    if !rt.has_property(g, "MediaSession").map_err(|e| cx.jerr(e))? {
        gone.push("mediaSession");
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

/// Reduce la resolucion de un instante (ms) a [`TIMER_RESOLUTION_MS`], con salto aleatorio
/// ([`clamp_time`]).
pub fn coarse(ms: f64) -> f64 {
    clamp_time(ms, TIMER_RESOLUTION_MS)
}

/// El instante actual con la resolucion del documento: la de un contexto aislado si lo es.
pub fn coarse_now(cx: &Cx) -> f64 {
    let res = if cx.page.borrow().cross_origin_isolated { ISOLATED_TIMER_RESOLUTION_MS } else { TIMER_RESOLUTION_MS };
    clamp_time(cx.now(), res)
}

/// Resolucion `res` con salto aleatorio, como Chrome: dentro de cada intervalo de `res` el valor
/// pasa al siguiente multiplo en un punto secreto, distinto en cada intervalo y fijo en todo el
/// proceso. Sin el, un script que espera al cambio de valor sabe que esta justo en el borde y mide
/// con mas precision que `res`; con el, no sabe donde esta el borde. El valor sigue siendo
/// monotono: dentro de un intervalo solo sube y nunca pasa del inicio del siguiente.
pub fn clamp_time(ms: f64, res: f64) -> f64 {
    if !ms.is_finite() {
        return ms;
    }
    let k = (ms / res).floor();
    let at = ms / res - k;
    if at >= threshold(k, res) { (k + 1.0) * res } else { k * res }
}

/// Punto de salto (fraccion en [0, 1)) del intervalo `k`.
fn threshold(k: f64, res: f64) -> f64 {
    use std::hash::BuildHasher;
    static KEY: std::sync::OnceLock<std::collections::hash_map::RandomState> = std::sync::OnceLock::new();
    let h = KEY.get_or_init(std::collections::hash_map::RandomState::new).hash_one((k.to_bits(), res.to_bits()));
    (h >> 11) as f64 / (1u64 << 53) as f64
}
/// Numero como lo escribe JS (`ToString`) para los casos habituales.
#[doc(hidden)] // interno de rsm-webapi
pub fn fmt_num(v: f64) -> String {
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
    navigate_from(cx, rt, url, replace, target, None)
}

/// [`navigate_to`] pedida por `source`, un enlace.
pub(crate) fn navigate_from(cx: &Cx, rt: &mut Runtime, url: Url, replace: bool, target: &str, source: Option<rsm_dom::NodeId>) -> Res<()> {
    if url.scheme() == "javascript" {
        // Las URL javascript: no se ejecutan desde navegaciones.
        cx.console(ConsoleLevel::Warn, "javascript: URL navigation is not supported");
        return Ok(());
    }
    let cur = crate::page::doc_url(cx);
    let own = target.is_empty() || target.eq_ignore_ascii_case("_self");
    let same_doc = own && url.fragment().is_some() && url.without_fragment().as_str() == cur.without_fragment().as_str();
    if same_doc {
        return fragment(cx, rt, url, replace, false, source);
    }
    if own {
        let kind = if replace || url == cur { NavKind::Replace } else { NavKind::Push };
        let mut a = Announce::new(kind, url.as_str());
        a.can_intercept = history::rewritable(&cur, &url);
        a.source = source;
        match history::announce(cx, rt, &a)? {
            Outcome::Cancel => return Ok(()),
            Outcome::Proceed => {}
            Outcome::Intercept => return intercepted(cx, rt, kind, url),
        }
    }
    let user_gesture = crate::page::transient_activation(cx);
    cx.host().navigate(NavigationRequest {
        url: url.as_str().to_string(),
        method: "GET".into(),
        body: None,
        content_type: None,
        target: target.to_string(),
        user_gesture,
        replace,
        form: false,
        source,
    });
    Ok(())
}

/// Una navegacion a un fragmento del propio documento: `history.state` pasa a `null` y el
/// estado de la Navigation API se conserva.
pub fn fragment(cx: &Cx, rt: &mut Runtime, url: Url, replace: bool, user: bool, source: Option<rsm_dom::NodeId>) -> Res<()> {
    history::ensure(cx);
    let cur = crate::page::doc_url(cx);
    let state = cx.page.borrow().history.current().entry.state.clone();
    // Volver al mismo fragmento no anade entrada (tampoco la anota el motor).
    let kind = if replace || url == cur { NavKind::Replace } else { NavKind::Push };
    let mut a = Announce::new(kind, url.as_str());
    a.same_document = true;
    a.hash_change = url.fragment() != cur.fragment();
    a.user_initiated = user;
    a.can_intercept = history::rewritable(&cur, &url);
    a.source = source;
    a.state = &state;
    match history::announce(cx, rt, &a)? {
        Outcome::Cancel => return Ok(()),
        Outcome::Intercept => return intercepted(cx, rt, kind, url),
        Outcome::Proceed => {}
    }
    let commit = Commit { kind, url: url.clone(), state, history_state: Vec::new(), history_value: Value::NULL, scroll: true };
    history::commit(cx, rt, commit)?;
    // Como al recorrer el historial: `popstate` al momento y `hashchange` despues.
    history::popstate(cx, rt, Value::NULL)?;
    history::hash_changed(cx, &cur, &url);
    Ok(())
}

/// Un enlace o un formulario que el usuario lleva a otro documento en esta ventana: verdadero
/// si hay que cargarlo.
pub fn user_navigation(cx: &Cx, rt: &mut Runtime, url: Url, source: rsm_dom::NodeId, post: Option<Option<rsm_dom::NodeId>>) -> Res<bool> {
    // `formData`: solo lo llevan los envios `POST`.
    let form = post.map(|submitter| {
        let entries = crate::forms::entry_list(cx, source, submitter, "UTF-8");
        entries.iter().map(|(k, v)| (k.clone(), crate::forms::entry_str(v).to_string())).collect::<Vec<_>>()
    });
    other_document(cx, rt, url, Some(source), form.as_deref(), true)
}

/// `navigate` de una navegacion a otro documento en esta ventana: verdadero si hay que hacerla;
/// interceptada, el cambio ya esta hecho.
pub(crate) fn other_document(cx: &Cx, rt: &mut Runtime, url: Url, source: Option<rsm_dom::NodeId>, form: Option<&[(String, String)]>, user: bool) -> Res<bool> {
    let cur = crate::page::doc_url(cx);
    let kind = if url == cur { NavKind::Replace } else { NavKind::Push };
    let mut a = Announce::new(kind, url.as_str());
    a.user_initiated = user;
    a.can_intercept = history::rewritable(&cur, &url);
    a.source = source;
    a.form = form;
    Ok(match history::announce(cx, rt, &a)? {
        Outcome::Cancel => false,
        Outcome::Proceed => true,
        Outcome::Intercept => {
            intercepted(cx, rt, kind, url)?;
            false
        }
    })
}

/// El cambio de una navegacion interceptada: dentro del documento, sin mover la vista y sin
/// `hashchange`, como un `pushState`.
fn intercepted(cx: &Cx, rt: &mut Runtime, kind: NavKind, url: Url) -> Res<()> {
    let commit = Commit { kind, url, state: Vec::new(), history_state: Vec::new(), history_value: Value::NULL, scroll: false };
    history::commit(cx, rt, commit)
}

/// Los metodos de este `Location` aplicados al de otra ventana (`location.toString.call(...)`)
/// no responden con la direccion propia: se niegan como cualquier acceso entre origenes.
fn own_location(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<()> {
    if call.this.is_object() && (crate::areas::areas().is_window_proxy)(cx, rt, call.this) {
        return Err(dom_err(cx, rt, "SecurityError", "Blocked a frame from accessing a cross-origin frame."));
    }
    Ok(())
}

/// El documento de otra pagina del agente que esta llamando a algo de `cx`, con la pagina de
/// `cx`.
fn foreign_caller(cx: &Cx, rt: &Runtime) -> Option<(u32, Rc<Cx>)> {
    let caller = rt.caller_realm();
    if Some(caller) == cx.realm.get() {
        return None;
    }
    let (registry, mine) = crate::agent::of(cx)?;
    registry.window(caller).filter(|s| s.0 != mine).map(|s| (mine, s.1))
}

/// La direccion `v` puesta en `location`: relativa a la base de quien la pone.
fn location_url(cx: &Cx, rt: &Runtime, v: &str) -> Option<Url> {
    match foreign_caller(cx, rt) {
        Some((_, sender)) => crate::page::resolve(&sender, v),
        None => crate::page::resolve(cx, v),
    }
}

/// Navega este documento desde su `location`. Si lo pide otro documento del agente es una
/// navegacion de aquel, con su activacion y su `sandbox`, como cuando es de otro origen: el
/// navegador decide si puede. Cambiar solo el fragmento sigue siendo cosa de este.
fn location_navigate(cx: &Cx, rt: &mut Runtime, url: Url, replace: bool) -> Res<()> {
    if let Some((mine, sender)) = foreign_caller(cx, rt) {
        let fragment = url.fragment().is_some() && url.without_fragment().as_str() == crate::page::doc_url(cx).without_fragment().as_str();
        if !fragment && matches!(url.scheme(), "http" | "https" | "about" | "data") {
            let gesture = crate::page::transient_activation(&sender);
            sender.host().navigate_window(crate::host::WindowRef::Member(mine), url.as_str(), replace, gesture);
            return Ok(());
        }
    }
    navigate_to(cx, rt, url, replace, "")
}

pub(crate) fn loc_part(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        own_location(cx, rt, call)?;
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
pub(crate) fn loc_set(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        own_location(cx, rt, call)?;
        let v = arg_str(cx, rt, call, 0)?;
        let mut u = crate::page::doc_url(cx);
        if which == "href" {
            let Some(n) = location_url(cx, rt, &v) else {
                return Err(cx.type_error(rt, &format!("Failed to set the 'href' property on 'Location': '{v}' is not a valid URL.")));
            };
            location_navigate(cx, rt, n, false)?;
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
        location_navigate(cx, rt, u, false)?;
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
        // Con la fuente y la linea de quien llama, como Chrome.
        let (src, line) = rt.caller_location().unwrap_or_default();
        cx.host().console(level, &format!("{indent}{s}"), &src, line);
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
#[doc(hidden)] // interno de rsm-webapi
pub fn base64_encode(bytes: &[u8]) -> String {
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
    crate::data::reject_shared(cx, rt, v, "Failed to execute 'getRandomValues' on 'Crypto'")?;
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
    sv(rt, &uuid(b))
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
    c.getter("mediaCapabilities", win_obj("MediaCapabilities", "mediaCapabilities"))
        .getter("userAgent", |_, rt, _| sv(rt, user_agent()))
        .getter("appVersion", |_, rt, _| {
            let ua = user_agent();
            sv(rt, ua.strip_prefix("Mozilla/").unwrap_or(ua))
        })
        .getter("appName", |_, rt, _| sv(rt, "Netscape"))
        .getter("appCodeName", |_, rt, _| sv(rt, "Mozilla"))
        .getter("product", |_, rt, _| sv(rt, "Gecko"))
        .getter("productSub", |_, rt, _| sv(rt, "20030107"))
        // Vacio a proposito, tambien con el agente de Chrome: RSmium no dice ser de Google.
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
        .getter("connection", win_obj("NetworkInformation", "connection"))
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let mut loc = Cls::new(cx, "Location");
    for p in ["href", "protocol", "host", "hostname", "port", "pathname", "search", "hash"] {
        loc = loc.accessor(p, loc_part(p), loc_set(p));
    }
    loc.getter("origin", loc_part("origin"))
        .method("toString", 0, loc_part("href"))
        .method("assign", 1, |cx, rt, call| {
            own_location(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            let Some(u) = location_url(cx, rt, &v) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("'{v}' is not a valid URL."))) };
            location_navigate(cx, rt, u, false)?;
            UNDEF
        })
        .method("replace", 1, |cx, rt, call| {
            own_location(cx, rt, call)?;
            let v = arg_str(cx, rt, call, 0)?;
            let Some(u) = location_url(cx, rt, &v) else { return Err(dom_err(cx, rt, "SyntaxError", &format!("'{v}' is not a valid URL."))) };
            location_navigate(cx, rt, u, true)?;
            UNDEF
        })
        .method("reload", 0, |cx, rt, call| {
            own_location(cx, rt, call)?;
            reload(cx, rt)?;
            UNDEF
        })
        .obj(rt, reg);
    Cls::new(cx, "History")
        .getter("length", |cx, _, _| {
            history::ensure(cx);
            num(f64::from(cx.page.borrow().history.length()))
        })
        .getter("state", |cx, rt, _| history::state_value(cx, rt))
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
                reload(cx, rt)?;
            } else {
                history::traverse(cx, rt, d)?;
            }
            UNDEF
        })
        .method("back", 0, |cx, rt, _| {
            history::traverse(cx, rt, -1)?;
            UNDEF
        })
        .method("forward", 0, |cx, rt, _| {
            history::traverse(cx, rt, 1)?;
            UNDEF
        })
        .obj(rt, reg);
    navigator_common(Cls::new(cx, "Navigator"))
        .getter("cookieEnabled", |cx, _, _| boolean(crate::page::cookie_allowed(cx)))
        .getter("maxTouchPoints", |_, _, _| num(0.0))
        .getter("webdriver", |_, _, _| boolean(false))
        .getter("pdfViewerEnabled", |cx, _, _| boolean(cx.page.borrow().pdf_viewer))
        .getter("doNotTrack", |_, _, _| Ok(Value::NULL))
        .getter("plugins", |cx, rt, _| plain(cx, rt, "PluginArray", "plugins"))
        .getter("mimeTypes", |cx, rt, _| plain(cx, rt, "MimeTypeArray", "mimeTypes"))
        .getter("permissions", |cx, rt, _| plain(cx, rt, "Permissions", "permissions"))
        .getter("credentials", |cx, rt, _| plain(cx, rt, "CredentialsContainer", "credentials"))
        .method("javaEnabled", 0, |_, _, _| boolean(false))
        .getter("mediaSession", |cx, rt, call| (crate::areas::areas().media_session)(cx, rt, call.this))
        .getter("userActivation", |cx, rt, _| plain(cx, rt, "UserActivation", "userActivation"))
        .obj(rt, reg);
    let connection = Cls::new(cx, "NetworkInformation")
        .parent(reg.get("EventTarget"))
        .getter("effectiveType", |cx, rt, _| sv(rt, net_quality(cx).effective_type))
        .getter("rtt", |cx, _, _| num(net_quality(cx).rtt))
        .getter("downlink", |cx, _, _| num(net_quality(cx).downlink))
        .getter("saveData", |_, _, _| boolean(false));
    events::handler_props(connection, &["change"]).obj(rt, reg);
    Cls::new(cx, "UserActivation")
        .getter("hasBeenActive", |cx, _, _| boolean(cx.page.borrow().has_been_active))
        .getter("isActive", |cx, _, _| boolean(crate::page::transient_activation(cx)))
        .obj(rt, reg);
    // `locationbar`, `menubar`... de la ventana: visibles, porque RSmium abre toda ventana nueva
    // (tambien las que pide un `window.open` con medidas) como ventana normal, con sus barras.
    Cls::new(cx, "BarProp").getter("visible", |_, _, _| boolean(true)).obj(rt, reg);
    (crate::areas::areas().plugins_register)(cx, rt, reg)?;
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
    (crate::areas::areas().perf_register)(cx, rt, reg)?;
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
    let con = con.obj(rt, reg);
    // `console` es un objeto, no la instancia de una interfaz que se vea: ni `Console` global ni
    // `console.constructor` propio.
    let (g, proto) = (rt.global_object(), rt.class_prototype(con));
    for (on, name) in [(g, "Console"), (proto, "constructor")] {
        rt.delete_property(on, name).map_err(|e| cx.jerr(e))?;
    }
    (crate::areas::areas().crypto_register)(cx, rt, reg)?;
    (crate::areas::areas().wasm_register)(cx, rt, reg)?;
    (crate::areas::areas().uadata_register)(cx, rt, reg)?;
    (crate::areas::areas().permissions_register)(cx, rt, reg)?;
    (crate::areas::areas().credentials_register)(cx, rt, reg)?;
    (crate::areas::areas().trusted_register)(cx, rt, reg)?;
    (crate::areas::areas().compat_register)(cx, rt, reg)?;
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

fn history_state(cx: &Cx, rt: &mut Runtime, call: &CallInfo, replace: bool) -> HostResult {
    need(cx, rt, call, 2, if replace { "replaceState" } else { "pushState" })?;
    let state = crate::eventloop::structured_clone_for_storage(cx, rt, call.arg(0))?;
    let cur = crate::page::doc_url(cx);
    let url = match opt_str(cx, rt, call.arg(2))?.filter(|_| !call.arg(2).is_null()) {
        Some(s) => {
            let Some(url) = crate::page::resolve(cx, &s) else { return Err(dom_err(cx, rt, "SecurityError", "The URL is invalid.")) };
            let same = url == cur || url.origin().same_origin(&cur.origin()) && url.username() == cur.username() && url.password() == cur.password();
            if !same || (url.path() != cur.path() && cur.scheme() == "file") {
                return Err(dom_err(cx, rt, "SecurityError", "A history state object with URL cannot be created in a document with a different origin."));
            }
            url
        }
        // Sin URL, la del documento (tambien la de uno de origen opaco).
        None => cur.clone(),
    };
    let bytes = history::serialize(cx, rt, state)?;
    let kind = if replace { NavKind::Replace } else { NavKind::Push };
    let mut a = Announce::new(kind, url.as_str());
    a.same_document = true;
    a.can_intercept = history::rewritable(&cur, &url);
    if history::announce(cx, rt, &a)? == Outcome::Cancel {
        return UNDEF;
    }
    history::commit(cx, rt, Commit { kind, url, state: Vec::new(), history_state: bytes, history_value: state, scroll: false })?;
    UNDEF
}

/// `location.reload()` e `history.go(0)`: con `intercept()` no se recarga nada.
fn reload(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let cur = crate::page::doc_url(cx);
    history::ensure(cx);
    let (state, history_state) = {
        let p = cx.page.borrow();
        let slot = p.history.current();
        (slot.entry.state.clone(), slot.history_state.clone())
    };
    let mut a = Announce::new(NavKind::Reload, cur.as_str());
    a.can_intercept = history::rewritable(&cur, &cur);
    a.state = &state;
    match history::announce(cx, rt, &a)? {
        Outcome::Cancel => {}
        Outcome::Proceed => cx.host().reload(),
        Outcome::Intercept => {
            let value = history::state_value(cx, rt)?;
            history::commit(cx, rt, Commit { kind: NavKind::Reload, url: cur, state, history_state, history_value: value, scroll: false })?;
        }
    }
    Ok(())
}

/// Un UUID v4 a partir de 16 bytes al azar.
pub(crate) fn uuid(mut b: [u8; 16]) -> String {
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", h[0..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..16].concat())
}

fn dialog(kind: u8) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let msg = if call.args.is_empty() { String::new() } else { arg_str(cx, rt, call, 0)? };
        let leaving = cx.page.borrow().leaving;
        if let Some(event) = leaving {
            let name = ["alert", "confirm", "prompt"][usize::from(kind.min(2))];
            let shown: String = msg.chars().take(200).collect();
            cx.console(ConsoleLevel::Error, &format!("Blocked {name}('{shown}') during {event}."));
            return match kind {
                0 => UNDEF,
                1 => boolean(false),
                _ => Ok(Value::NULL),
            };
        }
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

/// `navigator.connection` para el host de este documento o worker (el ruido depende de el).
fn net_quality(cx: &Cx) -> rsm_webapi_host::netinfo::Quality {
    rsm_webapi_host::netinfo::quality(crate::page::doc_url(cx).hostname())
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
        .getter("top", |cx, rt, _| (crate::areas::areas().window_top)(cx, rt))
        .getter("parent", |cx, rt, _| (crate::areas::areas().window_parent)(cx, rt))
        .accessor("opener", |cx, rt, _| (crate::areas::areas().window_opener)(cx, rt), |cx, rt, c| (crate::areas::areas().set_window_opener)(cx, rt, c))
        .getter("frameElement", |cx, rt, _| crate::blank::frame_element(cx, rt))
        .getter("length", |cx, _, _| num(f64::from(crate::frames::frame_count(cx))))
        .getter("closed", |cx, _, _| boolean((crate::areas::areas().window_closing)(cx)))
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
        .accessor(
            "status",
            |cx, rt, _| {
                let s = cx.page.borrow().window_status.clone();
                sv(rt, &s)
            },
            |cx, rt, call| {
                let v = arg_str(cx, rt, call, 0)?;
                cx.page.borrow_mut().window_status = v;
                UNDEF
            },
        )
        .getter("document", |cx, rt, _| {
            let r = cx.doc().root();
            cx.wrap(rt, r)
        })
        // `location = url` es `location.href = url`.
        .accessor("location", win_obj("Location", "location"), loc_set("href"))
        .getter("history", win_obj("History", "history"))
        .getter("navigator", win_obj("Navigator", "navigator"))
        .getter("clientInformation", win_obj("Navigator", "navigator"))
        .getter("screen", win_obj("Screen", "screen"))
        .getter("performance", win_obj("Performance", "performance"))
        .getter("crypto", win_obj("Crypto", "crypto"))
        .getter("trustedTypes", |cx, rt, call| (crate::areas::areas().trusted_types)(cx, rt, call))
        .getter("console", win_obj("Console", "console"))
        .getter("locationbar", win_obj("BarProp", "locationbar"))
        .getter("menubar", win_obj("BarProp", "menubar"))
        .getter("personalbar", win_obj("BarProp", "personalbar"))
        .getter("scrollbars", win_obj("BarProp", "scrollbars"))
        .getter("statusbar", win_obj("BarProp", "statusbar"))
        .getter("toolbar", win_obj("BarProp", "toolbar"))
        .getter("isSecureContext", |cx, _, _| boolean(crate::page::secure_context(cx)))
        .getter("crossOriginIsolated", |cx, _, _| boolean(cx.page.borrow().cross_origin_isolated))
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
        .method("getComputedStyle", 1, |cx, rt, c| (crate::areas::areas().computed_style)(cx, rt, c))
        .method("focus", 0, |_, _, _| UNDEF)
        .method("blur", 0, |_, _, _| UNDEF)
        .method("close", 0, |cx, _, _| {
            (crate::areas::areas().window_close)(cx);
            UNDEF
        })
        .method("stop", 0, |_, _, _| UNDEF)
        .method("open", 0, |cx, rt, c| (crate::areas::areas().window_open)(cx, rt, c))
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
    // `window.chrome` como en Chrome fuera de las extensiones (sin `runtime`); `loadTimes`, `csi` y
    // `app` los pone `compat_install`. Algunas paginas lo miran para creerse el agente de usuario.
    if window_chrome() {
        let g = rt.global_object();
        let o = rt.object();
        rt.define_property(g, "chrome", o, true).map_err(|e| cx.jerr(e))?;
    }
    let _ = ValueType::Undefined;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los instantes son multiplos de la resolucion, monotonos, nunca mas de una resolucion por
    /// delante, y el punto de salto cambia de un intervalo a otro.
    #[test]
    fn clamped_time_is_jittered_and_monotonic() {
        for res in [TIMER_RESOLUTION_MS, ISOLATED_TIMER_RESOLUTION_MS] {
            let mut last = 0.0;
            let mut jumps = Vec::new();
            let step = res / 64.0;
            for i in 0..64 * 200 {
                let t = i as f64 * step;
                let c = clamp_time(t, res);
                assert!(c >= last, "monotono");
                assert!(c >= t - res && c <= t + res + 1e-9);
                let k = (c / res).round();
                assert!((c - k * res).abs() < 1e-9, "multiplo de la resolucion");
                if c > last && i > 0 {
                    jumps.push(((t / res) - (t / res).floor() * 1.0).min(1.0));
                }
                last = c;
            }
            // Saltos repartidos dentro del intervalo, no siempre en el mismo punto.
            let (lo, hi) = jumps.iter().fold((1.0f64, 0.0f64), |(a, b), &x| (a.min(x), b.max(x)));
            assert!(jumps.len() > 150 && hi - lo > 0.5, "{} saltos entre {lo} y {hi}", jumps.len());
        }
        assert!(clamp_time(f64::NAN, 0.1).is_nan());
    }
}
