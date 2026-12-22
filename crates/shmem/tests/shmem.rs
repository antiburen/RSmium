//! `SharedMemory`: lecturas y escrituras contra un `Vec<u8>` de referencia, operaciones atomicas,
//! crecimiento, varios hilos a la vez y esperas.
#![forbid(unsafe_code)]

use rsm_shmem::{Budget, CHUNK, Error, MAX_BYTES, Rmw, SharedMemory, WaitResult, aligned, chunk_bytes};
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

fn ref_read(r: &[u8], a: usize, n: usize) -> u64 {
    let mut b = [0u8; 8];
    b[..n].copy_from_slice(&r[a..a + n]);
    u64::from_le_bytes(b)
}

fn ref_write(r: &mut [u8], a: usize, n: usize, v: u64) {
    r[a..a + n].copy_from_slice(&v.to_le_bytes()[..n]);
}

/// Accesos al azar de 1 a 8 bytes, alineados o no, cruzando palabras y trozos, contra la referencia.
#[test]
fn random_accesses_match_a_byte_vector() {
    let len = 2 * CHUNK + 100;
    let m = SharedMemory::new(len, 4 * CHUNK).unwrap();
    let mut r = vec![0u8; len];
    let mut g = Rng(0x9e37_79b9_7f4a_7c15);
    for _ in 0..200_000 {
        let n = 1 + g.below(8);
        // A menudo cerca del borde entre trozos y del final.
        let a = match g.below(4) {
            0 => CHUNK - 8 + g.below(16),
            1 => len - n - g.below(8),
            _ => g.below(len - n + 1),
        };
        match g.below(6) {
            0 | 1 => {
                let v = g.next();
                m.write(a, n, v).unwrap();
                ref_write(&mut r, a, n, v);
            }
            2 if aligned(a, n) && n.is_power_of_two() => {
                let v = g.next();
                m.atomic_store(a, n, v).unwrap();
                ref_write(&mut r, a, n, v);
            }
            3 if aligned(a, n) && n.is_power_of_two() => {
                let ops = [Rmw::Add, Rmw::Sub, Rmw::And, Rmw::Or, Rmw::Xor, Rmw::Xchg];
                let op = ops[g.below(ops.len())];
                let v = g.next();
                let old = ref_read(&r, a, n);
                assert_eq!(m.rmw(a, n, op, v), Some(old), "{op:?} {a} {n}");
                let mk = if n == 8 { u64::MAX } else { (1u64 << (n * 8)) - 1 };
                let new = match op {
                    Rmw::Add => old.wrapping_add(v),
                    Rmw::Sub => old.wrapping_sub(v),
                    Rmw::And => old & v,
                    Rmw::Or => old | v,
                    Rmw::Xor => old ^ v,
                    Rmw::Xchg => v,
                } & mk;
                ref_write(&mut r, a, n, new);
            }
            4 if aligned(a, n) && n.is_power_of_two() => {
                let old = ref_read(&r, a, n);
                let expected = if g.below(2) == 0 { old } else { g.next() };
                let v = g.next();
                assert_eq!(m.cmpxchg(a, n, expected, v), Some(old));
                let mk = if n == 8 { u64::MAX } else { (1u64 << (n * 8)) - 1 };
                if expected & mk == old {
                    ref_write(&mut r, a, n, v);
                }
            }
            _ => {
                assert_eq!(m.read(a, n), Some(ref_read(&r, a, n)), "read {a} {n}");
                if aligned(a, n) && n.is_power_of_two() {
                    assert_eq!(m.atomic_load(a, n), Some(ref_read(&r, a, n)));
                }
            }
        }
    }
    let mut all = vec![0u8; len];
    m.read_into(0, &mut all).unwrap();
    assert_eq!(all, r);
}

#[test]
fn bulk_copies_fill_and_overlap_like_memmove() {
    let len = CHUNK + 5000;
    let m = SharedMemory::new(len, len).unwrap();
    let mut r: Vec<u8> = (0..len).map(|i| (i * 7 + 3) as u8).collect();
    m.write_from(0, &r).unwrap();
    let mut g = Rng(12345);
    for _ in 0..300 {
        let n = g.below(9000);
        let (s, d) = (g.below(len - n + 1), g.below(len - n + 1));
        match g.below(3) {
            0 => {
                m.copy_within(s, d, n).unwrap();
                r.copy_within(s..s + n, d);
            }
            1 => {
                let b = g.next() as u8;
                m.fill(d, b, n).unwrap();
                r[d..d + n].fill(b);
            }
            _ => {
                let data: Vec<u8> = (0..n).map(|_| g.next() as u8).collect();
                m.write_from(d, &data).unwrap();
                r[d..d + n].copy_from_slice(&data);
            }
        }
    }
    let mut all = vec![0u8; len];
    m.read_into(0, &mut all).unwrap();
    assert_eq!(all, r);
}

#[test]
fn out_of_bounds_and_sizes() {
    let m = SharedMemory::new(100, 200).unwrap();
    assert_eq!(m.len(), 100);
    assert_eq!(m.read(96, 4), Some(0));
    assert_eq!(m.read(97, 4), None);
    assert_eq!(m.read(usize::MAX - 2, 4), None);
    assert_eq!(m.write(100, 1, 1), None);
    assert_eq!(m.atomic_load(100, 4), None);
    assert_eq!(m.rmw(200, 4, Rmw::Add, 1), None);
    assert_eq!(m.notify(100, 1), None);
    assert_eq!(m.wait(100, 4, 0, Some(Duration::ZERO), &mut || false), None);
    assert_eq!(m.copy_within(0, 50, 51), None);
    assert_eq!(m.fill(99, 0, 2), None);
    let mut b = [0u8; 2];
    assert_eq!(m.read_into(99, &mut b), None);
    assert_eq!(SharedMemory::new(300, 200).unwrap_err(), Error::TooLarge);
    assert_eq!(SharedMemory::new(0, usize::MAX).unwrap_err(), Error::TooLarge);
    assert_eq!(chunk_bytes(0), 0);
    assert_eq!(chunk_bytes(1), CHUNK);
    assert_eq!(chunk_bytes(CHUNK + 1), 2 * CHUNK);
}

/// Crecer no mueve nada: lo escrito sigue, lo nuevo es cero, y otro hilo puede leer mientras tanto.
#[test]
fn grow_keeps_data_and_is_safe_while_reading() {
    let m = Arc::new(SharedMemory::new(10, 64 * CHUNK).unwrap());
    m.write(4, 4, 0xdead_beef).unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let reader = {
        let (m, stop) = (m.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut seen = 0usize;
            while !stop.load(Ordering::Relaxed) {
                let len = m.len();
                assert_eq!(m.read(4, 4), Some(0xdead_beef));
                // Todo lo visible es legible y lo nuevo, cero.
                assert_eq!(m.read(len - 1, 1), Some(0));
                seen = seen.max(len);
            }
            seen
        })
    };
    for k in 1..=64 {
        assert!(m.grow_to(k * CHUNK).is_ok());
    }
    assert_eq!(m.grow_to(64 * CHUNK + 1), Err(Error::TooLarge));
    assert_eq!(m.grow_to(5), Ok(64 * CHUNK));
    stop.store(true, Ordering::Relaxed);
    assert!(reader.join().unwrap() <= 64 * CHUNK);
    assert_eq!(m.len(), 64 * CHUNK);
    assert_eq!(m.read(64 * CHUNK - 8, 8), Some(0));
}

/// Varios hilos sumando en la misma direccion y escribiendo cada uno su byte de la misma palabra: no
/// se pierde ninguna suma y nadie pisa el byte de otro.
#[test]
fn concurrent_rmw_and_neighbouring_bytes() {
    let m = Arc::new(SharedMemory::new(64, 64).unwrap());
    let hs: Vec<_> = (0..8)
        .map(|t| {
            let m = m.clone();
            std::thread::spawn(move || {
                for i in 0..20_000u64 {
                    m.rmw(0, 8, Rmw::Add, 1).unwrap();
                    m.rmw(8, 2, Rmw::Add, 1).unwrap();
                    // Cada hilo su byte de la palabra de 16..24, con escrituras normales.
                    m.write(16 + t, 1, i).unwrap();
                    // Y su byte de una palabra con atomicas de 1 byte.
                    m.atomic_store(24 + t, 1, i ^ 0x55).unwrap();
                }
            })
        })
        .collect();
    for h in hs {
        h.join().unwrap();
    }
    assert_eq!(m.read(0, 8), Some(160_000));
    assert_eq!(m.read(8, 2), Some(160_000 % 65_536));
    let last = 19_999u64;
    for t in 0..8 {
        assert_eq!(m.read(16 + t, 1), Some(last & 0xff), "byte {t}");
        assert_eq!(m.read(24 + t, 1), Some((last ^ 0x55) & 0xff), "byte atomico {t}");
    }
}

#[test]
fn wait_and_notify() {
    let m = Arc::new(SharedMemory::new(64, 64).unwrap());
    // Valor distinto: no espera.
    m.write(0, 4, 5).unwrap();
    assert_eq!(m.wait(0, 4, 4, None, &mut || false), Some(WaitResult::NotEqual));
    // Plazo.
    let t = Instant::now();
    assert_eq!(m.wait(0, 4, 5, Some(Duration::from_millis(30)), &mut || false), Some(WaitResult::TimedOut));
    assert!(t.elapsed() >= Duration::from_millis(30));
    assert_eq!(m.waiting(), 0);
    // `notify` despierta a quien espera; en el orden de llegada y solo `count`.
    let order = Arc::new(std::sync::Mutex::new(Vec::new()));
    let hs: Vec<_> = (0..3)
        .map(|k| {
            let (m2, order) = (m.clone(), order.clone());
            let h = std::thread::spawn(move || {
                let r = m2.wait(0, 4, 5, Some(Duration::from_secs(20)), &mut || false);
                order.lock().unwrap().push(k);
                r
            });
            // Que lleguen en orden.
            while m.waiting() < k + 1 {
                std::thread::yield_now();
            }
            h
        })
        .collect();
    assert_eq!(m.notify(8, 10), Some(0), "otra direccion");
    assert_eq!(m.notify(0, 2), Some(2));
    while order.lock().unwrap().len() < 2 {
        std::thread::yield_now();
    }
    // Los dos primeros en llegar (el orden en que vuelven a correr lo decide el sistema).
    let mut woke = order.lock().unwrap().clone();
    woke.sort();
    assert_eq!(woke, vec![0, 1]);
    assert_eq!(m.waiting(), 1);
    assert_eq!(m.notify(0, u64::MAX), Some(1));
    for h in hs {
        assert_eq!(h.join().unwrap(), Some(WaitResult::Ok));
    }
    // 64 bits.
    m.write(8, 8, u64::MAX).unwrap();
    assert_eq!(m.wait(8, 8, u64::MAX, Some(Duration::ZERO), &mut || false), Some(WaitResult::TimedOut));
    assert_eq!(m.wait(8, 8, 0, None, &mut || false), Some(WaitResult::NotEqual));
}

/// Una espera sin plazo se para en cuanto la interrumpen (`poke` la despierta para que lo mire).
#[test]
fn wait_is_interruptible() {
    let m = Arc::new(SharedMemory::new(8, 8).unwrap());
    let stop = Arc::new(AtomicBool::new(false));
    let h = {
        let (m, stop) = (m.clone(), stop.clone());
        std::thread::spawn(move || m.wait(0, 4, 0, None, &mut || stop.load(Ordering::SeqCst)))
    };
    while m.waiting() == 0 {
        std::thread::yield_now();
    }
    let t = Instant::now();
    stop.store(true, Ordering::SeqCst);
    m.poke();
    assert_eq!(h.join().unwrap(), Some(WaitResult::Interrupted));
    assert!(t.elapsed() < Duration::from_secs(5));
    assert_eq!(m.waiting(), 0);
}

struct TestBudget {
    used: AtomicU64,
    cap: u64,
}

impl Budget for TestBudget {
    fn try_charge(&self, n: u64) -> bool {
        self.used.try_update(Ordering::SeqCst, Ordering::SeqCst, |u| u.checked_add(n).filter(|t| *t <= self.cap)).is_ok()
    }
    fn release(&self, n: u64) {
        self.used.fetch_sub(n, Ordering::SeqCst);
    }
}

/// Holgura de la tabla de trozos (nivel de arriba y grupos) en estas pruebas.
const TABLE: u64 = 16 << 10;

/// Se cobran trozos enteros al crear y al crecer (nunca el maximo de antemano) y su tabla, se niega lo
/// que no cabe sin cambiar nada, y todo se devuelve al soltar la ultima referencia en otro hilo.
#[test]
fn chunks_are_charged_while_alive() {
    let b = Arc::new(TestBudget { used: AtomicU64::new(0), cap: 3 * CHUNK as u64 + TABLE });
    let used = |k: u64| {
        let u = b.used.load(Ordering::SeqCst);
        assert!(u > k * CHUNK as u64 && u <= k * CHUNK as u64 + TABLE, "cobrado {u} para {k} trozos");
        u
    };
    let m = Arc::new(SharedMemory::with_budget(10, 1 << 30, Some(b.clone())).unwrap());
    let one = used(1);
    m.grow_to(CHUNK).unwrap();
    assert_eq!(b.used.load(Ordering::SeqCst), one);
    m.grow_to(2 * CHUNK + 1).unwrap();
    let three = used(3);
    assert_eq!(three - one, 2 * CHUNK as u64);
    assert_eq!(m.grow_to(3 * CHUNK + 1), Err(Error::Budget));
    assert_eq!(m.len(), 2 * CHUNK + 1);
    assert_eq!(b.used.load(Ordering::SeqCst), three);
    assert_eq!(SharedMemory::with_budget(CHUNK, CHUNK, Some(b.clone())).unwrap_err(), Error::Budget);
    let m2 = m.clone();
    drop(m);
    std::thread::spawn(move || drop(m2)).join().unwrap();
    assert_eq!(b.used.load(Ordering::SeqCst), 0);
}

/// Memorias vacias de maximo `max` hasta que el presupuesto de `cap` bytes no deja mas: cuantas caben.
fn empty_until_the_cap(max: usize, cap: u64) -> u64 {
    let b = Arc::new(TestBudget { used: AtomicU64::new(0), cap });
    let mut keep = Vec::new();
    loop {
        match SharedMemory::with_budget(0, max, Some(b.clone())) {
            Ok(m) => keep.push(m),
            Err(e) => {
                assert_eq!(e, Error::Budget);
                break;
            }
        }
        assert!(keep.len() < 20_000, "nunca llego al tope (maximo {max})");
    }
    assert!(b.used.load(Ordering::SeqCst) <= cap);
    let n = keep.len() as u64;
    drop(keep);
    assert_eq!(b.used.load(Ordering::SeqCst), 0);
    n
}

/// La tabla de trozos y la propia memoria tambien se cobran: muchas memorias vacias se paran en el tope,
/// tengan un maximo enorme (cada una reserva de antemano el nivel de arriba de su tabla) o ninguno.
#[test]
fn empty_memories_stop_at_the_cap() {
    let cap = 1u64 << 20;
    let huge = empty_until_the_cap(MAX_BYTES, cap);
    // Con el maximo de 16 GiB, el nivel de arriba son 1024 entradas de al menos 16 bytes.
    assert!(huge > 0 && huge <= cap / (1024 * 16), "{huge}");
    let none = empty_until_the_cap(0, cap);
    // Sin tabla queda la estructura, de al menos 32 bytes.
    assert!(none > huge && none <= cap / 32, "{none}");
}

/// Crecer desde varios hilos a la vez: cada crecimiento ve un tamano anterior distinto y el final es
/// la suma (el tamano de partida se lee bajo el cerrojo del crecimiento).
#[test]
fn concurrent_grows_never_share_a_previous_size() {
    const STEP: usize = 64;
    const N: usize = 900;
    let m = Arc::new(SharedMemory::new(0, 4 * N * STEP).unwrap());
    let hs: Vec<_> = (0..4)
        .map(|_| {
            let m = m.clone();
            std::thread::spawn(move || (0..N).map(|_| m.grow_by(STEP).unwrap()).collect::<Vec<_>>())
        })
        .collect();
    let mut all: Vec<usize> = hs.into_iter().flat_map(|h| h.join().unwrap()).collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 4 * N);
    assert_eq!(m.len(), 4 * N * STEP);
    assert_eq!(m.grow_by(1), Err(Error::TooLarge));
}
