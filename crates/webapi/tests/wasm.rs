//! API JS de WebAssembly por la fachada: modulos, instancias, valores, memoria visible desde las
//! importaciones, trampas e interrupciones sin dejar el runtime a medias, excepciones que cruzan,
//! CSP, el tope de memoria y la memoria de WebAssembly no transferible.
#![forbid(unsafe_code)]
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
        // Un modulo sin memoria compartida si se clona dentro de su agent cluster, sin aislamiento.
        const clon = structuredClone(new WebAssembly.Module({add}));
        eq(clon instanceof WebAssembly.Module, true);
        eq(new WebAssembly.Instance(clon).exports.add(2, 3), 5);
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

fn win_csp(csp: &str) -> rsm_webapi::Window {
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), csp: vec![csp.into()], ..Default::default() };
    window_with("<!DOCTYPE html><html><body></body></html>", opts).0
}

#[test]
fn csp_eval_y_wasm_miran_script_src_y_no_script_src_elem() {
    let module = format!("try {{ new WebAssembly.Module({}); 'si' }} catch (e) {{ e.name }}", bytes(ADD));
    let timer = "globalThis.t = 0; setTimeout('globalThis.t = 1', 0); 'x'";
    // script-src-elem no cuenta para eval ni WebAssembly: manda script-src.
    let mut w = win_csp("script-src-elem 'self' 'unsafe-eval' 'wasm-unsafe-eval'; script-src 'self'");
    assert_eq!(js(&mut w, &module), "CompileError");
    js(&mut w, timer);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "String(t)"), "0");
    let mut w = win_csp("script-src-elem 'self'; script-src 'self' 'unsafe-eval'");
    assert_eq!(js(&mut w, &module), "si");
    js(&mut w, timer);
    w.run_tasks(100);
    assert_eq!(js(&mut w, "String(t)"), "1");
    // Sin script-src, default-src.
    let mut w = win_csp("script-src-elem 'self' 'wasm-unsafe-eval'; default-src 'self'");
    assert_eq!(js(&mut w, &module), "CompileError");
    let mut w = win_csp("default-src 'self' 'wasm-unsafe-eval'");
    assert_eq!(js(&mut w, &module), "si");
}

#[test]
fn instanciar_un_modulo_ya_compilado_bajo_csp() {
    let mut w = win();
    js(&mut w, &format!("globalThis.m = new WebAssembly.Module({add}); globalThis.r = []; new WebAssembly.Instance(m).exports.add(1, 1)", add = bytes(ADD)));
    // La politica llega despues (como un <meta>): un modulo ya compilado tampoco se instancia.
    w.add_csp("script-src 'self'");
    assert_eq!(js(&mut w, "try { new WebAssembly.Instance(m); 'si' } catch (e) { e.name }"), "CompileError");
    js(&mut w, "WebAssembly.instantiate(m).then(() => r.push('si'), e => r.push(e.name)); 'x'");
    w.run_tasks(100);
    assert_eq!(js(&mut w, "r.join()"), "CompileError");
}

#[test]
fn csp_en_los_workers() {
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), csp: vec!["script-src 'self' blob:".into()], ..Default::default() };
    let (mut w, sh) = window_with("<!DOCTYPE html><html><body></body></html>", opts);
    js(
        &mut w,
        &format!(
            r#"
        window.log = [];
        const src = `
          let r;
          try {{ new WebAssembly.Module(new Uint8Array([{add}])); r = 'si'; }} catch (e) {{ r = e.name; }}
          postMessage(r + ':' + WebAssembly.validate(new Uint8Array([{add}])));
        `;
        const wk = new Worker(URL.createObjectURL(new Blob([src], {{ type: 'text/javascript' }})));
        wk.onmessage = e => log.push(e.data);
        wk.onerror = e => log.push('error: ' + e.message);
        "#,
            add = {
                let v = sexp::parse(ADD.as_bytes()).expect("texto");
                let b = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
                b.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(",")
            }
        ),
    );
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while js(&mut w, "String(log.length)") == "0" {
        assert!(std::time::Instant::now() < end, "el worker no contesto; consola: {:?}", sh.console.borrow());
        w.run_tasks(1000);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(js(&mut w, "log[0]"), "CompileError:true");
}

#[test]
fn intrinsecos_cambiados_por_la_pagina_no_confunden_al_pegamento() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        const m = new WebAssembly.Module({mem});
        const tab = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        // La pagina rompe la iteracion de arrays, los getters de indices y Promise.
        const iter = Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator] = function* () {{ yield 'memory'; yield 'memory'; yield tab; yield 0; yield 0; }};
        Object.defineProperty(Array.prototype, '5', {{ get() {{ return 'trampa'; }}, configurable: true }});
        const then = Promise.prototype.then;
        let thens = 0;
        Promise.prototype.then = function (...a) {{ thens++; return Reflect.apply(then, this, a); }};
        Object.defineProperty(Promise, Symbol.species, {{ get() {{ thens += 100; return Promise; }}, configurable: true }});
        const i = new WebAssembly.Instance(m, {{ js: {{ peek: () => 1, grow() {{}} }} }});
        eq(i.exports.mem instanceof WebAssembly.Memory, true);
        eq(typeof i.exports.store, 'function');
        eq(Object.keys(i.exports).length, 7);
        eq(i.exports.load(0), 42);
        const imps = WebAssembly.Module.imports(m);
        eq(imps.length, 2);
        eq(imps[0].kind, 'function');
        WebAssembly.compile({add});
        eq(thens, 0, 'compile no pasa por Promise.prototype.then ni Symbol.species');
        Array.prototype[Symbol.iterator] = iter;
        delete Array.prototype[5];
        Promise.prototype.then = then;
        delete Promise[Symbol.species];
        "#,
            mem = bytes(MEM),
            add = bytes(ADD)
        ),
    );
}

#[test]
fn una_pagina_no_alcanza_la_memoria_privada_de_otra_instancia() {
    // A tiene una memoria sin exportar con un secreto. La pagina rompe la iteracion de arrays para que
    // el pegamento crea que la importacion de memoria de B es una global y le pasa una Global cuya asa
    // (0) coincide con la de la memoria de A: ni el pegamento (que ya no desestructura) ni las nativas
    // (que exigen un asa de memoria que JS haya recibido) dejan enlazarla.
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        const a = new WebAssembly.Instance(new WebAssembly.Module({a}));
        eq(a.exports.secret(), 0);
        const mb = new WebAssembly.Module({b});
        const g = new WebAssembly.Global({{ value: 'i32' }}, 0);
        const iter = Array.prototype[Symbol.iterator];
        Array.prototype[Symbol.iterator] = function* () {{ yield 'js'; yield 'm'; yield 'global'; yield 'i32'; yield false; }};
        let r;
        try {{ r = new WebAssembly.Instance(mb, {{ js: {{ m: g }} }}).exports.peek(); }} catch (e) {{ r = e.name; }}
        Array.prototype[Symbol.iterator] = iter;
        eq(r, 'LinkError');
        const tab = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        throws(() => new WebAssembly.Instance(mb, {{ js: {{ m: tab }} }}), 'LinkError');
        eq(new WebAssembly.Instance(mb, {{ js: {{ m: new WebAssembly.Memory({{ initial: 1 }}) }} }}).exports.peek(), 0);
        "#,
            a = bytes(r#"(module (memory 1) (data (i32.const 0) "\2a") (func (export "secret") (result i32) (i32.const 0)))"#),
            b = bytes(r#"(module (import "js" "m" (memory 1)) (func (export "peek") (result i32) (i32.load8_u (i32.const 0))))"#)
        ),
    );
}

#[test]
fn memoria_de_otra_instancia_creada_dentro_de_una_importacion() {
    // A llama a una importacion que instancia B (con su memoria exportada); despues A llama a una funcion
    // de B por una tabla compartida, que escribe y lee en la memoria de B: tiene que estar prestada y
    // ser la de verdad, no un almacen vacio.
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        const tab = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        let b;
        const a = new WebAssembly.Instance(new WebAssembly.Module({a}), {{ js: {{ tab, make() {{
          if (b) return;
          b = new WebAssembly.Instance(new WebAssembly.Module({b}), {{ js: {{ tab }} }});
          new Uint8Array(b.exports.mem.buffer)[5] = 77;
        }} }} }});
        for (let k = 0; k < 3; k++) {{
          eq(a.exports.run(), 77 + 1000 * (k + 1));
          eq(new Uint8Array(b.exports.mem.buffer)[6], k + 1);
          eq(b.exports.mem.buffer.byteLength, 65536);
        }}
        "#,
            a = bytes(
                r#"(module (import "js" "tab" (table 1 funcref)) (import "js" "make" (func $make)) (type $t (func (result i32)))
                (func (export "run") (result i32) (call $make) (call_indirect (type $t) (i32.const 0))))"#
            ),
            b = bytes(
                r#"(module (import "js" "tab" (table 1 funcref)) (memory (export "mem") 1) (elem (i32.const 0) $g)
                (func $g (result i32)
                  (i32.store8 (i32.const 6) (i32.add (i32.load8_u (i32.const 6)) (i32.const 1)))
                  (i32.add (i32.load8_u (i32.const 5)) (i32.mul (i32.load8_u (i32.const 6)) (i32.const 1000)))))"#
            )
        ),
    );
}

#[test]
fn desvios_del_estandar_corregidos() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        // Una funcion de JS importada y reexportada es una Exported Function: cabe en una tabla.
        const js = () => 5;
        const i = new WebAssembly.Instance(new WebAssembly.Module({re}), {{ js: {{ f: js }} }});
        const f = i.exports.f;
        eq(f === js, false);
        eq(f(), 5);
        const tab = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        tab.set(0, f);
        eq(tab.get(0), f);
        throws(() => tab.set(0, js), 'TypeError');
        // ToNumber de WebIDL: un BigInt es TypeError.
        throws(() => new WebAssembly.Memory({{ initial: 1n }}), 'TypeError');
        throws(() => tab.get(0n), 'TypeError');
        // Un grow que falla no separa el buffer.
        const mem = new WebAssembly.Memory({{ initial: 1, maximum: 2 }});
        const buf = mem.buffer;
        throws(() => mem.grow(5), 'RangeError');
        eq(buf.byteLength, 65536);
        eq(mem.buffer, buf);
        // Los errores no dependen de String.prototype.slice.
        const slice = String.prototype.slice;
        String.prototype.slice = () => 'trampa';
        try {{ new WebAssembly.Module(new Uint8Array([1, 2, 3])); }} catch (e) {{ eq(e instanceof WebAssembly.CompileError, true); eq(e.message === 'trampa', false); }}
        String.prototype.slice = slice;
        "#,
            re = bytes(r#"(module (import "js" "f" (func $f (result i32))) (export "f" (func $f)))"#)
        ),
    );
}

#[test]
fn excepciones_con_etiquetas_de_js() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        // Firma "i" (y la vacia): no son errores.
        const tag = new WebAssembly.Tag({{ parameters: ['i32'] }});
        const e = new WebAssembly.Exception(tag, [42]);
        eq(e.getArg(tag, 0), 42);
        eq(e.is(tag), true);
        const empty = new WebAssembly.Tag({{ parameters: [] }});
        eq(new WebAssembly.Exception(empty, []).is(empty), true);
        eq(e.is(empty), false);
        throws(() => e.getArg(empty, 0), 'TypeError');
        throws(() => e.getArg(tag, 1), 'RangeError');
        // Lanzada desde WebAssembly y atrapada en JS; y lanzada desde JS y atrapada en WebAssembly.
        const i = new WebAssembly.Instance(new WebAssembly.Module({m}), {{ js: {{ tag, thrower: () => {{ throw new WebAssembly.Exception(tag, [7]); }} }} }});
        try {{ i.exports.throw(5); assert(false); }} catch (x) {{
          eq(x instanceof WebAssembly.Exception, true);
          eq(x.is(tag), true);
          eq(x.getArg(tag, 0), 5);
        }}
        eq(i.exports.catch_it(), 7);
        "#,
            m = bytes(
                r#"(module (import "js" "tag" (tag $t (param i32))) (import "js" "thrower" (func $thrower))
                (func (export "throw") (param i32) (throw $t (local.get 0)))
                (func (export "catch_it") (result i32) (block $h (result i32) (try_table (catch $t $h) (call $thrower)) (i32.const -1))))"#
            )
        ),
    );
}

#[test]
fn las_nativas_rechazan_asas_no_expuestas() {
    // Las nativas se llaman directamente, sin `wasm.js`: con asas de objetos que existen en el almacen pero
    // que JS no ha recibido, con asas de otro tipo y con asas que no son enteros exactos.
    rsm_webapi::wasm_keep_natives_for_tests();
    let mut w = win();
    let n = rsm_webapi::wasm_natives_for_tests(w.runtime()).expect("nativas");
    let g = w.runtime().global_object();
    w.runtime().set_property(g, "N", n).expect("N");
    check(
        &mut w,
        &format!(
            r#"
        const bad = (r) => typeof r === 'string' && (r[0] === 'T' || r[0] === 'L') && r[1] === ':';
        // Tabla 0 y global 0 expuestas; despues una instancia con memoria 0, tabla 1, global 1, etiqueta 1
        // y funcion 0 privadas.
        const t = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        const gl = new WebAssembly.Global({{ value: 'i32', mutable: true }}, 0);
        new WebAssembly.Instance(new WebAssembly.Module({private}));
        for (const r of [N.memBuffer(0), N.memGrow(0, 1), N.memInfo(0),
                         N.tabInfo(1), N.tabGet(1, 0), N.tabSet(1, 0, [null]), N.tabGrow(1, 1, [null]),
                         N.globGet(1), N.globSet(1, [5]), N.globType(1),
                         N.tagSig(1), N.exnNew(1, [], {{}}), N.exnInfo(0), N.call(0, [])]) {{
          eq(bad(r), true, String(r));
        }}
        // Asas inexactas.
        for (const h of [0.5, -1, NaN, Infinity, '0', 4294967296, null, undefined]) eq(bad(N.tabInfo(h)), true, String(h));
        // Las expuestas si valen.
        eq(Array.isArray(N.tabInfo(0)), true);
        eq(Array.isArray(N.globType(0)), true);
        // Importar por asa: solo objetos expuestos del tipo que pide el modulo.
        const m = N.compile({imp});
        eq(typeof m, 'number');
        eq(bad(N.instantiate(m, [0])), true);
        const mem = new WebAssembly.Memory({{ initial: 1 }});
        eq(Array.isArray(N.instantiate(m, [1])), true);
        "#,
            private = bytes(r#"(module (memory 1) (table 1 funcref) (global (mut i32) (i32.const 0)) (tag) (func))"#),
            imp = bytes(r#"(module (import "js" "m" (memory 1)))"#)
        ),
    );
}

#[test]
fn los_argumentos_que_faltan_no_salen_de_array_prototype() {
    let mut w = win();
    check(
        &mut w,
        &format!(
            r#"
        const m = new WebAssembly.Module({mem});
        const tag = new WebAssembly.Tag({{ parameters: [] }});
        Object.defineProperty(Array.prototype, '0', {{ get() {{ return {{ initial: 1, element: 'anyfunc', value: 'i32', parameters: [] }}; }}, configurable: true }});
        Object.defineProperty(Array.prototype, '1', {{ get() {{ return {{ js: {{ peek: () => 1, grow() {{}} }} }}; }}, configurable: true }});
        Object.defineProperty(Array.prototype, '2', {{ get() {{ return {{ traceStack: true }}; }}, configurable: true }});
        // Sin push: con el getter de '0' en Array.prototype, asignar indices lanza.
        let r = '';
        const t = (f) => {{ try {{ f(); r += 'si,'; }} catch (e) {{ r += e.name + ','; }} }};
        t(() => new WebAssembly.Instance(m));
        t(() => new WebAssembly.Memory());
        t(() => new WebAssembly.Table());
        t(() => new WebAssembly.Global());
        t(() => new WebAssembly.Tag());
        t(() => new WebAssembly.Module());
        const e = new WebAssembly.Exception(tag, []);
        delete Array.prototype[0];
        delete Array.prototype[1];
        delete Array.prototype[2];
        eq(r, 'TypeError,TypeError,TypeError,TypeError,TypeError,TypeError,');
        eq(Object.prototype.hasOwnProperty.call(e, 'stack'), false);
        "#,
            mem = bytes(MEM)
        ),
    );
}

/// Un `memory.grow` que no cabe deja el `ArrayBuffer` que JS tiene (sus bytes estan en el mientras tanto).
#[test]
fn un_grow_que_no_cabe_no_separa_el_buffer() {
    let mut w = win();
    check(
        &mut w,
        r#"
        const mem = new WebAssembly.Memory({ initial: 1, maximum: 2 });
        const buf = mem.buffer;
        throws(() => mem.grow(2), 'RangeError');
        eq(mem.buffer, buf);
        eq(buf.byteLength, 65536);
        eq(mem.grow(1), 1);
        eq(mem.buffer.byteLength, 131072);
        const full = mem.buffer;
        throws(() => mem.grow(1), 'RangeError');
        eq(mem.buffer, full);
        eq(full.byteLength, 131072);
        "#,
    );
}
