//! Topes de WebAssembly que agotan el presupuesto del proceso: en su propio binario para no afectar a
//! las demas pruebas que corren a la vez.

#![allow(dead_code)]

mod common;
use common::*;

#[test]
fn tablas_y_modulos_cuentan_contra_el_tope() {
    rsm_webapi::set_wasm_memory_cap(64 << 20);
    let mut w = window().0;
    check(
        &mut w,
        r#"
        // Cada tabla de 1e7 elementos son 80 MB: la primera ya no cabe en 64 MB.
        let n = 0, last = '';
        for (let k = 0; k < 20; k++) {
          try { new WebAssembly.Table({ element: 'anyfunc', initial: 10000000 }); n++; } catch (e) { last = e.name; }
        }
        eq(n, 0);
        eq(last, 'RangeError');
        // Crecer tablas tambien se cobra: al final falla con RangeError, no aborta.
        const t = new WebAssembly.Table({ element: 'anyfunc', initial: 0 });
        let grown = 0;
        try { for (;;) { t.grow(1000000); grown++; } } catch (e) { last = e.name; }
        eq(last, 'RangeError');
        eq(grown > 0 && grown < 10, true);
        "#,
    );
    // Las tablas cuentan en la memoria comprometida mientras viven.
    assert!(rsm_webapi::wasm_memory_in_use() > 8_000_000);
    drop(w);
    assert!(rsm_webapi::wasm_memory_in_use() < 8_000_000, "se devuelve al soltar el realm: {}", rsm_webapi::wasm_memory_in_use());
}

#[test]
fn tope_de_modulos_por_realm() {
    let mut w = window().0;
    check(
        &mut w,
        r#"
        const b = new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0]);
        let n = 0, last = '';
        try { for (;;) { new WebAssembly.Module(b); n++; if (n > 20000) break; } } catch (e) { last = e.name; }
        eq(n, 10000);
        eq(last, 'RangeError');
        "#,
    );
}
