//! API JS de WebAssembly por la fachada: modulos, instancias, valores, memoria visible desde las
//! importaciones, trampas e interrupciones sin dejar el runtime a medias, excepciones que cruzan,
//! CSP, el tope de memoria y la memoria de WebAssembly no transferible.

#![allow(dead_code)]

mod common;
use common::*;

#[path = "../../wasm/examples/wast/instr.rs"]
mod instr;
#[path = "../../wasm/examples/wast/names.rs"]
mod names;
#[path = "../../wasm/examples/wast/nums.rs"]
mod nums;
#[path = "../../wasm/examples/wast/sexp.rs"]
mod sexp;
#[path = "../../wasm/examples/wast/wat.rs"]
mod wat;

/// Bytes de un modulo en WAT como literal de JS (`new Uint8Array([...])`).
fn bytes(text: &str) -> String {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let b = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
    format!("new Uint8Array([{}])", b.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
}

const ADD: &str = r#"(module
  (func (export "add") (param i32 i32) (result i32) (i32.add (local.get 0) (local.get 1)))
  (func (export "add64") (param i64 i64) (result i64) (i64.add (local.get 0) (local.get 1)))
  (func (export "boom") unreachable))"#;

const MEM: &str = r#"(module
  (import "js" "peek" (func $peek (result i32)))
  (import "js" "grow" (func $grow))
  (memory (export "mem") 1 4)
  (data (i32.const 0) "\2a")
  (func (export "store") (param i32 i32) (i32.store8 (local.get 0) (local.get 1)))
  (func (export "load") (param i32) (result i32) (i32.load8_u (local.get 0)))
  (func (export "size") (result i32) (memory.size))
  (func (export "grow_then_peek") (result i32) (drop (memory.grow (i32.const 1))) (i32.store8 (i32.const 65536) (i32.const 7)) (call $peek))
  (func (export "js_grows") (result i32) (call $grow) (i32.store8 (i32.const 131072) (i32.const 9)) (i32.add (memory.size) (i32.load8_u (i32.const 131072))))
  (func (export "peek_after_store") (result i32) (i32.store8 (i32.const 1) (i32.const 99)) (call $peek)))"#;

const NEST: &str = r#"(module
  (import "js" "f" (func $f))
  (func (export "outer") (call $f))
  (func (export "trap") unreachable)
  (func (export "spin") (loop $l (br $l))))"#;

fn win() -> rsm_webapi::Window {
    window().0
}

#[test]
fn modulos_instancias_y_valores() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        eq(typeof WebAssembly, 'object');
        eq(Object.prototype.toString.call(WebAssembly), '[object WebAssembly]');
        const b = {add};
        eq(WebAssembly.validate(b), true);
        eq(WebAssembly.validate(new Uint8Array([0, 97, 115, 109, 2, 0, 0, 0])), false);
        throws(() => new WebAssembly.Module(new Uint8Array([1, 2, 3])), 'CompileError');
        throws(() => WebAssembly.Module(b), 'TypeError');
        const m = new WebAssembly.Module(b);
        eq(WebAssembly.Module.exports(m).map(e => e.name + ':' + e.kind).join(), 'add:function,add64:function,boom:function');
        const i = new WebAssembly.Instance(m);
        eq(i.exports.add(2, 3), 5);
        eq(i.exports.add.length, 2);
        eq(i.exports.add.name, '0');
        eq(i.exports.add, i.exports.add);
        eq(i.exports.add64(1n << 40n, 5n), (1n << 40n) + 5n);
        eq(i.exports.add64(-1n, 0n), -1n);
        throws(() => i.exports.add64(1, 2), 'TypeError');
        throws(() => new i.exports.add(), 'TypeError');
        eq(Object.isFrozen(i.exports), true);
        eq(Object.getPrototypeOf(i.exports), null);
        throws(() => i.exports.boom(), 'RuntimeError');
        assert(new WebAssembly.RuntimeError('x') instanceof Error);
        eq(WebAssembly.RuntimeError.prototype.name, 'RuntimeError');
        "#,
            add = bytes(ADD)
        ),
    );
}

#[test]
fn promesas_e_importaciones_que_faltan() {
    let mut w = win();
    js(
        &mut w,
        &format!(
            r#"
        globalThis.r = [];
        WebAssembly.instantiate({mem}, {{ js: {{ peek: () => 1, grow() {{}} }} }}).then(x => r.push(x.instance.exports.load(0)));
        WebAssembly.instantiate({mem}, {{}}).catch(e => r.push(e.name));
        WebAssembly.compile(1).catch(e => r.push(e.name));
        "#,
            mem = bytes(MEM)
        ),
    );
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join()"), "42,TypeError,TypeError");
}

#[test]
fn la_memoria_se_ve_entera_durante_las_importaciones() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        let mem;
        const imp = {{ js: {{
          peek: () => {{ const u = new Uint8Array(mem.buffer); return u[1] * 1000 + (u.length > 65536 ? u[65536] : 0) + mem.buffer.byteLength / 65536; }},
          grow: () => {{ mem.grow(1); }},
        }} }};
        const i = new WebAssembly.Instance(new WebAssembly.Module({mem}), imp);
        mem = i.exports.mem;
        const b0 = mem.buffer;
        eq(new Uint8Array(b0)[0], 42);
        // La importacion ve lo que WebAssembly acaba de escribir.
        eq(i.exports.peek_after_store(), 99001);
        // WebAssembly crece antes de llamar: la importacion ve la memoria nueva entera.
        eq(i.exports.grow_then_peek(), 99000 + 7 + 2);
        eq(b0.byteLength, 0, 'el buffer viejo queda separado');
        eq(mem.buffer.byteLength, 2 * 65536);
        // JS crece dentro de la importacion: WebAssembly sigue con la memoria nueva.
        eq(i.exports.js_grows(), 3 + 9);
        eq(mem.buffer.byteLength, 3 * 65536);
        eq(new Uint8Array(mem.buffer)[131072], 9);
        // Desde JS: crece y separa.
        const b1 = mem.buffer;
        eq(mem.grow(0), 3);
        eq(b1.byteLength, 0);
        throws(() => mem.grow(10), 'RangeError');
        "#,
            mem = bytes(MEM)
        ),
    );
}

#[test]
fn trampa_dentro_de_una_importacion_anidada_y_excepcion_de_js() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        let inner;
        const err = new Error('desde JS');
        let mode = 'trap';
        const i = new WebAssembly.Instance(new WebAssembly.Module({nest}), {{ js: {{ f: () => {{ if (mode === 'trap') inner(); else throw err; }} }} }});
        inner = i.exports.trap;
        // WebAssembly -> JS -> WebAssembly (trampa) -> sale como RuntimeError.
        throws(() => i.exports.outer(), 'RuntimeError');
        // Una excepcion de JS atraviesa WebAssembly y llega intacta.
        mode = 'throw';
        try {{ i.exports.outer(); assert(false); }} catch (e) {{ eq(e, err); }}
        // El runtime sigue entero.
        mode = 'trap';
        throws(() => i.exports.outer(), 'RuntimeError');
        eq([1, 2, 3].map(x => x * 2).join(), '2,4,6');
        "#,
            nest = bytes(NEST)
        ),
    );
}

#[test]
fn interrupcion_con_la_memoria_prestada() {
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), task_time_limit: std::time::Duration::from_millis(200), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    js(
        &mut w,
        &format!(
            r#"
        globalThis.m = new WebAssembly.Instance(new WebAssembly.Module({mem}), {{ js: {{ peek: () => 0, grow() {{}} }} }});
        globalThis.n = new WebAssembly.Instance(new WebAssembly.Module({nest}), {{ js: {{ f() {{}} }} }});
        globalThis.buf = m.exports.mem.buffer; 'ok'
        "#,
            mem = bytes(MEM),
            nest = bytes(NEST)
        ),
    );
    // Un bucle infinito en WebAssembly se corta como un script.
    assert!(w.eval("n.exports.spin()", "spin.js").is_err());
    // La memoria no se quedo prestada ni a medias.
    assert_eq!(js(&mut w, "buf.byteLength + ':' + new Uint8Array(buf)[0] + ':' + m.exports.load(0)"), "65536:42:42");
}

#[test]
fn la_memoria_de_wasm_no_se_transfiere() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        let mem;
        let inside = null;
        const i = new WebAssembly.Instance(new WebAssembly.Module({mem}), {{ js: {{
          peek: () => {{ try {{ structuredClone(mem.buffer, {{ transfer: [mem.buffer] }}); inside = 'no lanzo'; }} catch (e) {{ inside = e.name; }} return 0; }},
          grow() {{}},
        }} }});
        mem = i.exports.mem;
        // Sin prestar: transferirlo falla; copiarlo si se puede.
        throws(() => structuredClone(mem.buffer, {{ transfer: [mem.buffer] }}), 'DataCloneError');
        throws(() => postMessage('x', '*', [mem.buffer]), 'DataCloneError');
        eq(mem.buffer.byteLength, 65536);
        eq(new Uint8Array(structuredClone(mem.buffer))[0], 42);
        // Dentro de una importacion (la memoria esta ensenada, no prestada): tampoco.
        i.exports.peek_after_store();
        eq(inside, 'DataCloneError');
        eq(mem.buffer.byteLength, 65536);
        // Un modulo tampoco se clona fuera de su agent cluster (de momento, nunca).
        throws(() => structuredClone(new WebAssembly.Module({add})), 'DataCloneError');
        "#,
            mem = bytes(MEM),
            add = bytes(ADD)
        ),
    );
}

#[test]
fn csp_sin_wasm_unsafe_eval() {
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), csp: vec!["script-src 'self'".into()], ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    let src = format!("try {{ new WebAssembly.Module({}); 'si' }} catch (e) {{ e.name }}", bytes(ADD));
    assert_eq!(js(&mut w, &src), "CompileError");
    assert_eq!(js(&mut w, &format!("WebAssembly.validate({})", bytes(ADD))), "true");
    let opts =
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), csp: vec!["script-src 'self' 'wasm-unsafe-eval'".into()], ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    assert_eq!(js(&mut w, &src), "si");
}

#[test]
fn pedir_mas_memoria_de_la_permitida_no_mata_el_proceso() {
    let mut w = win();
    check(
        &mut w,
        r#"
        // 4 GiB de golpe pasa del tope del proceso: RangeError, sin reservar nada.
        throws(() => new WebAssembly.Memory({ initial: 65536 }), 'RangeError');
        const m = new WebAssembly.Memory({ initial: 1, maximum: 65536 });
        eq(m.buffer.byteLength, 65536);
        throws(() => m.grow(65535), 'RangeError');
        eq(m.buffer.byteLength, 65536);
        eq(m.grow(1), 1);
        eq(m.buffer.byteLength, 2 * 65536);
        "#,
    );
}

#[test]
fn compile_streaming_exige_application_wasm() {
    let mut w = win();
    js(
        &mut w,
        &format!(
            r#"
        globalThis.r = [];
        const b = {add};
        const ok = new Response(b, {{ headers: {{ 'Content-Type': 'application/wasm' }} }});
        WebAssembly.compileStreaming(ok).then(m => r.push('ok:' + WebAssembly.Module.exports(m).length), e => r.push('mal:' + e));
        const conParametro = new Response(b, {{ headers: {{ 'Content-Type': 'Application/WASM; charset=x' }} }});
        WebAssembly.compileStreaming(conParametro).then(() => r.push('param'), e => r.push(e.name));
        WebAssembly.compileStreaming(new Response(b, {{ headers: {{ 'Content-Type': 'text/html' }} }})).then(() => r.push('si'), e => r.push(e.name));
        WebAssembly.compileStreaming(new Response(b)).then(() => r.push('si'), e => r.push(e.name));
        WebAssembly.compileStreaming(Response.error()).then(() => r.push('si'), e => r.push(e.name));
        WebAssembly.compileStreaming(new Response(b, {{ status: 404, headers: {{ 'Content-Type': 'application/wasm' }} }})).then(() => r.push('si'), e => r.push(e.name));
        WebAssembly.compileStreaming(b).then(() => r.push('si'), e => r.push(e.name));
        WebAssembly.instantiateStreaming(new Response(b, {{ headers: {{ 'Content-Type': 'application/wasm' }} }})).then(x => r.push('inst:' + x.instance.exports.add(1, 2)));
        "#,
            add = bytes(ADD)
        ),
    );
    w.run_tasks(1000);
    let r = js(&mut w, "r.slice().sort().join()");
    assert_eq!(r, "TypeError,TypeError,TypeError,TypeError,TypeError,inst:3,ok:3,param");
}

#[test]
fn tambien_en_los_workers() {
    let (mut w, sh) = window();
    js(
        &mut w,
        &format!(
            r#"
        window.log = [];
        const src = `
          const i = new WebAssembly.Instance(new WebAssembly.Module(${{JSON.stringify(Array.from({add}))}}.reduce((a, x, k) => (a[k] = x, a), new Uint8Array({len}))));
          postMessage(typeof WebAssembly.Memory + ':' + i.exports.add(40, 2));
        `;
        const wk = new Worker(URL.createObjectURL(new Blob([src], {{ type: 'text/javascript' }})));
        wk.onmessage = e => log.push(e.data);
        wk.onerror = e => log.push('error: ' + e.message);
        "#,
            add = bytes(ADD),
            len = {
                let v = sexp::parse(ADD.as_bytes()).expect("texto");
                wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat").len()
            }
        ),
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while js(&mut w, "String(log.length)") == "0" {
        assert!(std::time::Instant::now() < end, "el worker no contesto; consola: {:?}", sh.console.borrow());
        w.run_tasks(1000);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(js(&mut w, "log[0]"), "function:42");
}
