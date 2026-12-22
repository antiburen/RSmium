//! Memoria compartida entre hilos en Rust seguro: el almacen de un `SharedArrayBuffer` y de una
//! memoria `shared` de WebAssembly, que JS y WebAssembly leen y escriben a la vez desde varios hilos.
//!
//! Los bytes viven en palabras `AtomicU64` agrupadas en trozos de 64 KiB que se reservan al crecer
//! (nunca el maximo de golpe) y no se mueven: crecer solo anade trozos, asi que un hilo que lee
//! mientras otro hace crecer la memoria no ve nada a medias. Los accesos normales son atomicos
//! `Relaxed` por palabra (en x86 un `mov`), lo que permite las lecturas desgarradas que admite el modelo
//! de memoria de JS y WebAssembly sin carreras de datos en Rust. Un almacenamiento que no ocupa una
//! palabra entera la cambia con `compare_exchange`, para no pisar los bytes vecinos que escribe otro
//! hilo. Las operaciones atomicas (`Atomics.*`, prefijo 0xFE) son `SeqCst` y exigen alineacion, que
//! comprueba quien llama (JS lanza `RangeError`, WebAssembly atrapa).
//!
//! `wait`/`notify` (`Atomics.wait`, `memory.atomic.wait32/64`) llevan una lista de esperas por
//! direccion: la comprobacion del valor y el alta en la lista van bajo el mismo cerrojo que `notify`,
//! como pide la norma; quien espera se puede interrumpir (un worker que se termina o una pagina que se
//! cierra).
//!
//! Los trozos se cobran a un presupuesto (`Budget`: el de memorias de WebAssembly o el del monton de
//! JS) antes de reservarlos, y se devuelven cuando se suelta la ultima referencia, la tenga el hilo que
//! la tenga.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Bytes de cada trozo (una pagina de WebAssembly).
pub const CHUNK: usize = 1 << 16;
const WORDS: usize = CHUNK / 8;
/// Tamano maximo de una memoria compartida: el de memory64 en el navegador (16 GiB).
pub const MAX_BYTES: usize = 1 << 34;
/// Cada cuanto mira una espera si la han interrumpido, aunque nadie la despierte.
const POLL: Duration = Duration::from_millis(20);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// El tamano pedido pasa del maximo de la memoria (o de `MAX_BYTES`).
    TooLarge,
    /// El presupuesto no tiene sitio para los trozos nuevos.
    Budget,
}

/// Presupuesto de memoria al que se cobran los trozos (compartido entre hilos).
pub trait Budget: Send + Sync {
    /// Cobra `n` bytes si caben.
    fn try_charge(&self, n: u64) -> bool;
    fn release(&self, n: u64);
}

/// Operacion de lectura-modificacion-escritura atomica.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rmw {
    Add,
    Sub,
    And,
    Or,
    Xor,
    Xchg,
}

/// Resultado de `wait`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitResult {
    /// Lo desperto un `notify`.
    Ok,
    /// El valor no era el esperado: no espero.
    NotEqual,
    /// Paso el plazo.
    TimedOut,
    /// Lo interrumpieron (el hilo se termina).
    Interrupted,
}

struct Waiter {
    addr: usize,
    woken: AtomicBool,
    cv: Condvar,
}

/// Memoria compartida: se comparte con `Arc<SharedMemory>`.
pub struct SharedMemory {
    chunks: Box<[OnceLock<Box<[AtomicU64]>>]>,
    /// Bytes visibles. Se publica con `Release` despues de reservar los trozos.
    len: AtomicUsize,
    max: usize,
    /// Cerrojo de crecimiento; guarda los bytes cobrados.
    grow: Mutex<u64>,
    budget: Option<Arc<dyn Budget>>,
    waiters: Mutex<Vec<Arc<Waiter>>>,
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        let charged = *self.grow.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = &self.budget {
            b.release(charged);
        }
    }
}

impl std::fmt::Debug for SharedMemory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SharedMemory").field("len", &self.len()).field("max", &self.max).finish()
    }
}

fn mask(n: usize) -> u64 {
    if n >= 8 { u64::MAX } else { (1u64 << (n * 8)) - 1 }
}

/// Bytes de trozos que hacen falta para `len` bytes visibles.
pub fn chunk_bytes(len: usize) -> usize {
    len.div_ceil(CHUNK) * CHUNK
}

fn new_chunk() -> Box<[AtomicU64]> {
    (0..WORDS).map(|_| AtomicU64::new(0)).collect()
}

impl SharedMemory {
    /// Memoria de `len` bytes (a cero) que puede crecer hasta `max`.
    pub fn new(len: usize, max: usize) -> Result<SharedMemory, Error> {
        SharedMemory::with_budget(len, max, None)
    }

    /// Como `new`, cobrando los trozos a `budget` (tambien al crecer) hasta que se suelte.
    pub fn with_budget(len: usize, max: usize, budget: Option<Arc<dyn Budget>>) -> Result<SharedMemory, Error> {
        if len > max || max > MAX_BYTES {
            return Err(Error::TooLarge);
        }
        let chunks: Box<[OnceLock<Box<[AtomicU64]>>]> = (0..max.div_ceil(CHUNK)).map(|_| OnceLock::new()).collect();
        let m = SharedMemory { chunks, len: AtomicUsize::new(0), max, grow: Mutex::new(0), budget, waiters: Mutex::new(Vec::new()) };
        m.grow_to(len)?;
        Ok(m)
    }

    /// Bytes visibles.
    pub fn len(&self) -> usize {
        self.len.load(Ordering::Acquire)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Maximo al que puede crecer.
    pub fn max_len(&self) -> usize {
        self.max
    }

    /// Crece hasta `new_len` bytes (los nuevos a cero) y devuelve el tamano anterior. No encoge: con
    /// un tamano menor no hace nada.
    pub fn grow_to(&self, new_len: usize) -> Result<usize, Error> {
        let mut charged = self.grow.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.len.load(Ordering::Relaxed);
        if new_len <= old {
            return Ok(old);
        }
        if new_len > self.max {
            return Err(Error::TooLarge);
        }
        let need = chunk_bytes(new_len) as u64;
        if need > *charged {
            if let Some(b) = &self.budget
                && !b.try_charge(need - *charged)
            {
                return Err(Error::Budget);
            }
            *charged = need;
        }
        for c in old.div_ceil(CHUNK).saturating_sub(1)..new_len.div_ceil(CHUNK) {
            self.chunks[c].get_or_init(new_chunk);
        }
        self.len.store(new_len, Ordering::Release);
        Ok(old)
    }

    fn word(&self, w: usize) -> Option<&AtomicU64> {
        self.chunks.get(w / WORDS)?.get()?.get(w % WORDS)
    }

    fn check(&self, addr: usize, n: usize) -> Option<()> {
        (addr.checked_add(n)? <= self.len()).then_some(())
    }

    /// Lee `n` bytes (1 a 8) en `addr`, little-endian. Sin alinear puede leer de dos palabras
    /// (desgarrado si otro hilo escribe a la vez, como permite la norma).
    pub fn read(&self, addr: usize, n: usize) -> Option<u64> {
        self.check(addr, n)?;
        let (w, sh) = (addr / 8, (addr % 8) * 8);
        let lo = self.word(w)?.load(Ordering::Relaxed) >> sh;
        if sh + n * 8 <= 64 {
            return Some(lo & mask(n));
        }
        let hi = self.word(w + 1)?.load(Ordering::Relaxed) << (64 - sh);
        Some((lo | hi) & mask(n))
    }

    /// Cambia los bytes de `m` de la palabra `w` por los de `v` sin pisar los demas.
    fn put(&self, w: usize, m: u64, v: u64, order: Ordering) -> Option<()> {
        let a = self.word(w)?;
        if m == u64::MAX {
            a.store(v, order);
            return Some(());
        }
        let mut cur = a.load(Ordering::Relaxed);
        loop {
            match a.compare_exchange_weak(cur, (cur & !m) | (v & m), order, Ordering::Relaxed) {
                Ok(_) => return Some(()),
                Err(x) => cur = x,
            }
        }
    }

    /// Escribe los `n` bytes bajos de `v` (1 a 8) en `addr`.
    pub fn write(&self, addr: usize, n: usize, v: u64) -> Option<()> {
        self.check(addr, n)?;
        let (w, sh) = (addr / 8, (addr % 8) * 8);
        let v = v & mask(n);
        self.put(w, mask(n) << sh, v << sh, Ordering::Relaxed)?;
        if sh + n * 8 > 64 {
            self.put(w + 1, mask(n) >> (64 - sh), v >> (64 - sh), Ordering::Relaxed)?;
        }
        Some(())
    }

    /// Palabra, desplazamiento y mascara de un acceso atomico de `n` bytes alineado en `addr`; `None`
    /// fuera de rango. La alineacion la comprueba quien llama (con `aligned`).
    fn atomic_slot(&self, addr: usize, n: usize) -> Option<(&AtomicU64, u32, u64)> {
        debug_assert!(aligned(addr, n));
        self.check(addr, n)?;
        let sh = ((addr % 8) * 8) as u32;
        Some((self.word(addr / 8)?, sh, mask(n) << sh))
    }

    /// Lectura atomica (`SeqCst`) de `n` bytes alineados.
    pub fn atomic_load(&self, addr: usize, n: usize) -> Option<u64> {
        let (a, sh, m) = self.atomic_slot(addr, n)?;
        Some((a.load(Ordering::SeqCst) & m) >> sh)
    }

    /// Escritura atomica (`SeqCst`) de `n` bytes alineados.
    pub fn atomic_store(&self, addr: usize, n: usize, v: u64) -> Option<()> {
        self.check(addr, n)?;
        let sh = (addr % 8) * 8;
        self.put(addr / 8, mask(n) << sh, (v & mask(n)) << sh, Ordering::SeqCst)
    }

    /// Lectura-modificacion-escritura atomica de `n` bytes alineados; devuelve el valor anterior.
    pub fn rmw(&self, addr: usize, n: usize, op: Rmw, v: u64) -> Option<u64> {
        let (a, sh, m) = self.atomic_slot(addr, n)?;
        let v = v & mask(n);
        let f = |old: u64| -> u64 {
            let x = (old & m) >> sh;
            let y = match op {
                Rmw::Add => x.wrapping_add(v),
                Rmw::Sub => x.wrapping_sub(v),
                Rmw::And => x & v,
                Rmw::Or => x | v,
                Rmw::Xor => x ^ v,
                Rmw::Xchg => v,
            } & mask(n);
            (old & !m) | (y << sh)
        };
        let old = if n == 8 {
            match op {
                Rmw::Add => a.fetch_add(v, Ordering::SeqCst),
                Rmw::Sub => a.fetch_sub(v, Ordering::SeqCst),
                Rmw::And => a.fetch_and(v, Ordering::SeqCst),
                Rmw::Or => a.fetch_or(v, Ordering::SeqCst),
                Rmw::Xor => a.fetch_xor(v, Ordering::SeqCst),
                Rmw::Xchg => a.swap(v, Ordering::SeqCst),
            }
        } else {
            let mut cur = a.load(Ordering::SeqCst);
            loop {
                match a.compare_exchange_weak(cur, f(cur), Ordering::SeqCst, Ordering::SeqCst) {
                    Ok(o) => break o,
                    Err(x) => cur = x,
                }
            }
        };
        Some((old & m) >> sh)
    }

    /// Compara y cambia `n` bytes alineados: si valen `expected` (sus `n` bytes bajos) pasan a valer
    /// `replacement`. Devuelve el valor que habia.
    pub fn cmpxchg(&self, addr: usize, n: usize, expected: u64, replacement: u64) -> Option<u64> {
        let (a, sh, m) = self.atomic_slot(addr, n)?;
        let (e, r) = (expected & mask(n), replacement & mask(n));
        let mut cur = a.load(Ordering::SeqCst);
        loop {
            if (cur & m) >> sh != e {
                return Some((cur & m) >> sh);
            }
            match a.compare_exchange_weak(cur, (cur & !m) | (r << sh), Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return Some(e),
                Err(x) => cur = x,
            }
        }
    }

    /// Copia `out.len()` bytes desde `addr`.
    pub fn read_into(&self, addr: usize, out: &mut [u8]) -> Option<()> {
        self.check(addr, out.len())?;
        let mut i = 0;
        while i < out.len() {
            let a = addr + i;
            let n = (8 - a % 8).min(out.len() - i);
            let v = self.read(a, n)?;
            out[i..i + n].copy_from_slice(&v.to_le_bytes()[..n]);
            i += n;
        }
        Some(())
    }

    /// Escribe `data` desde `addr`.
    pub fn write_from(&self, addr: usize, data: &[u8]) -> Option<()> {
        self.check(addr, data.len())?;
        let mut i = 0;
        while i < data.len() {
            let a = addr + i;
            let n = (8 - a % 8).min(data.len() - i);
            let mut b = [0u8; 8];
            b[..n].copy_from_slice(&data[i..i + n]);
            self.write(a, n, u64::from_le_bytes(b))?;
            i += n;
        }
        Some(())
    }

    /// Pone `len` bytes a `byte` desde `addr`.
    pub fn fill(&self, addr: usize, byte: u8, len: usize) -> Option<()> {
        self.check(addr, len)?;
        let word = u64::from_le_bytes([byte; 8]);
        let mut i = 0;
        while i < len {
            let a = addr + i;
            let n = (8 - a % 8).min(len - i);
            self.write(a, n, word)?;
            i += n;
        }
        Some(())
    }

    /// Copia `len` bytes de `src` a `dst` dentro de la memoria, como `memmove` (pueden solaparse).
    pub fn copy_within(&self, src: usize, dst: usize, len: usize) -> Option<()> {
        self.check(src, len)?;
        self.check(dst, len)?;
        let mut buf = [0u8; 4096];
        let step = buf.len();
        if dst <= src {
            let mut i = 0;
            while i < len {
                let n = step.min(len - i);
                self.read_into(src + i, &mut buf[..n])?;
                self.write_from(dst + i, &buf[..n])?;
                i += n;
            }
        } else {
            let mut end = len;
            while end > 0 {
                let n = step.min(end);
                let i = end - n;
                self.read_into(src + i, &mut buf[..n])?;
                self.write_from(dst + i, &buf[..n])?;
                end = i;
            }
        }
        Some(())
    }

    fn waiters(&self) -> MutexGuard<'_, Vec<Arc<Waiter>>> {
        self.waiters.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Espera en `addr` (`n` = 4 u 8 bytes, alineados) si vale `expected`, hasta un `notify`, el plazo
    /// o que `interrupted` diga que hay que parar (se mira cada pocos milisegundos y tras cada `poke`).
    /// `None` fuera de rango.
    pub fn wait(&self, addr: usize, n: usize, expected: u64, timeout: Option<Duration>, interrupted: &mut dyn FnMut() -> bool) -> Option<WaitResult> {
        let deadline = timeout.map(|t| Instant::now().checked_add(t).unwrap_or_else(|| Instant::now() + Duration::from_secs(86_400 * 365)));
        let mut list = self.waiters();
        if self.atomic_load(addr, n)? != expected & mask(n) {
            return Some(WaitResult::NotEqual);
        }
        let me = Arc::new(Waiter { addr, woken: AtomicBool::new(false), cv: Condvar::new() });
        list.push(me.clone());
        loop {
            if me.woken.load(Ordering::SeqCst) {
                return Some(WaitResult::Ok);
            }
            let now = Instant::now();
            let stop = if interrupted() {
                Some(WaitResult::Interrupted)
            } else if deadline.is_some_and(|d| now >= d) {
                Some(WaitResult::TimedOut)
            } else {
                None
            };
            if let Some(r) = stop {
                list.retain(|w| !Arc::ptr_eq(w, &me));
                return Some(r);
            }
            let slice = deadline.map_or(POLL, |d| (d - now).min(POLL));
            list = match me.cv.wait_timeout(list, slice) {
                Ok((g, _)) => g,
                Err(e) => e.into_inner().0,
            };
        }
    }

    /// Despierta hasta `count` esperas en `addr`, en el orden en que llegaron. Devuelve cuantas.
    /// `None` fuera de rango.
    pub fn notify(&self, addr: usize, count: u64) -> Option<u64> {
        self.check(addr, 1)?;
        let mut list = self.waiters();
        let mut woken = 0;
        list.retain(|w| {
            if woken < count && w.addr == addr {
                woken += 1;
                w.woken.store(true, Ordering::SeqCst);
                w.cv.notify_one();
                false
            } else {
                true
            }
        });
        Some(woken)
    }

    /// Hace que todas las esperas miren ya si las han interrumpido (al terminar un worker).
    pub fn poke(&self) {
        for w in self.waiters().iter() {
            w.cv.notify_one();
        }
    }

    /// Esperas en curso (para pruebas y diagnostico).
    pub fn waiting(&self) -> usize {
        self.waiters().len()
    }
}

/// `addr` esta alineada a `n` bytes (1, 2, 4 u 8).
pub fn aligned(addr: usize, n: usize) -> bool {
    addr.is_multiple_of(n)
}
