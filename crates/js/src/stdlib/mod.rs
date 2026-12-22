//! Biblioteca posterior a ES2023, en un modulo aparte de `builtins` y por familias: ayudantes de
//! iteradores, operaciones de conjuntos, `Math.sumPrecise`/`f16round` y la liberacion explicita de
//! recursos (`using`).

pub(crate) use crate::builtins::*;

pub(crate) mod disposable;
pub(crate) mod iterator;
pub(crate) mod math_precise;
pub(crate) mod set_methods;
