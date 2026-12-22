//! Base del motor JavaScript: el valor de 8 bytes y sus identificadores, cadenas, conversion
//! entre numeros y texto, enteros grandes y tablas de Unicode. No depende de nada.
//!
//! Interno de rsm-js: los integradores usan `rsm-js`, que reexporta [`value::Value`].
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
// Estos avisos solo saltan porque lo interno de rsm-js ya no es `pub(crate)`: `cmp`, `len` y
// `new` siguen las operaciones del motor, no los rasgos de `std`. `to_*` como en rsm-js.
#![allow(clippy::should_implement_trait, clippy::len_without_is_empty, clippy::new_without_default, clippy::wrong_self_convention)]

#[doc(hidden)]
pub mod bigint;
#[doc(hidden)]
pub mod numconv;
mod shortest;
#[doc(hidden)]
pub mod strings;
#[doc(hidden)]
pub mod unicode;
mod unicode_data;
#[doc(hidden)]
pub mod value;
