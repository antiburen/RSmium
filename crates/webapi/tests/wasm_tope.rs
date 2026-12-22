//! Topes de WebAssembly que agotan el presupuesto del proceso: en su propio binario y en una sola prueba,
//! en orden, para que nada mas cobre del presupuesto a la vez.

#![allow(dead_code)]

mod common;
use common::*;

const MB: u64 = 1 << 20;

#[test]
fn el_presupuesto_cubre_tablas_y_modulos() {
    rsm_webapi::set_wasm_memory_cap(64 * MB);
    assert_eq!(rsm_webapi::wasm_memory_in_use(), 0);

    // Tope de modulos por realm.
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
    drop(w);
    assert_eq!(rsm_webapi::wasm_memory_in_use(), 0, "los modulos se devuelven al soltar el realm");

    // Tablas: crear y crecer se cobran; al final RangeError, no aborto.
    let mut w = window().0;
    check(
        &mut w,
        r#"
        // 1e7 elementos son 80 MB: no caben en 64 MB.
        let n = 0, last = '';
        for (let k = 0; k < 20; k++) {
          try { new WebAssembly.Table({ element: 'anyfunc', initial: 10000000 }); n++; } catch (e) { last = e.name; }
        }
        eq(n, 0);
        eq(last, 'RangeError');
        globalThis.t = new WebAssembly.Table({ element: 'anyfunc', initial: 0 });
        let grown = 0;
        try { for (;;) { t.grow(1000000); grown++; } } catch (e) { last = e.name; }
        eq(last, 'RangeError');
        eq(grown > 0 && grown < 10, true);
        "#,
    );
    assert!(rsm_webapi::wasm_memory_in_use() > 8 * MB);
    drop(w);
    assert_eq!(rsm_webapi::wasm_memory_in_use(), 0, "las tablas se devuelven al soltar el realm");

    // Modulos grandes: se cobran (antes de compilar por el tamano de la entrada y despues lo que ocupan).
    let mut w = window().0;
    check(
        &mut w,
        r#"
        // Un modulo con un segmento de datos de 10 MB.
        function big(n) {
          const leb = (x) => { const o = []; do { let b = x & 127; x = Math.floor(x / 128); if (x) b |= 128; o.push(b); } while (x); return o; };
          const seg = [1, 0, 0x41, 0, 0x0b].concat(leb(n));
          const body = seg.length + n;
          const head = [0, 97, 115, 109, 1, 0, 0, 0, 5, 3, 1, 0, 1, 11].concat(leb(body));
          const u = new Uint8Array(head.length + body);
          u.set(head);
          u.set(seg, head.length);
          return u;
        }
        const b = big(10 * 1048576);
        eq(WebAssembly.validate(b), true);
        globalThis.keep = [];
        let last = '';
        try { for (let k = 0; k < 20; k++) keep.push(new WebAssembly.Module(b)); } catch (e) { last = e.name; }
        eq(last, 'RangeError');
        eq(keep.length >= 2 && keep.length < 7, true, 'modulos: ' + keep.length);
        "#,
    );
    let n: u64 = js(&mut w, "String(keep.length)").parse().expect("numero");
    assert!(rsm_webapi::wasm_memory_in_use() >= n * 10 * MB);
    drop(w);
    assert_eq!(rsm_webapi::wasm_memory_in_use(), 0);

    // Los `SharedArrayBuffer` de JS se cobran al mismo presupuesto: uno que no cabe da RangeError.
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), cross_origin_isolated: true, ..Default::default() };
    let mut w = window_with("<!DOCTYPE html>", opts).0;
    check(
        &mut w,
        r#"
        globalThis.keep = [new SharedArrayBuffer(16 * 1048576)];
        throws(() => new SharedArrayBuffer(64 * 1048576), 'RangeError');
        let last = '';
        try { for (let k = 0; k < 20; k++) keep.push(new SharedArrayBuffer(16 * 1048576)); } catch (e) { last = e.name; }
        eq(last, 'RangeError');
        eq(keep.length, 3);
        "#,
    );
    assert!(rsm_webapi::wasm_memory_in_use() >= 48 * MB);
    drop(w);
    assert_eq!(rsm_webapi::wasm_memory_in_use(), 0, "se devuelven al soltar el realm");
}
