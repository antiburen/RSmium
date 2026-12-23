//! Pointer Lock: `requestPointerLock`, `exitPointerLock`, `pointerLockElement` y sus eventos.
//!
//! El raton lo tiene el navegador: la peticion va por el anfitrion y la pagina cambia cuando llega
//! su respuesta ([`reply`]). El navegador lo suelta cuando quiere (Esc, otra pestana, un
//! dialogo), y entonces la respuesta llega sin peticion.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::element::this_element;
use crate::events::{self, Tgt};
use crate::exc::dom_err;
use rsm_dom::NodeId;
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value};

/// Ranura con el elemento que ha pedido la captura del puntero (`setPointerCapture`).
pub const CAPTURE_PENDING: &str = "pointerPending";

/// El documento tiene el puntero bloqueado.
pub fn locked(cx: &Cx) -> bool {
    cx.page.borrow().pointer_lock.target.is_some()
}

/// Promesas que esperan a la vez a la misma respuesta.
const MAX_WAITING: usize = 16;

/// Respuestas del navegador (`PointerLockResult` del protocolo).
pub const RELEASED: u8 = 0;
pub const LOCKED: u8 = 1;
const NO_GESTURE: u8 = 2;
const NOT_FOCUSED: u8 = 3;
const SANDBOXED: u8 = 4;
const COOLDOWN: u8 = 6;

/// La peticion que espera al navegador.
struct Request {
    id: u32,
    /// El ultimo elemento pedido.
    target: NodeId,
    /// `unadjustedMovement`.
    raw: bool,
    promises: Vec<Rooted>,
}

/// Estado del bloqueo del puntero del documento.
#[derive(Default)]
pub struct PointerLockState {
    target: Option<NodeId>,
    pending: Option<Request>,
    /// `unadjustedMovement` del bloqueo que hay.
    raw: bool,
    /// Numero del ultimo `exitPointerLock` sin contestar, o cero.
    exit: u32,
    next: u32,
}

impl PointerLockState {
    fn number(&mut self) -> u32 {
        self.next = self.next.wrapping_add(1).max(1);
        self.next
    }
}

/// El nodo esta en el documento que se muestra, tambien desde un arbol de sombra.
fn connected(cx: &Cx, n: NodeId) -> bool {
    let d = cx.doc();
    let mut top = d.root_of(n);
    while let Some(host) = d.shadow_host(top) {
        top = d.root_of(host);
    }
    d.get(n).is_some() && top == d.root()
}

/// Dispara `pointerlockchange` o `pointerlockerror` en el documento.
fn fire(cx: &Cx, rt: &mut Runtime, name: &str) -> Res<()> {
    let root = cx.doc().root();
    let target = cx.wrap(rt, root)?;
    let (ev, d) = events::new_event(cx, rt, "Event", name, false, false)?;
    events::with_event(cx, d, |e| e.trusted = true);
    events::dispatch(cx, rt, Tgt::Node(root), target, ev, d)?;
    Ok(())
}

/// El elemento bloqueado es ahora `n`: la entrada del raton tiene que saberlo.
fn set_target(cx: &Cx, n: Option<NodeId>) {
    cx.page.borrow_mut().pointer_lock.target = n;
    cx.with_host(|h, d| h.pointer_locked(d, n));
}

/// Rechaza `promises` con la excepcion `name`, despues de `pointerlockerror`.
fn fail(cx: &Cx, promises: Vec<Rooted>, name: &'static str, message: &'static str) {
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            fire(cx, rt, "pointerlockerror")?;
            for p in promises {
                let p = p.get(rt);
                let e = dom_err(cx, rt, name, message);
                rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?;
            }
            Ok(())
        }),
    );
}

/// Dispara `pointerlockchange` y cumple `promises`, en una tarea.
fn changed(cx: &Cx, promises: Vec<Rooted>) {
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            // Bloqueado se suelta la captura; `lostpointercapture` sale con el siguiente evento.
            if locked(cx) {
                cx.set_misc(rt, CAPTURE_PENDING, Value::UNDEFINED);
            }
            fire(cx, rt, "pointerlockchange")?;
            for p in promises {
                let p = p.get(rt);
                rt.fulfill_promise(p, Value::UNDEFINED).map_err(|e| cx.jerr(e))?;
            }
            Ok(())
        }),
    );
}

/// Pide soltar el puntero que tiene (o esta pidiendo) este documento.
fn release(cx: &Cx) {
    let id = {
        let mut p = cx.page.borrow_mut();
        p.pointer_lock.exit = p.pointer_lock.number();
        p.pointer_lock.exit
    };
    cx.host().pointer_lock(id, false, false);
}

/// `PointerLockOptions`: un diccionario; devuelve `unadjustedMovement`.
fn unadjusted(cx: &Cx, rt: &mut Runtime, options: Value) -> Res<bool> {
    if options.is_undefined() || options.is_null() {
        return Ok(false);
    }
    if !options.is_object() {
        return Err(cx.type_error(rt, "Failed to execute 'requestPointerLock' on 'Element': The provided value is not of type 'PointerLockOptions'."));
    }
    let v = rt.get_property(options, "unadjustedMovement").map_err(|e| cx.jerr(e))?;
    Ok(to_bool(rt, v))
}

fn request(cx: &Cx, n: NodeId, unadjusted: bool, promise: Rooted) {
    if !connected(cx, n) {
        return fail(cx, vec![promise], "WrongDocumentError", "The root document of this element is not valid for pointer lock.");
    }
    // Ya lo tiene este documento, y con el mismo modo: solo cambia de elemento, sin preguntar.
    let same = {
        let state = &cx.page.borrow().pointer_lock;
        state.target.is_some() && state.exit == 0 && state.raw == unadjusted
    };
    if same {
        set_target(cx, Some(n));
        return changed(cx, vec![promise]);
    }
    // Lo pedido antes de un `exitPointerLock` sin contestar se pierde con el.
    let lost = {
        let state = &mut cx.page.borrow_mut().pointer_lock;
        let exit = state.exit;
        if state.pending.as_ref().is_some_and(|r| r.id < exit) { state.pending.take() } else { None }
    };
    if let Some(r) = lost {
        fail(cx, r.promises, "SecurityError", "The user has exited the lock before this request was completed.");
    }
    let id = {
        let mut p = cx.page.borrow_mut();
        let state = &mut p.pointer_lock;
        if let Some(r) = &mut state.pending {
            if r.promises.len() < MAX_WAITING {
                r.target = n;
                r.promises.push(promise);
                return;
            }
            drop(p);
            return fail(cx, vec![promise], "InUseAttributeError", "Too many pointer lock requests are waiting.");
        }
        let id = state.number();
        state.pending = Some(Request { id, target: n, raw: unadjusted, promises: vec![promise] });
        id
    };
    cx.host().pointer_lock(id, true, unadjusted);
}

/// Respuesta del navegador a la peticion `id` (`result`), o `id` cero: suelta el puntero.
#[doc(hidden)] // interno de rsm-webapi
pub fn reply(cx: &Cx, id: u32, result: u8) {
    let request = {
        let state = &mut cx.page.borrow_mut().pointer_lock;
        if id == 0 || id == state.exit {
            state.exit = 0;
        }
        // Soltar acaba con lo que esperaba, salvo lo pedido despues del `exitPointerLock` que se
        // contesta.
        let ours = state.pending.as_ref().is_some_and(|r| match result {
            RELEASED => id == 0 || r.id < id,
            _ => r.id == id,
        });
        if ours { state.pending.take() } else { None }
    };
    match result {
        RELEASED => {
            if let Some(r) = request {
                fail(cx, r.promises, "SecurityError", "The user has exited the lock before this request was completed.");
            }
            if cx.page.borrow().pointer_lock.target.is_some() {
                set_target(cx, None);
                changed(cx, Vec::new());
            }
        }
        LOCKED => match request {
            Some(r) if connected(cx, r.target) => {
                cx.page.borrow_mut().pointer_lock.raw = r.raw;
                set_target(cx, Some(r.target));
                changed(cx, r.promises);
            }
            Some(r) => {
                release(cx);
                fail(cx, r.promises, "WrongDocumentError", "The root document of this element is not valid for pointer lock.");
            }
            // Concedido algo que ya no se espera: que no se quede con el raton.
            None => {
                let orphan = {
                    let state = &cx.page.borrow().pointer_lock;
                    state.target.is_none() && state.pending.is_none() && state.exit == 0
                };
                if orphan {
                    release(cx);
                }
            }
        },
        _ => {
            let Some(r) = request else { return };
            let (name, message) = match result {
                NO_GESTURE => ("NotAllowedError", "The request was not made in response to a user gesture."),
                NOT_FOCUSED => ("WrongDocumentError", "The root document of this element is not valid for pointer lock."),
                SANDBOXED => (
                    "SecurityError",
                    "Blocked pointer lock on an element because the element's frame is sandboxed and the 'allow-pointer-lock' permission is not set.",
                ),
                COOLDOWN => ("SecurityError", "Pointer lock cannot be acquired immediately after the user has exited the lock."),
                _ => ("InUseAttributeError", "The pointer is already locked."),
            };
            fail(cx, r.promises, name, message);
        }
    }
}

/// Pasos de eliminacion del DOM: sacar del documento el elemento bloqueado suelta el puntero.
pub(crate) fn after_remove(cx: &Cx) {
    let Some(target) = cx.page.borrow().pointer_lock.target else { return };
    if connected(cx, target) {
        return;
    }
    set_target(cx, None);
    release(cx);
    changed(cx, Vec::new());
}

fn request_pointer_lock(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let n = this_element(cx, rt, call)?;
    let p = rt.create_promise();
    let root = rt.root(p);
    match unadjusted(cx, rt, call.arg(0)) {
        Ok(u) => request(cx, n, u, root),
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}

fn exit_pointer_lock(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    let held = {
        let p = cx.page.borrow();
        p.pointer_lock.target.is_some() || p.pointer_lock.pending.is_some()
    };
    if held && doc == cx.doc().root() {
        release(cx);
    }
    UNDEF
}

/// `pointerLockElement` de `root` (el documento o un arbol de sombra).
fn element_in(cx: &Cx, root: NodeId) -> Option<NodeId> {
    let target = cx.page.borrow().pointer_lock.target?;
    let d = cx.doc();
    if !d.is_connected(target) {
        return None;
    }
    let seen = crate::shadow::retarget(&d, target, root);
    (d.root_of(seen) == root).then_some(seen)
}

fn element_getter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let doc = crate::document::this_doc(cx, rt, call)?;
    let n = if doc == cx.doc().root() { element_in(cx, doc) } else { None };
    cx.wrap_opt(rt, n)
}

/// `ShadowRoot.pointerLockElement`.
pub(crate) fn shadow_element(cx: &Cx, rt: &mut Runtime, root: NodeId) -> HostResult {
    cx.wrap_opt(rt, element_in(cx, root))
}

/// Metodos de `Element`.
pub(crate) fn element_extras(c: Cls) -> Cls {
    c.method("requestPointerLock", 0, request_pointer_lock)
}

/// Metodos y atributos de `Document`.
pub(crate) fn document_extras(c: Cls) -> Cls {
    let c = c.method("exitPointerLock", 0, exit_pointer_lock).getter("pointerLockElement", element_getter);
    events::handler_props(c, &["pointerlockchange", "pointerlockerror"])
}
