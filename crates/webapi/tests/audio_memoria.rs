//! Memoria de Web Audio medida en el proceso: va en su propio binario de pruebas, a solas, para
//! que ninguna otra prueba en paralelo cambie lo que se mide.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Asignar muchas `AudioBuffer` distintas a un `ConvolverNode` (que solo las lee al asignarlas) no
/// deja sus copias en memoria: antes, la tabla que comparte copias entre nodos las retenia sin
/// contarlas (60 de 32 MiB pasaban de 2 GB sin que el tope lo viera).
#[test]
fn unused_buffer_copies_are_released() {
    let (mut w, _sh) = window();
    js(
        &mut w,
        "var c = new OfflineAudioContext(1, 128, 48000), v = c.createConvolver();
        function step() { const b = c.createBuffer(1, 1 << 22, 48000); b.getChannelData(0)[0] = 1; v.buffer = b; }",
    );
    let private = || rsm_sys::process::current_memory_usage().unwrap().private_bytes;
    js(&mut w, "step()");
    w.collect_garbage();
    let before = private();
    for _ in 0..24 {
        js(&mut w, "step()");
        w.collect_garbage();
    }
    // 24 copias de 16 MiB serian 384 MiB.
    let grew = private().saturating_sub(before);
    assert!(grew < 128 << 20, "crecio {} MiB", grew >> 20);
}
