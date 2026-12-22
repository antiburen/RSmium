//! `Atomics`: operaciones atomicas sobre typed arrays enteros, `wait` y `notify`.
//!
//! Sobre un `SharedArrayBuffer` van a la `SharedMemory` (atomicas `SeqCst` y la lista de esperas que
//! comparte con WebAssembly: un `Atomics.notify` despierta un `memory.atomic.wait32` y al reves); sobre
//! un ArrayBuffer normal, con un solo hilo que lo ve, son lecturas y escrituras corrientes. `wait`
//! exige un buffer compartido y un hilo que pueda bloquearse (no el principal de una pagina) y se
//! despierta al interrumpir el runtime (un worker que se termina). `waitAsync` no bloquea: el
//! anfitrion resuelve sus promesas con [`Runtime::settle_async_waits`] cuando lo avisa un `notify`
//! ([`Runtime::set_async_waker`]) o pasa el plazo ([`Runtime::async_wait_timeout`]).

use crate::api::Rooted;
use crate::bigint::Big;
use crate::builtins::*;
use rsm_shmem::{AsyncWaiter, Rmw, SharedMemory, WaitResult};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Memoria que cuesta una espera asincrona pendiente.
const ASYNC_WAIT_BYTES: usize = 256;

/// Una promesa de `Atomics.waitAsync` sin resolver.
pub(crate) struct AsyncWait {
    waiter: AsyncWaiter,
    deadline: Option<Instant>,
    promise: Rooted,
}

enum Op {
    Load,
    Store(u64),
    Rmw(Rmw, u64),
    Cas(u64, u64),
}

fn mask(n: usize) -> u64 {
    if n >= 8 { u64::MAX } else { (1u64 << (n * 8)) - 1 }
}

impl Runtime {
    /// ValidateIntegerTypedArray: el typed array y sus datos. Con `waitable`, solo Int32 y BigInt64.
    fn atomics_target(&mut self, v: Value, waitable: bool) -> Res<(ObjId, TypedData)> {
        let t = match v.as_obj().map(|o| (o, &self.heap.obj(o).kind)) {
            Some((o, Kind::Typed(t))) => Some((o, **t)),
            _ => None,
        };
        let Some((o, t)) = t else { return Err(self.type_err("Argument is not a typed array")) };
        let ok = if waitable { matches!(t.kind, TKind::I32 | TKind::I64) } else { !matches!(t.kind, TKind::F16 | TKind::F32 | TKind::F64 | TKind::U8C) };
        if !ok {
            return Err(self.type_err(if waitable { "Argument is not an Int32Array or BigInt64Array" } else { "Argument is not an integer typed array" }));
        }
        if self.typed_out_of_bounds(o) {
            return Err(self.type_err("Cannot perform Atomics operation on a detached ArrayBuffer"));
        }
        Ok((o, t))
    }
    /// ValidateAtomicAccess: posicion en bytes dentro del buffer.
    fn atomics_index(&mut self, o: ObjId, t: &TypedData, idx: Value) -> Res<usize> {
        // La longitud antes de convertir el indice (la conversion puede separar el buffer).
        let len = self.typed_len(o);
        let i = self.to_index(idx)?;
        if i >= len {
            return Err(self.range_err("Invalid atomic access index"));
        }
        Ok(t.offset + i * t.kind.size())
    }
    /// El valor como bits del elemento y como lo devuelve `store` (ToIntegerOrInfinity o ToBigInt).
    fn atomics_value(&mut self, k: TKind, v: Value) -> Res<(u64, Value)> {
        if matches!(k, TKind::I64 | TKind::U64) {
            let b = self.to_bigint(v)?;
            let bits = b.wrap64();
            return Ok((bits, self.new_big(b)?));
        }
        let n = self.to_integer(v)?;
        Ok((crate::numconv::to_uint64(n), Value::number(n)))
    }
    fn atomics_result(&mut self, k: TKind, bits: u64) -> Res<Value> {
        Ok(match k {
            TKind::I8 => Value::int(bits as u8 as i8 as i32),
            TKind::U8 | TKind::U8C => Value::int(bits as u8 as i32),
            TKind::I16 => Value::int(bits as u16 as i16 as i32),
            TKind::U16 => Value::int(bits as u16 as i32),
            TKind::I32 => Value::int(bits as u32 as i32),
            TKind::U32 => Value::number(bits as u32 as f64),
            TKind::I64 => self.new_big(Big::from_i64(bits as i64))?,
            TKind::U64 => self.new_big(Big::from_u64(bits))?,
            TKind::F16 | TKind::F32 | TKind::F64 => Value::UNDEFINED,
        })
    }
    /// RevalidateAtomicAccess: las conversiones pudieron separar o encoger el buffer.
    fn atomics_revalidate(&mut self, o: ObjId, byte: usize) -> Res<()> {
        let Some(t) = self.tdata(o) else { return Ok(()) };
        let Some(len) = self.view_len(&t) else {
            return Err(self.type_err("Cannot perform Atomics operation on a detached ArrayBuffer"));
        };
        if byte >= t.offset + len * t.kind.size() {
            return Err(self.range_err("Invalid atomic access index"));
        }
        Ok(())
    }
    /// La operacion en `byte` (alineado: el typed array lo esta); devuelve el valor anterior.
    fn atomics_apply(&mut self, buffer: ObjId, byte: usize, n: usize, op: Op) -> u64 {
        let Kind::Buffer(d) = &mut self.heap.obj_mut(buffer).kind else { return 0 };
        if let Some(m) = &d.shared {
            return match op {
                Op::Load => m.atomic_load(byte, n),
                Op::Store(v) => m.atomic_store(byte, n, v).map(|()| 0),
                Op::Rmw(r, v) => m.rmw(byte, n, r, v),
                Op::Cas(e, r) => m.cmpxchg(byte, n, e, r),
            }
            .unwrap_or(0);
        }
        let Some(s) = d.data.get_mut(byte..byte + n) else { return 0 };
        let mut b = [0u8; 8];
        b[..n].copy_from_slice(s);
        let old = u64::from_le_bytes(b);
        let new = match op {
            Op::Load => return old,
            Op::Store(v) | Op::Rmw(Rmw::Xchg, v) => v,
            Op::Rmw(Rmw::Add, v) => old.wrapping_add(v),
            Op::Rmw(Rmw::Sub, v) => old.wrapping_sub(v),
            Op::Rmw(Rmw::And, v) => old & v,
            Op::Rmw(Rmw::Or, v) => old | v,
            Op::Rmw(Rmw::Xor, v) => old ^ v,
            Op::Cas(e, r) => {
                if old != e & mask(n) {
                    return old;
                }
                r
            }
        };
        s.copy_from_slice(&new.to_le_bytes()[..n]);
        old
    }
}

/// add (0), and (1), exchange (2), or (3), sub (4), xor (5).
fn atomics_rmw(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let (o, t) = rt.atomics_target(rt.arg(&a, 0), false)?;
    let byte = rt.atomics_index(o, &t, rt.arg(&a, 1))?;
    let (v, _) = rt.atomics_value(t.kind, rt.arg(&a, 2))?;
    rt.atomics_revalidate(o, byte)?;
    let n = t.kind.size();
    let op = [Rmw::Add, Rmw::And, Rmw::Xchg, Rmw::Or, Rmw::Sub, Rmw::Xor][which as usize % 6];
    let old = rt.atomics_apply(t.buffer, byte, n, Op::Rmw(op, v & mask(n)));
    rt.atomics_result(t.kind, old)
}

fn atomics_load(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.atomics_target(rt.arg(&a, 0), false)?;
    let byte = rt.atomics_index(o, &t, rt.arg(&a, 1))?;
    rt.atomics_revalidate(o, byte)?;
    let v = rt.atomics_apply(t.buffer, byte, t.kind.size(), Op::Load);
    rt.atomics_result(t.kind, v)
}

fn atomics_store(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.atomics_target(rt.arg(&a, 0), false)?;
    let byte = rt.atomics_index(o, &t, rt.arg(&a, 1))?;
    let (v, ret) = rt.atomics_value(t.kind, rt.arg(&a, 2))?;
    rt.atomics_revalidate(o, byte)?;
    let n = t.kind.size();
    rt.atomics_apply(t.buffer, byte, n, Op::Store(v & mask(n)));
    Ok(ret)
}

fn atomics_compare_exchange(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.atomics_target(rt.arg(&a, 0), false)?;
    let byte = rt.atomics_index(o, &t, rt.arg(&a, 1))?;
    let (e, _) = rt.atomics_value(t.kind, rt.arg(&a, 2))?;
    let (r, _) = rt.atomics_value(t.kind, rt.arg(&a, 3))?;
    rt.atomics_revalidate(o, byte)?;
    let n = t.kind.size();
    let old = rt.atomics_apply(t.buffer, byte, n, Op::Cas(e & mask(n), r & mask(n)));
    rt.atomics_result(t.kind, old)
}

fn atomics_is_lock_free(rt: &mut Runtime, a: Args) -> Res<Value> {
    let n = rt.to_integer(rt.arg(&a, 0))?;
    Ok(Value::boolean(matches!(n, 1.0 | 2.0 | 4.0 | 8.0)))
}

/// Lo comun a `wait` y `waitAsync`: (memoria, byte, tamano, valor esperado, plazo en ms).
fn wait_args(rt: &mut Runtime, a: &Args) -> Res<(Arc<SharedMemory>, usize, usize, u64, f64)> {
    let (o, t) = rt.atomics_target(rt.arg(a, 0), true)?;
    let Some(m) = rt.shared_of(t.buffer).cloned() else { return Err(rt.type_err("Atomics.wait cannot be called on a non-shared typed array")) };
    let byte = rt.atomics_index(o, &t, rt.arg(a, 1))?;
    let expected = if t.kind == TKind::I64 { rt.to_bigint(rt.arg(a, 2))?.wrap64() } else { rt.to_int32(rt.arg(a, 2))? as u32 as u64 };
    let q = rt.to_number(rt.arg(a, 3))?;
    // Milisegundos; NaN o +Infinity: sin plazo.
    let ms = if q.is_nan() { f64::INFINITY } else { q.max(0.0) };
    Ok((m, byte, t.kind.size(), expected, ms))
}

fn timeout(ms: f64) -> Option<Duration> {
    (ms < 1e15).then(|| Duration::from_secs_f64(ms / 1000.0))
}

fn atomics_wait(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (m, byte, size, expected, ms) = wait_args(rt, &a)?;
    if !rt.can_block {
        return Err(rt.type_err("Atomics.wait cannot be called in this context"));
    }
    let (flag, deadline) = (rt.interrupt.clone(), rt.deadline);
    let mut stop = || flag.load(std::sync::atomic::Ordering::Relaxed) || deadline.is_some_and(|d| Instant::now() >= d);
    let r = m.wait(byte, size, expected, timeout(ms), &mut stop).unwrap_or(WaitResult::NotEqual);
    let s = match r {
        WaitResult::Ok => "ok",
        WaitResult::NotEqual => "not-equal",
        WaitResult::TimedOut => "timed-out",
        WaitResult::Interrupted => {
            rt.check_interrupt()?;
            return Err(Value::TERMINATE);
        }
    };
    Ok(rt.str(s))
}

/// `{ async, value }`: la respuesta inmediata o la promesa de la espera.
fn atomics_wait_async(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (m, byte, size, expected, ms) = wait_args(rt, &a)?;
    rt.charge(ASYNC_WAIT_BYTES)?;
    let (pending, value) = match m.wait_async(byte, size, expected, rt.async_waker.clone()) {
        Some(Some(waiter)) if ms > 0.0 => {
            let p = Value::obj(rt.new_promise());
            let promise = rt.root(p);
            let deadline = timeout(ms).and_then(|d| Instant::now().checked_add(d));
            rt.async_waits.push(AsyncWait { waiter, deadline, promise });
            (true, p)
        }
        Some(Some(waiter)) => {
            drop(waiter);
            (false, rt.str("timed-out"))
        }
        _ => (false, rt.str("not-equal")),
    };
    rt.keep(value);
    let r = rt.new_object();
    rt.keep(Value::obj(r));
    for (name, v) in [("async", Value::boolean(pending)), ("value", value)] {
        let k = rt.key(name);
        rt.def(r, k, v, A_WEC);
    }
    Ok(Value::obj(r))
}

impl Runtime {
    /// Aviso que se llama (desde cualquier hilo) cuando un `notify` despierta una espera de
    /// `Atomics.waitAsync` de este runtime; vale para las que se creen despues.
    pub fn set_async_waker(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        self.async_waker = Some(wake);
    }
    /// Hay promesas de `Atomics.waitAsync` sin resolver.
    pub fn has_async_waits(&self) -> bool {
        !self.async_waits.is_empty()
    }
    /// Cuanto falta para que [`Runtime::settle_async_waits`] tenga algo que hacer sin que lo
    /// despierte nadie: cero si ya lo tiene, `None` si no hay plazos.
    pub fn async_wait_timeout(&self) -> Option<Duration> {
        if self.async_waits.iter().any(|w| w.waiter.woken()) {
            return Some(Duration::ZERO);
        }
        let now = Instant::now();
        self.async_waits.iter().filter_map(|w| w.deadline).map(|d| d.saturating_duration_since(now)).min()
    }
    /// Resuelve las esperas de `Atomics.waitAsync` despertadas ("ok") o vencidas ("timed-out"), en
    /// el orden en que se pidieron; devuelve si habia alguna. Sus reacciones quedan como microtareas.
    pub fn settle_async_waits(&mut self) -> bool {
        let now = Instant::now();
        let mut due = Vec::new();
        let mut i = 0;
        while i < self.async_waits.len() {
            let w = &self.async_waits[i];
            if w.waiter.woken() || w.deadline.is_some_and(|d| now >= d) {
                due.push(self.async_waits.remove(i));
            } else {
                i += 1;
            }
        }
        let any = !due.is_empty();
        for w in due {
            let p = w.promise.get(self);
            let woken = w.waiter.finish();
            if let Some(p) = p.as_obj() {
                let s = self.str(if woken { "ok" } else { "timed-out" });
                let _ = self.resolve_promise(p, s);
            }
        }
        any
    }
}

fn atomics_notify(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (o, t) = rt.atomics_target(rt.arg(&a, 0), true)?;
    let byte = rt.atomics_index(o, &t, rt.arg(&a, 1))?;
    let c = rt.arg(&a, 2);
    let count = if c.is_undefined() { u64::MAX } else { rt.to_integer(c)?.max(0.0).min(u64::MAX as f64) as u64 };
    let Some(m) = rt.shared_of(t.buffer).cloned() else { return Ok(Value::int(0)) };
    Ok(Value::number(m.notify(byte, count).unwrap_or(0) as f64))
}

fn atomics_pause(rt: &mut Runtime, a: Args) -> Res<Value> {
    let n = rt.arg(&a, 0);
    if !n.is_undefined() && !n.as_number().is_some_and(|x| x.is_finite() && x.trunc() == x) {
        return Err(rt.type_err("Atomics.pause argument must be undefined or an integer"));
    }
    std::hint::spin_loop();
    Ok(Value::UNDEFINED)
}

pub(super) fn init(rt: &mut Runtime) {
    let at = rt.new_object();
    for (i, n) in ["add", "and", "exchange", "or", "sub", "xor"].into_iter().enumerate() {
        rt.method_magic(at, n, 3, atomics_rmw, i as i32);
    }
    rt.method(at, "compareExchange", 4, atomics_compare_exchange);
    rt.method(at, "isLockFree", 1, atomics_is_lock_free);
    rt.method(at, "load", 2, atomics_load);
    rt.method(at, "notify", 3, atomics_notify);
    rt.method(at, "pause", 0, atomics_pause);
    rt.method(at, "store", 3, atomics_store);
    rt.method(at, "wait", 4, atomics_wait);
    rt.method(at, "waitAsync", 4, atomics_wait_async);
    rt.tag(at, "Atomics");
    let g = rt.global;
    let k = rt.key("Atomics");
    rt.def(g, k, Value::obj(at), A_WC);
}
