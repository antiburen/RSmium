//! Partes del DOM que el nucleo llama por enganches (ver `rsm_webapi_core::areas`): el recorrido del
//! arbol (`TreeWalker`, `NodeIterator`) y el marcado (serializacion, XML, `DOMParser`).

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity)]

pub mod markup;
pub mod traversal;
