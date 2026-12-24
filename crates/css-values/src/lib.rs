//! Valores de CSS: numeros y `calc()`, colores, valores de cada propiedad, tabla de propiedades,
//! abreviaturas, declaraciones, propiedades personalizadas y consultas de medios.
//!
//! Interno de rsm-css: los integradores usan la fachada `rsm-css`, que reexporta lo publico.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Modulos de rsm-css-syntax con sus rutas de siempre (`crate::parser`...).
use rsm_css_syntax::{limits, parser, token, util};

#[doc(hidden)]
pub mod calc;
#[doc(hidden)]
pub mod color;
#[doc(hidden)]
pub mod computed;
#[doc(hidden)]
pub mod context;
#[doc(hidden)]
pub mod custom;
#[doc(hidden)]
pub mod declaration;
#[doc(hidden)]
pub mod device;
mod matrix;

#[doc(hidden)]
pub mod media;
pub mod motion;
mod named_colors;
#[doc(hidden)]
pub mod properties;
#[doc(hidden)]
pub mod registered;
#[doc(hidden)]
pub mod shorthand;
pub mod values;
