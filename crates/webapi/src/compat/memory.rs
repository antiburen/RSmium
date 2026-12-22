//! `performance.memory` (`MemoryInfo`) como Chrome sin `--enable-precise-memory-info`: los tamanos
//! se redondean a uno de 100 cubos (de unos 10 MB a unos 4 GB, tres cifras significativas) y se
//! guardan 20 minutos por hilo, asi que solo cambian de tarde en tarde y no sirven para medir
//! cuanto ocupa un objeto ni como un reloj. Chrome da valores exactos solo con aislamiento de
//! origen cruzado, que aqui no hay (`crossOriginIsolated` es siempre falso).

use super::getter;
use rsm_js::{Runtime, Value};
use rsm_webapi_core::bind::*;
use rsm_webapi_core::cx::{Cx, Res};
use std::cell::Cell;
use std::rc::Rc;

/// Cuanto dura en cache una lectura redondeada (ms), como Chrome.
pub(crate) const CACHE_MS: f64 = 20.0 * 60.0 * 1000.0;
/// `jsHeapSizeLimit` antes de redondear: el de V8 en 64 bits con compresion de punteros.
const HEAP_LIMIT: u64 = 4_294_705_152;
const BUCKETS: usize = 100;

/// Los cubos de Blink (`QuantizeMemorySize`), con su misma aritmetica en `float`.
fn buckets() -> [u64; BUCKETS] {
    let mut out = [0u64; BUCKETS];
    let mut next: f32 = 10_000_000.0;
    let largest: f32 = 4_000_000_000.0;
    let scaling = ((largest / next) as f64).ln() / BUCKETS as f64;
    let scaling = scaling.exp() as f32;
    let mut next_power_of_ten = (10f64.powf((next as f64).log10().floor() + 1.0) + 0.5) as u64;
    let mut granularity = next_power_of_ten / 1000;
    for slot in out.iter_mut() {
        let current = next as u64;
        *slot = current - current % granularity;
        next *= scaling;
        if next as f64 >= next_power_of_ten as f64 {
            next_power_of_ten *= 10;
            granularity *= 10;
        }
    }
    out
}

/// El primer cubo que no es menor que `size`; por encima del ultimo, el ultimo.
pub(crate) fn quantize(size: u64) -> u64 {
    thread_local!(static B: [u64; BUCKETS] = buckets());
    B.with(|b| b.iter().copied().find(|&c| size <= c).unwrap_or(b[BUCKETS - 1]))
}

thread_local! {
    /// Ultima lectura de este hilo: (instante absoluto en ms, usado, total, limite).
    static CACHE: Cell<Option<(f64, u64, u64, u64)>> = const { Cell::new(None) };
}

fn read(cx: &Cx, rt: &Runtime) -> (u64, u64, u64) {
    let now = cx.page.borrow().time_origin + cx.now();
    if let Some((at, u, t, l)) = CACHE.with(Cell::get)
        && now >= at
        && now - at < CACHE_MS
    {
        return (u, t, l);
    }
    // Sin distinguir lo reservado de lo usado: el total es lo usado.
    let used = quantize(rt.memory_usage() as u64);
    let v = (used, used, quantize(HEAP_LIMIT));
    CACHE.with(|c| c.set(Some((now, v.0, v.1, v.2))));
    v
}

pub(super) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    Cls::new(cx, "MemoryInfo")
        .getter("totalJSHeapSize", |cx, rt, _| num(read(cx, rt).1 as f64))
        .getter("usedJSHeapSize", |cx, rt, _| num(read(cx, rt).0 as f64))
        .getter("jsHeapSizeLimit", |cx, rt, _| num(read(cx, rt).2 as f64))
        .obj(rt, reg);
    // Como en Chrome, la interfaz no es un global.
    let g = rt.global_object();
    let _ = rt.delete_property(g, "MemoryInfo");
    Ok(())
}

/// `Performance.prototype.memory`: un `MemoryInfo` nuevo en cada lectura, como Chrome.
pub(super) fn install(cx: &Rc<Cx>, rt: &mut Runtime, def: Value) -> Res<()> {
    let perf = rt.class_prototype(cx.c().get("Performance"));
    getter(cx, rt, def, perf, "memory", |cx, rt, this| {
        if !is_class(cx, rt, this, "Performance") {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        let c = cx.c().get("MemoryInfo");
        cx.new_obj(rt, c, rsm_webapi_core::obj::ObjData::Plain)
    })
}

use super::is_class;
