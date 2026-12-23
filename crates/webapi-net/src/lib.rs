//! Red para scripts: `fetch`, `Request`, `Response`, `Headers`, `XMLHttpRequest` y
//! `navigator.sendBeacon`. Los datos de sus objetos y las peticiones en curso son del nucleo
//! (`rsm_webapi_core::net`); aqui esta lo que hacen.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod fetch;

pub use fetch::*;

use rsm_webapi_core::{areas, bind, classes, csp, cx, data, eventloop, events, exc, forms, limits, modules, net, obj, page, worker};
use rsm_webapi_host::host;
