//! La memoria de WebAssembly que nadie alcanza se devuelve: el recolector de JS y el almacen marcan juntos,
//! tambien en ciclos entre los dos lados, y lo alcanzado desde cualquiera de ellos sigue igual. En su
//! propio binario: mide el presupuesto del proceso, asi que sus pruebas van de una en una.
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

use std::sync::{Mutex, MutexGuard};

const MB: u64 = 1 << 20;

/// Bytes de un modulo en WAT como literal de JS.
fn bytes(text: &str) -> String {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let b = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
    format!("new Uint8Array([{}])", b.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(","))
}

/// 16 MiB de memoria propia, con una marca, y algo que la lee.
const BIG: &str = r#"(module
  (memory (export "mem") 256)
  (data (i32.const 0) "\2a")
  (func (export "read") (result i32) (i32.load8_u (i32.const 0))))"#;

/// Una ventana con `gc()` (recoleccion completa) a mano del script.
fn win() -> (MutexGuard<'static, ()>, rsm_webapi::Window) {
    static ONE: Mutex<()> = Mutex::new(());
    let one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    rsm_webapi::set_wasm_memory_cap(256 * MB);
    let mut w = window().0;
    let rt = w.runtime();
    let gc = rt.new_function("gc", 0, |rt, _| {
        rt.collect_garbage();
        Ok(rsm_js::Value::UNDEFINED)
    });
    let g = rt.global_object();
    rt.set_property(g, "gc", gc).expect("gc");
    (one, w)
}

/// Recoge sin nada del script en la pila y devuelve lo que WebAssembly sigue teniendo.
fn in_use(w: &mut rsm_webapi::Window) -> u64 {
    w.runtime().collect_garbage();
    w.runtime().collect_garbage();
    rsm_webapi::wasm_memory_in_use()
}

#[test]
fn discarded_memories_and_instances_give_back_their_budget() {
    let (_one, mut w) = win();
    let big = bytes(BIG);
    check(&mut w, &format!("globalThis.m = new WebAssembly.Module({big});"));
    let base = in_use(&mut w);
    check(&mut w, "for (let i = 0; i < 10; i++) new WebAssembly.Memory({ initial: 256 });");
    assert_eq!(in_use(&mut w), base, "memorias sueltas");
    check(&mut w, "for (let i = 0; i < 10; i++) new WebAssembly.Instance(m);");
    assert_eq!(in_use(&mut w), base, "instancias sueltas");
    // Sin recoger a mano: el presupuesto lleno fuerza una recoleccion y el reintento cabe.
    check(&mut w, "for (let i = 0; i < 100; i++) new WebAssembly.Instance(m); for (let i = 0; i < 100; i++) new WebAssembly.Memory({ initial: 256 });");
    // Los modulos tambien, y lo que costaron.
    let none = in_use(&mut w);
    check(&mut w, &format!("const b = {big}; for (let i = 0; i < 500; i++) new WebAssembly.Module(b);"));
    assert_eq!(in_use(&mut w), none, "modulos sueltos");
    check(&mut w, "delete globalThis.m;");
    assert!(in_use(&mut w) < base, "el modulo que quedaba");
}

#[test]
fn cycles_between_both_sides_are_collected() {
    let (_one, mut w) = win();
    let imports = bytes(
        r#"(module (import "js" "f" (func $f)) (memory 256) (func (export "g") (call $f))
             (table (export "t") 1 externref))"#,
    );
    check(&mut w, &format!("globalThis.m = new WebAssembly.Module({imports});"));
    let base = in_use(&mut w);
    // La importacion retiene las exportaciones, que retienen la instancia, que retiene la importacion.
    check(&mut w, "for (let i = 0; i < 5; i++) { let x; x = new WebAssembly.Instance(m, { js: { f: () => x } }).exports; }");
    assert_eq!(in_use(&mut w), base, "ciclo por una importacion");
    // Una tabla de externref con un objeto que retiene la instancia de la tabla.
    check(&mut w, "for (let i = 0; i < 5; i++) { const e = new WebAssembly.Instance(m, { js: { f() {} } }).exports; e.t.set(0, { e }); }");
    assert_eq!(in_use(&mut w), base, "ciclo por un externref");
    // Una global externref, y una memoria suelta que se retiene a si misma.
    check(
        &mut w,
        r#"for (let i = 0; i < 5; i++) {
             const mem = new WebAssembly.Memory({ initial: 256 });
             const g = new WebAssembly.Global({ value: 'externref', mutable: true });
             g.value = { g, mem };
           }"#,
    );
    assert_eq!(in_use(&mut w), base, "ciclo por una global");
}

#[test]
fn what_is_still_reached_stays_the_same() {
    let (_one, mut w) = win();
    let big = bytes(BIG);
    let table = bytes(
        r#"(module (type $t (func (result i32))) (table (export "table") 2 funcref)
             (func (export "call") (param i32) (result i32) (call_indirect (type $t) (local.get 0))))"#,
    );
    let put = bytes(
        r#"(module (import "js" "table" (table 2 funcref)) (memory 256) (data (i32.const 0) "\07")
             (func $f (result i32) (i32.load8_u (i32.const 0))) (elem (i32.const 1) $f))"#,
    );
    let base = in_use(&mut w);
    check(
        &mut w,
        &format!(
            r#"
        // Solo queda una funcion exportada.
        globalThis.read = new WebAssembly.Instance(new WebAssembly.Module({big})).exports.read;
        // Una tabla viva con la funcion de otra instancia, puesta por su segmento.
        globalThis.owner = new WebAssembly.Instance(new WebAssembly.Module({table})).exports;
        new WebAssembly.Instance(new WebAssembly.Module({put}), {{ js: {{ table: owner.table }} }});
        // Y otra puesta desde JS, con una propiedad de la pagina: tiene que volver la misma.
        let e = new WebAssembly.Instance(new WebAssembly.Module({big})).exports;
        e.read.mark = 'x';
        owner.table.set(0, e.read);
        e = null;
        "#
        ),
    );
    assert!(in_use(&mut w) - base >= 48 * MB);
    check(
        &mut w,
        r#"
        gc();
        eq(read(), 42);
        eq(owner.call(1), 7);
        eq(owner.call(0), 42);
        eq(owner.table.get(0).mark, 'x');
        eq(owner.table.get(0), owner.table.get(0));
        owner.table.set(0, null); owner.table.set(1, null);
        delete globalThis.read;
        "#,
    );
    assert!(in_use(&mut w) - base < MB, "vaciada la tabla, las instancias sobran");
    check(&mut w, "eq(owner.table.get(0), null); delete globalThis.owner;");
    assert_eq!(in_use(&mut w), base);
}

#[test]
fn a_buffer_keeps_the_bytes_of_its_memory() {
    let (_one, mut w) = win();
    let base = in_use(&mut w);
    check(
        &mut w,
        &format!(
            r#"
        globalThis.buf = new WebAssembly.Instance(new WebAssembly.Module({big})).exports.mem.buffer;
        gc();
        eq(buf.byteLength, 16 << 20);
        eq(new Uint8Array(buf)[0], 42);
        "#,
            big = bytes(BIG)
        ),
    );
    assert!(in_use(&mut w) - base >= 16 * MB);
    check(&mut w, "eq(new Uint8Array(buf)[0], 42); delete globalThis.buf;");
    assert_eq!(in_use(&mut w), base);
}

#[test]
fn weak_collections_see_what_both_sides_decided() {
    let (_one, mut w) = win();
    check(
        &mut w,
        &format!(
            r#"
        const make = () => new WebAssembly.Instance(new WebAssembly.Module({big})).exports.read;
        const table = new WebAssembly.Table({{ element: 'anyfunc', initial: 1 }});
        globalThis.table = table;
        globalThis.seen = [];
        globalThis.registry = new FinalizationRegistry((v) => seen.push(v));
        globalThis.map = new WeakMap();
        // Una retenida por la tabla y otra suelta.
        let kept = make(), lost = make();
        table.set(0, kept);
        map.set(kept, 'kept');
        registry.register(kept, 'kept');
        registry.register(lost, 'lost');
        globalThis.weakKept = new WeakRef(kept);
        globalThis.weakLost = new WeakRef(lost);
        kept = lost = null;
        "#,
            big = bytes(BIG)
        ),
    );
    w.runtime().collect_garbage();
    w.runtime().collect_garbage();
    w.run_tasks(16);
    check(
        &mut w,
        r#"
        eq(weakLost.deref(), undefined);
        const k = weakKept.deref();
        eq(k, table.get(0));
        eq(k(), 42);
        eq(map.get(k), 'kept');
        "#,
    );
    // La limpieza del registro es un trabajo aparte.
    check(&mut w, "eq(seen.join(), 'lost');");
}

#[test]
fn collecting_in_the_middle_of_things_breaks_nothing() {
    let (_one, mut w) = win();
    let module = bytes(
        r#"(module
          (import "js" "mem" (memory 1)) (import "js" "g" (global $g i32)) (import "js" "tag" (tag $t (param externref)))
          (import "js" "f" (func $f (param externref) (result externref)))
          (global $keep (mut externref) (ref.null extern))
          (func (export "run") (param externref) (result externref)
            (global.set $keep (call $f (local.get 0))) (global.get $keep))
          (func (export "throw") (param externref) (throw $t (local.get 0)))
          (func (export "global") (result i32) (i32.add (global.get $g) (i32.load8_u (i32.const 0)))))"#,
    );
    check(
        &mut w,
        &format!(
            r#"
        const m = new WebAssembly.Module({module});
        // Cada importacion se crea al leerla y recoge: nada mas la retiene.
        const imports = {{ js: {{
          get mem() {{ gc(); const x = new WebAssembly.Memory({{ initial: 1 }}); new Uint8Array(x.buffer)[0] = 2; return x; }},
          get g() {{ gc(); return 40; }},
          get tag() {{ gc(); return new WebAssembly.Tag({{ parameters: ['externref'] }}); }},
          get f() {{ gc(); return (v) => {{ gc(); return {{ got: v }}; }}; }},
        }} }};
        globalThis.done = 0;
        WebAssembly.instantiate(m, imports).then((i) => {{
          gc();
          const e = i.exports;
          eq(e.global(), 42);
          const r = e.run({{ n: 1 }});
          gc();
          eq(r.got.n, 1);
          eq(e.run('s').got, 's');
          for (let k = 0; k < 50; k++) {{
            try {{ e.throw({{ k }}); assert(false); }} catch (x) {{ gc(); assert(x instanceof WebAssembly.Exception, String(x)); }}
          }}
          done = 1;
        }});
        "#
        ),
    );
    w.run_tasks(16);
    check(&mut w, "eq(done, 1);");
}

#[test]
fn a_freed_handle_never_names_what_takes_its_place() {
    rsm_webapi::wasm_keep_natives_for_tests();
    let (_one, mut w) = win();
    let n = rsm_webapi::wasm_natives_for_tests(w.runtime()).expect("nativas");
    let g = w.runtime().global_object();
    w.runtime().set_property(g, "N", n).expect("N");
    check(
        &mut w,
        r#"
        new WebAssembly.Memory({ initial: 1 });
        globalThis.old = N.memNew(1, undefined, false, {});
        assert(Array.isArray(N.memInfo(old)));
        "#,
    );
    in_use(&mut w);
    check(
        &mut w,
        r#"
        const bad = (r) => typeof r === 'string' && r[0] === 'T';
        assert(bad(N.memInfo(old)), 'suelta');
        // La nueva ocupa el mismo hueco con otra asa.
        const held = {}, again = N.memNew(2, undefined, false, held), other = {}, more = N.memNew(3, undefined, false, other);
        assert(again !== old && more !== old);
        assert(again % 4294967296 === old % 4294967296 || more % 4294967296 === old % 4294967296, 'hueco reutilizado');
        assert(bad(N.memInfo(old)) && bad(N.memGrow(old, 1)) && bad(N.memBuffer(old)), 'la vieja sigue sin valer');
        eq(N.memInfo(again)[0], 2);
        "#,
    );
}

#[test]
fn a_loop_of_refused_reservations_does_not_collect_each_time() {
    let (_one, mut w) = win();
    check(&mut w, "globalThis.mem = new WebAssembly.Memory({ initial: 1 }); globalThis.hog = new WebAssembly.Memory({ initial: 4000 });");
    let before = w.runtime().gc_count();
    check(
        &mut w,
        r#"
        for (let i = 0; i < 200; i++) {
          throws(() => mem.grow(1000), 'RangeError');
          throws(() => new WebAssembly.Memory({ initial: 1000 }), 'RangeError');
        }
        "#,
    );
    let collections = w.runtime().gc_count() - before;
    assert!(collections < 20, "{collections} recolecciones para 400 rechazos");
}

#[test]
fn a_page_that_only_looks_at_webassembly_registers_nothing() {
    let (_one, mut w) = win();
    check(
        &mut w,
        r#"
        assert(typeof WebAssembly.instantiate === 'function' && 'JSTag' in WebAssembly);
        assert(WebAssembly.validate(new Uint8Array([0, 97, 115, 109, 1, 0, 0, 0])));
        "#,
    );
    assert_eq!(w.runtime().embedded_count(), 0);
    check(
        &mut w,
        r#"
        const d = Object.getOwnPropertyDescriptor(WebAssembly, 'JSTag');
        eq([d.writable, d.enumerable, d.configurable, 'get' in d].join(), 'false,true,true,false');
        assert(d.value instanceof WebAssembly.Tag && WebAssembly.JSTag === d.value);
        "#,
    );
}
