//! Base de los crates de CSS: tokenizador, cursor sobre tokens, utilidades de serializacion y
//! limites frente a entradas hostiles.
//!
//! Interno de rsm-css: los integradores usan la fachada `rsm-css`, que reexporta lo publico.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod limits;
// `Parser::next` no es un iterador; el aviso solo salta porque el modulo ya no es privado.
#[allow(clippy::should_implement_trait)]
#[doc(hidden)]
pub mod parser;
#[doc(hidden)]
pub mod token;
#[doc(hidden)]
pub mod util;
