//! `<iframe src="javascript:...">`: el codigo corre en el documento en blanco del marco, que es del
//! origen de quien lo contiene, con la CSP de este; si devuelve una cadena, es su contenido. Nunca
//! en el documento que se vea en el marco: solo existe la ventana en blanco.
//!
//! No soportado: en un marco que ya muestra otra pagina, el codigo no corre dentro de ella.

use crate::{blank, written};
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};
use rsm_webapi_core::blank::{kid, note_javascript, up};
use rsm_webapi_core::csp::{Trusted, requires_trusted, trusted_text};
use rsm_webapi_core::cx::{Cx, Res};
use rsm_webapi_core::eventloop;
use rsm_webapi_core::scripts::javascript_url_allowed;
use std::rc::Rc;

/// `src` como URL `javascript:`, si lo es (sin los blancos de alrededor).
pub(crate) fn url_of(src: &str) -> Option<&str> {
    let s = src.trim_matches(|c: char| c <= ' ');
    s.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("javascript:")).then_some(s)
}

/// La URL que el elemento `n` pide ejecutar ahora.
fn wanted(cx: &Cx, n: NodeId) -> Option<String> {
    let d = cx.doc();
    let e = d.element(n).filter(|e| rsm_webapi_core::frames::hosts_frame(e) && d.is_connected(n))?;
    if e.attr("srcdoc").is_some() {
        return None;
    }
    if let Some(s) = e.attr("sandbox") {
        let has = |want: &str| s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(want));
        if !has("allow-scripts") || !has("allow-same-origin") {
            return None;
        }
    }
    url_of(e.attr("src")?).map(str::to_string)
}

/// El elemento `n` se ha insertado o ha recibido `src`: si es `javascript:`, lo ejecuta en una
/// tarea. Con `again` (se volvio a poner `src`) repite aunque sea la misma.
#[doc(hidden)] // para rsm-webapi
pub fn frame(cx: &Cx, rt: &mut Runtime, n: NodeId, again: bool) -> Res<()> {
    let Some(url) = wanted(cx, n) else { return Ok(()) };
    if !note_javascript(cx, n, &url) && !again {
        return Ok(());
    }
    let Some(child) = blank::child(cx, rt, n)? else { return Ok(()) };
    let mut parsed = rsm_url::Url::parse(&url).map(|u| u.as_str().to_string()).unwrap_or(url.clone());
    // Con Trusted Types, la URL pasa antes por la politica `default` de quien navega ("Location
    // href"), y tiene que seguir siendo `javascript:`.
    if requires_trusted(cx) {
        let v = rt.string(&parsed)?;
        match trusted_text(cx, rt, v, Trusted::Script, "Location href") {
            Ok(s) if s.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("javascript:")) => parsed = s,
            Err(e) if cx.is_term(e) => return Err(e),
            _ => return Ok(()),
        }
    }
    let expected = Rc::as_ptr(&child.cx);
    eventloop::queue_task(&child.cx, Box::new(move |cx, rt| run(cx, rt, expected, &url, &parsed)));
    Ok(())
}

fn run(cx: &Cx, rt: &mut Runtime, expected: *const Cx, url: &str, parsed: &str) -> Res<()> {
    // Sigue siendo la ventana del marco y el marco sigue pidiendo lo mismo.
    let Some((parent, n)) = up(cx) else { return Ok(()) };
    if !kid(&parent, n).is_some_and(|c| std::ptr::eq(Rc::as_ptr(&c.cx), expected)) || wanted(&parent, n).as_deref() != Some(url) {
        return Ok(());
    }
    if !javascript_url_allowed(cx, parsed) {
        return Ok(());
    }
    let code = rsm_url::percent::percent_decode_str(parsed.get(11..).unwrap_or(""));
    let value: Value = match rt.eval(&code, "javascript:") {
        Ok(v) => v,
        Err(e) => {
            let v = cx.jerr(e);
            return if cx.is_term(v) { Err(v) } else { rsm_webapi_core::events::report_exception(cx, rt, v) };
        }
    };
    rsm_webapi_core::scripts::checkpoint(cx, rt)?;
    if !value.is_string() {
        return Ok(());
    }
    // El resultado es el documento. La URL sigue siendo `about:blank`.
    let kept = cx.page.borrow().url.clone();
    let value = rt.root(value);
    if !written::open(cx, rt)? {
        return Ok(());
    }
    {
        let mut page = cx.page.borrow_mut();
        page.url = kept;
        page.scripts.no_frame_load = true;
    }
    let v = value.get(rt);
    let text = rt.value_to_string(v).map_err(|e| cx.jerr(e))?;
    if let rsm_webapi_core::cx::DocSlot::Parsing(p) = &mut *cx.doc.borrow_mut() {
        p.write(&text);
    }
    written::close(cx, rt)
}
