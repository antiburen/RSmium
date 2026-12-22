//! Compilador del motor JavaScript: del arbol sintactico de rsm-js-syntax a bytecode, con ambitos,
//! capturas de closures, constantes y tablas de excepciones.
//!
//! Interno de rsm-js: los integradores usan `rsm-js`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos de rsm-js-base y rsm-js-syntax con sus rutas de siempre (`crate::ast`...).
use rsm_js_base::{numconv, value};
use rsm_js_syntax::{ast, lexer, parser};

#[doc(hidden)]
pub mod bytecode;
mod compile_expr;
mod compile_stmt;
#[doc(hidden)]
pub mod compiler;
