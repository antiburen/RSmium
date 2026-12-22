//! Ejecucion: trampas, presupuesto de pasos, reentrada del anfitrion, excepciones entre anfitrion y
//! WebAssembly, crecimiento de memoria y limites de pila. Los modulos se escriben en WAT con el lector
//! de la suite (`examples/wast`).
#![forbid(unsafe_code)]
#![allow(dead_code)]

#[path = "../examples/wast/instr.rs"]
mod instr;
#[path = "../examples/wast/names.rs"]
mod names;
#[path = "../examples/wast/nums.rs"]
mod nums;
#[path = "../examples/wast/sexp.rs"]
mod sexp;
#[path = "../examples/wast/wat.rs"]
mod wat;

use rsm_wasm::types::{FuncType, ValType};
use rsm_wasm::{Extern, Host, Store, Trap, TrapKind, Val};

fn wasm(text: &str) -> Vec<u8> {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let l = v[0].list().expect("modulo");
    wat::Module::build(&l[1..]).expect("wat")
}

/// Consultas de interrupcion que admite una prueba sin limite propio.
const SAFETY_CHECKS: u32 = 200;

/// Anfitrion de prueba: cuenta consultas de interrupcion y puede reentrar.
#[derive(Default)]
struct TestHost {
    checks: u32,
    limit: Option<u32>,
    reenter: Option<u32>,
    throw: Option<u32>,
    grow: Option<u32>,
}

impl Host for TestHost {
    fn call(&mut self, store: &mut Store, id: u32, args: &[Val]) -> Result<Vec<Val>, Trap> {
        match id {
            // Reentrada: llama a la funcion `reenter` con el argumento menos uno.
            1 => {
                let Val::I32(n) = args[0] else { return Ok(vec![Val::I32(-1)]) };
                let f = self.reenter.expect("funcion");
                let r = store.call(f, &[Val::I32(n - 1)], self)?;
                Ok(r)
            }
            // Lanza una excepcion de WebAssembly con la etiqueta `throw`.
            2 => {
                let e = store.alloc_exception(self.throw.expect("etiqueta"), &[Val::I32(42)]);
                Err(Trap::new(TrapKind::Exception(e)))
            }
            // Hace crecer la memoria `grow` una pagina.
            3 => {
                store.memory_grow(self.grow.expect("memoria"), 1);
                Ok(vec![])
            }
            _ => Ok(vec![]),
        }
    }

    fn check_interrupt(&mut self) -> Result<(), Trap> {
        self.checks += 1;
        match self.limit {
            Some(l) if self.checks >= l => Err(Trap::new(TrapKind::Interrupted)),
            // Sin limite pedido, un tope (unos 800 M pasos): un fallo que deje un bucle sin salida
            // hace fallar la prueba en lugar de colgarla.
            None if self.checks >= SAFETY_CHECKS => Err(Trap::new(TrapKind::Interrupted)),
            _ => Ok(()),
        }
    }
}

fn instance(store: &mut Store, host: &mut TestHost, text: &str, imports: &[Extern]) -> u32 {
    let cm = rsm_wasm::compile(&wasm(text)).expect("compila");
    store.instantiate(&cm, imports, host).expect("instancia")
}

fn func(store: &Store, inst: u32, name: &str) -> u32 {
    match store.export(inst, name) {
        Some(Extern::Func(f)) => f,
        _ => panic!("sin {name}"),
    }
}

#[test]
fn arithmetic_and_traps() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (func (export "div") (param i32 i32) (result i32) (i32.div_s (local.get 0) (local.get 1)))
            (func (export "load") (param i32) (result i32) (i32.load (local.get 0)))
            (func (export "unreachable") unreachable)
            (func $fac (export "fac") (param i64) (result i64)
              (if (result i64) (i64.eqz (local.get 0))
                (then (i64.const 1))
                (else (i64.mul (local.get 0) (call $fac (i64.sub (local.get 0) (i64.const 1))))))))"#,
        &[],
    );
    let div = func(&s, i, "div");
    assert_eq!(s.call(div, &[Val::I32(7), Val::I32(2)], &mut h), Ok(vec![Val::I32(3)]));
    assert_eq!(s.call(div, &[Val::I32(1), Val::I32(0)], &mut h).unwrap_err().kind, TrapKind::DivByZero);
    assert_eq!(s.call(div, &[Val::I32(i32::MIN), Val::I32(-1)], &mut h).unwrap_err().kind, TrapKind::IntOverflow);
    let load = func(&s, i, "load");
    assert_eq!(s.call(load, &[Val::I32(65533)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(s.call(load, &[Val::I32(-1)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(s.call(load, &[Val::I32(65532)], &mut h), Ok(vec![Val::I32(0)]));
    let u = func(&s, i, "unreachable");
    assert_eq!(s.call(u, &[], &mut h).unwrap_err().kind, TrapKind::Unreachable);
    let fac = func(&s, i, "fac");
    assert_eq!(s.call(fac, &[Val::I64(20)], &mut h), Ok(vec![Val::I64(2432902008176640000)]));
}

#[test]
fn infinite_loop_is_interrupted_and_store_stays_usable() {
    let mut s = Store::new();
    let mut h = TestHost { limit: Some(3), ..TestHost::default() };
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (func (export "spin") (loop $l (br $l)))
            (func (export "rec") (call 1))
            (func (export "one") (result i32) (i32.const 1)))"#,
        &[],
    );
    let spin = func(&s, i, "spin");
    assert_eq!(s.call(spin, &[], &mut h).unwrap_err().kind, TrapKind::Interrupted);
    // Recursion infinita: se interrumpe o se agota la pila, nunca desborda la de Rust.
    h.checks = 0;
    h.limit = None;
    let rec = func(&s, i, "rec");
    assert_eq!(s.call(rec, &[], &mut h).unwrap_err().kind, TrapKind::StackExhausted);
    let one = func(&s, i, "one");
    assert_eq!(s.call(one, &[], &mut h), Ok(vec![Val::I32(1)]));
}

#[test]
fn host_reentry_is_bounded() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let ft = FuncType { params: vec![ValType::I32], results: vec![ValType::I32] };
    let reenter = s.alloc_host_func(&ft, 1);
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (import "h" "reenter" (func $r (param i32) (result i32)))
            (func (export "f") (param i32) (result i32)
              (if (result i32) (i32.eqz (local.get 0)) (then (i32.const 7)) (else (call $r (local.get 0))))))"#,
        &[Extern::Func(reenter)],
    );
    let f = func(&s, i, "f");
    h.reenter = Some(f);
    assert_eq!(s.call(f, &[Val::I32(10)], &mut h), Ok(vec![Val::I32(7)]));
    // Mas reentradas que el limite: trampa, no desbordamiento.
    let deep = rsm_wasm::MAX_ACTIVATIONS as i32 + 10;
    assert_eq!(s.call(f, &[Val::I32(deep)], &mut h).unwrap_err().kind, TrapKind::StackExhausted);
    assert_eq!(s.call(f, &[Val::I32(3)], &mut h), Ok(vec![Val::I32(7)]));
}

#[test]
fn host_exception_is_caught_by_wasm() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let tag = s.alloc_tag(&FuncType { params: vec![ValType::I32], results: vec![] });
    let thrower = s.alloc_host_func(&FuncType::default(), 2);
    h.throw = Some(tag);
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (import "h" "tag" (tag $t (param i32)))
            (import "h" "throw" (func $throw))
            (func (export "catch") (result i32)
              (block $h (result i32)
                (try_table (catch $t $h) (call $throw))
                (i32.const -1)))
            (func (export "uncaught") (call $throw)))"#,
        &[Extern::Tag(tag), Extern::Func(thrower)],
    );
    let c = func(&s, i, "catch");
    assert_eq!(s.call(c, &[], &mut h), Ok(vec![Val::I32(42)]));
    let u = func(&s, i, "uncaught");
    match s.call(u, &[], &mut h).unwrap_err().kind {
        TrapKind::Exception(e) => assert_eq!(s.exception(e), Some((tag, vec![Val::I32(42)]))),
        k => panic!("{k:?}"),
    }
}

#[test]
fn memory_grown_by_host_is_seen_after_the_call() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let grow = s.alloc_host_func(&FuncType::default(), 3);
    let mem = s.alloc_memory(1, Some(4), false, false).expect("memoria");
    h.grow = Some(mem);
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (import "h" "grow" (func $grow))
            (import "h" "mem" (memory 1))
            (func (export "g") (result i32)
              (call $grow)
              (i32.store (i32.const 70000) (i32.const 5))
              (i32.add (memory.size) (i32.load (i32.const 70000)))))"#,
        &[Extern::Func(grow), Extern::Memory(mem)],
    );
    let g = func(&s, i, "g");
    assert_eq!(s.call(g, &[], &mut h), Ok(vec![Val::I32(2 + 5)]));
    assert_eq!(s.memory(mem).map(|m| m.len()), Some(2 * 65536));
}

#[test]
fn locals_and_tail_calls() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (func $count (export "count") (param i64 i64) (result i64)
              (if (result i64) (i64.eqz (local.get 0))
                (then (local.get 1))
                (else (return_call $count (i64.sub (local.get 0) (i64.const 1)) (i64.add (local.get 1) (i64.const 2))))))
            (func (export "swap") (param i32 i32) (result i32 i32) (local.get 1) (local.get 0)))"#,
        &[],
    );
    let c = func(&s, i, "count");
    // Un millon de llamadas de cola: sin crecer la pila.
    assert_eq!(s.call(c, &[Val::I64(1_000_000), Val::I64(0)], &mut h), Ok(vec![Val::I64(2_000_000)]));
    let sw = func(&s, i, "swap");
    assert_eq!(s.call(sw, &[Val::I32(1), Val::I32(2)], &mut h), Ok(vec![Val::I32(2), Val::I32(1)]));
}

#[test]
fn validate_agrees_with_compile_for_gc() {
    // GC en cuerpos y en expresiones constantes: valida, compila y se ejecuta.
    for text in [
        r#"(module (type $s (struct (field i32))) (func (export "f") (result i32) (struct.get $s 0 (struct.new $s (i32.const 1)))))"#,
        r#"(module (global anyref (ref.i31 (i32.const 1))) (func (export "f") (result i32) (i32.const 1)))"#,
    ] {
        let b = wasm(text);
        assert!(rsm_wasm::decode(&b).is_ok());
        assert!(rsm_wasm::compile(&b).is_ok());
        assert!(rsm_wasm::validate(&b).is_ok());
        let mut s = Store::new();
        let mut h = TestHost::default();
        let cm = rsm_wasm::compile(&b).expect("compila");
        let i = s.instantiate(&cm, &[], &mut h).expect("instancia");
        let f = func(&s, i, "f");
        assert_eq!(s.call(f, &[], &mut h), Ok(vec![Val::I32(1)]));
    }
    // Un modulo invalido: ni valida ni compila.
    let b = wasm(r#"(module (type $s (struct (field i32))) (func (result i64) (struct.get $s 0 (struct.new $s (i32.const 1)))))"#);
    assert!(rsm_wasm::validate(&b).is_err());
    assert!(rsm_wasm::compile(&b).is_err());
}

#[test]
fn fused_loads_match_unfused_semantics() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (data (i32.const 0) "\01\02\03\04\05\06\07\08\09\0a\0b\0c")
            (func (export "idx") (param i32 i32) (result i32) (i32.load offset=1 (i32.add (local.get 0) (i32.shl (local.get 1) (i32.const 2)))))
            (func (export "byte") (param i32 i32) (result i32) (i32.load8_u (i32.add (local.get 0) (local.get 1))))
            (func (export "shladd") (param i32 i32) (result i32) (i32.add (i32.shl (local.get 1) (i32.const 3)) (local.get 0))))"#,
        &[],
    );
    let idx = func(&s, i, "idx");
    assert_eq!(s.call(idx, &[Val::I32(0), Val::I32(1)], &mut h), Ok(vec![Val::I32(0x0908_0706)]));
    // La suma da la vuelta en 32 bits antes de sumar el desplazamiento: fuera de limites.
    assert_eq!(s.call(idx, &[Val::I32(-4), Val::I32(0)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(s.call(idx, &[Val::I32(65532), Val::I32(0)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    let byte = func(&s, i, "byte");
    assert_eq!(s.call(byte, &[Val::I32(-1), Val::I32(4)], &mut h), Ok(vec![Val::I32(4)]));
    assert_eq!(s.call(byte, &[Val::I32(65535), Val::I32(1)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    let shladd = func(&s, i, "shladd");
    assert_eq!(s.call(shladd, &[Val::I32(1), Val::I32(i32::MIN)], &mut h), Ok(vec![Val::I32(1)]));
}

#[test]
fn narrow_fused_loads_extend_like_unfused() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (data (i32.const 0) "\ff\80\01\fe")
            (func (export "s16") (param i32 i32) (result i32) (i32.load16_s (i32.add (local.get 0) (i32.shl (local.get 1) (i32.const 1)))))
            (func (export "u16") (param i32 i32) (result i32) (i32.load16_u (i32.add (local.get 0) (i32.shl (local.get 1) (i32.const 1)))))
            (func (export "s8") (param i32 i32) (result i32) (i32.load8_s offset=1 (i32.add (local.get 0) (local.get 1)))))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, a: i32, b: i32| s.call(func(s, i, n), &[Val::I32(a), Val::I32(b)], h);
    assert_eq!(call(&mut s, &mut h, "s16", 0, 0), Ok(vec![Val::I32(-32513)]));
    assert_eq!(call(&mut s, &mut h, "u16", 0, 1), Ok(vec![Val::I32(0xfe01)]));
    assert_eq!(call(&mut s, &mut h, "s16", 2, 0), Ok(vec![Val::I32(-511)]));
    assert_eq!(call(&mut s, &mut h, "s8", 0, 0), Ok(vec![Val::I32(-128)]));
    assert_eq!(call(&mut s, &mut h, "s8", -1, 3), Ok(vec![Val::I32(-2)]));
    // Fuera de limites, tambien cuando la suma da la vuelta en 32 bits.
    assert_eq!(call(&mut s, &mut h, "u16", 65535, 0).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "s16", -2, 0).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "s8", 65534, 1).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
}

/// Los saltos de vuelta cobran el presupuesto del bucle (la cabecera solo cobra al entrar): cada
/// forma de salto se interrumpe y los bucles finitos dan el mismo resultado.
/// Fusiones de la segunda tanda: direccion `(x << k) + C` o `x + C` en la carga, suma y
/// comparacion con salto, y dos comparaciones al mismo destino.
#[test]
fn constant_base_loads_and_fused_compares() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (data (i32.const 8) "\01\80\ff\7f\10\20\30\40")
            (func (export "arr16") (param i32) (result i32) (i32.load16_s offset=2 (i32.add (i32.shl (local.get 0) (i32.const 1)) (i32.const 6))))
            (func (export "arr32") (param i32) (result i32) (i32.load (i32.add (i32.const 8) (i32.shl (local.get 0) (i32.const 2)))))
            (func (export "plus") (param i32) (result i32) (i32.load8_s offset=1 (i32.add (local.get 0) (i32.const 8))))
            (func (export "sum_gt") (param i32 i32 i32) (result i32)
              (block $b (br_if $b (i32.gt_u (i32.add (local.get 0) (local.get 1)) (local.get 2))) (return (i32.const 0)))
              (i32.const 1))
            (func (export "gt_sum") (param i32 i32 i32) (result i32)
              (block $b (br_if $b (i32.gt_u (local.get 2) (i32.add (local.get 0) (local.get 1)))) (return (i32.const 0)))
              (i32.const 1))
            (func (export "outside") (param i32 i32 i32) (result i32)
              (block $b (br_if $b (i32.lt_s (local.get 0) (local.get 1))) (br_if $b (i32.gt_s (local.get 0) (local.get 2))) (return (i32.const 0)))
              (i32.const 1)))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, a: &[i32]| {
        let args: Vec<Val> = a.iter().map(|x| Val::I32(*x)).collect();
        s.call(func(s, i, n), &args, h)
    };
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    assert_eq!(call(&mut s, &mut h, "arr16", &[0]), one(-32767));
    assert_eq!(call(&mut s, &mut h, "arr16", &[1]), one(0x7fff));
    assert_eq!(call(&mut s, &mut h, "arr32", &[1]), one(0x4030_2010));
    assert_eq!(call(&mut s, &mut h, "plus", &[1]), one(-1));
    // La suma da la vuelta en 32 bits antes de sumar el desplazamiento.
    assert_eq!(call(&mut s, &mut h, "plus", &[-9]).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "arr16", &[-4]).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "arr32", &[16382]).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "sum_gt", &[2, 3, 4]), one(1));
    assert_eq!(call(&mut s, &mut h, "sum_gt", &[2, 2, 4]), one(0));
    assert_eq!(call(&mut s, &mut h, "sum_gt", &[-1, 1, 4]), one(0));
    assert_eq!(call(&mut s, &mut h, "gt_sum", &[2, 1, 4]), one(1));
    assert_eq!(call(&mut s, &mut h, "gt_sum", &[2, 2, 4]), one(0));
    for (x, want) in [(-5, 1), (0, 0), (10, 0), (11, 1)] {
        assert_eq!(call(&mut s, &mut h, "outside", &[x, 0, 10]), one(want), "{x}");
    }
}

/// Traductor: constantes a la izquierda como inmediato, division y resto por constante,
/// `select` de tres operandos escrito en la local, y la copia de una local leida antes de un
/// `local.tee` que la cambia.
#[test]
fn translator_immediates_select_and_tee() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (func (export "rsub") (param i32) (result i32) (i32.sub (i32.const 32) (local.get 0)))
            (func (export "lt") (param i32) (result i32) (i32.lt_s (i32.const 5) (local.get 0)))
            (func (export "leu") (param i32) (result i32) (i32.le_u (i32.const 5) (local.get 0)))
            (func (export "and") (param i32) (result i32) (i32.and (i32.const 0xff) (local.get 0)))
            (func (export "divs") (param i32) (result i32) (i32.div_s (local.get 0) (i32.const -3)))
            (func (export "rems") (param i32) (result i32) (i32.rem_s (local.get 0) (i32.const 3)))
            (func (export "divu") (param i32) (result i32) (i32.div_u (local.get 0) (i32.const 3)))
            (func (export "remu") (param i32) (result i32) (i32.rem_u (local.get 0) (i32.const 12)))
            (func (export "divs_m1") (param i32) (result i32) (i32.div_s (local.get 0) (i32.const -1)))
            (func (export "rems_m1") (param i32) (result i32) (i32.rem_s (local.get 0) (i32.const -1)))
            (func (export "sel") (param i32 i32 i32) (result i32) (local i32)
              (local.set 3 (select (local.get 0) (local.get 1) (local.get 2)))
              (i32.add (local.get 3) (local.get 0)))
            (func (export "sel0") (param i32 i32) (result i32) (select (local.get 0) (i32.const 0) (local.get 1)))
            (func (export "sel7") (param i32 i32) (result i32) (select (i32.const 7) (local.get 0) (local.get 1)))
            (func (export "sel64") (param i64 i32) (result i64) (select (local.get 0) (i64.const -1) (local.get 1)))
            (func (export "consts") (param i32) (result i64)
              (i64.store (local.get 0) (i64.const -1))
              (i32.store8 offset=1 (local.get 0) (i32.const 0x1234))
              (i32.store16 offset=2 (local.get 0) (i32.const 0xabcd))
              (i64.store32 offset=4 (local.get 0) (i64.const 0))
              (i64.load (local.get 0)))
            (func (export "fconsts") (param i32) (result i64)
              (f64.store (local.get 0) (f64.const 0))
              (f32.store offset=4 (local.get 0) (f32.const 1))
              (i64.store8 offset=7 (local.get 0) (i64.const 0x80))
              (i64.load (local.get 0)))
            (func (export "dec") (param i32) (result i32)
              (i32.store (local.get 0) (i32.const 10))
              (i32.store (local.get 0) (local.tee 0 (i32.add (i32.load (local.get 0)) (i32.const -1))))
              (i32.add (i32.load (i32.const 0)) (local.get 0))))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, a: &[i32]| {
        let args: Vec<Val> = a.iter().map(|x| Val::I32(*x)).collect();
        s.call(func(s, i, n), &args, h)
    };
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    assert_eq!(call(&mut s, &mut h, "rsub", &[40]), one(-8));
    assert_eq!(call(&mut s, &mut h, "lt", &[6]), one(1));
    assert_eq!(call(&mut s, &mut h, "lt", &[5]), one(0));
    assert_eq!(call(&mut s, &mut h, "leu", &[-1]), one(1));
    assert_eq!(call(&mut s, &mut h, "leu", &[4]), one(0));
    assert_eq!(call(&mut s, &mut h, "and", &[0x1234]), one(0x34));
    assert_eq!(call(&mut s, &mut h, "divs", &[-7]), one(2));
    assert_eq!(call(&mut s, &mut h, "rems", &[-7]), one(-1));
    assert_eq!(call(&mut s, &mut h, "divu", &[-1]), one(0x5555_5555));
    assert_eq!(call(&mut s, &mut h, "remu", &[-1]), one(3));
    assert_eq!(call(&mut s, &mut h, "divs_m1", &[i32::MIN]).unwrap_err().kind, TrapKind::IntOverflow);
    assert_eq!(call(&mut s, &mut h, "rems_m1", &[i32::MIN]), one(0));
    assert_eq!(call(&mut s, &mut h, "sel", &[3, 4, 1]), one(6));
    assert_eq!(call(&mut s, &mut h, "sel", &[3, 4, 0]), one(7));
    assert_eq!(call(&mut s, &mut h, "sel0", &[9, 1]), one(9));
    assert_eq!(call(&mut s, &mut h, "sel0", &[9, 0]), one(0));
    assert_eq!(call(&mut s, &mut h, "sel7", &[9, 1]), one(7));
    assert_eq!(call(&mut s, &mut h, "sel7", &[9, 0]), one(9));
    let sel64 = func(&s, i, "sel64");
    assert_eq!(s.call(sel64, &[Val::I64(5), Val::I32(0)], &mut h), Ok(vec![Val::I64(-1)]));
    assert_eq!(s.call(sel64, &[Val::I64(5), Val::I32(1)], &mut h), Ok(vec![Val::I64(5)]));
    let consts = func(&s, i, "consts");
    assert_eq!(s.call(consts, &[Val::I32(16)], &mut h), Ok(vec![Val::I64(0x0000_0000_abcd_34ff)]));
    assert_eq!(s.call(consts, &[Val::I32(65530)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    let fconsts = func(&s, i, "fconsts");
    assert_eq!(s.call(fconsts, &[Val::I32(32)], &mut h), Ok(vec![Val::I64(0x8080_0000_0000_0000u64 as i64)]));
    // La direccion del `store` es la local antes del `tee`: 9 en la direccion 0, y la local vale 9.
    assert_eq!(call(&mut s, &mut h, "dec", &[0]), one(18));
}

/// Un bucle de mas de 65 535 instrucciones que acaba en `i32.add` + `br` se cobra entero (la
/// fusion de los dos lleva el coste en 16 bits y no debe recortarlo).
#[test]
fn long_loop_ending_in_add_and_br_is_charged_in_full() {
    fn leb(mut v: u32, out: &mut Vec<u8>) {
        loop {
            let b = (v & 0x7f) as u8;
            v >>= 7;
            if v == 0 {
                out.push(b);
                return;
            }
            out.push(b | 0x80);
        }
    }
    const BODY: usize = 140_000;
    // (param $n) (local $i $acc): block loop (br_if 1 (i >= n)) acc += 1 x BODY; i += 1; br 0
    let mut code = vec![0x01, 0x02, 0x7f, 0x02, 0x40, 0x03, 0x40, 0x20, 0x01, 0x20, 0x00, 0x4f, 0x0d, 0x01];
    for _ in 0..BODY {
        code.extend([0x20, 0x02, 0x41, 0x01, 0x6a, 0x21, 0x02]);
    }
    code.extend([0x20, 0x01, 0x41, 0x01, 0x6a, 0x21, 0x01, 0x0c, 0x00, 0x0b, 0x0b, 0x0b]);
    let mut body = Vec::new();
    leb(code.len() as u32, &mut body);
    body.extend(code);
    let mut sec = vec![0x01];
    sec.extend(body);
    let mut m = b"\0asm\x01\0\0\0".to_vec();
    m.extend([0x01, 0x05, 0x01, 0x60, 0x01, 0x7f, 0x00, 0x03, 0x02, 0x01, 0x00, 0x07, 0x07, 0x01, 0x03, b'r', b'u', b'n', 0x00, 0x00, 0x0a]);
    leb(sec.len() as u32, &mut m);
    m.extend(sec);
    let cm = rsm_wasm::compile(&m).expect("compila");
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = s.instantiate(&cm, &[], &mut h).expect("instancia");
    // 200 vueltas de unas 140 000 instrucciones: 28 M, unas 6 consultas (una cada 4 M).
    assert_eq!(s.call(func(&s, i, "run"), &[Val::I32(200)], &mut h), Ok(vec![]));
    assert!(h.checks >= 6, "consultas de interrupcion: {}", h.checks);
}

#[test]
fn back_edges_charge_the_loop_budget() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (func (export "br_if") (param i32) (loop $l (br_if $l (local.get 0))))
            (func (export "br_if_not") (param i32) (loop $l (br_if $l (i32.eqz (local.get 0)))))
            (func (export "cmp") (param i32 i32) (loop $l (br_if $l (i32.lt_u (local.get 0) (local.get 1)))))
            (func (export "cmpi") (param i32) (loop $l (br_if $l (i32.ne (local.get 0) (i32.const 7)))))
            (func (export "add_br") (param i32) (loop $l (local.set 0 (i32.add (local.get 0) (i32.const 1))) (br $l)))
            (func (export "table") (param i32) (loop $l (br_table $l $l (local.get 0))))
            (func (export "count") (param i32) (result i32) (local i32)
              (block $out (loop $l
                (br_if $out (i32.ge_u (local.get 1) (local.get 0)))
                (local.set 1 (i32.add (local.get 1) (i32.const 3)))
                (br $l)))
              (local.get 1)))"#,
        &[],
    );
    for (name, args) in [
        ("br_if", vec![Val::I32(1)]),
        ("br_if_not", vec![Val::I32(0)]),
        ("cmp", vec![Val::I32(0), Val::I32(1)]),
        ("cmpi", vec![Val::I32(0)]),
        ("add_br", vec![Val::I32(0)]),
        ("table", vec![Val::I32(5)]),
    ] {
        h.checks = 0;
        h.limit = Some(3);
        assert_eq!(s.call(func(&s, i, name), &args, &mut h).unwrap_err().kind, TrapKind::Interrupted, "{name}");
    }
    h.limit = None;
    assert_eq!(s.call(func(&s, i, "cmpi"), &[Val::I32(7)], &mut h), Ok(vec![]));
    assert_eq!(s.call(func(&s, i, "count"), &[Val::I32(100)], &mut h), Ok(vec![Val::I32(102)]));
}

#[test]
fn memory_budget_is_shared_charged_on_grow_and_released() {
    use rsm_wasm::{InstantiateError, MemoryBudget};
    use std::sync::Arc;
    let page = 65536u64;
    let budget = Arc::new(MemoryBudget::new(4 * page));
    let mut h = TestHost::default();
    let mut s = Store::new();
    s.set_memory_budget(budget.clone());
    let i = {
        let cm =
            rsm_wasm::compile(&wasm(r#"(module (memory 2) (func (export "grow") (param i32) (result i32) (memory.grow (local.get 0))))"#)).expect("compila");
        s.instantiate(&cm, &[], &mut h).expect("instancia")
    };
    assert_eq!(budget.used(), 2 * page);
    let grow = func(&s, i, "grow");
    assert_eq!(s.call(grow, &[Val::I32(1)], &mut h), Ok(vec![Val::I32(2)]));
    assert_eq!(budget.used(), 3 * page);
    // No cabe: -1, sin reservar nada ni abortar.
    assert_eq!(s.call(grow, &[Val::I32(2)], &mut h), Ok(vec![Val::I32(-1)]));
    assert_eq!(budget.used(), 3 * page);
    // Otro almacen con el mismo presupuesto: solo queda una pagina.
    let mut s2 = Store::new();
    s2.set_memory_budget(budget.clone());
    assert!(matches!(s2.alloc_memory(2, None, false, false), Err(InstantiateError::Resource(_))));
    assert!(s2.alloc_memory(1, None, false, false).is_ok());
    assert_eq!(budget.used(), 4 * page);
    drop(s);
    assert_eq!(budget.used(), page);
    drop(s2);
    assert_eq!(budget.used(), 0);
}

#[test]
fn asking_for_more_than_allowed_fails_cleanly() {
    use rsm_wasm::{InstantiateError, MemoryBudget};
    use std::sync::Arc;
    let mut s = Store::new();
    s.set_memory_budget(Arc::new(MemoryBudget::new(64 << 20)));
    // 4 GiB de golpe y 16 GiB de memory64: se rechazan antes de reservar.
    assert!(matches!(s.alloc_memory(65536, None, false, false), Err(InstantiateError::Resource(_))));
    assert!(matches!(s.alloc_memory(262_144, None, true, false), Err(InstantiateError::Resource(_))));
    let m = s.alloc_memory(1, None, false, false).expect("una pagina");
    assert_eq!(s.memory_grow(m, 65535), None);
    assert_eq!(s.memory_grow(m, 1), Some(1));
}

#[test]
fn tables_and_gc_heap_are_charged_to_the_budget() {
    use rsm_wasm::types::RefType;
    use rsm_wasm::{InstantiateError, MemoryBudget};
    use std::sync::Arc;
    let budget = Arc::new(MemoryBudget::new(1 << 20));
    let mut h = TestHost::default();
    let mut s = Store::new();
    s.set_memory_budget(budget.clone());
    let i = {
        let cm = rsm_wasm::compile(&wasm(
            r#"(module (type $a (array (mut i8))) (table 1000 funcref)
                (func (export "tgrow") (param i32) (result i32) (table.grow (ref.null func) (local.get 0)))
                (func (export "arr") (param i32) (result i32) (array.len (array.new_default $a (local.get 0)))))"#,
        ))
        .expect("compila");
        s.instantiate(&cm, &[], &mut h).expect("instancia")
    };
    let base = budget.used();
    assert!(base >= 8000, "la tabla se cobra: {base}");
    let tgrow = func(&s, i, "tgrow");
    assert_eq!(s.call(tgrow, &[Val::I32(1000)], &mut h), Ok(vec![Val::I32(1000)]));
    assert_eq!(budget.used(), base + 8000);
    // Una tabla que no cabe en el presupuesto falla sin reservar.
    assert_eq!(s.call(tgrow, &[Val::I32(1 << 20)], &mut h), Ok(vec![Val::I32(-1)]));
    assert_eq!(budget.used(), base + 8000);
    assert!(matches!(s.alloc_table(RefType::FUNCREF, 1 << 20, None, false, Val::FuncRef(None)), Err(InstantiateError::Resource(_))));
    // El monton de GC tambien: un array mayor que lo que queda es un trap de memoria.
    let arr = func(&s, i, "arr");
    let used = budget.used();
    assert_eq!(s.call(arr, &[Val::I32(1000)], &mut h), Ok(vec![Val::I32(1000)]));
    assert!(budget.used() > used + 1000);
    assert_eq!(s.call(arr, &[Val::I32(2 << 20)], &mut h).unwrap_err().kind, TrapKind::OutOfMemory);
    drop(s);
    assert_eq!(budget.used(), 0, "todo se devuelve al soltar el almacen");
}

#[test]
fn failed_instantiation_returns_its_budget() {
    use rsm_wasm::MemoryBudget;
    use std::sync::Arc;
    let budget = Arc::new(MemoryBudget::new(64 << 20));
    let mut h = TestHost::default();
    let mut s = Store::new();
    s.set_memory_budget(budget.clone());
    // 160 paginas (10 MiB) y una tabla; el segmento de datos se sale: trampa al instanciar.
    let bad = rsm_wasm::compile(&wasm(r#"(module (memory 160) (table 1000 funcref) (data (i32.const 10485760) "x"))"#)).expect("compila");
    // Mas memoria de la que cabe a la vez: sin deshacer, la septima ya no cabria.
    for _ in 0..20 {
        assert!(s.instantiate(&bad, &[], &mut h).is_err());
        assert_eq!(budget.used(), 0);
    }
    // Una que falla al reservar la segunda memoria devuelve tambien la primera.
    let big = rsm_wasm::compile(&wasm(r#"(module (memory 160) (memory 2000))"#)).expect("compila");
    assert!(s.instantiate(&big, &[], &mut h).is_err());
    assert_eq!(budget.used(), 0);
    // El almacen sigue sano: una buena funciona y cobra lo suyo.
    let good = rsm_wasm::compile(&wasm(r#"(module (memory 1) (func (export "size") (result i32) (memory.size)))"#)).expect("compila");
    let i = s.instantiate(&good, &[], &mut h).expect("instancia");
    assert_eq!(s.call(func(&s, i, "size"), &[], &mut h), Ok(vec![Val::I32(1)]));
    assert_eq!(budget.used(), 65536);
}

/// Tabla exportada y una funcion que llama a lo que haya en su elemento 0.
const TABLE_HOLDER: &str = r#"(module (table (export "t") 1 funcref) (type $r (func (result i32)))
  (func (export "call0") (result i32) (call_indirect (type $r) (i32.const 0))))"#;

/// Tras una instanciacion fallida que dejo escapar una funcion a la tabla, otra instancia que reutilizaria
/// sus huecos (funcion que devuelve 7, memoria con 7) no cambia lo que la tabla llama.
fn escaped_function_survives(failing: &str) {
    let mut h = TestHost::default();
    let mut s = Store::new();
    let holder = instance(&mut s, &mut h, TABLE_HOLDER, &[]);
    let Some(t @ Extern::Table(_)) = s.export(holder, "t") else { panic!("sin tabla") };
    let cm = rsm_wasm::compile(&wasm(failing)).expect("compila");
    assert!(s.instantiate(&cm, &[t], &mut h).is_err(), "la instanciacion tiene que fallar");
    instance(&mut s, &mut h, r#"(module (memory 1) (data (i32.const 0) "\07") (func (export "seven") (result i32) (i32.const 7)))"#, &[]);
    let call0 = func(&s, holder, "call0");
    assert_eq!(s.call(call0, &[], &mut h), Ok(vec![Val::I32(42)]));
}

#[test]
fn segment_into_imported_table_then_failing_data_keeps_the_function() {
    escaped_function_survives(
        r#"(module (import "x" "t" (table 1 funcref)) (memory 1)
          (func $f (result i32) (i32.const 42))
          (elem (i32.const 0) $f)
          (data (i32.const 65536) "x"))"#,
    );
}

#[test]
fn start_that_stores_a_reference_and_traps_keeps_it_alive() {
    escaped_function_survives(
        r#"(module (import "x" "t" (table 1 funcref)) (memory 1) (data (i32.const 0) "\2a")
          (func $g (result i32) (i32.load8_u (i32.const 0)))
          (elem declare func $g)
          (func $start (table.set 0 (i32.const 0) (ref.func $g)) unreachable)
          (start $start))"#,
    );
}

/// Cada comparacion con la constante a la izquierda (que el traductor cambia de lado) da lo mismo
/// que la definicion, en los bordes de la constante y del otro operando; tambien como condicion.
#[test]
fn constant_on_the_left_of_every_comparison() {
    type Cmp32 = fn(i32, i32) -> bool;
    type Cmp64 = fn(i64, i64) -> bool;
    let ops32: [(&str, Cmp32); 10] = [
        ("eq", |a, b| a == b),
        ("ne", |a, b| a != b),
        ("lt_s", |a, b| a < b),
        ("lt_u", |a, b| (a as u32) < b as u32),
        ("gt_s", |a, b| a > b),
        ("gt_u", |a, b| a as u32 > b as u32),
        ("le_s", |a, b| a <= b),
        ("le_u", |a, b| a as u32 <= b as u32),
        ("ge_s", |a, b| a >= b),
        ("ge_u", |a, b| a as u32 >= b as u32),
    ];
    let ops64: [(&str, Cmp64); 10] = [
        ("eq", |a, b| a == b),
        ("ne", |a, b| a != b),
        ("lt_s", |a, b| a < b),
        ("lt_u", |a, b| (a as u64) < b as u64),
        ("gt_s", |a, b| a > b),
        ("gt_u", |a, b| a as u64 > b as u64),
        ("le_s", |a, b| a <= b),
        ("le_u", |a, b| a as u64 <= b as u64),
        ("ge_s", |a, b| a >= b),
        ("ge_u", |a, b| a as u64 >= b as u64),
    ];
    let consts32 = [i32::MIN, -1, 0, 1, 5, i32::MAX];
    let consts64 = [i64::MIN, -1, 0, 1, 5, i64::MAX, u32::MAX as i64];
    let mut text = String::from("(module\n");
    for (op, _) in &ops32 {
        for (k, c) in consts32.iter().enumerate() {
            text += &format!("(func (export \"{op}{k}\") (param i32) (result i32) (i32.{op} (i32.const {c}) (local.get 0)))\n");
            text += &format!(
                "(func (export \"{op}{k}if\") (param i32) (result i32) (if (result i32) (i32.{op} (i32.const {c}) (local.get 0)) (then (i32.const 1)) (else (i32.const 0))))\n"
            );
        }
    }
    for (op, _) in &ops64 {
        for (k, c) in consts64.iter().enumerate() {
            text += &format!("(func (export \"q{op}{k}\") (param i64) (result i32) (i64.{op} (i64.const {c}) (local.get 0)))\n");
        }
    }
    text += ")";
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(&mut s, &mut h, &text, &[]);
    for (op, f) in &ops32 {
        for (k, &c) in consts32.iter().enumerate() {
            for x in [c.wrapping_sub(1), c, c.wrapping_add(1), i32::MIN, -1, 0, i32::MAX] {
                let want = Ok(vec![Val::I32(f(c, x) as i32)]);
                for suffix in ["", "if"] {
                    let got = s.call(func(&s, i, &format!("{op}{k}{suffix}")), &[Val::I32(x)], &mut h);
                    assert_eq!(got, want, "i32.{op} ({c}) ({x}) {suffix}");
                }
            }
        }
    }
    for (op, f) in &ops64 {
        for (k, &c) in consts64.iter().enumerate() {
            for x in [c.wrapping_sub(1), c, c.wrapping_add(1), i64::MIN, -1, 0, i64::MAX] {
                let got = s.call(func(&s, i, &format!("q{op}{k}")), &[Val::I64(x)], &mut h);
                assert_eq!(got, Ok(vec![Val::I32(f(c, x) as i32)]), "i64.{op} ({c}) ({x})");
            }
        }
    }
}

/// Cada store de una constante escribe exactamente su ancho: los bytes de alrededor no cambian.
#[test]
fn constant_stores_touch_only_their_bytes() {
    // (instruccion, constante, bytes que escribe)
    let stores: [(&str, &str, &[u8]); 9] = [
        ("i32.store8", "i32.const 0x7654_3281", &[0x81]),
        ("i32.store16", "i32.const 0x7654_3281", &[0x81, 0x32]),
        ("i32.store", "i32.const 0x7654_3281", &[0x81, 0x32, 0x54, 0x76]),
        ("i64.store8", "i64.const 0x7654_3281", &[0x81]),
        ("i64.store16", "i64.const 0x7654_3281", &[0x81, 0x32]),
        ("i64.store32", "i64.const 0x7654_3281", &[0x81, 0x32, 0x54, 0x76]),
        ("i64.store", "i64.const 0x7654_3281", &[0x81, 0x32, 0x54, 0x76, 0, 0, 0, 0]),
        ("f32.store", "f32.const 1", &[0, 0, 0x80, 0x3f]),
        ("f64.store", "f64.const 0", &[0; 8]),
    ];
    let mut text = String::from("(module (memory 1)\n(func (export \"rd\") (param i32) (result i64) (i64.load (local.get 0)))\n");
    text += "(func (export \"fill\") (param i32) (i64.store (local.get 0) (i64.const -0x5555_5555_5555_5556)) (i64.store offset=8 (local.get 0) (i64.const -0x5555_5555_5555_5556)) (i64.store offset=16 (local.get 0) (i64.const -0x5555_5555_5555_5556)))\n";
    for (k, (op, c, _)) in stores.iter().enumerate() {
        text += &format!("(func (export \"s{k}\") (param i32) ({op} offset=8 (local.get 0) ({c})))\n");
    }
    text += ")";
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(&mut s, &mut h, &text, &[]);
    for (k, (op, _, bytes)) in stores.iter().enumerate() {
        for base in [0, 3] {
            s.call(func(&s, i, "fill"), &[Val::I32(base)], &mut h).expect("fill");
            s.call(func(&s, i, &format!("s{k}")), &[Val::I32(base)], &mut h).expect("store");
            let mut got = Vec::new();
            for w in 0..3 {
                let Ok(v) = s.call(func(&s, i, "rd"), &[Val::I32(base + 8 * w)], &mut h) else { panic!("rd") };
                let [Val::I64(v)] = v[..] else { panic!("rd") };
                got.extend_from_slice(&v.to_le_bytes());
            }
            let mut want = vec![0xaa_u8; 24];
            want[8..8 + bytes.len()].copy_from_slice(bytes);
            assert_eq!(got, want, "{op} en {base}");
        }
    }
}

/// Almacenes de constante de cada ancho en el borde de la memoria: el ultimo que cabe escribe y el
/// siguiente atrapa sin escribir nada (tampoco los bytes que si cabrian).
#[test]
fn constant_stores_at_the_end_of_memory() {
    let stores: [(&str, &str, i32); 6] = [
        ("i32.store8", "i32.const 0x11", 1),
        ("i32.store16", "i32.const 0x2211", 2),
        ("i32.store", "i32.const 0x4433_2211", 4),
        ("i64.store32", "i64.const 0x4433_2211", 4),
        ("i64.store", "i64.const 0x4433_2211", 8),
        ("i64.store16", "i64.const 0x2211", 2),
    ];
    for (op, c, w) in stores {
        let text = format!(
            "(module (memory 1)
              (func (export \"rd\") (param i32) (result i32) (i32.load8_u (local.get 0)))
              (func (export \"st\") (param i32) ({op} offset=3 (local.get 0) ({c}))))"
        );
        let mut s = Store::new();
        let mut h = TestHost::default();
        let i = instance(&mut s, &mut h, &text, &[]);
        let st = func(&s, i, "st");
        let byte = |s: &mut Store, h: &mut TestHost, at: i32| match s.call(func(s, i, "rd"), &[Val::I32(at)], h).as_deref() {
            Ok([Val::I32(v)]) => *v,
            r => panic!("rd {r:?}"),
        };
        let last = 65536 - 3 - w;
        assert_eq!(s.call(st, &[Val::I32(last + 1)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds, "{op}");
        assert_eq!(byte(&mut s, &mut h, 65535), 0, "{op}: el que atrapa no escribe");
        assert_eq!(byte(&mut s, &mut h, 65536 - w), 0, "{op}: el que atrapa no escribe");
        // La direccion mas el desplazamiento no da la vuelta en 32 bits.
        assert_eq!(s.call(st, &[Val::I32(-3)], &mut h).unwrap_err().kind, TrapKind::MemoryOutOfBounds, "{op}");
        assert_eq!(byte(&mut s, &mut h, 0), 0, "{op}");
        assert_eq!(s.call(st, &[Val::I32(last)], &mut h), Ok(vec![]), "{op}");
        assert_eq!(byte(&mut s, &mut h, 65536 - w), 0x11, "{op}");
        assert_eq!(byte(&mut s, &mut h, 65536 - w - 1), 0, "{op}");
    }
}

/// Carga de 16 bits con el indice leido de una tabla de i32 (`block[order[k]]`), fundida en una
/// instruccion: resultados, signo, y trampas en la tabla y en la carga, en los bordes.
#[test]
fn table_indexed_loads() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            ;; tabla de i32 en 16: 3, 0, 1, 0x7fff_fff0, 32760
            (data (i32.const 16) "\03\00\00\00\00\00\00\00\01\00\00\00\f0\ff\ff\7f\f8\7f\00\00")
            ;; bloque de i16 en 64: 1, -2, 0x7fff, -32768
            (data (i32.const 64) "\01\00\fe\ff\ff\7f\00\80")
            (func (export "s") (param $b i32) (param $k i32) (result i32)
              (i32.load16_s (i32.add (local.get $b)
                (i32.shl (i32.load (i32.add (i32.shl (local.get $k) (i32.const 2)) (i32.const 16))) (i32.const 1)))))
            (func (export "u") (param $b i32) (param $k i32) (result i32)
              (i32.load16_u (i32.add (local.get $b)
                (i32.shl (i32.load (i32.add (i32.shl (local.get $k) (i32.const 2)) (i32.const 16))) (i32.const 1)))))
            ;; El indice tambien se guarda en una local: no se puede perder.
            (func (export "kept") (param $b i32) (param $k i32) (result i32) (local $x i32)
              (i32.add
                (i32.load16_s (i32.add (local.get $b)
                  (i32.shl (local.tee $x (i32.load (i32.add (i32.shl (local.get $k) (i32.const 2)) (i32.const 16)))) (i32.const 1))))
                (i32.mul (local.get $x) (i32.const 1000)))))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, b: i32, k: i32| s.call(func(s, i, n), &[Val::I32(b), Val::I32(k)], h);
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    assert_eq!(call(&mut s, &mut h, "s", 64, 0), one(-32768));
    assert_eq!(call(&mut s, &mut h, "u", 64, 0), one(0x8000));
    assert_eq!(call(&mut s, &mut h, "s", 64, 1), one(1));
    assert_eq!(call(&mut s, &mut h, "s", 64, 2), one(-2));
    assert_eq!(call(&mut s, &mut h, "u", 64, 2), one(0xfffe));
    assert_eq!(call(&mut s, &mut h, "kept", 64, 2), one(-2 + 1000));
    // El indice de la tabla, desplazado, da la vuelta en 32 bits: 0x7fff_fff0 * 2 + 96 = 64.
    assert_eq!(call(&mut s, &mut h, "s", 96, 3), one(1));
    // 32760 * 2 = 65520: la base puede llevar la carga hasta el ultimo par de bytes y no mas.
    assert_eq!(call(&mut s, &mut h, "u", 14, 4), one(0));
    assert_eq!(call(&mut s, &mut h, "u", 15, 4).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "s", 15, 4).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    // La tabla fuera de la memoria: ultimo i32 entero en 65532.
    assert_eq!(call(&mut s, &mut h, "s", 0, (65532 - 16) / 4), one(0));
    assert_eq!(call(&mut s, &mut h, "s", 0, (65536 - 16) / 4).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    // La direccion en la tabla da la vuelta en 32 bits: (0x3fff_fffc << 2) + 16 = 0, que guarda 0.
    assert_eq!(call(&mut s, &mut h, "s", 64, 0x3fff_fffc), one(1));
}

/// Las fusiones de varias instrucciones no cruzan el final de un bloque: un salto con valor
/// llega a la mitad y su valor no se puede perder.
#[test]
fn fusions_do_not_cross_block_ends() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (data (i32.const 16) "\02\00\00\00")
            (data (i32.const 64) "\01\00\fe\ff\ff\7f")
            ;; Indice de tabla al final del bloque o 1 por el salto.
            (func (export "idx") (param $b i32) (param $k i32) (param $c i32) (result i32)
              (i32.load16_s (i32.add (local.get $b)
                (i32.shl
                  (block (result i32)
                    (drop (br_if 0 (i32.const 1) (local.get $c)))
                    (i32.load (i32.add (i32.shl (local.get $k) (i32.const 2)) (i32.const 16))))
                  (i32.const 1)))))
            ;; Base mas constante al final del bloque o 64 por el salto.
            (func (export "off") (param $b i32) (param $k i32) (param $c i32) (result i32)
              (i32.load16_s (i32.add (local.get $k)
                (block (result i32)
                  (drop (br_if 0 (i32.const 64) (local.get $c)))
                  (i32.add (local.get $b) (i32.const 60))))))
            ;; Lo mismo para un almacen.
            (func (export "st") (param $b i32) (param $k i32) (param $c i32) (result i32)
              (i32.store16 (i32.add (local.get $k)
                (block (result i32)
                  (drop (br_if 0 (i32.const 64) (local.get $c)))
                  (i32.add (local.get $b) (i32.const 60))))
                (i32.const 7))
              (i32.load16_s (i32.add (local.get $k) (i32.const 64))))
            ;; Suma al final del bloque y constante despues.
            (func (export "sh0") (param $b i32) (param $k i32) (param $c i32) (result i32)
              (i32.load16_s (i32.add
                (block (result i32)
                  (drop (br_if 0 (i32.const 48) (local.get $c)))
                  (i32.add (local.get $b) (local.get $k)))
                (i32.const 16))))
            ;; Copia al final de un bloque y suma despues.
            (func (export "cpab") (param $p i32) (param $c i32) (param $u i32) (result i32) (local $x i32)
              (local.set $x (i32.const 50))
              (block $b (br_if $b (local.get $c)) (local.set $x (local.get $p)))
              (i32.add (local.get $x) (i32.const 1)))
            ;; Signo al final de un bloque del que se puede salir antes.
            (func (export "absbr") (param $x i32) (param $c i32) (param $u i32) (result i32) (local $s i32)
              (local.set $s (i32.const 5))
              (block $b
                (br_if $b (local.get $c))
                (local.set $s (i32.shr_s (local.get $x) (i32.const 31))))
              (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s)))
            ;; Signo antes del bucle y valor absoluto dentro: dos vueltas.
            (func (export "absloop") (param $x i32) (result i32) (local $s i32) (local $r i32) (local $n i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 31)))
              (loop $l
                (local.set $r (i32.add (local.get $r) (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s))))
                (local.set $x (i32.sub (local.get $x) (i32.const 1)))
                (local.set $n (i32.add (local.get $n) (i32.const 1)))
                (br_if $l (i32.lt_u (local.get $n) (i32.const 2))))
              (local.get $r)))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, b: i32, k: i32, c: i32| s.call(func(s, i, n), &[Val::I32(b), Val::I32(k), Val::I32(c)], h);
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    assert_eq!(call(&mut s, &mut h, "idx", 64, 0, 0), one(0x7fff));
    assert_eq!(call(&mut s, &mut h, "idx", 64, 0, 1), one(-2));
    assert_eq!(call(&mut s, &mut h, "off", 2, 2, 0), one(1));
    assert_eq!(call(&mut s, &mut h, "off", 4, 2, 0), one(-2));
    assert_eq!(call(&mut s, &mut h, "off", 4, 2, 1), one(-2));
    assert_eq!(call(&mut s, &mut h, "off", 400, 0, 1), one(1));
    assert_eq!(call(&mut s, &mut h, "st", 400, 4, 1), one(7));
    assert_eq!(call(&mut s, &mut h, "st", 4, 4, 0), one(7));
    assert_eq!(call(&mut s, &mut h, "sh0", 48, 2, 0), one(-2));
    assert_eq!(call(&mut s, &mut h, "sh0", 400, 0, 1), one(1));
    let abs = |s: &mut Store, h: &mut TestHost, x: i32| s.call(func(s, i, "absloop"), &[Val::I32(x)], h);
    assert_eq!(abs(&mut s, &mut h, -5), one(11));
    assert_eq!(abs(&mut s, &mut h, 5), one(9));
    assert_eq!(call(&mut s, &mut h, "absbr", 3, 1, 0), one(13));
    assert_eq!(call(&mut s, &mut h, "absbr", -3, 0, 0), one(3));
    assert_eq!(call(&mut s, &mut h, "cpab", 7, 1, 0), one(51));
    assert_eq!(call(&mut s, &mut h, "cpab", 7, 0, 0), one(8));
}

/// Contadores de bucle fundidos con su comparacion (`d += imm` y salto) y dos sumas encadenadas
/// por un salto: mismo resultado que sin fundir, con cada comparacion y con incrementos negativos,
/// y siguen cobrando el presupuesto del bucle.
#[test]
fn fused_loop_counters() {
    let ops = ["eq", "ne", "lt_s", "lt_u", "gt_s", "gt_u", "le_s", "le_u", "ge_s", "ge_u"];
    let mut text = String::from("(module\n");
    for op in ops {
        // Cuenta las vueltas hasta que `i op n` deja de cumplirse (como maximo 50).
        text += &format!(
            "(func (export \"r_{op}\") (param $i i32) (param $n i32) (result i32) (local $c i32)
               (block $out (loop $l
                 (local.set $c (i32.add (local.get $c) (i32.const 1)))
                 (br_if $out (i32.ge_u (local.get $c) (i32.const 50)))
                 (local.set $i (i32.add (local.get $i) (i32.const -3)))
                 (br_if $l (i32.{op} (local.get $i) (local.get $n)))))
               (local.get $c))
             (func (export \"l_{op}\") (param $i i32) (param $n i32) (result i32) (local $c i32)
               (block $out (loop $l
                 (local.set $c (i32.add (local.get $c) (i32.const 1)))
                 (br_if $out (i32.ge_u (local.get $c) (i32.const 50)))
                 (local.set $i (i32.add (local.get $i) (i32.const -3)))
                 (br_if $l (i32.{op} (local.get $n) (local.get $i)))))
               (local.get $c))
             (func (export \"k_{op}\") (param $i i32) (result i32) (local $c i32)
               (block $out (loop $l
                 (local.set $c (i32.add (local.get $c) (i32.const 1)))
                 (br_if $out (i32.ge_u (local.get $c) (i32.const 50)))
                 (local.set $i (i32.add (local.get $i) (i32.const 5)))
                 (br_if $l (i32.{op} (local.get $i) (i32.const -2147483638)))))
               (local.get $c))\n"
        );
    }
    text += r#"(func (export "odd3") (param $n i32) (result i32) (local $k i32) (local $r i32)
                 (block $exit (loop $top
                   (br_if $exit (i32.ge_u (local.get $k) (local.get $n)))
                   (block $cont
                     (br_if $cont (i32.eqz (i32.and (local.get $k) (i32.const 1))))
                     (local.set $r (i32.add (local.get $r) (i32.const 3)))
                     (br $cont))
                   (local.set $k (i32.add (local.get $k) (i32.const 1)))
                   (br $top)))
                 (local.get $r))
               (func (export "odd3_forever") (local $k i32) (local $r i32)
                 (loop $top
                   (block $cont
                     (br_if $cont (i32.eqz (i32.and (local.get $k) (i32.const 1))))
                     (local.set $r (i32.add (local.get $r) (i32.const 3)))
                     (br $cont))
                   (local.set $k (i32.add (local.get $k) (i32.const 1)))
                   (br $top)))
               (func (export "count_forever") (local $i i32)
                 (loop $l (local.set $i (i32.add (local.get $i) (i32.const 1))) (br_if $l (i32.ne (local.get $i) (i32.const 0))))))"#;
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(&mut s, &mut h, &text, &[]);
    let cmp = |op: &str, a: i32, b: i32| match op {
        "eq" => a == b,
        "ne" => a != b,
        "lt_s" => a < b,
        "lt_u" => (a as u32) < b as u32,
        "gt_s" => a > b,
        "gt_u" => a as u32 > b as u32,
        "le_s" => a <= b,
        "le_u" => a as u32 <= b as u32,
        "ge_s" => a >= b,
        _ => a as u32 >= b as u32,
    };
    // Lo que deberia dar el bucle, vuelta a vuelta (`left`: el contador a la derecha de la comparacion).
    let model_side = |op: &str, mut x: i32, n: i32, step: i32, left: bool| {
        let mut c = 0;
        loop {
            c += 1;
            if c >= 50 {
                return c;
            }
            x = x.wrapping_add(step);
            if !(if left { cmp(op, n, x) } else { cmp(op, x, n) }) {
                return c;
            }
        }
    };
    let model = |op: &str, x: i32, n: i32, step: i32| model_side(op, x, n, step, false);
    for op in ops {
        for (x, n) in [(10, 0), (0, 10), (i32::MIN + 2, i32::MAX), (1, i32::MIN), (-1, 0), (30, 30), (2, -1)] {
            let got = s.call(func(&s, i, &format!("r_{op}")), &[Val::I32(x), Val::I32(n)], &mut h);
            assert_eq!(got, Ok(vec![Val::I32(model(op, x, n, -3))]), "r_{op} {x} {n}");
            let got = s.call(func(&s, i, &format!("l_{op}")), &[Val::I32(x), Val::I32(n)], &mut h);
            assert_eq!(got, Ok(vec![Val::I32(model_side(op, x, n, -3, true))]), "l_{op} {x} {n}");
        }
        for x in [i32::MAX - 20, -2147483648, -2147483643, -2147483638, 0, -1] {
            let got = s.call(func(&s, i, &format!("k_{op}")), &[Val::I32(x)], &mut h);
            assert_eq!(got, Ok(vec![Val::I32(model(op, x, -2147483638, 5))]), "k_{op} {x}");
        }
    }
    for n in [0, 1, 2, 7, 100] {
        let got = s.call(func(&s, i, "odd3"), &[Val::I32(n)], &mut h);
        assert_eq!(got, Ok(vec![Val::I32(3 * (n / 2))]), "odd3 {n}");
    }
    for name in ["odd3_forever", "count_forever"] {
        h.checks = 0;
        h.limit = Some(3);
        assert_eq!(s.call(func(&s, i, name), &[], &mut h).unwrap_err().kind, TrapKind::Interrupted, "{name}");
    }
}

/// `br_if` e `if` sobre un i32 recien cargado (carga y salto en una instruccion): cero y no cero,
/// desplazamiento, la carga que atrapa en el borde y un bucle que recorre una lista hasta el cero.
#[test]
fn branches_on_a_loaded_value() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            ;; lista enlazada: 8 -> 24 -> 40 -> 0
            (data (i32.const 8) "\18\00\00\00")
            (data (i32.const 24) "\28\00\00\00")
            (data (i32.const 40) "\00\00\00\00")
            (data (i32.const 60) "\00\00\00\80")
            (func (export "br") (param i32) (result i32)
              (block $b (br_if $b (i32.load offset=4 (local.get 0))) (return (i32.const 0)))
              (i32.const 1))
            (func (export "if") (param i32) (result i32)
              (if (result i32) (i32.load (local.get 0)) (then (i32.const 7)) (else (i32.const 9))))
            (func (export "len") (param $p i32) (result i32) (local $n i32)
              (block $out (loop $l
                (local.set $n (i32.add (local.get $n) (i32.const 1)))
                (br_if $out (i32.eqz (local.tee $p (i32.load (local.get $p)))))
                (br $l)))
              (local.get $n))
            (func (export "spin") (param i32) (loop $l (br_if $l (i32.load (local.get 0))))))"#,
        &[],
    );
    let call = |s: &mut Store, h: &mut TestHost, n: &str, a: i32| s.call(func(s, i, n), &[Val::I32(a)], h);
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    assert_eq!(call(&mut s, &mut h, "br", 4), one(1));
    assert_eq!(call(&mut s, &mut h, "br", 0), one(0));
    assert_eq!(call(&mut s, &mut h, "br", 56), one(1), "solo el bit alto");
    assert_eq!(call(&mut s, &mut h, "br", 65528), one(0));
    assert_eq!(call(&mut s, &mut h, "br", 65529).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "br", -4).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "if", 8), one(7));
    assert_eq!(call(&mut s, &mut h, "if", 12), one(9));
    assert_eq!(call(&mut s, &mut h, "if", 65533).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    assert_eq!(call(&mut s, &mut h, "len", 8), one(3));
    assert_eq!(call(&mut s, &mut h, "len", 40), one(1));
    h.limit = Some(3);
    assert_eq!(call(&mut s, &mut h, "spin", 60).unwrap_err().kind, TrapKind::Interrupted);
    h.limit = None;
    assert_eq!(call(&mut s, &mut h, "spin", 40), Ok(vec![]));
}

/// Sumas de tres operandos, valor absoluto con signo, cargas con base mas constante y cargas que se
/// quedan en una local antes de un `br_if`: mismos resultados (y trampas) que sin fundir.
#[test]
fn chained_adds_abs_and_address_constants() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let i = instance(
        &mut s,
        &mut h,
        r#"(module
            (memory 1)
            (data (i32.const 16) "\01\02\03\04\05\06\07\08\f0\ff\ff\ff")
            (data (i32.const 65532) "\0a\0b\0c\0d")
            (func (export "add3") (param i32 i32 i32) (result i32)
              (i32.add (i32.add (local.get 0) (local.get 1)) (local.get 2)))
            (func (export "add3r") (param i32 i32 i32) (result i32)
              (i32.add (local.get 2) (i32.add (local.get 0) (local.get 1))))
            ;; |x| * 1000 + signo, con las dos sumas y los dos xor posibles.
            (func (export "abs1") (param $x i32) (result i32) (local $s i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 31)))
              (i32.add (i32.mul (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s)) (i32.const 1000)) (local.get $s)))
            (func (export "abs2") (param $x i32) (result i32) (local $s i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 31)))
              (i32.add (i32.mul (i32.xor (local.get $s) (i32.add (local.get $s) (local.get $x))) (i32.const 1000)) (local.get $s)))
            ;; El resultado en la misma local que el signo.
            (func (export "abs3") (param $x i32) (result i32) (local $s i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 31)))
              (local.set $s (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s)))
              (local.get $s))
            ;; Desplazamiento 30: no es el valor absoluto.
            (func (export "abs30") (param $x i32) (result i32) (local $s i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 30)))
              (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s)))
            ;; El signo sale de la misma local: `(s + s) ^ s`, no el valor absoluto.
            (func (export "abs5") (param $x i32) (result i32) (local $s i32)
              (local.set $s (local.get $x))
              (local.set $s (i32.shr_s (local.get $s) (i32.const 31)))
              (i32.xor (i32.add (local.get $s) (local.get $s)) (local.get $s)))
            ;; El signo leido (sin copiar aun) antes de que la misma local reciba el valor absoluto.
            (func (export "abs4") (param $x i32) (result i32) (local $s i32)
              (local.set $s (i32.shr_s (local.get $x) (i32.const 31)))
              (local.get $s)
              (local.set $s (i32.xor (i32.add (local.get $x) (local.get $s)) (local.get $s)))
              (i32.add (i32.mul (local.get $s) (i32.const 1000))))
            (func (export "shlr") (param $n i32) (result i32) (i32.shl (i32.const -1) (local.get $n)))
            (func (export "andn") (param $x i32) (param $m i32) (result i32)
              (i32.and (local.get $x) (i32.xor (local.get $m) (i32.const -1))))
            (func (export "andn2") (param $x i32) (param $m i32) (result i32)
              (i32.and (i32.xor (local.get $m) (i32.const -1)) (local.get $x)))
            ;; Copia y post-incremento: `x = p; p = x + 1`.
            (func (export "cpa") (param $p i32) (result i32) (local $x i32)
              (local.set $p (i32.add (local.tee $x (local.get $p)) (i32.const 1)))
              (i32.add (i32.mul (local.get $x) (i32.const 1000)) (local.get $p)))
            (func (export "cpa2") (param $p i32) (result i32) (local $x i32)
              (local.set $x (i32.add (local.tee $x (local.get $p)) (i32.const 5)))
              (i32.add (i32.mul (local.get $x) (i32.const 1000)) (local.get $p)))
            ;; Con lecturas de `p` y de `x` aun sin copiar en la pila.
            (func (export "cpa3") (param $p i32) (result i32) (local $x i32)
              (local.get $p)
              (local.set $p (i32.add (local.tee $x (local.get $p)) (i32.const 1)))
              (i32.add (i32.mul (local.get $p) (i32.const 100)))
              (i32.add (i32.mul (local.get $x) (i32.const 10000))))
            (func (export "cpa4") (param $p i32) (result i32) (local $x i32)
              (local.tee $x (local.get $p))
              (local.set $x (i32.add (local.get $x) (i32.const 1)))
              (i32.add (i32.mul (local.get $x) (i32.const 100))))
            ;; La suma de la direccion tambien se guarda en una local: no se puede perder al fundir.
            (func (export "keep1") (param $b i32) (param $k i32) (result i32) (local $t i32)
              (i32.add
                (i32.load8_u (i32.add (local.get $k) (local.tee $t (i32.add (local.get $b) (i32.const 16)))))
                (i32.mul (local.get $t) (i32.const 1000))))
            (func (export "keep2") (param $b i32) (param $k i32) (result i32) (local $t i32)
              (i32.add
                (i32.load8_u (i32.add (local.tee $t (i32.add (local.get $b) (local.get $k))) (i32.const 16)))
                (i32.mul (local.get $t) (i32.const 1000))))
            ;; Carga a una local y `br_if` sobre otra.
            (func (export "lbr2") (param $p i32) (param $q i32) (result i32) (local $x i32)
              (block $z
                (local.set $x (i32.load (local.get $p)))
                (br_if $z (local.get $q))
                (return (i32.const -1)))
              (local.get $x))
            (func (export "lbrz2") (param $p i32) (param $q i32) (result i32) (local $x i32)
              (block $z
                (local.set $x (i32.load (local.get $p)))
                (br_if $z (i32.eqz (local.get $q)))
                (return (i32.const -1)))
              (local.get $x))
            ;; k + (b + C)
            (func (export "ld16") (param $b i32) (param $k i32) (result i32)
              (i32.load16_s (i32.add (local.get $k) (i32.add (local.get $b) (i32.const -4)))))
            ;; (b + C) + (k << 2)
            (func (export "ldsh") (param $b i32) (param $k i32) (result i32)
              (i32.load (i32.add (i32.add (local.get $b) (i32.const 8)) (i32.shl (local.get $k) (i32.const 2)))))
            ;; (b + k) + C y (b + (k << 1)) + C
            (func (export "ld8") (param $b i32) (param $k i32) (result i32)
              (i32.load8_u (i32.add (i32.add (local.get $b) (local.get $k)) (i32.const 16))))
            (func (export "ld8s") (param $b i32) (param $k i32) (result i32)
              (i32.load8_s (i32.add (i32.add (local.get $b) (i32.shl (local.get $k) (i32.const 1))) (i32.const 16))))
            ;; Con desplazamiento en la carga no se funde la constante: (k + b - 4) + 4.
            (func (export "ldoff") (param $b i32) (param $k i32) (result i32)
              (i32.load offset=4 (i32.add (local.get $k) (i32.add (local.get $b) (i32.const -4)))))
            (func (export "f32") (param $b i32) (param $k i32) (result i32)
              (i32.reinterpret_f32 (f32.load (i32.add (local.get $b) (local.get $k)))))
            ;; Carga a una local y salto sobre ella; la local se sigue usando.
            (func (export "lbr") (param $p i32) (result i32) (local $x i32)
              (block $z
                (local.set $x (i32.load (local.get $p)))
                (br_if $z (local.get $x))
                (return (i32.const -1)))
              (local.get $x))
            (func (export "lbrz") (param $p i32) (result i32) (local $x i32)
              (block $z
                (local.set $x (i32.load (local.get $p)))
                (br_if $z (i32.eqz (local.get $x)))
                (return (local.get $x)))
              (i32.const -1)))"#,
        &[],
    );
    let call2 = |s: &mut Store, h: &mut TestHost, n: &str, a: i32, b: i32| s.call(func(s, i, n), &[Val::I32(a), Val::I32(b)], h);
    let call1 = |s: &mut Store, h: &mut TestHost, n: &str, a: i32| s.call(func(s, i, n), &[Val::I32(a)], h);
    let call3 = |s: &mut Store, h: &mut TestHost, n: &str, a: i32, b: i32, c: i32| s.call(func(s, i, n), &[Val::I32(a), Val::I32(b), Val::I32(c)], h);
    let one = |v: i32| Ok(vec![Val::I32(v)]);
    let oob = TrapKind::MemoryOutOfBounds;
    for n in ["add3", "add3r"] {
        assert_eq!(call3(&mut s, &mut h, n, 1, 20, 300), one(321));
        assert_eq!(call3(&mut s, &mut h, n, i32::MAX, 1, 5), one(i32::MIN + 5));
        assert_eq!(call3(&mut s, &mut h, n, -7, 3, 1), one(-3));
    }
    for n in ["abs1", "abs2"] {
        assert_eq!(call1(&mut s, &mut h, n, 7), one(7000));
        assert_eq!(call1(&mut s, &mut h, n, 0), one(0));
        assert_eq!(call1(&mut s, &mut h, n, -5), one(4999));
        assert_eq!(call1(&mut s, &mut h, n, i32::MIN), one(i32::MIN.wrapping_mul(1000) - 1));
    }
    assert_eq!(call1(&mut s, &mut h, "abs3", -9), one(9));
    assert_eq!(call1(&mut s, &mut h, "abs3", 9), one(9));
    assert_eq!(call1(&mut s, &mut h, "abs4", -9), one(8999));
    assert_eq!(call1(&mut s, &mut h, "abs4", 9), one(9000));
    assert_eq!(call1(&mut s, &mut h, "shlr", 4), one(-16));
    assert_eq!(call1(&mut s, &mut h, "shlr", 33), one(-2));
    assert_eq!(call2(&mut s, &mut h, "andn", 0xff, 0x0f), one(0xf0));
    assert_eq!(call2(&mut s, &mut h, "andn2", 0xff, 0x3c), one(0xc3));
    assert_eq!(call1(&mut s, &mut h, "cpa", 7), one(7008));
    assert_eq!(call1(&mut s, &mut h, "cpa", -1), one(-1000));
    assert_eq!(call1(&mut s, &mut h, "cpa2", 7), one(12007));
    assert_eq!(call1(&mut s, &mut h, "cpa3", 3), one(30403));
    assert_eq!(call1(&mut s, &mut h, "cpa4", 3), one(403));
    // 1 + 16 + 2 = 19: byte 04; la local guarda 17.
    assert_eq!(call2(&mut s, &mut h, "keep1", 1, 2), one(17004));
    assert_eq!(call2(&mut s, &mut h, "keep2", 1, 2), one(3004));
    assert_eq!(call2(&mut s, &mut h, "lbr2", 16, 1), one(0x0403_0201));
    assert_eq!(call2(&mut s, &mut h, "lbr2", 16, 0), one(-1));
    assert_eq!(call2(&mut s, &mut h, "lbr2", 0, 1), one(0));
    assert_eq!(call2(&mut s, &mut h, "lbrz2", 16, 0), one(0x0403_0201));
    assert_eq!(call2(&mut s, &mut h, "lbrz2", 0, 0), one(0));
    assert_eq!(call2(&mut s, &mut h, "lbrz2", 0, 1), one(-1));
    // -5 >> 30 = -1: (-5 - 1) ^ -1 = 5; 0x4000_0001 >> 30 = 1: 0x4000_0002 ^ 1 = 0x4000_0003.
    assert_eq!(call1(&mut s, &mut h, "abs30", -5), one(5));
    assert_eq!(call1(&mut s, &mut h, "abs5", -5), one(1));
    assert_eq!(call1(&mut s, &mut h, "abs5", 5), one(0));
    assert_eq!(call1(&mut s, &mut h, "abs30", 0x4000_0001), one(0x4000_0003));
    // 16 + 4 - 4 = 16: bytes 01 02.
    assert_eq!(call2(&mut s, &mut h, "ld16", 20, 0), one(0x0201));
    assert_eq!(call2(&mut s, &mut h, "ld16", 6, 22), one(0xfff0u16 as i16 as i32));
    // La constante negativa da la vuelta: 0 + 2 - 4 = 0xffff_fffe, fuera.
    assert_eq!(call2(&mut s, &mut h, "ld16", 2, 0).unwrap_err().kind, oob);
    assert_eq!(call2(&mut s, &mut h, "ld16", 0, 4), one(0));
    assert_eq!(call2(&mut s, &mut h, "ld16", 65536, 2), one(0x0d0c));
    assert_eq!(call2(&mut s, &mut h, "ld16", 65537, 2).unwrap_err().kind, oob);
    assert_eq!(call2(&mut s, &mut h, "ldsh", 8, 0), one(0x0403_0201));
    assert_eq!(call2(&mut s, &mut h, "ldsh", 8, 2), one(0xffff_fff0u32 as i32));
    assert_eq!(call2(&mut s, &mut h, "ldsh", -8, 4), one(0x0403_0201));
    assert_eq!(call2(&mut s, &mut h, "ldsh", 65524, 0), one(0x0d0c_0b0a));
    assert_eq!(call2(&mut s, &mut h, "ldsh", 65525, 0).unwrap_err().kind, oob);
    assert_eq!(call2(&mut s, &mut h, "ld8", 1, 2), one(4));
    assert_eq!(call2(&mut s, &mut h, "ld8", -20, 20), one(1));
    assert_eq!(call2(&mut s, &mut h, "ld8", 65519, 0), one(0x0d));
    assert_eq!(call2(&mut s, &mut h, "ld8", 65520, 0).unwrap_err().kind, oob);
    assert_eq!(call2(&mut s, &mut h, "ld8s", 0, 4), one(-16));
    assert_eq!(call2(&mut s, &mut h, "ld8s", 1, 3), one(8));
    assert_eq!(call2(&mut s, &mut h, "ldoff", 16, 4), one(0x0807_0605));
    // k + b - 4 da la vuelta a 0xffff_fffc; mas 4 sin dar la vuelta: fuera.
    assert_eq!(call2(&mut s, &mut h, "ldoff", 0, 0).unwrap_err().kind, oob);
    assert_eq!(call2(&mut s, &mut h, "f32", 10, 6), one(0x0403_0201));
    assert_eq!(call2(&mut s, &mut h, "f32", 65530, 3).unwrap_err().kind, oob);
    assert_eq!(call1(&mut s, &mut h, "lbr", 16), one(0x0403_0201));
    assert_eq!(call1(&mut s, &mut h, "lbr", 0), one(-1));
    assert_eq!(call1(&mut s, &mut h, "lbr", 65533).unwrap_err().kind, oob);
    assert_eq!(call1(&mut s, &mut h, "lbrz", 20), one(0x0807_0605));
    assert_eq!(call1(&mut s, &mut h, "lbrz", 4), one(-1));
}

/// Truncados de flotante a entero que atrapan: los bordes de cada uno (justo dentro y justo fuera),
/// NaN y los saturados en los mismos bordes.
#[test]
fn float_to_int_truncation_limits() {
    let mut s = Store::new();
    let mut h = TestHost::default();
    let ops = [
        ("i32.trunc_f32_s", "f32", "i32"),
        ("i32.trunc_f32_u", "f32", "i32"),
        ("i32.trunc_f64_s", "f64", "i32"),
        ("i32.trunc_f64_u", "f64", "i32"),
        ("i64.trunc_f32_s", "f32", "i64"),
        ("i64.trunc_f32_u", "f32", "i64"),
        ("i64.trunc_f64_s", "f64", "i64"),
        ("i64.trunc_f64_u", "f64", "i64"),
    ];
    let mut text = String::from("(module\n");
    for (k, (op, from, to)) in ops.iter().enumerate() {
        let sat = op.replace("trunc_", "trunc_sat_");
        text += &format!("(func (export \"t{k}\") (param {from}) (result {to}) ({op} (local.get 0)))\n");
        text += &format!("(func (export \"s{k}\") (param {from}) (result {to}) ({sat} (local.get 0)))\n");
    }
    text += ")";
    let i = instance(&mut s, &mut h, &text, &[]);
    let f32v = |x: f32| Val::F32(x.to_bits());
    let f64v = |x: f64| Val::F64(x.to_bits());
    let ovf = || Err(TrapKind::IntOverflow);
    let nan = || Err(TrapKind::InvalidConversion);
    // (k, argumento, resultado con trampa, resultado saturado)
    let cases: Vec<(usize, Val, Result<Val, TrapKind>, Val)> = vec![
        (0, f32v(2147483520.0), Ok(Val::I32(2147483520)), Val::I32(2147483520)),
        (0, f32v(2147483648.0), ovf(), Val::I32(i32::MAX)),
        (0, f32v(-2147483648.0), Ok(Val::I32(i32::MIN)), Val::I32(i32::MIN)),
        (0, f32v(-2147483904.0), ovf(), Val::I32(i32::MIN)),
        (0, f32v(-0.9), Ok(Val::I32(0)), Val::I32(0)),
        (0, f32v(f32::NAN), nan(), Val::I32(0)),
        (1, f32v(4294967040.0), Ok(Val::I32(-256)), Val::I32(-256)),
        (1, f32v(4294967296.0), ovf(), Val::I32(-1)),
        (1, f32v(-0.99), Ok(Val::I32(0)), Val::I32(0)),
        (1, f32v(-1.0), ovf(), Val::I32(0)),
        (1, f32v(f32::INFINITY), ovf(), Val::I32(-1)),
        (1, f32v(f32::NAN), nan(), Val::I32(0)),
        (2, f64v(2147483647.9), Ok(Val::I32(i32::MAX)), Val::I32(i32::MAX)),
        (2, f64v(2147483648.0), ovf(), Val::I32(i32::MAX)),
        (2, f64v(-2147483648.9), Ok(Val::I32(i32::MIN)), Val::I32(i32::MIN)),
        (2, f64v(-2147483649.0), ovf(), Val::I32(i32::MIN)),
        (2, f64v(f64::NAN), nan(), Val::I32(0)),
        (3, f64v(4294967295.9), Ok(Val::I32(-1)), Val::I32(-1)),
        (3, f64v(4294967296.0), ovf(), Val::I32(-1)),
        (3, f64v(-0.9), Ok(Val::I32(0)), Val::I32(0)),
        (3, f64v(-1.0), ovf(), Val::I32(0)),
        (4, f32v(9223371487098961920.0), Ok(Val::I64(9223371487098961920)), Val::I64(9223371487098961920)),
        (4, f32v(9223372036854775808.0), ovf(), Val::I64(i64::MAX)),
        (4, f32v(-9223372036854775808.0), Ok(Val::I64(i64::MIN)), Val::I64(i64::MIN)),
        (4, f32v(-9223373136366403584.0), ovf(), Val::I64(i64::MIN)),
        (5, f32v(18446742974197923840.0), Ok(Val::I64(-1099511627776)), Val::I64(-1099511627776)),
        (5, f32v(18446744073709551616.0), ovf(), Val::I64(-1)),
        (5, f32v(-0.9), Ok(Val::I64(0)), Val::I64(0)),
        (5, f32v(-1.0), ovf(), Val::I64(0)),
        (6, f64v(9223372036854774784.0), Ok(Val::I64(9223372036854774784)), Val::I64(9223372036854774784)),
        (6, f64v(9223372036854775808.0), ovf(), Val::I64(i64::MAX)),
        (6, f64v(-9223372036854775808.0), Ok(Val::I64(i64::MIN)), Val::I64(i64::MIN)),
        (6, f64v(-9223372036854777856.0), ovf(), Val::I64(i64::MIN)),
        (7, f64v(18446744073709549568.0), Ok(Val::I64(-2048)), Val::I64(-2048)),
        (7, f64v(18446744073709551616.0), ovf(), Val::I64(-1)),
        (7, f64v(-0.9), Ok(Val::I64(0)), Val::I64(0)),
        (7, f64v(-1.0), ovf(), Val::I64(0)),
        (7, f64v(f64::NAN), nan(), Val::I64(0)),
    ];
    for (k, arg, trap, sat) in cases {
        let got = s.call(func(&s, i, &format!("t{k}")), std::slice::from_ref(&arg), &mut h).map(|v| v[0]).map_err(|t| t.kind);
        assert_eq!(got, trap, "t{k} {arg:?}");
        let got = s.call(func(&s, i, &format!("s{k}")), std::slice::from_ref(&arg), &mut h);
        assert_eq!(got, Ok(vec![sat]), "s{k} {arg:?}");
    }
}

/// Generador de funciones al azar para comparar la traduccion con fusiones contra la misma funcion
/// con un `block end` vacio entre cada dos instrucciones: cada fin de bloque es una etiqueta, asi que
/// ninguna fusion del traductor que mire instrucciones anteriores puede aplicarse.
struct Gen {
    seed: u64,
    out: Vec<String>,
    /// Etiquetas abiertas (sin contar la funcion): `true` si es un bloque al que una sentencia puede
    /// saltar (a un bucle no: daria vueltas sin contar).
    labels: Vec<bool>,
    /// Bucles anidados: cada uno usa su propio contador.
    loops: u32,
}

/// Locales de trabajo: 3 parametros y 4 locales libres; `$c0`..`$c2` son contadores de bucle.
const FUZZ_LOCALS: [&str; 7] = ["$p0", "$p1", "$p2", "$l0", "$l1", "$l2", "$l3"];

impl Gen {
    fn next(&mut self) -> u64 {
        // xorshift64*: determinista y sin dependencias.
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 16
    }

    fn pick(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    fn emit(&mut self, s: impl Into<String>) {
        self.out.push(s.into());
    }

    fn local(&mut self) -> &'static str {
        FUZZ_LOCALS[self.pick(FUZZ_LOCALS.len() as u64) as usize]
    }

    fn konst(&mut self) -> i32 {
        const K: [i32; 14] = [0, 1, 2, 3, 4, 16, 30, 31, 32, -1, -2, 255, i32::MAX, i32::MIN];
        if self.pick(2) == 0 { K[self.pick(K.len() as u64) as usize] } else { self.pick(80) as i32 }
    }

    /// Una direccion: casi siempre pequena (locales, sumas, desplazamientos), a veces cualquier cosa.
    fn addr(&mut self, depth: u32) {
        if depth > 6 {
            let l = self.local();
            self.emit(format!("local.get {l}"));
            return;
        }
        match self.pick(10) {
            0 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            1 => {
                self.addr(depth + 1);
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
            2 => {
                self.addr(depth + 1);
                let l = self.local();
                self.emit(format!("local.get {l}"));
                self.emit("i32.add");
            }
            3 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                let k = self.pick(4);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.shl");
                self.addr(depth + 1);
                self.emit("i32.add");
            }
            4 => {
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.addr(depth + 1);
                self.emit("i32.add");
            }
            5 => {
                // Suma guardada tambien en una local (que se lee al final) y otra suma encima.
                self.addr(depth + 1);
                let (l, t) = (self.local(), self.local());
                self.emit(format!("local.get {l}"));
                self.emit("i32.add");
                self.emit(format!("local.tee {t}"));
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
            6 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
                self.addr(depth + 1);
                let (k, t) = (self.pick(64), self.local());
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
                self.emit(format!("local.tee {t}"));
                self.emit("i32.add");
            }
            7 => {
                // La direccion sale de un bloque del que se puede salir antes con otro valor: la
                // suma que sigue no puede fundirse con lo de dentro.
                self.emit("block (result i32)");
                self.labels.push(false);
                let k = self.pick(64);
                self.emit(format!("i32.const {k}"));
                let c = self.local();
                self.emit(format!("local.get {c}"));
                self.emit("br_if 0");
                self.emit("drop");
                self.addr(depth + 1);
                self.labels.pop();
                self.emit("end");
                if self.pick(2) == 0 {
                    let k = self.pick(64);
                    self.emit(format!("i32.const {k}"));
                } else {
                    let l = self.local();
                    self.emit(format!("local.get {l}"));
                }
                self.emit("i32.add");
            }
            8 => {
                // `b + (tabla[k << s1 + C] << s2)`: un indice leido de una tabla de i32, a veces al
                // final de un bloque del que se puede salir antes con otro valor.
                let (b, k, sh1, c, sh2) = (self.local(), self.local(), self.pick(3), self.pick(32), self.pick(3));
                self.emit(format!("local.get {b}"));
                let wrap = self.pick(2) == 0;
                if wrap {
                    self.emit("block (result i32)");
                    let (v, c) = (self.pick(8), self.local());
                    self.emit(format!("i32.const {v}"));
                    self.emit(format!("local.get {c}"));
                    self.emit("br_if 0");
                    self.emit("drop");
                }
                self.emit(format!("local.get {k}"));
                self.emit(format!("i32.const {sh1}"));
                self.emit("i32.shl");
                self.emit(format!("i32.const {c}"));
                self.emit("i32.add");
                self.emit("i32.load");
                if wrap {
                    self.emit("end");
                }
                self.emit(format!("i32.const {sh2}"));
                self.emit("i32.shl");
                self.emit("i32.add");
            }
            _ => self.expr(depth + 1),
        }
    }

    /// `block; br_if 0 (c); <cuerpo>; end`: lo emitido en el cuerpo puede no ejecutarse.
    fn skippable(&mut self, body: impl FnOnce(&mut Self)) {
        let c = self.local();
        self.emit("block");
        self.emit(format!("local.get {c}"));
        self.emit("br_if 0");
        body(self);
        self.emit("end");
    }

    fn load(&mut self, depth: u32) {
        self.addr(depth + 1);
        let off = if self.pick(3) == 0 { self.pick(40) } else { 0 };
        let op = ["i32.load", "i32.load8_s", "i32.load8_u", "i32.load16_s", "i32.load16_u", "f32.load"][self.pick(6) as usize];
        self.emit(format!("{op} offset={off}"));
        if op == "f32.load" {
            self.emit("i32.reinterpret_f32");
        }
    }

    /// Una expresion que deja un i32 en la pila.
    fn expr(&mut self, depth: u32) {
        let leaf = depth > 4;
        match if leaf { self.pick(3) } else { self.pick(12) } {
            0 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            1 => {
                let k = self.konst();
                self.emit(format!("i32.const {k}"));
            }
            2 if !leaf => self.load(depth),
            2 => {
                let l = self.local();
                self.emit(format!("local.get {l}"));
            }
            3..=5 => {
                self.expr(depth + 1);
                self.expr(depth + 1);
                const B: [&str; 20] = [
                    "add", "add", "add", "sub", "mul", "and", "or", "xor", "xor", "shl", "shr_s", "shr_s", "shr_u", "eq", "ne", "lt_s", "lt_u", "gt_s", "le_u",
                    "ge_s",
                ];
                let op = B[self.pick(B.len() as u64) as usize];
                self.emit(format!("i32.{op}"));
            }
            6 => {
                self.expr(depth + 1);
                let l = self.local();
                self.emit(format!("local.tee {l}"));
            }
            7 => {
                // Valor absoluto con el signo en una local: `s = x >> k; (x + s) ^ s`.
                let (x, s) = (self.local(), self.local());
                let k = [31, 31, 30, 1][self.pick(4) as usize];
                let sign = |g: &mut Self| {
                    g.emit(format!("local.get {x}"));
                    g.emit(format!("i32.const {k}"));
                    g.emit("i32.shr_s");
                    g.emit(format!("local.set {s}"));
                };
                if self.pick(2) == 0 {
                    self.skippable(sign)
                } else {
                    sign(self)
                }
                let (a, b) = if self.pick(2) == 0 { (x, s) } else { (s, x) };
                self.emit(format!("local.get {a}"));
                self.emit(format!("local.get {b}"));
                self.emit("i32.add");
                self.emit(format!("local.get {s}"));
                self.emit("i32.xor");
            }
            8 => {
                // `block (result i32)` con una salida temprana que lleva otro valor.
                self.emit("block (result i32)");
                self.labels.push(false);
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.emit("br_if 0");
                self.emit("drop");
                self.expr(depth + 1);
                self.labels.pop();
                self.emit("end");
            }
            9 => {
                self.expr(depth + 1);
                self.emit("if (result i32)");
                self.labels.push(false);
                self.expr(depth + 1);
                self.emit("else");
                self.expr(depth + 1);
                self.labels.pop();
                self.emit("end");
            }
            10 => {
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.expr(depth + 1);
                self.emit("select");
            }
            _ => {
                // `x = p; x + C` (copia y suma).
                let (x, p) = (self.local(), self.local());
                if self.pick(2) == 0 {
                    self.skippable(|g| {
                        g.emit(format!("local.get {p}"));
                        g.emit(format!("local.set {x}"));
                    });
                    self.emit(format!("local.get {x}"));
                } else {
                    self.emit(format!("local.get {p}"));
                    self.emit(format!("local.tee {x}"));
                }
                let k = self.konst();
                self.emit(format!("i32.const {k}"));
                self.emit("i32.add");
            }
        }
    }

    /// Una sentencia: no deja nada en la pila.
    fn stmt(&mut self, depth: u32) {
        match self.pick(if depth > 2 { 4 } else { 8 }) {
            0 | 1 => {
                self.expr(0);
                if self.pick(3) != 0 {
                    // Casi siempre pequeno, para que las direcciones caigan dentro de la memoria.
                    self.emit("i32.const 1023");
                    self.emit("i32.and");
                }
                let l = self.local();
                self.emit(format!("local.set {l}"));
            }
            2 => {
                self.addr(0);
                self.expr(0);
                let op = ["i32.store", "i32.store8", "i32.store16"][self.pick(3) as usize];
                let off = if self.pick(3) == 0 { self.pick(40) } else { 0 };
                self.emit(format!("{op} offset={off}"));
            }
            3 if self.labels.contains(&true) => {
                // Carga a una local y salto sobre otra (o la misma).
                self.load(0);
                let l = self.local();
                self.emit(format!("local.set {l}"));
                let c = self.local();
                self.emit(format!("local.get {c}"));
                if self.pick(2) == 0 {
                    self.emit("i32.eqz");
                }
                let t = self.target();
                self.emit(format!("br_if {t}"));
            }
            3 => {
                self.expr(0);
                self.emit("drop");
            }
            4 | 5 => {
                self.emit("block");
                self.labels.push(true);
                for _ in 0..1 + self.pick(4) {
                    self.stmt(depth + 1);
                }
                self.labels.pop();
                self.emit("end");
            }
            6 if self.loops < 3 => {
                // Bucle de 1 a 4 vueltas con su propio contador.
                let c = format!("$c{}", self.loops);
                let n = 1 + self.pick(4);
                self.emit("i32.const 0");
                self.emit(format!("local.set {c}"));
                self.emit("loop");
                self.loops += 1;
                self.labels.push(false);
                for _ in 0..1 + self.pick(3) {
                    self.stmt(depth + 1);
                }
                self.labels.pop();
                self.loops -= 1;
                self.emit(format!("local.get {c}"));
                self.emit("i32.const 1");
                self.emit("i32.add");
                self.emit(format!("local.tee {c}"));
                self.emit(format!("i32.const {n}"));
                let cmp = ["i32.lt_u", "i32.lt_s", "i32.ne"][self.pick(3) as usize];
                self.emit(cmp);
                self.emit("br_if 0");
                self.emit("end");
            }
            _ => {
                self.expr(0);
                if self.labels.contains(&true) {
                    let t = self.target();
                    self.emit(format!("br_if {t}"));
                } else {
                    self.emit("drop");
                }
            }
        }
    }

    /// Profundidad de un bloque abierto al que se puede saltar.
    fn target(&mut self) -> usize {
        let ok: Vec<usize> = self.labels.iter().rev().enumerate().filter(|(_, b)| **b).map(|(i, _)| i).collect();
        ok[self.pick(ok.len() as u64) as usize]
    }

    /// Un modulo con una funcion `f` y otra `m` que resume la memoria. Devuelve el texto con y sin
    /// barreras entre instrucciones.
    fn module(&mut self) -> (String, String) {
        self.out.clear();
        for _ in 0..2 + self.pick(6) {
            self.stmt(0);
        }
        // Resultado: todas las locales mezcladas.
        self.emit("local.get $p0");
        for l in &FUZZ_LOCALS[1..] {
            self.emit(format!("local.get {l}"));
            self.emit("i32.const 31");
            self.emit("i32.mul");
            self.emit("i32.xor");
        }
        let head = r#"(module (memory 1)
            (data (i32.const 0) "\01\02\03\04\fe\ff\ff\7f\00\00\00\80\10\00\00\00\ff\00\80\00\05\00\00\00")
            (data (i32.const 64) "\9c\ff\ff\ff\08\00\00\00\aa\55\00\00\00\00\00\00\20\00\00\00")
            (func (export "m") (result i32) (local $i i32) (local $h i32)
              (loop $l
                (local.set $h (i32.add (i32.mul (local.get $h) (i32.const 31)) (i32.load (local.get $i))))
                (local.set $i (i32.add (local.get $i) (i32.const 4)))
                (br_if $l (i32.lt_u (local.get $i) (i32.const 1280))))
              (local.get $h))
            (func (export "f") (param $p0 i32) (param $p1 i32) (param $p2 i32) (result i32)
              (local $l0 i32) (local $l1 i32) (local $l2 i32) (local $l3 i32) (local $c0 i32) (local $c1 i32) (local $c2 i32)
"#;
        let fused = format!("{head}{}))", self.out.join("\n"));
        let plain = format!("{head}{}))", self.out.iter().map(|s| format!("{s}\nblock\nend")).collect::<Vec<_>>().join("\n"));
        (fused, plain)
    }
}

/// Unos 500 modulos al azar (semilla fija): con fusiones y con barreras entre instrucciones dan el
/// mismo resultado, la misma trampa y la misma memoria.
#[test]
fn random_functions_agree_with_and_without_fusions() {
    let mut g = Gen { seed: 0x5eed_0ff5e, out: Vec::new(), labels: Vec::new(), loops: 0 };
    let args: [[i32; 3]; 5] = [[0, 4, 8], [3, 64, 1], [-5, 17, 2], [100, 0, -1], [0x4000_0001, 6, -0x4000_0003]];
    let mut ran = 0;
    for n in 0..500 {
        let (fused, plain) = g.module();
        let run = |text: &str| {
            let mut s = Store::new();
            let mut h = TestHost { limit: Some(50), ..TestHost::default() };
            let Ok(cm) = rsm_wasm::compile(&wasm(text)) else { panic!("no compila:\n{text}") };
            let i = s.instantiate(&cm, &[], &mut h).expect("instancia");
            let mut r = Vec::new();
            for a in args {
                let v = s.call(func(&s, i, "f"), &a.map(Val::I32), &mut h);
                let m = s.call(func(&s, i, "m"), &[], &mut h);
                r.push((v, m));
            }
            r
        };
        let (a, b) = (run(&fused), run(&plain));
        assert_eq!(a, b, "modulo {n}:\n{fused}");
        ran += a.iter().filter(|(v, _)| v.is_ok()).count();
    }
    // Que no sea todo trampas.
    assert!(ran > 800, "solo {ran} llamadas sin trampa");
}
