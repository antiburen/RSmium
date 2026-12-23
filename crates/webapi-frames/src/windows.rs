//! `window.open`, `opener`, `closed`, `close` y `focus`: lo que la pagina ve en el momento. Si la
//! ventana se abre, quien alcanza a quien y cuando se cierra lo decide el navegador
//! ([`WindowOp`]), que avisa de lo que este documento tiene que saber ([`WindowState`]).
//!
//! La ventana abierta se ve como la de un marco ajeno (ver `frames.rs`), tambien si es del mismo
//! origen: no comparten agente, asi que su `document` no se puede escribir.

use crate::with;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, UNDEF};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_host::host::{ConsoleLevel, PopupFeatures, WindowOp, WindowRef, WindowState};
use std::rc::Rc;

/// Ventanas abiertas por un documento que se recuerdan por nombre, y cerradas que se anotan.
const REMEMBERED: usize = 128;

#[derive(Default)]
pub(crate) struct WindowsState {
    /// Hay quien la abrio y no se ha desligado.
    opener: bool,
    /// La abrio un script o un enlace: puede cerrarse.
    script_opened: bool,
    /// `close()` ya pedido.
    closing: bool,
    closed: Vec<WindowRef>,
    /// Direccion de las abiertas que muestran un documento de este origen, segun el navegador.
    addresses: Vec<(WindowRef, Rc<str>)>,
    /// Las que abrio este documento: clave y nombre.
    opened: Vec<(u32, String)>,
    next_key: u32,
    /// El `sandbox` de su marco no deja abrir ventanas.
    pub popups_blocked: bool,
    /// Abrir no pide una pulsacion (pruebas).
    unblocked: bool,
}

pub(crate) fn is_closed(cx: &Cx, r: &WindowRef) -> bool {
    with(cx, |s| s.windows.closed.contains(r)) || matches!(r, WindowRef::Popup(_)) && with(&owner(cx), |s| s.windows.closed.contains(r))
}

pub(crate) fn block_popups(cx: &Cx) {
    with(cx, |s| s.windows.popups_blocked = true);
}

/// La ventana por la que sale lo de `cx`: ella o, en un documento en blanco, la que contiene a
/// todos los de su familia. Sus claves de ventanas emergentes son las que conoce el navegador.
fn owner(cx: &Cx) -> Rc<Cx> {
    let mut top = cx.self_rc();
    while let Some((p, _)) = rsm_webapi_core::blank::up(&top) {
        top = p;
    }
    top
}

/// Ni ella ni ninguna de las que la contienen tiene las ventanas emergentes bloqueadas.
fn popups_allowed(cx: &Cx) -> bool {
    let mut at = Some(cx.self_rc());
    while let Some(c) = at {
        if with(&c, |s| s.windows.popups_blocked) {
            return false;
        }
        at = rsm_webapi_core::blank::up(&c).map(|p| p.0);
    }
    true
}

fn mark_closed(cx: &Cx, r: WindowRef) {
    with(cx, |s| {
        let closed = &mut s.windows.closed;
        if !closed.contains(&r) {
            if closed.len() >= REMEMBERED {
                closed.remove(0);
            }
            closed.push(r);
        }
    });
}

/// Lo que dice el navegador de esta ventana o de una que conoce.
#[doc(hidden)] // para rsm-webapi
pub fn state(cx: &Cx, s: WindowState) {
    match s {
        WindowState::Context { opener, script_opened, name, popups_blocked, unblocked } => {
            with(cx, |s| {
                (s.windows.popups_blocked, s.windows.unblocked) = (popups_blocked, unblocked);
                (s.windows.opener, s.windows.script_opened) = (opener, script_opened);
            });
            if !name.is_empty() {
                cx.page.borrow_mut().window_name = name;
            }
        }
        WindowState::Closed(WindowRef::Opener) => with(cx, |s| s.windows.opener = false),
        WindowState::Closed(r) => {
            set_address(cx, r.clone(), "");
            mark_closed(cx, r)
        }
        WindowState::Location(r, url) => set_address(cx, r, &url),
    }
}

fn set_address(cx: &Cx, r: WindowRef, url: &str) {
    with(cx, |s| {
        let known = &mut s.windows.addresses;
        known.retain(|x| x.0 != r);
        if !url.is_empty() {
            if known.len() >= REMEMBERED {
                known.remove(0);
            }
            known.push((r, url.into()));
        }
    });
}

/// La direccion de la ventana `r` para este documento: la que dio el navegador, si ademas es
/// de su origen.
pub(crate) fn address(cx: &Cx, r: &WindowRef) -> Option<rsm_url::Url> {
    let url = with(cx, |s| s.windows.addresses.iter().find(|x| x.0 == *r).map(|x| x.1.clone()))?;
    let url = rsm_url::Url::parse(&url).ok()?;
    let mine = cx.page.borrow().origin();
    (!mine.is_opaque() && url.origin().same_origin(&mine)).then_some(url)
}

#[doc(hidden)] // para rsm-webapi
pub fn opener(cx: &Cx, rt: &mut Runtime) -> HostResult {
    if !with(cx, |s| s.windows.opener) {
        return Ok(Value::NULL);
    }
    crate::frames::remote(cx, rt, WindowRef::Opener)
}

/// `window.opener = v`: `null` la desliga de quien la abrio; otro valor solo tapa la propiedad.
#[doc(hidden)] // para rsm-webapi
pub fn set_opener(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let v = call.arg(0);
    if v == Value::NULL {
        if with(cx, |s| std::mem::take(&mut s.windows.opener)) {
            cx.host().window_op(WindowOp::Disown);
        }
    } else {
        let g = rt.global_object();
        rt.define_property(g, "opener", v, true).map_err(|e| cx.jerr(e))?;
    }
    UNDEF
}

/// `popup.opener` visto desde quien la abrio.
pub(crate) fn opener_of(cx: &Cx, rt: &mut Runtime, r: &WindowRef) -> Value {
    let mine = matches!(r, WindowRef::Popup(k) if with(cx, |s| s.windows.opened.iter().any(|o| o.0 == *k)));
    if mine { rt.global_object() } else { Value::NULL }
}

#[doc(hidden)] // para rsm-webapi
pub fn closing(cx: &Cx) -> bool {
    // La de un documento retirado tambien esta cerrada.
    cx.dead.get() || with(cx, |s| s.windows.closing)
}

/// `window.close()`: solo la ventana superior que abrio un script. Si lo pide otro documento
/// del agente (`foreign`: la pagina de esta ventana y quien llama), el navegador mira ademas si
/// este puede cerrarla (su `sandbox`), y `closed` no cambia hasta que la cierre.
#[doc(hidden)] // para rsm-webapi
pub fn close(cx: &Cx, foreign: Option<(u32, Rc<Cx>)>) {
    let allowed = cx.page.borrow().frame.depth == 0 && with(cx, |s| s.windows.script_opened && !s.windows.closing);
    if allowed {
        match foreign {
            Some((page, sender)) => sender.host().window_op(WindowOp::Close(Some(WindowRef::Member(page)))),
            None => {
                with(cx, |s| s.windows.closing = true);
                cx.host().window_op(WindowOp::Close(None));
            }
        }
    } else if !closing(cx) {
        cx.console(ConsoleLevel::Warn, "Scripts may close only the windows that were opened by them.");
    }
}

/// `popup.close()`: la que abrio este documento.
pub(crate) fn close_remote(cx: &Cx, r: &WindowRef) {
    if matches!(r, WindowRef::Popup(_)) && !is_closed(cx, r) {
        mark_closed(cx, r.clone());
        cx.host().window_op(WindowOp::Close(Some(r.clone())));
    }
}

/// HTML, "tokenize the features argument".
fn tokens(features: &str) -> Vec<(String, String)> {
    let sep = |c: char| c.is_ascii_whitespace() || c == '=' || c == ',';
    let mut out: Vec<(String, String)> = Vec::new();
    let mut it = features.chars().peekable();
    let word = |it: &mut std::iter::Peekable<std::str::Chars>| {
        let mut w = String::new();
        while let Some(c) = it.next_if(|&c| !sep(c)) {
            w.push(c.to_ascii_lowercase());
        }
        w
    };
    while out.len() < 32 {
        while it.next_if(|&c| sep(c)).is_some() {}
        if it.peek().is_none() {
            break;
        }
        let name = word(&mut it);
        while it.next_if(|&c| c.is_ascii_whitespace()).is_some() {}
        let mut value = String::new();
        if it.peek() == Some(&'=') {
            while it.next_if(|&c| sep(c) && c != ',').is_some() {}
            value = word(&mut it);
        }
        let name = match name.as_str() {
            "screenx" => "left".into(),
            "screeny" => "top".into(),
            "innerwidth" => "width".into(),
            "innerheight" => "height".into(),
            _ => name,
        };
        out.push((name, value));
    }
    out
}

/// Los digitos del principio, con su signo; 0 si no hay.
fn integer(v: &str) -> i32 {
    let (sign, digits) = v.strip_prefix('-').map_or((1i64, v.strip_prefix('+').unwrap_or(v)), |d| (-1, d));
    let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
    let n = digits[..end].chars().fold(0i64, |n, d| (n * 10 + i64::from(d as u8 - b'0')).min(1 << 20));
    (sign * n) as i32
}

/// De la cadena de opciones de `window.open`: `noopener`, `noreferrer` y, si pide una ventana
/// emergente (HTML, "check if a popup window is requested"), su tamano y sitio.
fn parse_features(features: &str) -> (bool, bool, Option<PopupFeatures>) {
    let mut all = tokens(features);
    let on = |v: &str| v.is_empty() || v == "yes" || v == "true" || integer(v) != 0;
    let flag = |all: &[(String, String)], name: &str| all.iter().rev().find(|t| t.0 == name).map(|t| on(&t.1));
    let (noopener, noreferrer) = (flag(&all, "noopener").unwrap_or(false), flag(&all, "noreferrer").unwrap_or(false));
    all.retain(|t| t.0 != "noopener" && t.0 != "noreferrer");
    let has = |name: &str, default: bool| flag(&all, name).unwrap_or(default);
    let popup = !all.is_empty()
        && flag(&all, "popup").unwrap_or_else(|| {
            (!has("location", false) && !has("toolbar", false))
                || !has("menubar", false)
                || !has("resizable", true)
                || !has("scrollbars", false)
                || !has("status", false)
        });
    let number = |name: &str| all.iter().rev().find(|t| t.0 == name).map(|t| integer(&t.1));
    let size = |name: &str| number(name).filter(|n| *n > 0).map(|n| n as u32);
    let popup = popup.then(|| PopupFeatures { width: size("width"), height: size("height"), left: number("left"), top: number("top") });
    (noopener, noreferrer, popup)
}

/// `window.open`.
#[doc(hidden)] // para rsm-webapi
pub fn open(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    // Como Chrome: un documento que se esta yendo (`beforeunload`, `pagehide`, `unload`) no
    // abre nada.
    if cx.page.borrow().leaving.is_some() {
        return Ok(Value::NULL);
    }
    let url = opt_str(cx, rt, call.arg(0))?.unwrap_or_default();
    let target = opt_str(cx, rt, call.arg(1))?.filter(|s| !s.is_empty()).unwrap_or_else(|| "_blank".into());
    let features = opt_str(cx, rt, call.arg(2))?.unwrap_or_default();
    let resolved = match url.as_str() {
        "" => None,
        u => match rsm_webapi_core::page::resolve(cx, u) {
            Some(r) => Some(r),
            None => return Err(dom_err(cx, rt, "SyntaxError", &format!("Unable to open a window with invalid URL '{u}'."))),
        },
    };
    let lower = target.to_ascii_lowercase();
    // A esta ventana, a una que la contiene o a un marco del documento: solo se navega.
    let existing = match lower.as_str() {
        "_self" => Some(rt.global_object()),
        "_parent" => Some(crate::frames::parent(cx, rt)?),
        "_top" => Some(crate::frames::top(cx, rt)?),
        "_blank" => None,
        _ if target == cx.page.borrow().window_name => Some(rt.global_object()),
        _ => crate::frames::named_child(cx, rt, &target)?,
    };
    if let Some(w) = existing {
        if let Some(u) = resolved {
            rsm_webapi_core::window_api::navigate_to(cx, rt, u, false, &target)?;
        }
        return Ok(w);
    }
    let url = match resolved {
        None => "about:blank".to_string(),
        Some(u) if matches!(u.scheme(), "http" | "https") || u.as_str() == "about:blank" => u.as_str().to_string(),
        Some(_) => {
            cx.console(ConsoleLevel::Warn, "window.open supports only http, https and about:blank URLs");
            return Ok(Value::NULL);
        }
    };
    if !popups_allowed(cx) {
        cx.console(ConsoleLevel::Warn, "Blocked opening a window: the document is sandboxed without 'allow-popups'.");
        return Ok(Value::NULL);
    }
    let (noopener, noreferrer, features) = parse_features(&features);
    let noopener = noopener || noreferrer;
    let name: String = if lower == "_blank" { String::new() } else { target.chars().take(256).collect() };
    let owner = owner(cx);
    let known = with(&owner, |s| {
        let w = &s.windows;
        let same = |o: &&(u32, String)| o.1 == name && !w.closed.contains(&WindowRef::Popup(o.0));
        w.opened.iter().filter(|_| !noopener && !name.is_empty()).find(same).map(|o| o.0)
    });
    let gesture = with(&owner, |s| s.windows.unblocked) || rsm_webapi_core::page::transient_activation(cx);
    let key = known.unwrap_or_else(|| {
        with(&owner, |s| {
            s.windows.next_key = s.windows.next_key.wrapping_add(1);
            s.windows.next_key
        })
    });
    cx.host().window_op(WindowOp::Open { key, url, name: name.clone(), features, noopener, noreferrer, user_gesture: gesture });
    if known.is_none() {
        // Sin gesto el navegador la bloquea (y avisa). Abrir gasta la activacion (Chrome).
        if !gesture {
            return Ok(Value::NULL);
        }
        rsm_webapi_core::page::consume_activation(cx);
    }
    if noopener {
        return Ok(Value::NULL);
    }
    if known.is_none() {
        with(&owner, |s| {
            let opened = &mut s.windows.opened;
            if opened.len() >= REMEMBERED {
                opened.remove(0);
            }
            opened.push((key, name));
        });
    }
    crate::frames::remote(cx, rt, WindowRef::Popup(key))
}
