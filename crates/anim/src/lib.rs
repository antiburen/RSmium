//! Transiciones y animaciones CSS (y las de `Element.animate()` que pasa `rsm-webapi`): estado por
//! elemento, interpolacion y valores en cada instante. No conoce JavaScript ni la red.
//!
//! Interno del motor: `rsm-engine` lo usa como `crate::anim` y reexporta sus limites.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

#[doc(hidden)]
pub mod anim;
pub mod limits;
