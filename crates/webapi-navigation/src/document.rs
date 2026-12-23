//! Lo que hace el documento con su historial: el interfaz `History`, las navegaciones en su
//! propia ventana (fragmentos, enlaces, formularios y recargas) y su anuncio con `navigate`.

use crate::history::{self, Announce, Commit, NavKind, Outcome};
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_url::Url;
use rsm_webapi_core::bind::{Cls, Reg, arg_str, need, num, opt_str, sv, to_i32};
use rsm_webapi_core::cx::{Cx, Res, UNDEF};
use rsm_webapi_core::exc::dom_err;
use rsm_webapi_core::{HistoryCommand, eventloop, forms, page};
use std::rc::Rc;

/// `history`.
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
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
    Ok(())
}

/// Una navegacion de la pagina en su propia ventana: falso si ya esta hecha (a un fragmento o
/// interceptada) o cancelada, y verdadero si hay que pedirsela al navegador.
pub fn navigate_own(cx: &Cx, rt: &mut Runtime, url: &Url, replace: bool, source: Option<NodeId>) -> Res<bool> {
    let cur = page::doc_url(cx);
    if url.fragment().is_some() && url.without_fragment().as_str() == cur.without_fragment().as_str() {
        fragment(cx, rt, url.clone(), replace, false, source)?;
        return Ok(false);
    }
    let kind = if replace || *url == cur { NavKind::Replace } else { NavKind::Push };
    let mut a = Announce::new(kind, url.as_str());
    a.can_intercept = history::rewritable(&cur, url);
    a.source = source;
    Ok(match history::announce(cx, rt, &a)? {
        Outcome::Cancel | Outcome::Deferred => false,
        Outcome::Proceed => true,
        Outcome::Intercept => {
            intercepted(cx, rt, kind, url.clone())?;
            false
        }
    })
}

/// El envio de un formulario a otro documento en esta ventana (con sus pares si es `POST`).
pub fn form_navigation(cx: &Cx, rt: &mut Runtime, url: Url, form: NodeId, pairs: Option<&[(String, String)]>) -> Res<bool> {
    other_document(cx, rt, url, Some(form), pairs, false)
}

/// Una navegacion a un fragmento del propio documento: `history.state` pasa a `null` y el
/// estado de la Navigation API se conserva.
pub fn fragment(cx: &Cx, rt: &mut Runtime, url: Url, replace: bool, user: bool, source: Option<NodeId>) -> Res<()> {
    // Como Chrome: mientras se atiende `beforeunload` no se va a ningun sitio, tampoco a un
    // fragmento.
    if cx.page.borrow().leaving == Some("beforeunload") {
        return Ok(());
    }
    history::ensure(cx);
    let cur = page::doc_url(cx);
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
    a.held.popstate = true;
    match history::announce(cx, rt, &a)? {
        Outcome::Cancel | Outcome::Deferred => return Ok(()),
        // Como Chrome: a un fragmento, interceptada, `popstate` si y `hashchange` no.
        Outcome::Intercept => {
            intercepted(cx, rt, kind, url)?;
            return history::popstate(cx, rt, Value::NULL);
        }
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
pub fn user_navigation(cx: &Cx, rt: &mut Runtime, url: Url, source: NodeId, post: Option<Option<NodeId>>) -> Res<bool> {
    // `formData`: solo lo llevan los envios `POST`.
    let form = post.map(|submitter| forms::entry_texts(cx, source, submitter));
    other_document(cx, rt, url, Some(source), form.as_deref(), true)
}

/// `navigate` de una navegacion a otro documento en esta ventana: verdadero si hay que hacerla;
/// interceptada, el cambio ya esta hecho.
fn other_document(cx: &Cx, rt: &mut Runtime, url: Url, source: Option<NodeId>, form: Option<&[(String, String)]>, user: bool) -> Res<bool> {
    let cur = page::doc_url(cx);
    let kind = if url == cur || page::replaces_entry(cx) { NavKind::Replace } else { NavKind::Push };
    let mut a = Announce::new(kind, url.as_str());
    a.user_initiated = user;
    a.can_intercept = history::rewritable(&cur, &url);
    a.source = source;
    a.form = form;
    Ok(match history::announce(cx, rt, &a)? {
        Outcome::Cancel | Outcome::Deferred => false,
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

fn history_state(cx: &Cx, rt: &mut Runtime, call: &CallInfo, replace: bool) -> HostResult {
    need(cx, rt, call, 2, if replace { "replaceState" } else { "pushState" })?;
    let state = eventloop::structured_clone_for_storage(cx, rt, call.arg(0))?;
    let cur = page::doc_url(cx);
    let url = match opt_str(cx, rt, call.arg(2))?.filter(|_| !call.arg(2).is_null()) {
        Some(s) => {
            let Some(url) = page::resolve(cx, &s) else { return Err(dom_err(cx, rt, "SecurityError", "The URL is invalid.")) };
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
    a.held.value = state;
    a.held.bytes = &bytes;
    if matches!(history::announce(cx, rt, &a)?, Outcome::Cancel | Outcome::Deferred) {
        return UNDEF;
    }
    history::commit(cx, rt, Commit { kind, url, state: Vec::new(), history_state: bytes, history_value: state, scroll: false })?;
    UNDEF
}

/// `window.stop()`: la navegacion anunciada se abandona, y lo pedido a otro documento y aun sin
/// llegar no sale o se cancela.
pub fn window_stop(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    history::stopped(cx, rt)?;
    cx.host().history_command(HistoryCommand::Stop);
    Ok(())
}

/// `location.reload()` e `history.go(0)`: con `intercept()` no se recarga nada.
pub fn reload(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let cur = page::doc_url(cx);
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
        Outcome::Cancel | Outcome::Deferred => {}
        Outcome::Proceed => cx.host().reload(),
        Outcome::Intercept => {
            let value = history::state_value(cx, rt)?;
            history::commit(cx, rt, Commit { kind: NavKind::Reload, url: cur, state, history_state, history_value: value, scroll: false })?;
        }
    }
    Ok(())
}
