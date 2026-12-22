//! Memoria lineal vista igual sea propia (`&mut [u8]`) o compartida entre hilos (`SharedMemory`), y las
//! atomicas del prefijo 0xfe.
//!
//! El bucle de despacho es generico sobre la clase de la memoria 0 ([`Kind`]): con una propia lee y escribe
//! la porcion; con una compartida, las mismas instrucciones (rapidas y fusionadas) pasan por `SharedMemory`
//! (otros hilos la escriben a la vez, asi que nunca se presta como porcion).

use crate::ops::AtomicKind;
use crate::store::{Host, Trap, TrapKind};
use rsm_shmem::{Rmw, SharedMemory, WaitResult};
use std::time::Duration;

/// Accesos del bucle de despacho a la memoria 0: `N` bytes en `ea` (little-endian), `None`/`false` fuera.
pub(crate) trait Heap {
    fn ld<const N: usize>(&self, ea: usize) -> Option<[u8; N]>;
    fn st<const N: usize>(&mut self, ea: usize, b: [u8; N]) -> bool;
    fn view(&mut self) -> MemView<'_>;
}

/// Memoria propia: la porcion prestada al bucle.
pub(crate) struct PlainHeap<'a>(pub(crate) &'a mut [u8]);

impl Heap for PlainHeap<'_> {
    #[inline(always)]
    fn ld<const N: usize>(&self, ea: usize) -> Option<[u8; N]> {
        self.0.get(ea..ea + N).and_then(|b| <[u8; N]>::try_from(b).ok())
    }
    #[inline(always)]
    fn st<const N: usize>(&mut self, ea: usize, b: [u8; N]) -> bool {
        match self.0.get_mut(ea..ea + N).and_then(|d| <&mut [u8; N]>::try_from(d).ok()) {
            Some(d) => {
                *d = b;
                true
            }
            None => false,
        }
    }
    fn view(&mut self) -> MemView<'_> {
        MemView::Plain(self.0)
    }
}

/// Memoria compartida: cada acceso, con los limites de ahora (otro hilo puede hacerla crecer).
pub(crate) struct SharedHeap<'a>(pub(crate) &'a SharedMemory);

impl Heap for SharedHeap<'_> {
    #[inline(always)]
    fn ld<const N: usize>(&self, ea: usize) -> Option<[u8; N]> {
        let mut out = [0u8; N];
        if N <= 8 {
            let v = self.0.read(ea, N)?.to_le_bytes();
            out.copy_from_slice(v.get(..N)?);
        } else {
            self.0.read_into(ea, &mut out)?;
        }
        Some(out)
    }
    #[inline(always)]
    fn st<const N: usize>(&mut self, ea: usize, b: [u8; N]) -> bool {
        if N <= 8 {
            let mut w = [0u8; 8];
            if let Some(d) = w.get_mut(..N) {
                d.copy_from_slice(&b);
            }
            self.0.write(ea, N, u64::from_le_bytes(w)).is_some()
        } else {
            self.0.write_from(ea, &b).is_some()
        }
    }
    fn view(&mut self) -> MemView<'_> {
        MemView::Shared(self.0)
    }
}

/// Clase de la memoria 0 de la instancia en curso; el bucle se instancia una vez por clase.
pub(crate) trait Kind {
    const SHARED: bool;
    type H<'a>: Heap;
    fn heap<'a>(plain: &'a mut [u8], shared: Option<&'a SharedMemory>) -> Option<Self::H<'a>>;
}

pub(crate) struct PlainKind;
pub(crate) struct SharedKind;

impl Kind for PlainKind {
    const SHARED: bool = false;
    type H<'a> = PlainHeap<'a>;
    fn heap<'a>(plain: &'a mut [u8], _: Option<&'a SharedMemory>) -> Option<PlainHeap<'a>> {
        Some(PlainHeap(plain))
    }
}

impl Kind for SharedKind {
    const SHARED: bool = true;
    type H<'a> = SharedHeap<'a>;
    fn heap<'a>(_: &'a mut [u8], shared: Option<&'a SharedMemory>) -> Option<SharedHeap<'a>> {
        shared.map(SharedHeap)
    }
}

pub(crate) enum MemView<'a> {
    Plain(&'a mut [u8]),
    Shared(&'a SharedMemory),
}

fn oob() -> Trap {
    Trap::new(TrapKind::MemoryOutOfBounds)
}

/// Direccion efectiva como `usize` con sitio para `n` bytes (sin mirar el tamano de la memoria).
fn at(ea: u64, n: usize) -> Result<usize, Trap> {
    let a = usize::try_from(ea).map_err(|_| oob())?;
    a.checked_add(n).ok_or_else(oob)?;
    Ok(a)
}

impl MemView<'_> {
    pub(crate) fn len(&self) -> usize {
        match self {
            MemView::Plain(d) => d.len(),
            MemView::Shared(m) => m.len(),
        }
    }

    /// Lee `out.len()` bytes en `ea`.
    pub(crate) fn get(&self, ea: u64, out: &mut [u8]) -> Result<(), Trap> {
        let a = at(ea, out.len())?;
        match self {
            MemView::Plain(d) => out.copy_from_slice(d.get(a..a + out.len()).ok_or_else(oob)?),
            MemView::Shared(m) => m.read_into(a, out).ok_or_else(oob)?,
        }
        Ok(())
    }

    /// Lee `n` bytes (1 a 8) en `ea`, little-endian.
    pub(crate) fn get_le(&self, ea: u64, n: usize) -> Result<u64, Trap> {
        let mut b = [0u8; 8];
        self.get(ea, &mut b[..n])?;
        Ok(u64::from_le_bytes(b))
    }

    /// Escribe `b` en `ea`.
    pub(crate) fn put(&mut self, ea: u64, b: &[u8]) -> Result<(), Trap> {
        let a = at(ea, b.len())?;
        match self {
            MemView::Plain(d) => d.get_mut(a..a + b.len()).ok_or_else(oob)?.copy_from_slice(b),
            MemView::Shared(m) => m.write_from(a, b).ok_or_else(oob)?,
        }
        Ok(())
    }
}

fn mask(n: usize) -> u64 {
    if n >= 8 { u64::MAX } else { (1u64 << (n * 8)) - 1 }
}

/// Atomica `sub` (de `Op::Atomic`) en `ea`. Operandos en `r[v + 1..]` (la direccion esta en `r[v]`);
/// el resultado, si lo hay, en `r[v]`.
pub(crate) fn atomic(sub: u8, mut data: MemView, ea: u64, r: &mut [u64], v: usize, host: &mut dyn Host) -> Result<(), Trap> {
    let (kind, n, _) = crate::ops::atomic_info(sub);
    let n = n as usize;
    // La alineacion se mira antes que el rango, como la norma.
    if !ea.is_multiple_of(n as u64) {
        return Err(Trap::new(TrapKind::UnalignedAtomic));
    }
    let a = at(ea, n)?;
    if a + n > data.len() {
        return Err(oob());
    }
    let x = r[v + 1] & mask(n);
    match kind {
        AtomicKind::Notify => {
            r[v] = match &data {
                MemView::Plain(_) => 0,
                MemView::Shared(m) => m.notify(a, r[v + 1] as u32 as u64).ok_or_else(oob)?,
            };
        }
        AtomicKind::Wait => {
            let MemView::Shared(m) = &data else { return Err(Trap::new(TrapKind::ExpectedSharedMemory)) };
            if !host.can_block() {
                return Err(Trap::new(TrapKind::WaitNotAllowed));
            }
            let t = r[v + 2] as i64;
            let timeout = (t >= 0).then(|| Duration::from_nanos(t as u64));
            let mut stop = None;
            let res = m
                .wait(a, n, x, timeout, &mut || match host.check_interrupt() {
                    Ok(()) => false,
                    Err(e) => {
                        stop = Some(e);
                        true
                    }
                })
                .ok_or_else(oob)?;
            r[v] = match res {
                WaitResult::Ok => 0,
                WaitResult::NotEqual => 1,
                WaitResult::TimedOut => 2,
                WaitResult::Interrupted => return Err(stop.unwrap_or_else(|| Trap::new(TrapKind::Interrupted))),
            };
        }
        AtomicKind::Load => {
            r[v] = match &data {
                MemView::Plain(_) => data.get_le(ea, n)?,
                MemView::Shared(m) => m.atomic_load(a, n).ok_or_else(oob)?,
            };
        }
        AtomicKind::Store => match data {
            MemView::Shared(m) => m.atomic_store(a, n, x).ok_or_else(oob)?,
            MemView::Plain(_) => data.put(ea, &x.to_le_bytes()[..n])?,
        },
        AtomicKind::Rmw(op) => {
            let op = [Rmw::Add, Rmw::Sub, Rmw::And, Rmw::Or, Rmw::Xor, Rmw::Xchg][op as usize % 6];
            r[v] = match &data {
                MemView::Plain(_) => {
                    let old = data.get_le(ea, n)?;
                    let new = match op {
                        Rmw::Add => old.wrapping_add(x),
                        Rmw::Sub => old.wrapping_sub(x),
                        Rmw::And => old & x,
                        Rmw::Or => old | x,
                        Rmw::Xor => old ^ x,
                        Rmw::Xchg => x,
                    };
                    data.put(ea, &new.to_le_bytes()[..n])?;
                    old
                }
                MemView::Shared(m) => m.rmw(a, n, op, x).ok_or_else(oob)?,
            };
        }
        AtomicKind::Cmpxchg => {
            let rep = r[v + 2] & mask(n);
            r[v] = match &data {
                MemView::Plain(_) => {
                    let old = data.get_le(ea, n)?;
                    if old == x {
                        data.put(ea, &rep.to_le_bytes()[..n])?;
                    }
                    old
                }
                MemView::Shared(m) => m.cmpxchg(a, n, x, rep).ok_or_else(oob)?,
            };
        }
    }
    Ok(())
}
