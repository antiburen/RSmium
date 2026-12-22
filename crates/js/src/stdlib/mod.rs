//! Biblioteca posterior a ES2023, en un modulo aparte de `builtins` y por familias: ayudantes de
//! iteradores, operaciones de conjuntos y `Math.sumPrecise`/`f16round`.

pub(crate) use crate::builtins::*;

pub(crate) mod iterator;
pub(crate) mod math_precise;
pub(crate) mod set_methods;
