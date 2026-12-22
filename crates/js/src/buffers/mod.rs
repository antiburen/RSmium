//! Datos binarios: `ArrayBuffer`, `SharedArrayBuffer`, typed arrays, `DataView` y `Atomics`.

mod atomics;
mod shared;
mod typed;

use crate::runtime::Runtime;

/// Instala sus constructores y prototipos.
pub(crate) fn init(rt: &mut Runtime) {
    typed::init(rt);
    shared::init(rt);
    atomics::init(rt);
}
