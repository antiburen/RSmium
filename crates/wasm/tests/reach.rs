//! Marcar y barrer el almacen: lo que nadie alcanza se suelta y devuelve su presupuesto, lo que se
//! alcanza (desde el anfitrion, desde otra cosa viva o desde la ejecucion en curso) se queda, y los
//! huecos libres se reutilizan.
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

use rsm_wasm::{CompiledModule, Extern, Host, MemoryBudget, Node, Store, Trap, Val};
use std::sync::Arc;

const PAGE: u64 = 65536;

/// Anfitrion que, si se le pide, barre desde dentro de la llamada con solo las raices del almacen.
#[derive(Default)]
struct TestHost {
    sweep: bool,
}

impl Host for TestHost {
    fn call(&mut self, store: &mut Store, _: u32, _: &[Val]) -> Result<Vec<Val>, Trap> {
        if self.sweep {
            collect(store, &[]);
        }
        Ok(vec![])
    }
}

fn compile(text: &str) -> Arc<CompiledModule> {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let b = wat::Module::build(&v[0].list().expect("modulo")[1..]).expect("wat");
    rsm_wasm::compile(&b).expect("compila")
}

fn store() -> (Store, Arc<MemoryBudget>) {
    let budget = Arc::new(MemoryBudget::new(64 << 20));
    let mut s = Store::new();
    s.set_memory_budget(budget.clone());
    (s, budget)
}

fn instantiate(s: &mut Store, cm: &Arc<CompiledModule>, imports: &[Extern]) -> u32 {
    s.instantiate(cm, imports, &mut TestHost::default()).expect("instancia")
}

/// Marca lo del anfitrion, sigue y barre.
fn collect(s: &mut Store, roots: &[Node]) -> rsm_wasm::Marks {
    let mut m = s.mark_start();
    for &n in roots {
        s.mark(&mut m, n);
    }
    s.mark_run(&mut m);
    s.sweep(&m);
    m
}

fn func(s: &Store, i: u32, name: &str) -> u32 {
    let Some(Extern::Func(f)) = s.export(i, name) else { panic!("sin {name}") };
    f
}

fn call(s: &mut Store, f: u32) -> Result<Vec<Val>, Trap> {
    s.call(f, &[], &mut TestHost::default())
}

const OWN_MEMORY: &str = r#"(module
  (memory (export "mem") 16)
  (data (i32.const 0) "\2a")
  (func (export "read") (result i32) (i32.load8_u (i32.const 0))))"#;

#[test]
fn an_instance_nobody_reaches_gives_back_its_memory() {
    let (mut s, budget) = store();
    let cm = compile(OWN_MEMORY);
    let first = instantiate(&mut s, &cm, &[]);
    assert_eq!(budget.used(), 16 * PAGE);
    collect(&mut s, &[]);
    assert_eq!((budget.used(), s.instance_count()), (0, 0));
    // Los huecos se reutilizan: crear y soltar no hace crecer el almacen.
    for _ in 0..100 {
        let again = instantiate(&mut s, &cm, &[]);
        assert_eq!(again, first);
        collect(&mut s, &[]);
    }
    assert_eq!(s.generation(Node::Instance(first)), 101);
    assert_eq!(budget.used(), 0);
}

#[test]
fn a_reached_function_keeps_its_instance_and_a_reached_memory_only_itself() {
    let (mut s, budget) = store();
    let cm = compile(OWN_MEMORY);
    let a = instantiate(&mut s, &cm, &[]);
    let b = instantiate(&mut s, &cm, &[]);
    let read = func(&s, a, "read");
    let Some(Extern::Memory(mem)) = s.export(b, "mem") else { panic!("sin memoria") };
    collect(&mut s, &[Node::Func(read), Node::Memory(mem)]);
    assert_eq!((s.instance_count(), budget.used()), (1, 32 * PAGE));
    assert_eq!(call(&mut s, read), Ok(vec![Val::I32(42)]));
    assert_eq!(s.memory(mem).map(|m| (m.len() as u64, m[0])), Some((16 * PAGE, 42)));
}

const PUT_IN_TABLE: &str = r#"(module
  (import "env" "table" (table 1 funcref))
  (memory 1)
  (elem (i32.const 0) $f)
  (func $f (result i32) (i32.const 7)))"#;

const CALL_TABLE: &str = r#"(module
  (type $t (func (result i32)))
  (table (export "table") 1 funcref)
  (func (export "call") (result i32) (call_indirect (type $t) (i32.const 0))))"#;

#[test]
fn a_function_in_a_live_table_keeps_the_instance_that_defined_it() {
    let (mut s, budget) = store();
    let owner = instantiate(&mut s, &compile(CALL_TABLE), &[]);
    let table = s.export(owner, "table").expect("tabla");
    instantiate(&mut s, &compile(PUT_IN_TABLE), &[table]);
    let entry = func(&s, owner, "call");
    collect(&mut s, &[Node::Func(entry)]);
    assert_eq!(s.instance_count(), 2);
    assert_eq!(budget.used(), PAGE + 8);
    assert_eq!(call(&mut s, entry), Ok(vec![Val::I32(7)]));
    collect(&mut s, &[]);
    assert_eq!((s.instance_count(), budget.used()), (0, 0));
}

const KEEPS_EXTERN: &str = r#"(module
  (import "env" "f" (func $f))
  (global $g (mut externref) (ref.null extern))
  (func (export "set") (param externref) (global.set $g (local.get 0)))
  (func (export "host") (call $f)))"#;

#[test]
fn what_the_host_lent_is_reported_only_while_something_holds_it() {
    let (mut s, _) = store();
    let cm = compile(KEEPS_EXTERN);
    let tmap = s.module_types(&cm.module);
    let rsm_wasm::module::ImportDesc::Func(t) = cm.module.imports[0].desc else { panic!("tipo") };
    let host = s.alloc_host_func_canonical(tmap[t as usize], 5);
    let i = instantiate(&mut s, &cm, &[Extern::Func(host)]);
    let set = func(&s, i, "set");
    s.call(set, &[Val::ExternRef(Some(3))], &mut TestHost::default()).expect("set");
    let m = collect(&mut s, &[Node::Func(set)]);
    assert!(m.reached(Node::Extern(3)) && m.reached(Node::Import(5)));
    let m = collect(&mut s, &[]);
    assert!(!m.reached(Node::Extern(3)) && !m.reached(Node::Import(5)));
}

#[test]
fn sweeping_from_inside_a_host_call_keeps_what_is_running() {
    for text in [
        // La instancia solo esta en la pila de ejecucion.
        r#"(module (import "env" "f" (func $f)) (memory 1) (data (i32.const 0) "\2a")
             (func (export "run") (result i32) (call $f) (i32.load8_u (i32.const 0))))"#,
        // Una importacion como funcion de inicio: ni siquiera hay marco suyo.
        r#"(module (import "env" "f" (func $f)) (memory 1) (data (i32.const 0) "\2a") (start $f)
             (func (export "run") (result i32) (i32.load8_u (i32.const 0))))"#,
    ] {
        let (mut s, budget) = store();
        let cm = compile(text);
        let tmap = s.module_types(&cm.module);
        let rsm_wasm::module::ImportDesc::Func(t) = cm.module.imports[0].desc else { panic!("tipo") };
        let host = s.alloc_host_func_canonical(tmap[t as usize], 0);
        let mut h = TestHost { sweep: true };
        let i = s.instantiate(&cm, &[Extern::Func(host)], &mut h).expect("instancia");
        assert_eq!(budget.used(), PAGE);
        let run = func(&s, i, "run");
        assert_eq!(s.call(run, &[], &mut h), Ok(vec![Val::I32(42)]));
        assert_eq!(s.instance_count(), 1);
    }
}

#[test]
fn a_failed_instantiation_gives_back_the_slots_it_took() {
    let (mut s, budget) = store();
    let cm = compile(OWN_MEMORY);
    let kept = instantiate(&mut s, &cm, &[]);
    let gone = instantiate(&mut s, &cm, &[]);
    collect(&mut s, &[Node::Instance(kept)]);
    // La memoria cabe, la tabla no: reutiliza huecos y los devuelve.
    let huge = compile("(module (memory 2) (table 9000000 funcref))");
    let r = s.instantiate(&huge, &[], &mut TestHost::default());
    assert!(r.is_err(), "{r:?}");
    assert_eq!((s.instance_count(), budget.used()), (1, 16 * PAGE));
    assert_eq!(instantiate(&mut s, &cm, &[]), gone);
}

#[test]
fn gc_objects_and_exceptions_go_with_the_last_reference() {
    let (mut s, budget) = store();
    let cm = compile(
        r#"(module
          (type $node (struct (field (mut (ref null $node)))))
          (global $keep (mut (ref null $node)) (ref.null $node))
          (func (export "make") (global.set $keep (struct.new $node (struct.new $node (ref.null $node)))))
          (func (export "get") (result (ref null $node)) (global.get $keep)))"#,
    );
    let i = instantiate(&mut s, &cm, &[]);
    let (make, get) = (func(&s, i, "make"), func(&s, i, "get"));
    call(&mut s, make).expect("make");
    let Ok(Some(&Val::AnyRef(obj))) = call(&mut s, get).as_deref().map(|r| r.first()) else { panic!("objeto") };
    assert_eq!(s.gc_stats().0, 2);
    // Envuelto por el anfitrion: el recolector de la ejecucion no lo toca aunque nada mas lo nombre.
    s.gc_hold(obj);
    collect(&mut s, &[Node::Object(obj)]);
    assert_eq!(s.gc_stats().0, 2);
    s.gc_collect_now();
    assert_eq!(s.gc_stats().0, 2);
    // Sin envoltorio alcanzado, el barrido se lo lleva aunque siguiera en `held`.
    let tag = s.alloc_tag(&rsm_wasm::types::FuncType { params: vec![], results: vec![] });
    let exn = s.alloc_exception(tag, &[]);
    collect(&mut s, &[]);
    assert_eq!((s.gc_stats().0, budget.used()), (0, 0));
    let tag = s.alloc_tag(&rsm_wasm::types::FuncType { params: vec![], results: vec![] });
    assert_eq!(s.alloc_exception(tag, &[]), exn);
}

#[test]
fn a_pin_holds_what_nothing_else_reaches_yet() {
    let (mut s, budget) = store();
    let mem = s.alloc_memory(1, None, false, false).expect("memoria");
    let pinned = s.pin(Node::Memory(mem));
    collect(&mut s, &[]);
    assert_eq!(budget.used(), PAGE);
    s.unpin(pinned);
    collect(&mut s, &[]);
    assert_eq!(budget.used(), 0);
}
