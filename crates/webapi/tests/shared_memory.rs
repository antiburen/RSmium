//! `SharedArrayBuffer`, `Atomics` y los hilos de WebAssembly: solo con `crossOriginIsolated`, como
//! Chrome; la memoria viaja a los workers dedicados (el mismo grupo de agentes) y a ningun otro sitio.

mod common;
use common::*;
use rsm_webapi::*;
use std::time::{Duration, Instant};

const PAGE: &str = "<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>";

fn isolated() -> (Window, std::rc::Rc<Shared>) {
    window_with(PAGE, WindowOptions { url: "https://example.test/dir/page.html".into(), cross_origin_isolated: true, ..Default::default() })
}

/// `(import "env" "mem" (memory 1 1 shared)) (func (export "add") (param i32) (result i32)
/// local.get 0 i32.const 1 i32.atomic.rmw.add)`: suma 1 en la direccion y devuelve lo que habia.
const ADD_MODULE: &str = "new Uint8Array([0,97,115,109,1,0,0,0, 1,6,1,96,1,127,1,127, \
    2,13,1,3,101,110,118,3,109,101,109,2,3,1,1, 3,2,1,0, 7,7,1,3,97,100,100,0,0, \
    10,12,1,10,0,32,0,65,1,254,30,2,0,11])";

/// Atiende las tareas hasta que `log` tenga `n` entradas.
fn wait_log(w: &mut Window, sh: &Shared, n: usize) -> String {
    let end = Instant::now() + Duration::from_secs(20);
    loop {
        w.run_tasks(1000);
        if js(w, "String(log.length)").parse::<usize>().unwrap_or(0) >= n {
            return js(w, "log.join('|')");
        }
        assert!(Instant::now() < end, "tiempo agotado; log: {}; consola: {:?}", js(w, "log.join('|')"), sh.console.borrow());
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn sin_aislamiento_no_hay_memoria_compartida() {
    let (mut w, _sh) = window();
    check(
        &mut w,
        &format!(
            r#"
        eq(typeof SharedArrayBuffer, 'undefined');
        eq(crossOriginIsolated, false);
        eq(typeof Atomics, 'object');
        eq(Atomics.add(new Int32Array(2), 0, 5), 0);
        // `shared` no se mira: la memoria es normal.
        const m = new WebAssembly.Memory({{ initial: 1, maximum: 2, shared: true }});
        eq(Object.prototype.toString.call(m.buffer), '[object ArrayBuffer]');
        const bytes = {ADD_MODULE};
        eq(WebAssembly.validate(bytes), false);
        throws(() => new WebAssembly.Module(bytes), 'CompileError');
        "#
        ),
    );
}

#[test]
fn con_aislamiento_en_el_hilo_principal() {
    let (mut w, _sh) = isolated();
    check(
        &mut w,
        &format!(
            r#"
        eq(crossOriginIsolated, true);
        const sab = new SharedArrayBuffer(8);
        const a = new Int32Array(sab);
        eq(Atomics.add(a, 0, 3), 0);
        eq(Atomics.load(a, 0), 3);
        // El hilo principal no se bloquea; con otro valor no espera y no falla.
        throws(() => Atomics.wait(a, 0, 3, 0), 'TypeError');
        eq(Atomics.notify(a, 0), 0);
        // structuredClone comparte la memoria; para guardar, no se puede.
        const c = structuredClone({{ s: sab, v: a }});
        assert(c.s !== sab && c.s instanceof SharedArrayBuffer);
        c.v[1] = 9; eq(a[1], 9);
        throws(() => history.pushState(sab, ''), 'DataCloneError');
        throws(() => postMessage(sab, '*', [sab]), 'DataCloneError');
        // Memoria compartida de WebAssembly: su buffer es un SharedArrayBuffer, el mismo hasta que crece.
        throws(() => new WebAssembly.Memory({{ initial: 1, shared: true }}), 'TypeError');
        const m = new WebAssembly.Memory({{ initial: 1, maximum: 2, shared: true }});
        const b = m.buffer;
        assert(b instanceof SharedArrayBuffer);
        eq(b, m.buffer);
        eq(b.byteLength, 65536);
        eq(m.grow(1), 1);
        eq(b.byteLength, 65536);
        assert(m.buffer !== b);
        eq(m.buffer.byteLength, 131072);
        new Uint8Array(m.buffer)[5] = 7; eq(new Uint8Array(b)[5], 7);
        // El modulo con memoria compartida compila y suma sobre ella.
        const mod = new WebAssembly.Module({ADD_MODULE});
        const one = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        const inst = new WebAssembly.Instance(mod, {{ env: {{ mem: one }} }});
        eq(inst.exports.add(4), 0); eq(inst.exports.add(4), 1);
        eq(new Int32Array(one.buffer)[1], 2);
        const cm = structuredClone(one);
        assert(cm instanceof WebAssembly.Memory);
        eq(new Int32Array(cm.buffer)[1], 2);
        assert(structuredClone(mod) instanceof WebAssembly.Module);
        throws(() => structuredClone(new WebAssembly.Memory({{ initial: 1 }})), 'DataCloneError');
        "#
        ),
    );
}

#[test]
fn un_worker_espera_y_lo_despiertan() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        r#"
        window.log = [];
        const src = `
          onmessage = e => {
            const a = new Int32Array(e.data);
            postMessage('listo');
            const r = Atomics.wait(a, 0, 0, 10000);
            postMessage(r + ':' + a[1]);
          };
        `;
        window.sab = new SharedArrayBuffer(16);
        window.a = new Int32Array(sab);
        const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
        wk.onmessage = e => log.push(e.data);
        wk.postMessage(sab);
        "#,
    );
    assert_eq!(wait_log(&mut w, &sh, 1), "listo");
    js(&mut w, "a[1] = 42");
    // Hasta que el worker este dormido en la direccion.
    let end = Instant::now() + Duration::from_secs(10);
    while js(&mut w, "String(Atomics.notify(a, 0))") != "1" {
        assert!(Instant::now() < end, "el worker no llego a esperar");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(wait_log(&mut w, &sh, 2), "listo|ok:42");
}

#[test]
fn memoria_y_modulo_de_webassembly_van_a_un_worker() {
    let (mut w, sh) = isolated();
    js(
        &mut w,
        &format!(
            r#"
        window.log = [];
        const src = `
          onmessage = e => {{
            const inst = new WebAssembly.Instance(e.data.mod, {{ env: {{ mem: e.data.mem }} }});
            for (let i = 0; i < 20000; i++) inst.exports.add(0);
            postMessage([e.data.mem.buffer instanceof SharedArrayBuffer, e.data.mem.buffer.byteLength]);
          }};
        `;
        window.mem = new WebAssembly.Memory({{ initial: 1, maximum: 1, shared: true }});
        window.mod = new WebAssembly.Module({ADD_MODULE});
        window.inst = new WebAssembly.Instance(mod, {{ env: {{ mem }} }});
        const wk = new Worker(URL.createObjectURL(new Blob([src], {{ type: 'text/javascript' }})));
        wk.onmessage = e => log.push(e.data.join(','));
        wk.postMessage({{ mem, mod }});
        for (let i = 0; i < 20000; i++) inst.exports.add(0);
        "#
        ),
    );
    assert_eq!(wait_log(&mut w, &sh, 1), "true,65536");
    // Las sumas de los dos hilos, sin perder ninguna.
    assert_eq!(js(&mut w, "String(new Int32Array(mem.buffer)[0])"), "40000");
}
