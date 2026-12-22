//! `SharedArrayBuffer` y `Atomics` entre runtimes de hilos distintos: la misma memoria, espera y
//! aviso, interrupcion de quien espera, y el cobro al presupuesto.
#![forbid(unsafe_code)]

use rsm_js::{Limits, Runtime, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

fn run(rt: &mut Runtime, src: &str) -> String {
    match rt.eval(src, "prueba.js") {
        Ok(v) => rt.value_to_string(v).unwrap_or_default(),
        Err(e) => panic!("error JS: {e}\n{src}"),
    }
}

fn shared_rt() -> Runtime {
    let mut rt = Runtime::new(Limits::default());
    rt.expose_shared_array_buffer();
    rt
}

#[test]
fn solo_existe_si_se_publica() {
    let mut rt = Runtime::new(Limits::default());
    assert_eq!(run(&mut rt, "typeof SharedArrayBuffer + typeof Atomics"), "undefinedobject");
    let mut rt = shared_rt();
    let r = run(
        &mut rt,
        "const s = new SharedArrayBuffer(8); const a = new Int32Array(s); Atomics.store(a, 1, 5);
         [Object.prototype.toString.call(s), s.byteLength, s.growable, a[1], s.slice(4)[Symbol.toStringTag],
          new Int32Array(s.slice(4))[0], ArrayBuffer.prototype.slice.call === Function.prototype.call].join()",
    );
    assert_eq!(r, "[object SharedArrayBuffer],8,false,5,SharedArrayBuffer,5,true");
}

#[test]
fn dos_runtimes_comparten_memoria_y_esperan() {
    let mut a = shared_rt();
    let sab = a.eval("globalThis.s = new SharedArrayBuffer(16); s", "a").unwrap();
    let mem = a.shared_memory_of(sab).expect("memoria compartida");
    let t = std::thread::spawn(move || {
        let mut b = shared_rt();
        let s = b.shared_array_buffer(mem, false);
        let g = b.global_object();
        b.set_property(g, "s", s).unwrap();
        // Espera a que el otro escriba 1 en a[0] y avise.
        run(&mut b, "const a = new Int32Array(s); Atomics.store(a, 2, 1); Atomics.wait(a, 0, 0, 10000) + ':' + a[1]")
    });
    // Hasta que el otro este esperando.
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        if run(&mut a, "Atomics.load(new Int32Array(s), 2)") == "1"
            && run(&mut a, "new Int32Array(s)[1] = 42; String(Atomics.notify(new Int32Array(s), 0))") == "1"
        {
            break;
        }
        assert!(Instant::now() < end, "no llego a esperar");
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(t.join().unwrap(), "ok:42");
    // Sin avisos: se agota el tiempo; con otro valor, no espera.
    assert_eq!(run(&mut a, "const v = new Int32Array(s); [Atomics.wait(v, 3, 0, 1), Atomics.wait(v, 3, 7)].join()"), "timed-out,not-equal");
}

#[test]
fn las_sumas_de_varios_hilos_no_se_pierden() {
    let mut a = shared_rt();
    let sab = a.eval("globalThis.s = new SharedArrayBuffer(16); s", "a").unwrap();
    let mem = a.shared_memory_of(sab).unwrap();
    let hilos: Vec<_> = (0..4)
        .map(|_| {
            let mem = mem.clone();
            std::thread::spawn(move || {
                let mut b = shared_rt();
                let s = b.shared_array_buffer(mem, false);
                let g = b.global_object();
                b.set_property(g, "s", s).unwrap();
                run(&mut b, "const a = new Int32Array(s), c = new BigInt64Array(s); for (let i = 0; i < 5000; i++) { Atomics.add(a, 0, 1); Atomics.sub(c, 1, 2n); } 'ok'")
            })
        })
        .collect();
    for h in hilos {
        assert_eq!(h.join().unwrap(), "ok");
    }
    assert_eq!(run(&mut a, "Atomics.load(new Int32Array(s), 0) + ',' + Atomics.load(new BigInt64Array(s), 1)"), "20000,-40000");
}

#[test]
fn quien_espera_se_puede_interrumpir_y_el_principal_no_espera() {
    let mut a = shared_rt();
    a.set_can_block(false);
    let r = run(&mut a, "const s = new SharedArrayBuffer(8); try { Atomics.wait(new Int32Array(s), 0, 0); 'espero' } catch (e) { e.name }");
    assert_eq!(r, "TypeError");
    let (tx, rx) = std::sync::mpsc::channel();
    let t = std::thread::spawn(move || {
        let mut b = shared_rt();
        tx.send(b.interrupt_handle()).unwrap();
        b.eval("Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0)", "b").is_err()
    });
    let h = rx.recv().unwrap();
    std::thread::sleep(Duration::from_millis(50));
    let start = Instant::now();
    h.interrupt();
    assert!(t.join().unwrap(), "la espera termino sin error");
    assert!(start.elapsed() < Duration::from_secs(2));
}

/// Presupuesto de prueba: cuenta lo cobrado y niega pasar de `cap`.
struct Tope {
    used: AtomicU64,
    cap: u64,
}

impl rsm_shmem::Budget for Tope {
    fn try_charge(&self, n: u64) -> bool {
        self.used.fetch_add(n, Ordering::SeqCst);
        if self.used.load(Ordering::SeqCst) > self.cap {
            self.used.fetch_sub(n, Ordering::SeqCst);
            return false;
        }
        true
    }
    fn release(&self, n: u64) {
        self.used.fetch_sub(n, Ordering::SeqCst);
    }
}

#[test]
fn se_cobran_al_presupuesto_y_se_devuelven() {
    let tope = Arc::new(Tope { used: AtomicU64::new(0), cap: 1 << 20 });
    let mut rt = shared_rt();
    rt.set_shared_budget(tope.clone());
    let r = run(&mut rt, "globalThis.k = new SharedArrayBuffer(100000); try { new SharedArrayBuffer(2000000); 'cabe' } catch (e) { e.name }");
    assert_eq!(r, "RangeError");
    // Trozos de 64 KiB a medida que hacen falta (100000 bytes son dos), mas la memoria y su tabla: lo
    // mismo que cobra una memoria de ese tamano.
    let una = Arc::new(Tope { used: AtomicU64::new(0), cap: 1 << 20 });
    let _m = rsm_shmem::SharedMemory::with_budget(100_000, 100_000, Some(una.clone())).unwrap();
    let cuesta = una.used.load(Ordering::SeqCst);
    assert!(cuesta > 2 << 16 && cuesta <= (2 << 16) + (16 << 10), "{cuesta}");
    assert_eq!(tope.used.load(Ordering::SeqCst), cuesta);
    let g = rt.global_object();
    rt.set_property(g, "k", Value::UNDEFINED).unwrap();
    rt.collect_garbage();
    assert_eq!(tope.used.load(Ordering::SeqCst), 0);
}

/// Los `SharedArrayBuffer` que ya nadie alcanza adelantan la recoleccion como los `ArrayBuffer`: crear y
/// soltar muchos no acumula memoria, sean nuevos o recibidos de otro hilo.
#[test]
fn los_muertos_adelantan_la_recoleccion() {
    let tope = Arc::new(Tope { used: AtomicU64::new(0), cap: 1 << 40 });
    let mut rt = shared_rt();
    rt.set_shared_budget(tope.clone());
    assert_eq!(run(&mut rt, "let n = 0; for (; n < 1500; n++) new SharedArrayBuffer(1 << 20); n"), "1500");
    let used = tope.used.load(Ordering::SeqCst);
    assert!(used < 500 << 20, "{used}");
    // Recibidos: cada uno es la unica referencia a su memoria.
    rt.collect_garbage();
    for _ in 0..1500 {
        let m = rsm_shmem::SharedMemory::with_budget(1 << 20, 1 << 20, Some(tope.clone())).unwrap();
        rt.shared_array_buffer(Arc::new(m), false);
        run(&mut rt, "1");
    }
    let used = tope.used.load(Ordering::SeqCst);
    assert!(used < 500 << 20, "{used}");
}

/// Antes del `RangeError` se recoge: con poco presupuesto, los muertos dejan sitio; los vivos no.
#[test]
fn antes_del_range_error_se_recoge() {
    let tope = Arc::new(Tope { used: AtomicU64::new(0), cap: 7 << 19 });
    let mut rt = shared_rt();
    rt.set_shared_budget(tope.clone());
    assert_eq!(run(&mut rt, "let n = 0; for (; n < 100; n++) new SharedArrayBuffer(1 << 20); n"), "100");
    let r = run(&mut rt, "const keep = []; try { for (;;) keep.push(new SharedArrayBuffer(1 << 20)) } catch (e) { e.name + ' ' + keep.length }");
    assert_eq!(r, "RangeError 3");
}
