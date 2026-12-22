//! Frente del motor JavaScript: analizador lexico, arbol sintactico, analizador con errores
//! tempranos y expresiones regulares (analisis y motor de busqueda con presupuesto de pasos).
//!
//! Interno de rsm-js: los integradores usan `rsm-js`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
// `to_*` como en rsm-js; `next` y `new` siguen el analizador, no los rasgos de `std` (el aviso
// solo salta porque lo interno de rsm-js ya no es `pub(crate)`).
#![allow(clippy::wrong_self_convention, clippy::should_implement_trait, clippy::new_without_default)]

// Modulos de rsm-js-base con sus rutas de siempre (`crate::value`...).
use rsm_js_base::{bigint, numconv, strings, unicode, value};

#[doc(hidden)]
pub mod ast;
#[doc(hidden)]
pub mod lexer;
#[doc(hidden)]
pub mod parser;
#[doc(hidden)]
pub mod regexp;

#[cfg(test)]
mod parser_tests;
