//! Hilos: una memoria compartida vista por varios almacenes en varios hilos (como la pagina y sus
//! workers), atomicas, `wait`/`notify` con interrupcion, el hilo que no puede bloquearse, crecimiento
//! visto desde otro hilo y el cobro de la memoria compartida al presupuesto.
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

use rsm_wasm::{Extern, Host, MemoryBudget, SharedMemory, Store, Trap, TrapKind, Val};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

fn wasm(text: &str) -> Vec<u8> {
    let v = sexp::parse(text.as_bytes()).expect("texto");
    let l = v[0].list().expect("modulo");
    wat::Module::build(&l[1..]).expect("wat")
}

/// Anfitrion de prueba: se interrumpe cuando `stop` se activa; `block` dice si puede esperar.
struct TestHost {
    stop: Arc<AtomicBool>,
    block: bool,
}

impl TestHost {
    fn new() -> TestHost {
        TestHost { stop: Arc::new(AtomicBool::new(false)), block: true }
    }
}

impl Host for TestHost {
    fn call(&mut self, _store: &mut Store, _id: u32, _args: &[Val]) -> Result<Vec<Val>, Trap> {
        Ok(vec![])
    }

    fn check_interrupt(&mut self) -> Result<(), Trap> {
        if self.stop.load(Ordering::SeqCst) { Err(Trap::new(TrapKind::Interrupted)) } else { Ok(()) }
    }

    fn can_block(&self) -> bool {
        self.block
    }
}

const WORKER: &str = r#"(module
    (import "env" "mem" (memory 1 4 shared))
    (func (export "add") (param $n i32)
      (loop $l
        (drop (i32.atomic.rmw.add (i32.const 0) (i32.const 1)))
        (drop (i64.atomic.rmw.add (i32.const 8) (i64.const 3)))
        ;; Contador de 16 bits junto a uno de 8: cada uno con su atomica estrecha.
        (drop (i32.atomic.rmw16.add_u (i32.const 16) (i32.const 1)))
        (drop (i32.atomic.rmw8.add_u (i32.const 18) (i32.const 1)))
        (local.set $n (i32.sub (local.get $n) (i32.const 1)))
        (br_if $l (local.get $n))))
    (func (export "wait") (param $expected i32) (param $timeout i64) (result i32)
      (memory.atomic.wait32 (i32.const 32) (local.get $expected) (local.get $timeout)))
    (func (export "notify") (param $count i32) (result i32)
      (memory.atomic.notify (i32.const 32) (local.get $count)))
    (func (export "store") (param $a i32) (param $v i32) (i32.store (local.get $a) (local.get $v)))
    (func (export "load") (param $a i32) (result i32) (i32.load (local.get $a)))
    (func (export "aload") (param $a i32) (result i32) (i32.atomic.load16_u (local.get $a)))
    (func (export "cas") (param $a i32) (param $e i64) (param $r i64) (result i64)
      (i64.atomic.rmw32.cmpxchg_u (local.get $a) (local.get $e) (local.get $r)))
    (func (export "load64") (param $a i32) (result i64) (i64.load (local.get $a)))
    (func (export "grow") (param $n i32) (result i32) (memory.grow (local.get $n)))
    (func (export "size") (result i32) (memory.size))
    (func (export "fill") (param $d i32) (param $v i32) (param $n i32) (memory.fill (local.get $d) (local.get $v) (local.get $n)))
    (func (export "copy") (param $d i32) (param $s i32) (param $n i32) (memory.copy (local.get $d) (local.get $s) (local.get $n))))"#;

/// Un almacen que importa `mem` y su instancia de `WORKER`.
fn worker(mem: Arc<SharedMemory>) -> (Store, u32) {
    let mut s = Store::new();
    let m = s.adopt_shared_memory(mem, false);
    let cm = rsm_wasm::compile(&wasm(WORKER)).expect("compila");
    let i = s.instantiate(&cm, &[Extern::Memory(m)], &mut TestHost::new()).expect("instancia");
    (s, i)
}

fn call(s: &mut Store, i: u32, name: &str, args: &[Val], h: &mut TestHost) -> Result<Vec<Val>, Trap> {
    let Some(Extern::Func(f)) = s.export(i, name) else { panic!("sin {name}") };
    s.call(f, args, h)
}

fn new_memory(pages: u64, max: u64) -> (Store, Arc<SharedMemory>) {
    let mut s = Store::new();
    let m = s.alloc_memory(pages, Some(max), false, true).expect("memoria");
    let sm = s.shared_memory(m).expect("compartida").clone();
    (s, sm)
}

/// Cuatro hilos sumando a la vez con atomicas de 8 a 64 bits sobre la misma memoria: no se pierde
/// ninguna suma y los contadores vecinos no se pisan.
#[test]
fn atomic_adds_from_four_threads_add_up() {
    let (_owner, mem) = new_memory(1, 4);
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let mem = mem.clone();
            std::thread::spawn(move || {
                let (mut s, i) = worker(mem);
                call(&mut s, i, "add", &[Val::I32(20_000)], &mut TestHost::new()).expect("suma");
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    let (mut s, i) = worker(mem.clone());
    let h = &mut TestHost::new();
    assert_eq!(call(&mut s, i, "load", &[Val::I32(0)], h).unwrap(), vec![Val::I32(80_000)]);
    assert_eq!(call(&mut s, i, "load64", &[Val::I32(8)], h).unwrap(), vec![Val::I64(240_000)]);
    assert_eq!(mem.read(16, 2), Some(80_000 % 65_536));
    assert_eq!(mem.read(18, 1), Some(80_000 % 256));
}

/// `notify` despierta a quien espera en otro hilo; un valor distinto no espera; el plazo vence.
#[test]
fn wait_and_notify_across_threads() {
    let (_owner, mem) = new_memory(1, 1);
    let (mut s, i) = worker(mem.clone());
    let h = &mut TestHost::new();
    assert_eq!(call(&mut s, i, "wait", &[Val::I32(1), Val::I64(-1)], h).unwrap(), vec![Val::I32(1)], "no es igual");
    let t = Instant::now();
    assert_eq!(call(&mut s, i, "wait", &[Val::I32(0), Val::I64(20_000_000)], h).unwrap(), vec![Val::I32(2)], "plazo");
    assert!(t.elapsed() >= Duration::from_millis(20));
    let waiter = {
        let mem = mem.clone();
        std::thread::spawn(move || {
            let (mut s, i) = worker(mem);
            call(&mut s, i, "wait", &[Val::I32(0), Val::I64(-1)], &mut TestHost::new())
        })
    };
    while mem.waiting() == 0 {
        std::thread::yield_now();
    }
    assert_eq!(call(&mut s, i, "notify", &[Val::I32(0)], h).unwrap(), vec![Val::I32(0)], "cuenta 0");
    assert_eq!(call(&mut s, i, "notify", &[Val::I32(-1)], h).unwrap(), vec![Val::I32(1)]);
    assert_eq!(waiter.join().unwrap().unwrap(), vec![Val::I32(0)]);
}

/// Una espera sin plazo se para cuando el anfitrion interrumpe (un worker que se termina), y el
/// hilo que no puede bloquearse (el principal) atrapa en lugar de esperar.
#[test]
fn wait_is_interruptible_and_refused_where_blocking_is_not_allowed() {
    let (_owner, mem) = new_memory(1, 1);
    let stop = Arc::new(AtomicBool::new(false));
    let waiter = {
        let (mem, stop) = (mem.clone(), stop.clone());
        std::thread::spawn(move || {
            let (mut s, i) = worker(mem);
            call(&mut s, i, "wait", &[Val::I32(0), Val::I64(-1)], &mut TestHost { stop, block: true })
        })
    };
    while mem.waiting() == 0 {
        std::thread::yield_now();
    }
    let t = Instant::now();
    stop.store(true, Ordering::SeqCst);
    mem.poke();
    assert_eq!(waiter.join().unwrap().unwrap_err().kind, TrapKind::Interrupted);
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(mem.waiting(), 0);

    let (mut s, i) = worker(mem);
    let mut main = TestHost { stop: Arc::new(AtomicBool::new(false)), block: false };
    let e = call(&mut s, i, "wait", &[Val::I32(0), Val::I64(0)], &mut main).unwrap_err();
    assert_eq!(e.kind, TrapKind::WaitNotAllowed);
    // `notify` si puede.
    assert_eq!(call(&mut s, i, "notify", &[Val::I32(1)], &mut main).unwrap(), vec![Val::I32(0)]);
}

/// Lo que un hilo escribe, crece o copia lo ve el otro: la memoria es la misma, no una copia, y
/// crecer no la mueve.
#[test]
fn stores_growth_and_bulk_ops_are_seen_by_other_threads() {
    let (_owner, mem) = new_memory(1, 4);
    let (mut a, ia) = worker(mem.clone());
    let h = &mut TestHost::new();
    call(&mut a, ia, "store", &[Val::I32(100), Val::I32(0x1234_5678)], h).unwrap();
    let mem2 = mem.clone();
    let seen = std::thread::spawn(move || {
        let (mut b, ib) = worker(mem2);
        let h = &mut TestHost::new();
        let v = call(&mut b, ib, "load", &[Val::I32(100)], h).unwrap();
        // Crece desde este hilo y escribe en la pagina nueva.
        let g = call(&mut b, ib, "grow", &[Val::I32(2)], h).unwrap();
        call(&mut b, ib, "fill", &[Val::I32(65_536 * 2), Val::I32(0xab), Val::I32(9)], h).unwrap();
        (v, g)
    })
    .join()
    .unwrap();
    assert_eq!(seen, (vec![Val::I32(0x1234_5678)], vec![Val::I32(1)]));
    assert_eq!(call(&mut a, ia, "size", &[], h).unwrap(), vec![Val::I32(3)]);
    assert_eq!(call(&mut a, ia, "load", &[Val::I32(65_536 * 2 + 4)], h).unwrap(), vec![Val::I32(0xabab_abab_u32 as i32)]);
    // `memory.copy` solapado dentro de la compartida, como `memmove`: 9 bytes `ab` dos mas alla.
    call(&mut a, ia, "copy", &[Val::I32(65_536 * 2 + 2), Val::I32(65_536 * 2), Val::I32(9)], h).unwrap();
    assert_eq!(mem.read(65_536 * 2 + 7, 4), Some(0xabab_abab));
    assert_eq!(mem.read(65_536 * 2 + 11, 1), Some(0));
    assert_eq!(call(&mut a, ia, "grow", &[Val::I32(2)], h).unwrap(), vec![Val::I32(-1)], "pasa del maximo");
    let e = call(&mut a, ia, "load", &[Val::I32(65_536 * 3 - 3)], h).unwrap_err();
    assert_eq!(e.kind, TrapKind::MemoryOutOfBounds);
}

/// Una memoria compartida se cobra al presupuesto por trozos al crear y al crecer (no por su maximo),
/// y se devuelve cuando se suelta el ultimo almacen que la tiene, en el hilo que sea.
#[test]
fn shared_memory_is_charged_until_the_last_store_drops_it() {
    // Ademas de los trozos se cobran la memoria y su tabla: unos KiB que no cambian aqui.
    let budget = Arc::new(MemoryBudget::new(3 * 65_536 + (16 << 10)));
    let mut s = Store::new();
    s.set_memory_budget(budget.clone());
    let m = s.alloc_memory(2, Some(4), false, true).expect("memoria");
    let table = budget.used() - 2 * 65_536;
    assert!(table > 0 && table <= 16 << 10, "{table}");
    let sm = s.shared_memory(m).unwrap().clone();
    let (mut w, i) = worker(sm.clone());
    drop(sm);
    let h = &mut TestHost::new();
    assert_eq!(call(&mut w, i, "grow", &[Val::I32(1)], h).unwrap(), vec![Val::I32(2)]);
    assert_eq!(budget.used(), 3 * 65_536 + table);
    // Sin sitio en el presupuesto (el maximo si lo deja): `memory.grow` da -1 y no cambia nada.
    assert_eq!(call(&mut w, i, "grow", &[Val::I32(1)], h).unwrap(), vec![Val::I32(-1)]);
    assert_eq!(call(&mut w, i, "size", &[], h).unwrap(), vec![Val::I32(3)]);
    assert_eq!(budget.used(), 3 * 65_536 + table);
    assert!(s.alloc_memory(1, Some(1), false, true).is_err());
    drop(s);
    assert_eq!(budget.used(), 3 * 65_536 + table, "el worker aun la tiene");
    std::thread::spawn(move || drop(w)).join().unwrap();
    assert_eq!(budget.used(), 0);
}

/// Muchas memorias compartidas vacias con el maximo mas grande (tambien de memory64), o sin paginas, se
/// paran en el tope del presupuesto, y al soltar el almacen se devuelve todo.
#[test]
fn empty_shared_memories_stop_at_the_budget() {
    for (max, memory64) in [(65_536, false), (262_144, true), (1 << 48, true), (0, false), (0, true)] {
        let budget = Arc::new(MemoryBudget::new(1 << 20));
        let mut s = Store::new();
        s.set_memory_budget(budget.clone());
        let mut n = 0u64;
        while s.alloc_memory(0, Some(max), memory64, true).is_ok() {
            n += 1;
            assert!(n < 20_000, "nunca llego al tope (maximo {max})");
        }
        assert!(n > 0 && budget.used() <= 1 << 20, "{n} {}", budget.used());
        drop(s);
        assert_eq!(budget.used(), 0);
    }
}

/// Varios almacenes haciendo crecer la misma memoria a la vez: cada `memory.grow` devuelve un tamano
/// anterior distinto y no se pierde ningun crecimiento.
#[test]
fn concurrent_grows_from_several_stores_are_all_counted() {
    const N: u64 = 200;
    let (_owner, mem) = new_memory(0, 4 * N);
    let start = Arc::new(std::sync::Barrier::new(4));
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let (mem, start) = (mem.clone(), start.clone());
            std::thread::spawn(move || {
                let mut s = Store::new();
                let m = s.adopt_shared_memory(mem, false);
                start.wait();
                (0..N).map(|_| s.memory_grow(m, 1).expect("crece")).collect::<Vec<_>>()
            })
        })
        .collect();
    let mut all: Vec<u64> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    all.sort_unstable();
    assert_eq!(all, (0..4 * N).collect::<Vec<_>>());
    assert_eq!(mem.len() as u64, 4 * N * 65_536);
}

/// Las atomicas exigen su alineacion (antes que el rango) y las estrechas solo tocan sus bytes.
#[test]
fn atomics_check_alignment_and_width() {
    let (_owner, mem) = new_memory(1, 1);
    let (mut s, i) = worker(mem.clone());
    let h = &mut TestHost::new();
    mem.write(0, 8, 0x1111_2222_3333_4444).unwrap();
    assert_eq!(call(&mut s, i, "aload", &[Val::I32(2)], h).unwrap(), vec![Val::I32(0x3333)]);
    assert_eq!(call(&mut s, i, "aload", &[Val::I32(3)], h).unwrap_err().kind, TrapKind::UnalignedAtomic);
    assert_eq!(call(&mut s, i, "aload", &[Val::I32(65_535)], h).unwrap_err().kind, TrapKind::UnalignedAtomic);
    assert_eq!(call(&mut s, i, "aload", &[Val::I32(65_536)], h).unwrap_err().kind, TrapKind::MemoryOutOfBounds);
    // Compara solo los 32 bits bajos del esperado y escribe solo 32 bits.
    let r = call(&mut s, i, "cas", &[Val::I32(4), Val::I64(0x7777_1111_2222), Val::I64(0x5555_6666_7777_8888)], h).unwrap();
    assert_eq!(r, vec![Val::I64(0x1111_2222)]);
    assert_eq!(mem.read(0, 8), Some(0x7777_8888_3333_4444));
    let r = call(&mut s, i, "cas", &[Val::I32(4), Val::I64(1), Val::I64(2)], h).unwrap();
    assert_eq!(r, vec![Val::I64(0x7777_8888)], "no era igual: no cambia");
    assert_eq!(mem.read(0, 8), Some(0x7777_8888_3333_4444));
}

/// Todas las lecturas-modificaciones-escrituras y comparaciones (de 8 a 64 bits) dan lo mismo
/// en una memoria propia que en una compartida: mismos valores devueltos y misma memoria.
#[test]
fn atomics_agree_on_unshared_and_shared_memory() {
    let body = r#"(func (export "ops") (param $x i64) (result i64) (local $h i64)
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.add (i32.const 0) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.add (i32.const 8) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.add_u (i32.const 16) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.add_u (i32.const 24) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.add_u (i32.const 32) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.add_u (i32.const 40) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.add_u (i32.const 48) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.sub (i32.const 56) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.sub (i32.const 64) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.sub_u (i32.const 72) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.sub_u (i32.const 80) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.sub_u (i32.const 88) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.sub_u (i32.const 96) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.sub_u (i32.const 104) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.and (i32.const 112) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.and (i32.const 120) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.and_u (i32.const 128) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.and_u (i32.const 136) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.and_u (i32.const 144) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.and_u (i32.const 152) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.and_u (i32.const 160) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.or (i32.const 168) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.or (i32.const 176) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.or_u (i32.const 184) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.or_u (i32.const 192) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.or_u (i32.const 200) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.or_u (i32.const 208) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.or_u (i32.const 216) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.xor (i32.const 224) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.xor (i32.const 232) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.xor_u (i32.const 240) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.xor_u (i32.const 248) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.xor_u (i32.const 0) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.xor_u (i32.const 8) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.xor_u (i32.const 16) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.xchg (i32.const 24) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.xchg (i32.const 32) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.xchg_u (i32.const 40) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.xchg_u (i32.const 48) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.xchg_u (i32.const 56) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.xchg_u (i32.const 64) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.xchg_u (i32.const 72) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.cmpxchg (i32.const 80) (i32.atomic.load (i32.const 80)) (i32.wrap_i64 (local.get $x))))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw.cmpxchg (i32.const 80) (i32.wrap_i64 (local.get $x)) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.cmpxchg (i32.const 88) (i64.atomic.load (i32.const 88)) (local.get $x))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw.cmpxchg (i32.const 88) (local.get $x) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.cmpxchg_u (i32.const 96) (i32.atomic.load8_u (i32.const 96)) (i32.wrap_i64 (local.get $x))))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw8.cmpxchg_u (i32.const 96) (i32.wrap_i64 (local.get $x)) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.cmpxchg_u (i32.const 104) (i32.atomic.load16_u (i32.const 104)) (i32.wrap_i64 (local.get $x))))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.extend_i32_u (i32.atomic.rmw16.cmpxchg_u (i32.const 104) (i32.wrap_i64 (local.get $x)) (i32.wrap_i64 (local.get $x))))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.cmpxchg_u (i32.const 112) (i64.atomic.load8_u (i32.const 112)) (local.get $x))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw8.cmpxchg_u (i32.const 112) (local.get $x) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.cmpxchg_u (i32.const 120) (i64.atomic.load16_u (i32.const 120)) (local.get $x))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw16.cmpxchg_u (i32.const 120) (local.get $x) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.cmpxchg_u (i32.const 128) (i64.atomic.load32_u (i32.const 128)) (local.get $x))))
      (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.atomic.rmw32.cmpxchg_u (i32.const 128) (local.get $x) (local.get $x))))
      (local.set $x (i64.add (i64.mul (local.get $x) (i64.const 6364136223846793005)) (i64.const 1442695040888963407)))
      (local.get $h))
    (func (export "sum") (result i64) (local $i i32) (local $h i64)
      (loop $l
        (local.set $h (i64.add (i64.mul (local.get $h) (i64.const 31)) (i64.load (local.get $i))))
        (local.set $i (i32.add (local.get $i) (i32.const 8)))
        (br_if $l (i32.lt_u (local.get $i) (i32.const 256))))
      (local.get $h)))"#;
    let run = |mem: &str| {
        let mut s = Store::new();
        let h = &mut TestHost::new();
        let cm = rsm_wasm::compile(&wasm(&format!("(module {mem} {body}"))).expect("compila");
        let i = s.instantiate(&cm, &[], h).expect("instancia");
        let mut out = Vec::new();
        for seed in [1i64, -7, 0x1234_5678_9abc, i64::MIN] {
            out.push(call(&mut s, i, "ops", &[Val::I64(seed)], h).unwrap());
            out.push(call(&mut s, i, "sum", &[], h).unwrap());
        }
        out
    };
    let plain = run("(memory 1 1)");
    assert_eq!(plain, run("(memory 1 1 shared)"));
    // Que la cuenta no sea trivial: la memoria cambia entre semillas.
    assert_ne!(plain[1], plain[3]);
}

/// Importar una memoria no compartida donde se pide compartida (o al reves) no enlaza.
#[test]
fn shared_and_unshared_memories_do_not_link_to_each_other() {
    let mut s = Store::new();
    let plain = s.alloc_memory(1, Some(4), false, false).unwrap();
    let cm = rsm_wasm::compile(&wasm(WORKER)).unwrap();
    assert!(s.instantiate(&cm, &[Extern::Memory(plain)], &mut TestHost::new()).is_err());
    let shared = s.alloc_memory(1, Some(4), false, true).unwrap();
    let cm2 = rsm_wasm::compile(&wasm(r#"(module (import "env" "mem" (memory 1 4)))"#)).unwrap();
    assert!(s.instantiate(&cm2, &[Extern::Memory(shared)], &mut TestHost::new()).is_err());
    assert!(s.instantiate(&cm, &[Extern::Memory(shared)], &mut TestHost::new()).is_ok());
}
