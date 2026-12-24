//! Partes del DOM que el nucleo llama por enganches (ver `rsm_webapi_core::areas`): el recorrido del
//! arbol (`TreeWalker`, `NodeIterator`), el marcado (serializacion, XML, `DOMParser`), el reflejo de
//! ARIA, `document.all`, la captura del puntero, lo antiguo y tactil de los eventos, XPath, `ResizeObserver`,
//! `IntersectionObserver` y `DataTransfer`.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity)]

mod all;
pub mod aria;
pub mod datatransfer;
mod loose;
pub mod markup;
pub mod observers;
pub mod pointer;
pub mod traversal;
pub mod uievents;
mod xpath;

use rsm_js::Runtime;
use rsm_webapi_core::bind::{Cls, Reg};
use rsm_webapi_core::cx::{Cx, Res};
use std::rc::Rc;

/// Lo que este crate anade a las clases de los eventos y a `Document`.
#[doc(hidden)] // interno de rsm-webapi
pub fn dom_members(class: &str, c: Cls) -> Cls {
    match class {
        "Document" => loose::document_members(xpath::document_members(c)),
        "DocumentFragment" => loose::parent_members(c, "DocumentFragment"),
        "ShadowRoot" => loose::shadow_members(c),
        "Selection" => loose::selection_members(c),
        _ => uievents::event_members(class, c),
    }
}

/// Las interfaces propias de este crate.
#[doc(hidden)] // interno de rsm-webapi
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    all::register(cx, rt, reg)?;
    loose::register(cx, rt, reg)?;
    uievents::register(cx, rt, reg)?;
    xpath::register(cx, rt, reg)
}

/// Todo lo que este crate anade a `Element`.
#[doc(hidden)] // interno de rsm-webapi
pub fn element_members(c: Cls) -> Cls {
    loose::element_members(pointer::element_members(aria::element_members(c)))
}
