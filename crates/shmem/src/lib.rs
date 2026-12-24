//! Memoria compartida entre hilos en Rust seguro: el almacen de un `SharedArrayBuffer` y de una
//! memoria `shared` de WebAssembly, que JS y WebAssembly leen y escriben a la vez desde varios hilos.
//!
//! Los bytes viven en palabras `AtomicU64` agrupadas en trozos de 64 KiB que se reservan al crecer
//! (nunca el maximo de golpe) y no se mueven. La tabla de trozos tiene dos niveles: el de arriba (una
//! entrada por cada `GROUP` trozos, unas decenas de bytes por cada 16 MiB del maximo) se reserva al
//! crear la memoria y cada grupo de `GROUP` entradas al llegar a el. Crecer solo anade trozos (y
//! grupos), asi que un hilo que lee mientras otro hace crecer la memoria no ve nada a medias. Los
//! accesos normales son atomicos
//! `Relaxed` por palabra (en x86 un `mov`), lo que permite las lecturas desgarradas que admite el modelo
//! de memoria de JS y WebAssembly sin carreras de datos en Rust. Un almacenamiento que no ocupa una
//! palabra entera la cambia con `compare_exchange`, para no pisar los bytes vecinos que escribe otro
//! hilo. Las operaciones atomicas (`Atomics.*`, prefijo 0xFE) son `SeqCst` y exigen alineacion, que
//! comprueba quien llama (JS lanza `RangeError`, WebAssembly atrapa).
//!
//! `wait`/`notify` (`Atomics.wait`, `memory.atomic.wait32/64`) llevan una lista de esperas por
//! direccion: la comprobacion del valor y el alta en la lista van bajo el mismo cerrojo que `notify`,
//! como pide la norma; quien espera se puede interrumpir (un worker que se termina o una pagina que se
//! cierra). `Atomics.waitAsync` apunta en la misma lista una espera que no bloquea: `notify` la
//! marca y llama a su aviso, y el bucle de eventos de quien espera la recoge.
//!
//! La propia memoria, su tabla y sus trozos se cobran a un presupuesto (`Budget`: el de memorias de
//! WebAssembly del proceso) antes de reservarlos, y se devuelven cuando se suelta la ultima
//! referencia, la tenga el hilo que la tenga. Asi el numero de memorias vivas, aun vacias, esta
//! acotado.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod pool;

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Bytes de cada trozo (una pagina de WebAssembly).
pub const CHUNK: usize = 1 << 16;
const WORDS: usize = CHUNK / 8;
/// Trozos por grupo de la tabla (16 MiB de memoria por grupo).
const GROUP: usize = 256;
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
    /// Solo en las esperas asincronas: avisa a quien espera de que mire.
    wake: Option<Waker>,
}

/// Aviso a un hilo (su bucle de eventos) de que una de sus esperas asincronas se ha despertado.
pub type Waker = Arc<dyn Fn() + Send + Sync>;

/// Una espera de `Atomics.waitAsync`; al soltarla deja la lista.
pub struct AsyncWaiter {
    waiter: Arc<Waiter>,
    memory: Arc<SharedMemory>,
}

impl AsyncWaiter {
    /// La desperto un `notify`.
    pub fn woken(&self) -> bool {
        self.waiter.woken.load(Ordering::SeqCst)
    }
    /// La retira de la lista y devuelve si la habia despertado un `notify` (se mira con el cerrojo
    /// puesto: tras esto ningun `notify` la cuenta).
    pub fn finish(self) -> bool {
        self.memory.waiters().retain(|w| !Arc::ptr_eq(w, &self.waiter));
        self.woken()
    }
}

impl Drop for AsyncWaiter {
    fn drop(&mut self) {
        if !self.woken() {
            self.memory.waiters().retain(|w| !Arc::ptr_eq(w, &self.waiter));
        }
    }
}

/// Entrada de la tabla: un trozo, reservado al crecer hasta el.
type Chunk = OnceLock<Box<[AtomicU64]>>;
/// Entrada del nivel de arriba: un grupo de `GROUP` trozos.
type Group = OnceLock<Box<[Chunk]>>;

thread_local!(static COPIED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) });

/// Bytes que este hilo ha copiado en bloque desde memorias compartidas, para que las pruebas
/// midan trabajo y no tiempo.
#[doc(hidden)]
pub fn copied_bytes() -> u64 {
    COPIED.with(std::cell::Cell::get)
}

/// Memoria compartida: se comparte con `Arc<SharedMemory>`.
pub struct SharedMemory {
    /// Grupos de `GROUP` trozos; cada grupo y cada trozo se reservan al crecer hasta el.
    chunks: Box<[Group]>,
    /// Bytes visibles. Se publica con `Release` despues de reservar los trozos.
    len: AtomicUsize,
    max: usize,
    /// La de un `SharedArrayBuffer` que puede crecer (`maxByteLength`): quien la recibe lo ve igual.
    growable: bool,
    /// Cerrojo de crecimiento; guarda lo cobrado: la memoria, su tabla y sus trozos.
    grow: Mutex<Charged>,
    budget: Option<Arc<dyn Budget>>,
    waiters: Mutex<Vec<Arc<Waiter>>>,
}

/// Bytes cobrados al presupuesto.
#[derive(Default)]
struct Charged {
    /// Trozos de datos (`chunk_bytes` de la longitud).
    data: u64,
    /// La propia estructura, el nivel de arriba de la tabla y los grupos reservados.
    table: u64,
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        let c = self.grow.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(b) = &self.budget {
            b.release(c.data + c.table);
        }
    }
}

/// Bytes de la tabla de un grupo.
const GROUP_TABLE_BYTES: u64 = (GROUP * std::mem::size_of::<Chunk>()) as u64;
/// Bytes de la estructura en su `Arc` (con sus dos contadores).
const HEADER_BYTES: u64 = (std::mem::size_of::<SharedMemory>() + 2 * std::mem::size_of::<usize>()) as u64;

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

fn new_group() -> Box<[Chunk]> {
    (0..GROUP).map(|_| OnceLock::new()).collect()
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
        // La estructura y el nivel de arriba de la tabla se cobran antes de reservar (es lo que ocupa
        // una memoria vacia, y crece con el maximo).
        let groups = max.div_ceil(CHUNK).div_ceil(GROUP);
        let top = HEADER_BYTES + (groups * std::mem::size_of::<Group>()) as u64;
        if let Some(b) = &budget
            && !b.try_charge(top)
        {
            return Err(Error::Budget);
        }
        let chunks: Box<[Group]> = (0..groups).map(|_| OnceLock::new()).collect();
        let charged = Charged { data: 0, table: top };
        let m = SharedMemory { chunks, len: AtomicUsize::new(0), max, growable: false, grow: Mutex::new(charged), budget, waiters: Mutex::new(Vec::new()) };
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

    /// La marca como la de un `SharedArrayBuffer` que puede crecer (antes de compartirla).
    pub fn set_growable(&mut self) {
        self.growable = true;
    }

    pub fn is_growable(&self) -> bool {
        self.growable
    }

    /// Crece hasta `new_len` bytes (los nuevos a cero) y devuelve el tamano anterior. No encoge: con
    /// un tamano menor no hace nada.
    pub fn grow_to(&self, new_len: usize) -> Result<usize, Error> {
        let mut charged = self.grow.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.len.load(Ordering::Relaxed);
        self.grow_locked(&mut charged, old, new_len)
    }

    /// Crece `delta` bytes desde el tamano de ahora, leido bajo el mismo cerrojo que el crecimiento (dos
    /// hilos que crecen a la vez nunca ven el mismo tamano anterior), y devuelve el tamano anterior.
    pub fn grow_by(&self, delta: usize) -> Result<usize, Error> {
        let mut charged = self.grow.lock().unwrap_or_else(|e| e.into_inner());
        let old = self.len.load(Ordering::Relaxed);
        let new_len = old.checked_add(delta).ok_or(Error::TooLarge)?;
        self.grow_locked(&mut charged, old, new_len)
    }

    fn grow_locked(&self, charged: &mut Charged, old: usize, new_len: usize) -> Result<usize, Error> {
        if new_len <= old {
            return Ok(old);
        }
        if new_len > self.max {
            return Err(Error::TooLarge);
        }
        let (first, last) = (old.div_ceil(CHUNK).saturating_sub(1), new_len.div_ceil(CHUNK));
        let new_groups = (first / GROUP..last.div_ceil(GROUP)).filter(|g| self.chunks.get(*g).is_some_and(|x| x.get().is_none())).count() as u64;
        let data = chunk_bytes(new_len) as u64;
        let extra = data.saturating_sub(charged.data) + new_groups * GROUP_TABLE_BYTES;
        if extra > 0
            && let Some(b) = &self.budget
            && !b.try_charge(extra)
        {
            return Err(Error::Budget);
        }
        charged.data = charged.data.max(data);
        charged.table += new_groups * GROUP_TABLE_BYTES;
        for c in first..last {
            if let Some(x) = self.chunks.get(c / GROUP).and_then(|g| g.get_or_init(new_group).get(c % GROUP)) {
                x.get_or_init(new_chunk);
            }
        }
        self.len.store(new_len, Ordering::Release);
        Ok(old)
    }

    fn word(&self, w: usize) -> Option<&AtomicU64> {
        let c = w / WORDS;
        self.chunks.get(c / GROUP)?.get()?.get(c % GROUP)?.get()?.get(w % WORDS)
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
        // Las lecturas sueltas de WebAssembly (hasta 16 bytes) no cuentan.
        if out.len() > 16 {
            COPIED.with(|c| c.set(c.get() + out.len() as u64));
        }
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
        let me = Arc::new(Waiter { addr, woken: AtomicBool::new(false), cv: Condvar::new(), wake: None });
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

    /// Apunta una espera que no bloquea en `addr` si vale `expected` (como `wait`): `Some(None)` si
    /// vale otra cosa, `None` fuera de rango. `notify` llama a `wake`.
    pub fn wait_async(self: &Arc<Self>, addr: usize, n: usize, expected: u64, wake: Option<Waker>) -> Option<Option<AsyncWaiter>> {
        let mut list = self.waiters();
        if self.atomic_load(addr, n)? != expected & mask(n) {
            return Some(None);
        }
        let me = Arc::new(Waiter { addr, woken: AtomicBool::new(false), cv: Condvar::new(), wake });
        list.push(me.clone());
        Some(Some(AsyncWaiter { waiter: me, memory: self.clone() }))
    }

    /// Despierta hasta `count` esperas en `addr`, en el orden en que llegaron. Devuelve cuantas.
    /// `None` fuera de rango.
    pub fn notify(&self, addr: usize, count: u64) -> Option<u64> {
        self.check(addr, 1)?;
        let mut list = self.waiters();
        let mut woken = 0;
        let mut wakes = Vec::new();
        list.retain(|w| {
            if woken < count && w.addr == addr {
                woken += 1;
                w.woken.store(true, Ordering::SeqCst);
                w.cv.notify_one();
                wakes.extend(w.wake.clone());
                false
            } else {
                true
            }
        });
        // Los avisos, ya sin el cerrojo.
        drop(list);
        for wake in wakes {
            wake();
        }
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
