//! Recolector de GC: libera lo inalcanzable (tambien ciclos), conserva lo que alcanzan la pila, las
//! globales, las tablas y las raices del anfitrion, y acota la memoria.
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

use rsm_wasm::{Extern, Host, RefKind, Store, Trap, TrapKind, Val};

struct NoHost;

impl Host for NoHost {
    fn call(&mut self, _: &mut Store, _: u32, _: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(vec![])
    }
}

fn setup(text: &str) -> (Store, u32) {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let b = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
    let cm = rsm_wasm::compile(&b).expect("compila");
    let mut s = Store::new();
    let i = s.instantiate(&cm, &[], &mut NoHost).expect("instancia");
    (s, i)
}

fn call(s: &mut Store, i: u32, name: &str, args: &[Val]) -> Result<Vec<Val>, Trap> {
    let Some(Extern::Func(f)) = s.export(i, name) else { panic!("sin {name}") };
    s.call(f, args, &mut NoHost)
}

const MODULE: &str = r#"(module
  (type $node (struct (field $v i32) (field $next (mut (ref null $node)))))
  (type $bytes (array (mut i8)))
  (global $keep (mut (ref null $node)) (ref.null $node))
  (table $t 1 anyref)
  ;; Lista de n nodos; si `cycle`, el ultimo apunta al primero.
  (func $list (export "list") (param $n i32) (param $cycle i32) (result (ref null $node))
    (local $head (ref null $node)) (local $first (ref null $node))
    (block $done
      (loop $l
        (br_if $done (i32.eqz (local.get $n)))
        (local.set $head (struct.new $node (local.get $n) (local.get $head)))
        (if (ref.is_null (local.get $first)) (then (local.set $first (local.get $head))))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (br $l)))
    (if (local.get $cycle) (then (struct.set $node $next (ref.as_non_null (local.get $first)) (local.get $head))))
    (local.get $head))
  (func (export "garbage") (param $n i32)
    (loop $l
      (drop (call $list (i32.const 10) (i32.const 1)))
      (br_if $l (local.tee $n (i32.sub (local.get $n) (i32.const 1))))))
  (func (export "keep_global") (global.set $keep (call $list (i32.const 100) (i32.const 0))))
  (func (export "keep_table") (table.set $t (i32.const 0) (call $list (i32.const 50) (i32.const 0))))
  (func (export "sum_global") (result i32) (local $p (ref null $node)) (local $s i32)
    (local.set $p (global.get $keep))
    (block $done (loop $l
      (br_if $done (ref.is_null (local.get $p)))
      (local.set $s (i32.add (local.get $s) (struct.get $node $v (local.get $p))))
      (local.set $p (struct.get $node $next (local.get $p)))
      (br $l)))
    (local.get $s))
  (func (export "huge") (result (ref $bytes)) (array.new_default $bytes (i32.const -1)))
  (func (export "bytes") (param i32) (result (ref $bytes)) (array.new_default $bytes (local.get 0)))
  (func (export "byte_len") (param (ref null $bytes)) (result i32) (array.len (local.get 0)))
)"#;

#[test]
fn unreachable_objects_and_cycles_are_freed() {
    let (mut s, i) = setup(MODULE);
    call(&mut s, i, "garbage", &[Val::I32(1000)]).expect("garbage");
    assert!(s.gc_stats().0 >= 10_000);
    s.gc_collect_now();
    assert_eq!(s.gc_stats(), (0, 0), "ciclos y basura liberados");
}

#[test]
fn globals_tables_and_host_roots_keep_objects() {
    let (mut s, i) = setup(MODULE);
    call(&mut s, i, "keep_global", &[]).expect("global");
    call(&mut s, i, "keep_table", &[]).expect("tabla");
    let r = call(&mut s, i, "list", &[Val::I32(7), Val::I32(1)]).expect("lista");
    let Val::AnyRef(raw) = r[0] else { panic!("{r:?}") };
    s.gc_root(raw);
    call(&mut s, i, "garbage", &[Val::I32(100)]).expect("garbage");
    s.gc_collect_now();
    assert_eq!(s.gc_stats().0, 100 + 50 + 7);
    assert_eq!(s.ref_kind(raw), RefKind::Struct);
    assert_eq!(call(&mut s, i, "sum_global", &[]), Ok(vec![Val::I32(5050)]));
    s.gc_unroot(raw);
    s.gc_collect_now();
    assert_eq!(s.gc_stats().0, 150);
}

#[test]
fn collection_during_execution_keeps_live_values() {
    let (mut s, i) = setup(MODULE);
    // Muchos arrays de 1 MiB: obliga a recolectar varias veces mientras corre `garbage`.
    for _ in 0..40 {
        let r = call(&mut s, i, "bytes", &[Val::I32(1 << 20)]).expect("bytes");
        assert_eq!(call(&mut s, i, "byte_len", &r), Ok(vec![Val::I32(1 << 20)]));
        call(&mut s, i, "garbage", &[Val::I32(50)]).expect("garbage");
    }
    s.gc_collect_now();
    assert!(s.gc_stats().1 < 4 << 20, "la memoria vuelve a casi nada: {:?}", s.gc_stats());
}

#[test]
fn heap_limit_traps_without_allocating() {
    let (mut s, i) = setup(MODULE);
    assert_eq!(call(&mut s, i, "huge", &[]).unwrap_err().kind, TrapKind::OutOfMemory);
    assert_eq!(s.gc_stats(), (0, 0));
}

/// Anfitrion que corta la ejecucion tras unas pocas consultas.
struct Cutoff(u32);

impl Host for Cutoff {
    fn call(&mut self, _: &mut Store, _: u32, _: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(vec![])
    }
    fn check_interrupt(&mut self) -> Result<(), Trap> {
        self.0 += 1;
        if self.0 > 3 { Err(Trap::new(TrapKind::Interrupted)) } else { Ok(()) }
    }
}

#[test]
fn mutated_gc_module_executes_without_panic() {
    let v = sexp::parse(MODULE.as_bytes()).expect("texto");
    let base = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
    let mut x: u64 = 0x2545_f491_4f6c_dd1d;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x
    };
    let iters = std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(1_000usize);
    let mut ran = 0;
    for _ in 0..iters {
        let mut m = base.clone();
        for _ in 0..next() % 3 {
            let i = 8 + (next() as usize) % (m.len() - 8);
            m[i] = next() as u8;
        }
        let Ok(cm) = rsm_wasm::compile(&m) else { continue };
        let mut s = Store::new();
        let mut h = Cutoff(0);
        let Ok(inst) = s.instantiate(&cm, &[], &mut h) else { continue };
        for (_, e) in s.exports(inst).to_vec() {
            if let Extern::Func(f) = e {
                let ft = s.func_type(f).cloned().unwrap_or_default();
                let args: Vec<Val> = ft
                    .params
                    .iter()
                    .map(|t| match t {
                        rsm_wasm::types::ValType::I32 => Val::I32((next() % 64) as i32),
                        rsm_wasm::types::ValType::Ref(_) => Val::AnyRef(0),
                        _ => Val::I64(0),
                    })
                    .collect();
                let _ = s.call(f, &args, &mut h);
                ran += 1;
            }
        }
        s.gc_collect_now();
    }
    assert!(ran > 0);
}
