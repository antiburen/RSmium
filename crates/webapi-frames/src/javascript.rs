//! URL `javascript:`. En `<iframe src="javascript:...">` el codigo corre en el documento en blanco
//! del marco, que es del origen de quien lo contiene, con la CSP de este; nunca en el documento
//! que se vea en el marco: solo existe la ventana en blanco. Navegar a una (enlace, area,
//! formulario, `location`, `window.open`) corre el codigo en la ventana de destino, si es del
//! agente. En los dos casos, si devuelve una cadena, es el contenido.
//!
//! No soportado: en una ventana nueva (`_blank`, un nombre que no es de ningun marco) no corre.

use crate::{blank, written};
use rsm_dom::NodeId;
use rsm_js::{Runtime, Value};
use rsm_webapi_core::blank::{kid, note_javascript, up};
use rsm_webapi_core::csp::{Trusted, requires_trusted, trusted_text};
use rsm_webapi_core::cx::{Cx, DocSlot, Res};
use rsm_webapi_core::eventloop;
use rsm_webapi_core::scripts::javascript_url_allowed;
use rsm_webapi_host::host::{ConsoleLevel, WindowRef};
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
    let parsed = rsm_url::Url::parse(&url).map(|u| u.as_str().to_string()).unwrap_or(url.clone());
    let Some(parsed) = trusted_url(cx, rt, parsed)? else { return Ok(()) };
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
    // Decide quien contiene al marco, y alli sale el aviso; la del marco solo anade su `sandbox`.
    if !javascript_url_allowed(&parent, parsed) || !javascript_url_allowed(cx, parsed) {
        return Ok(());
    }
    evaluate(cx, rt, parsed)
}

/// Con Trusted Types, la URL pasa antes por la politica `default` de quien navega ("Location
/// href"), y tiene que seguir siendo `javascript:`. `None`: no se ejecuta.
fn trusted_url(cx: &Cx, rt: &mut Runtime, url: String) -> Res<Option<String>> {
    if !requires_trusted(cx) {
        return Ok(Some(url));
    }
    let v = rt.string(&url)?;
    Ok(match trusted_text(cx, rt, v, Trusted::Script, "Location href") {
        Ok(s) if url_of(&s).is_some() => Some(s),
        Err(e) if cx.is_term(e) => return Err(e),
        _ => None,
    })
}

/// Una navegacion a la URL `javascript:` `url` hacia `target`, visto desde `cx`; `initiator` es
/// quien la pide si es otra ventana (`otra.location`). Como en Chrome: decide la politica de quien
/// navega (y la del destino) y el codigo corre despues, en una tarea de la ventana de destino.
#[doc(hidden)] // para rsm-webapi
pub fn navigation(cx: &Cx, rt: &mut Runtime, url: &str, target: &str, initiator: Option<&Cx>) -> Res<()> {
    let Some(to) = window_of(cx, rt, target)? else {
        cx.console(ConsoleLevel::Warn, "javascript: URLs only run in a window that already exists");
        return Ok(());
    };
    let source = initiator.unwrap_or(cx);
    if !sandbox_allows(&source.self_rc(), &to) {
        cx.console(ConsoleLevel::Warn, "javascript: blocked: a sandboxed frame needs 'allow-top-navigation' to reach that window");
        return Ok(());
    }
    let Some(url) = trusted_url(source, rt, url.to_string())? else { return Ok(()) };
    let from = source.me.borrow().clone();
    // La comprobacion va en la tarea: el aviso sale de donde se pidio navegar.
    let site = rt.caller_position();
    eventloop::queue_task(
        &to,
        Box::new(move |to, rt| {
            let Some(from) = from.upgrade().filter(|f| !f.dead.get()) else { return Ok(()) };
            let mark = rsm_webapi_core::csp::mark(&from);
            let allowed = javascript_url_allowed(&from, &url);
            rsm_webapi_core::csp::place(&from, mark, site);
            // En otra ventana cuenta tambien la suya: un marco aislado sin `allow-scripts`.
            if !allowed || !std::ptr::eq(Rc::as_ptr(&from), to) && !javascript_url_allowed(to, &url) {
                return Ok(());
            }
            evaluate(to, rt, &url)
        }),
    );
    Ok(())
}

/// "Allowed by sandboxing to navigate" (HTML), la regla que el navegador aplica a las demas
/// navegaciones: un documento aislado solo navega lo suyo, lo que contiene y, con permiso, la
/// ventana de arriba.
fn sandbox_allows(from: &Rc<Cx>, to: &Rc<Cx>) -> bool {
    // Si puede navegar la de arriba: siempre y con un gesto. `None`, sin aislar.
    let mut limit: Option<(bool, bool)> = None;
    let mut narrow = |always: bool, gesture: bool| {
        let (a, g) = limit.unwrap_or((true, true));
        limit = Some((a && always, g && (always || gesture)));
    };
    // Los marcos en blanco, por su atributo; el documento de verdad, por lo que dice el navegador.
    let mut w = from.clone();
    while let Some((p, n)) = up(&w) {
        if let Some(s) = p.doc().element(n).and_then(|e| e.attr("sandbox")) {
            let has = |want: &str| s.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(want));
            narrow(has("allow-top-navigation"), has("allow-top-navigation-by-user-activation"));
        }
        w = p;
    }
    if let Some((always, gesture)) = w.page.borrow().sandbox_navigation {
        narrow(always, gesture);
    }
    let Some((always, gesture)) = limit else { return true };
    let mut d = Some(to.clone());
    while let Some(c) = d {
        if Rc::ptr_eq(&c, from) {
            return true;
        }
        d = parent_of(&c);
    }
    to.page.borrow().frame.depth == 0 && (always || gesture && rsm_webapi_core::page::transient_activation(from))
}

/// El documento que contiene a este, si es del agente.
fn parent_of(cx: &Cx) -> Option<Rc<Cx>> {
    if let Some((p, _)) = up(cx) {
        return Some(p);
    }
    let page = cx.page.borrow().frame.tree.as_ref()?.same_parent?.0;
    rsm_webapi_core::agent::member(cx, page).map(|m| m.cx)
}

/// La ventana del agente que `target` nombra desde `cx`; `None` si es una nueva o de otro origen.
fn window_of(cx: &Cx, rt: &mut Runtime, target: &str) -> Res<Option<Rc<Cx>>> {
    let own = || Some(cx.self_rc());
    Ok(match target.to_ascii_lowercase().as_str() {
        "" | "_self" => own(),
        "_parent" if cx.page.borrow().frame.depth == 0 => own(),
        "_parent" => parent_of(cx),
        "_top" => {
            let mut w = cx.self_rc();
            while w.page.borrow().frame.depth > 0 {
                let Some(p) = parent_of(&w) else { return Ok(None) };
                w = p;
            }
            Some(w)
        }
        "_blank" => None,
        _ if target == cx.page.borrow().window_name => own(),
        _ => {
            let frame = {
                let d = cx.doc();
                d.descendants(d.root()).find(|n| d.element(*n).is_some_and(|e| rsm_webapi_core::frames::hosts_frame(e) && e.attr("name") == Some(target)))
            };
            let Some(n) = frame else { return Ok(None) };
            let member = crate::frames::member_page(cx, &WindowRef::Child(rsm_webapi_core::frames::frame_key(n)));
            match member.and_then(|page| rsm_webapi_core::agent::member(cx, page)) {
                Some(m) => Some(m.cx),
                None => blank::child(cx, rt, n)?.map(|c| c.cx),
            }
        }
    })
}

/// Ejecuta el codigo de `url`; si devuelve una cadena, es el documento nuevo, con la misma URL.
fn evaluate(cx: &Cx, rt: &mut Runtime, parsed: &str) -> Res<()> {
    let code = rsm_url::percent::percent_decode_str(parsed.get(11..).unwrap_or(""));
    let value: Value = match rt.eval(&code, "javascript:") {
        Ok(v) => v,
        Err(e) => {
            let v = cx.jerr(e);
            return if cx.is_term(v) { Err(v) } else { rsm_webapi_core::events::report_exception(cx, rt, v) };
        }
    };
    rsm_webapi_core::scripts::checkpoint(cx, rt)?;
    // Con el analisis de la red a medias no se sustituye: lo escrito se mezclaria con ella.
    if !value.is_string() || matches!(&*cx.doc.borrow(), DocSlot::Parsing(p) if !p.is_done()) {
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
    if let DocSlot::Parsing(p) = &mut *cx.doc.borrow_mut() {
        p.write(&text);
    }
    written::close(cx, rt)
}
