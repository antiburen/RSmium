//! Datos binarios: `ArrayBuffer`, `SharedArrayBuffer`, typed arrays, `DataView` y `Atomics`.

mod atomics;
mod base64;
mod buffer;
mod dataview;
mod methods;
mod shared;
mod typed;

pub(crate) use atomics::AsyncWait;

use crate::runtime::Runtime;

/// Instala sus constructores y prototipos.
pub(crate) fn init(rt: &mut Runtime) {
    buffer::init(rt);
    typed::init(rt);
    methods::init(rt);
    dataview::init(rt);
    base64::init(rt);
    shared::init(rt);
    atomics::init(rt);
}
