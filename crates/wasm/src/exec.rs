//! Interprete del codigo de registros. Sin recursion: las llamadas entre funciones de WebAssembly
//! apilan marcos en `Store::frames`; solo las llamadas al anfitrion (que puede volver a entrar) usan la
//! pila de Rust. La memoria 0 de la instancia en curso y la pila de valores se sacan del almacen
//! mientras corre el bucle y se devuelven antes de cada llamada al anfitrion.

use crate::compile::{Code, HKind, NONE, Side};
use crate::ins::{Cold, Ins};
use crate::simd;
use crate::store::{FUEL_CHECK, Frame, FuncInst, Host, MAX_FRAMES, MAX_STACK_SLOTS, Store, Trap, TrapKind, Val, slots};
use crate::types;

trait Get {
    fn get(v: u64) -> Self;
}
trait Put {
    fn put(self) -> u64;
}
impl Get for u32 {
    #[inline(always)]
    fn get(v: u64) -> u32 {
        v as u32
    }
}
impl Get for i32 {
    #[inline(always)]
    fn get(v: u64) -> i32 {
        v as u32 as i32
    }
}
impl Get for u64 {
    #[inline(always)]
    fn get(v: u64) -> u64 {
        v
    }
}
impl Get for i64 {
    #[inline(always)]
    fn get(v: u64) -> i64 {
        v as i64
    }
}
impl Get for f32 {
    #[inline(always)]
    fn get(v: u64) -> f32 {
        f32::from_bits(v as u32)
    }
}
impl Get for f64 {
    #[inline(always)]
    fn get(v: u64) -> f64 {
        f64::from_bits(v)
    }
}
impl Put for u32 {
    #[inline(always)]
    fn put(self) -> u64 {
        self as u64
    }
}
impl Put for i32 {
    #[inline(always)]
    fn put(self) -> u64 {
        self as u32 as u64
    }
}
impl Put for u64 {
    #[inline(always)]
    fn put(self) -> u64 {
        self
    }
}
impl Put for i64 {
    #[inline(always)]
    fn put(self) -> u64 {
        self as u64
    }
}
impl Put for f32 {
    #[inline(always)]
    fn put(self) -> u64 {
        self.to_bits() as u64
    }
}
impl Put for f64 {
    #[inline(always)]
    fn put(self) -> u64 {
        self.to_bits()
    }
}
impl Put for bool {
    #[inline(always)]
    fn put(self) -> u64 {
        self as u64
    }
}

/// Ranuras visibles desde un marco: el marco se ve como un array de este tamano y los indices se
/// enmascaran, asi que no hace falta comprobar limites (el traductor garantiza que caben).
pub(crate) const FRAME_WINDOW: usize = 1 << 16;

#[inline(always)]
fn ix(x: u32) -> usize {
    (x as usize) & (FRAME_WINDOW - 1)
}

// Las trampas son el camino frio: asi el compilador deja en registros lo que usa el despacho.
macro_rules! trap {
    ($k:ident) => {{
        std::hint::cold_path();
        return Err(Trap::new(TrapKind::$k));
    }};
}

// ---------- flotantes con la semantica de WebAssembly ----------

pub(crate) fn f32_min(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::from_bits((if a.is_nan() { a } else { b }).to_bits() | 0x0040_0000);
    }
    if a == b {
        return f32::from_bits(a.to_bits() | b.to_bits());
    }
    if a < b { a } else { b }
}

pub(crate) fn f32_max(a: f32, b: f32) -> f32 {
    if a.is_nan() || b.is_nan() {
        return f32::from_bits((if a.is_nan() { a } else { b }).to_bits() | 0x0040_0000);
    }
    if a == b {
        return f32::from_bits(a.to_bits() & b.to_bits());
    }
    if a > b { a } else { b }
}

pub(crate) fn f64_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::from_bits((if a.is_nan() { a } else { b }).to_bits() | 0x0008_0000_0000_0000);
    }
    if a == b {
        return f64::from_bits(a.to_bits() | b.to_bits());
    }
    if a < b { a } else { b }
}

pub(crate) fn f64_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        return f64::from_bits((if a.is_nan() { a } else { b }).to_bits() | 0x0008_0000_0000_0000);
    }
    if a == b {
        return f64::from_bits(a.to_bits() & b.to_bits());
    }
    if a > b { a } else { b }
}

/// Truncado con trampa: `x` como f64 debe estar en `(lo, hi)`.
#[inline]
fn trunc_check(x: f64, lo: f64, hi: f64) -> Result<f64, Trap> {
    if x.is_nan() {
        return Err(Trap::new(TrapKind::InvalidConversion));
    }
    if !(x > lo && x < hi) {
        return Err(Trap::new(TrapKind::IntOverflow));
    }
    Ok(x.trunc())
}

macro_rules! un {
    ($r:ident, $u:expr, $t:ty, |$a:ident| $e:expr) => {{
        let $a = <$t as Get>::get($r[ix($u.a)]);
        $r[ix($u.d)] = Put::put($e);
    }};
}

macro_rules! bin {
    ($r:ident, $x:expr, $t:ty, |$a:ident, $b:ident| $e:expr) => {{
        let $a = <$t as Get>::get($r[ix($x.a)]);
        let $b = <$t as Get>::get($r[ix($x.b)]);
        $r[ix($x.d)] = Put::put($e);
    }};
}

macro_rules! imm32 {
    ($r:ident, $x:expr, |$a:ident, $b:ident| $e:expr) => {{
        let $a = $r[ix($x.a)] as u32;
        let $b = $x.imm;
        $r[ix($x.d)] = Put::put($e);
    }};
}

macro_rules! imm64 {
    ($r:ident, $x:expr, |$a:ident, $b:ident| $e:expr) => {{
        let $a = $r[ix($x.a)];
        let $b = $x.imm as i32 as i64 as u64;
        $r[ix($x.d)] = Put::put($e);
    }};
}

macro_rules! load {
    ($r:ident, $mem:ident, $m:expr, $n:literal) => {{
        let ea = ($r[ix($m.a)] as u32 as usize) + $m.off as usize;
        match crate::mem::Heap::ld::<$n>(&$mem, ea) {
            Some(a) => a,
            None => trap!(MemoryOutOfBounds),
        }
    }};
}

macro_rules! store {
    ($r:ident, $mem:ident, $m:expr, $bytes:expr) => {{
        let ea = ($r[ix($m.a)] as u32 as usize) + $m.off as usize;
        if !crate::mem::Heap::st(&mut $mem, ea, $bytes) {
            trap!(MemoryOutOfBounds);
        }
    }};
}

/// Las operaciones de `Ins::Conv` (fuera del bucle de despacho: son poco frecuentes).
#[inline(never)]
fn conv(k: u8, x: u64) -> u64 {
    match k {
        0 => {
            let a = <f32 as Get>::get(x);
            Put::put(a.ceil())
        }
        1 => {
            let a = <f32 as Get>::get(x);
            Put::put(a.floor())
        }
        2 => {
            let a = <f32 as Get>::get(x);
            Put::put(a.trunc())
        }
        3 => {
            let a = <f32 as Get>::get(x);
            Put::put(a.round_ties_even())
        }
        4 => {
            let a = <f32 as Get>::get(x);
            Put::put(a.sqrt())
        }
        5 => {
            let a = <f64 as Get>::get(x);
            Put::put(a.ceil())
        }
        6 => {
            let a = <f64 as Get>::get(x);
            Put::put(a.floor())
        }
        7 => {
            let a = <f64 as Get>::get(x);
            Put::put(a.trunc())
        }
        8 => {
            let a = <f64 as Get>::get(x);
            Put::put(a.round_ties_even())
        }
        9 => {
            let a = <f64 as Get>::get(x);
            Put::put(a.sqrt())
        }
        10 => {
            let a = <u32 as Get>::get(x);
            Put::put(a as f32)
        }
        11 => {
            let a = <i64 as Get>::get(x);
            Put::put(a as f32)
        }
        12 => {
            let a = <u64 as Get>::get(x);
            Put::put(a as f32)
        }
        13 => {
            let a = <f64 as Get>::get(x);
            Put::put(a as f32)
        }
        14 => {
            let a = <u32 as Get>::get(x);
            Put::put(a as f64)
        }
        15 => {
            let a = <i64 as Get>::get(x);
            Put::put(a as f64)
        }
        16 => {
            let a = <u64 as Get>::get(x);
            Put::put(a as f64)
        }
        17 => {
            let a = <f32 as Get>::get(x);
            Put::put(a as f64)
        }
        18 => {
            let a = <u64 as Get>::get(x);
            Put::put(a as i8 as i64)
        }
        19 => {
            let a = <u64 as Get>::get(x);
            Put::put(a as i16 as i64)
        }
        20 => {
            let a = <u64 as Get>::get(x);
            Put::put(a as i32 as i64)
        }
        _ => x,
    }
}

/// `Ins::Trunc`: flotante a entero; `k` 0-7 atrapan fuera de rango, 8-15 saturan.
#[inline(never)]
fn trunc(k: u8, x: u64) -> Result<u64, Trap> {
    let f32v = || f32::get(x) as f64;
    let f64v = || f64::get(x);
    const I32: (f64, f64) = (-2147483649.0, 2147483648.0);
    const U32: (f64, f64) = (-1.0, 4294967296.0);
    const U64: (f64, f64) = (-1.0, 18446744073709551616.0);
    Ok(match k {
        0 => (trunc_check(f32v(), I32.0, I32.1)? as i32).put(),
        1 => (trunc_check(f32v(), U32.0, U32.1)? as u32).put(),
        2 => (trunc_check(f64v(), I32.0, I32.1)? as i32).put(),
        3 => (trunc_check(f64v(), U32.0, U32.1)? as u32).put(),
        4 => (trunc_check(f32v(), -9223373136366403584.0, 9223372036854775808.0)? as i64).put(),
        5 => (trunc_check(f32v(), U64.0, U64.1)? as u64).put(),
        6 => (trunc_check(f64v(), -9223372036854777856.0, 9223372036854775808.0)? as i64).put(),
        7 => (trunc_check(f64v(), U64.0, U64.1)? as u64).put(),
        8 => (f32::get(x) as i32).put(),
        9 => (f32::get(x) as u32).put(),
        10 => (f64::get(x) as i32).put(),
        11 => (f64::get(x) as u32).put(),
        12 => (f32::get(x) as i64).put(),
        13 => (f32::get(x) as u64).put(),
        14 => (f64::get(x) as i64).put(),
        _ => (f64::get(x) as u64).put(),
    })
}

/// Locales a cero de un marco nuevo en `base` (la pila ya alcanza).
#[inline(always)]
fn init_frame(stack: &mut [u64], base: usize, code: &Code) {
    stack[base + code.param_slots as usize..base + code.local_slots as usize].fill(0);
}

/// `load_n` o la trampa (sin pasar por un `Result` con los bytes: su error arrastraria el valor
/// cargado por la pila en cada carga).
macro_rules! mload {
    ($n:literal, $mem:expr, $ea:expr) => {
        match crate::mem::Heap::ld::<$n>(&$mem, $ea) {
            Some(b) => b,
            None => trap!(MemoryOutOfBounds),
        }
    };
}

/// Escribe los `N` bytes bajos de `imm` (extendido con ceros) en `a + off`.
#[inline(always)]
fn store_imm<const N: usize>(mem: &mut impl crate::mem::Heap, a: u64, off: u32, imm: u32) -> Result<(), Trap> {
    let ea = (a as u32 as usize) + off as usize;
    let bytes = (imm as u64).to_le_bytes();
    match bytes.first_chunk::<N>() {
        Some(b) if mem.st(ea, *b) => Ok(()),
        _ => {
            std::hint::cold_path();
            Err(Trap::new(TrapKind::MemoryOutOfBounds))
        }
    }
}

/// Direccion de las cargas `LoadShl*`: `((a << sh) + imm)` en 32 bits, mas `off`.
#[inline(always)]
fn shl_imm_ea(a: u64, sh: u8, imm: u32, off: u32) -> usize {
    (a as u32).wrapping_shl(sh as u32).wrapping_add(imm) as usize + off as usize
}

/// Direccion de las cargas fundidas con una suma: `b + (a << sh)` en 32 bits, mas `off`.
#[inline(always)]
fn add_ea(r: &[u64; FRAME_WINDOW], x: crate::ins::LA) -> usize {
    (r[ix(x.b as u32)] as u32).wrapping_add((r[ix(x.a as u32)] as u32).wrapping_shl(x.sh as u32)) as usize + x.off as usize
}

/// Direccion de las cargas `...AddI`: `b + (a << sh) + off`, todo en 32 bits.
#[inline(always)]
fn add_imm_ea(r: &[u64; FRAME_WINDOW], x: crate::ins::LA) -> usize {
    (r[ix(x.b as u32)] as u32).wrapping_add((r[ix(x.a as u32)] as u32).wrapping_shl(x.sh as u32)).wrapping_add(x.off) as usize
}

/// Resultado de buscar un manejador: (pc destino) o propagar al llamante.
fn find_handler(store: &Store, code: &Code, inst: u32, pc: u32, exn: u32) -> Option<(usize, HKind)> {
    let tag = store.exns[exn as usize].tag;
    let tags = &store.instances[inst as usize].tags;
    let matches = |t: u32| t == NONE || tags.get(t as usize) == Some(&tag);
    let mut group = None;
    for (i, h) in code.handlers.iter().enumerate() {
        if pc < h.start || pc >= h.end {
            continue;
        }
        match h.kind {
            HKind::Catch { tag: t, .. } | HKind::Legacy { tag: t, .. } => {
                if matches(t) {
                    return Some((i, h.kind));
                }
            }
            HKind::Delegate { target } => {
                group = Some(target);
                break;
            }
        }
    }
    let mut g = group?;
    // Tras un `delegate`: se busca por grupos, de dentro afuera.
    let mut guard = 0;
    'groups: while g != NONE && guard < code.group_parent.len() + code.handlers.len() + 1 {
        guard += 1;
        for (i, h) in code.handlers.iter().enumerate() {
            if h.group != g {
                continue;
            }
            match h.kind {
                HKind::Catch { tag: t, .. } | HKind::Legacy { tag: t, .. } => {
                    if matches(t) {
                        return Some((i, h.kind));
                    }
                }
                HKind::Delegate { target } => {
                    g = target;
                    continue 'groups;
                }
            }
        }
        g = code.group_parent.get(g as usize).copied().unwrap_or(NONE);
    }
    None
}

impl Store {
    /// Llama a una funcion del almacen con argumentos y devuelve sus resultados.
    pub fn call(&mut self, f: u32, args: &[Val], host: &mut dyn Host) -> Result<Vec<Val>, Trap> {
        let Some(fi) = self.funcs.get(f as usize).cloned() else { trap!(UndefinedElement) };
        let ft = self.registry.func(fi.ty()).clone();
        match fi {
            FuncInst::Host { id, .. } => host.call(self, id, args),
            FuncInst::Wasm { inst, idx, .. } => {
                let base = self.sp;
                let mut s = Vec::with_capacity(args.len());
                for a in args {
                    Store::val_to_slots(*a, &mut s);
                }
                if s.len() != slots(&ft.params) {
                    trap!(IndirectCallTypeMismatch);
                }
                let depth = self.frames.len();
                let mut stack = std::mem::take(&mut self.stack);
                let pushed = self.push_frame(&mut stack, inst, idx, base);
                if pushed.is_ok() {
                    stack[base..base + s.len()].copy_from_slice(&s);
                }
                self.stack = stack;
                pushed?;
                if self.activations >= crate::store::MAX_ACTIVATIONS {
                    self.frames.truncate(depth);
                    trap!(StackExhausted);
                }
                self.activations += 1;
                let saved_sp = self.sp;
                let r = self.run(depth, host);
                self.sp = saved_sp;
                self.activations -= 1;
                // Tras una recursion profunda no se queda con toda la pila.
                if self.activations == 0 && self.stack.len() > 16 * FRAME_WINDOW {
                    self.stack.truncate(2 * FRAME_WINDOW);
                    self.stack.shrink_to_fit();
                }
                self.frames.truncate(depth);
                r?;
                let mut out = Vec::with_capacity(ft.results.len());
                let mut k = base;
                for &t in &ft.results {
                    out.push(self.val_from_slots(t, &self.stack[k..]));
                    k += if t == types::ValType::V128 { 2 } else { 1 };
                }
                Ok(out)
            }
        }
    }

    /// Apila el marco de la funcion `idx` de la instancia `inst` en `base`: reserva y pone a cero las locales.
    fn push_frame(&mut self, stack: &mut Vec<u64>, inst: u32, idx: u32, base: usize) -> Result<(), Trap> {
        if self.frames.len() >= MAX_FRAMES {
            trap!(StackExhausted);
        }
        let i = &self.instances[inst as usize];
        let code = &i.module.code[(idx - i.module.module.num_imported_funcs) as usize];
        let end = base + FRAME_WINDOW.max(code.frame_slots as usize);
        if end > MAX_STACK_SLOTS {
            trap!(StackExhausted);
        }
        if stack.len() < end {
            stack.resize(end, 0);
        }
        init_frame(stack, base, code);
        self.frames.push(Frame { inst, func: idx, pc: 0, base: base as u32 });
        Ok(())
    }

    fn run(&mut self, entry: usize, host: &mut dyn Host) -> Result<(), Trap> {
        let mut stack = std::mem::take(&mut self.stack);
        let mut mem_id = NONE;
        let mut mem = Vec::new();
        // Cada instanciacion del bucle sale cuando la instancia de arriba tiene la otra clase de memoria.
        let mut shared = false;
        let r = loop {
            let r = if shared {
                self.run_loop::<crate::mem::SharedKind>(entry, host, &mut stack, &mut mem_id, &mut mem)
            } else {
                self.run_loop::<crate::mem::PlainKind>(entry, host, &mut stack, &mut mem_id, &mut mem)
            };
            match r {
                Ok(true) => shared = !shared,
                Ok(false) => break Ok(()),
                Err(e) => break Err(e),
            }
        };
        if mem_id != NONE {
            self.memories[mem_id as usize].data = std::mem::take(&mut mem);
        }
        self.stack = stack;
        r
    }

    /// Busca un manejador para la excepcion `exn` lanzada en `pc` del marco de arriba, desapilando
    /// marcos hasta `entry`. Devuelve `false` si sale de esta activacion.
    #[inline(never)]
    fn unwind(&mut self, entry: usize, stack: &mut [u64], exn: u32, mut pc: u32) -> bool {
        loop {
            let depth = self.frames.len();
            if depth <= entry {
                return false;
            }
            let fr = self.frames[depth - 1];
            let cm = self.instances[fr.inst as usize].module.clone();
            let code = &cm.code[(fr.func - cm.module.num_imported_funcs) as usize];
            if let Some((_, kind)) = find_handler(self, code, fr.inst, pc, exn) {
                let base = fr.base as usize;
                let vals = &self.exns[exn as usize].vals;
                let (dst, target) = match kind {
                    HKind::Catch { dst, target, with_ref, tag } => {
                        let n = if tag == NONE { 0 } else { vals.len() };
                        stack[base + dst as usize..base + dst as usize + n].copy_from_slice(&vals[..n]);
                        if with_ref {
                            stack[base + dst as usize + n] = exn as u64 + 1;
                        }
                        (dst, target)
                    }
                    HKind::Legacy { dst, exn: slot, target, tag } => {
                        let n = if tag == NONE { 0 } else { vals.len() };
                        stack[base + dst as usize..base + dst as usize + n].copy_from_slice(&vals[..n]);
                        stack[base + slot as usize] = exn as u64 + 1;
                        (dst, target)
                    }
                    HKind::Delegate { .. } => (0, 0),
                };
                let _ = dst;
                self.frames[depth - 1].pc = target;
                return true;
            }
            self.frames.pop();
            if self.frames.len() <= entry {
                return false;
            }
            pc = self.frames[self.frames.len() - 1].pc.saturating_sub(1);
        }
    }

    #[allow(clippy::too_many_lines)]
    /// Bucle de despacho para una clase de memoria 0 (`K`). `Ok(true)`: la instancia de arriba tiene la
    /// otra clase y hay que seguir con la otra instanciacion; `Ok(false)`: termino.
    fn run_loop<K: crate::mem::Kind>(
        &mut self,
        entry: usize,
        host: &mut dyn Host,
        stack: &mut Vec<u64>,
        mem_id: &mut u32,
        mem: &mut Vec<u8>,
    ) -> Result<bool, Trap> {
        // Excepcion pendiente de desenrollar (indice) y su pc.
        let mut pending: Option<(u32, u32)> = None;
        // Modulo de la instancia en curso: solo se vuelve a clonar (operacion atomica) al cambiar de
        // instancia, no en cada llamada y retorno.
        let mut cm_inst = usize::MAX;
        let mut cm = None;
        'outer: loop {
            if let Some((exn, pc)) = pending.take()
                && !self.unwind(entry, stack, exn, pc)
            {
                return Err(Trap::new(TrapKind::Exception(exn)));
            }
            let mut depth = self.frames.len();
            if depth <= entry {
                return Ok(false);
            }
            let mut fr = self.frames[depth - 1];
            let inst_idx = fr.inst as usize;
            if cm_inst != inst_idx {
                cm = Some(self.instances[inst_idx].module.clone());
                cm_inst = inst_idx;
            }
            let Some(cm) = cm.as_deref() else { trap!(Unreachable) };
            let nimp = cm.module.num_imported_funcs;
            let mut code = &cm.code[(fr.func - nimp) as usize];
            let want = self.instances[inst_idx].mems.first().copied().unwrap_or(NONE);
            if self.memories.get(want as usize).is_some_and(|m| m.shm.is_some()) != K::SHARED {
                return Ok(true);
            }
            if *mem_id != want {
                if *mem_id != NONE {
                    self.memories[*mem_id as usize].data = std::mem::take(mem);
                }
                if want != NONE {
                    *mem = std::mem::take(&mut self.memories[want as usize].data);
                }
                *mem_id = want;
            }
            let mut base = fr.base as usize;
            let mut pc = fr.pc as usize;
            let mut fs = code.frame_slots as usize;
            let Ok(mut r) = <&mut [u64; FRAME_WINDOW]>::try_from(&mut stack[base..base + FRAME_WINDOW]) else { trap!(StackExhausted) };
            macro_rules! put_back {
                () => {
                    if *mem_id != NONE {
                        self.memories[*mem_id as usize].data = std::mem::take(mem);
                        *mem_id = NONE;
                    }
                };
            }
            let mut code_ins: &[Ins] = &code.ins;
            // Potencia de dos (ver `compile_func`): el pc enmascarado con `len - 1` es el mismo pc
            // mientras no se salga del codigo y el compilador no comprueba el limite en el despacho.
            if !code_ins.len().is_power_of_two() {
                trap!(Unreachable);
            }
            // Cambia al marco de arriba sin salir a `'outer` si es de la misma instancia (misma
            // memoria y mismo modulo): llamadas y retornos entre funciones de un modulo.
            macro_rules! switch_frame {
                () => {{
                    depth = self.frames.len();
                    if depth <= entry {
                        return Ok(false);
                    }
                    fr = self.frames[depth - 1];
                    if fr.inst as usize != inst_idx {
                        continue 'outer;
                    }
                    code = &cm.code[(fr.func - nimp) as usize];
                    base = fr.base as usize;
                    pc = fr.pc as usize;
                    fs = code.frame_slots as usize;
                    r = match <&mut [u64; FRAME_WINDOW]>::try_from(&mut stack[base..base + FRAME_WINDOW]) {
                        Ok(r) => r,
                        Err(_) => trap!(StackExhausted),
                    };
                    code_ins = &code.ins;
                    if !code_ins.len().is_power_of_two() {
                        trap!(Unreachable);
                    }
                }};
            }
            // Llamada a una funcion de WebAssembly de la misma instancia sin pasar por `do_call` ni
            // por `'outer` (lo mismo que `do_call` + `push_frame`); si no cabe, por el camino general.
            macro_rules! fast_call {
                ($sf:expr, $b:expr) => {{
                    if let Some(&FuncInst::Wasm { inst, idx, .. }) = self.funcs.get($sf as usize)
                        && inst as usize == inst_idx
                        && let Some(callee) = idx.checked_sub(nimp).and_then(|k| cm.code.get(k as usize))
                    {
                        let nb = base + $b as usize;
                        let end = nb + FRAME_WINDOW.max(callee.frame_slots as usize);
                        if self.frames.len() < MAX_FRAMES && end <= MAX_STACK_SLOTS {
                            self.frames[depth - 1].pc = pc as u32;
                            fuel!(callee.len);
                            if stack.len() < end {
                                stack.resize(end, 0);
                            }
                            init_frame(stack, nb, callee);
                            self.frames.push(Frame { inst, func: idx, pc: 0, base: nb as u32 });
                            switch_frame!();
                            continue;
                        }
                    }
                }};
            }
            macro_rules! fuel {
                ($cost:expr) => {{
                    self.fuel -= $cost as i64;
                    if self.fuel <= 0 {
                        std::hint::cold_path();
                        self.fuel = FUEL_CHECK;
                        host.check_interrupt()?;
                    }
                }};
            }
            // La memoria 0 como porcion: su puntero y su longitud se quedan en registros. Lo que la
            // cambia de tamano (o la devuelve al almacen) sale antes a `'outer`.
            let shm = if K::SHARED { self.memories.get(want as usize).and_then(|m| m.shm.clone()) } else { None };
            let Some(mut heap) = K::heap(mem.as_mut_slice(), shm.as_deref()) else { trap!(Unreachable) };
            loop {
                // Por referencia: cada brazo lee solo los campos que usa (copiar la instruccion
                // entera antes del `match` hace decodificarlos todos en el despacho comun).
                let ins = &code_ins[pc & (code_ins.len() - 1)];
                pc += 1;
                #[cfg(feature = "perfil")]
                {
                    self.prof.entry(std::mem::discriminant(ins)).or_insert((0, *ins)).0 += 1;
                    if let Some(p) = self.prof_prev {
                        self.prof_pairs.entry((std::mem::discriminant(&p), std::mem::discriminant(ins))).or_insert((0, p, *ins)).0 += 1;
                    }
                    self.prof_prev = Some(*ins);
                    *self.prof_pc.entry((inst_idx as u32, fr.func, pc as u32 - 1)).or_default() += 1;
                }
                match *ins {
                    Ins::Unreachable => trap!(Unreachable),
                    Ins::Fuel(cost) => fuel!(cost),
                    Ins::Br(t) => pc = t as usize,
                    Ins::BrFuel { t, cost } => {
                        fuel!(cost);
                        pc = t as usize;
                    }
                    Ins::BrIfFuel { c, t, cost } => {
                        if r[ix(c)] as u32 != 0 {
                            fuel!(cost);
                            pc = t as usize;
                        }
                    }
                    Ins::BrIfNotFuel { c, t, cost } => {
                        if r[ix(c)] as u32 == 0 {
                            fuel!(cost);
                            pc = t as usize;
                        }
                    }
                    Ins::BrCmpFuel { op, a, b, cost, t } => {
                        if op.eval(r[ix(a as u32)] as u32, r[ix(b as u32)] as u32) {
                            fuel!(cost);
                            pc = t as usize;
                        }
                    }
                    Ins::BrCmpIFuel { op, a, imm, t, cost } => {
                        if op.eval(r[ix(a as u32)] as u32, imm) {
                            fuel!(cost);
                            pc = t as usize;
                        }
                    }
                    Ins::BrCmpOr { op1, op2, a1, b1, a2, b2, t } => {
                        if op1.eval(r[ix(a1 as u32)] as u32, r[ix(b1 as u32)] as u32) || op2.eval(r[ix(a2 as u32)] as u32, r[ix(b2 as u32)] as u32) {
                            pc = t as usize;
                        } else {
                            pc += 1;
                        }
                    }
                    Ins::I32AddBrCmp { op, d, a, b, c, t } => {
                        let v = (r[ix(a as u32)] as u32).wrapping_add(r[ix(b as u32)] as u32);
                        r[ix(d as u32)] = v as u64;
                        if op.eval(v, r[ix(c as u32)] as u32) {
                            pc = t as usize;
                        } else {
                            pc += 1;
                        }
                    }
                    Ins::I32AddIBr { d, a, cost, imm, t } => {
                        r[ix(d as u32)] = (r[ix(a as u32)] as u32).wrapping_add(imm) as u64;
                        fuel!(cost);
                        pc = t as usize;
                    }
                    Ins::I32AddI2Br { d1, imm1, d2, imm2, cost, t } => {
                        r[ix(d1 as u32)] = (r[ix(d1 as u32)] as u32).wrapping_add(imm1 as i32 as u32) as u64;
                        r[ix(d2 as u32)] = (r[ix(d2 as u32)] as u32).wrapping_add(imm2 as i32 as u32) as u64;
                        fuel!(cost);
                        pc = t as usize;
                    }
                    Ins::I32AddIBrCmp { op, d, imm, c, cost, t } => {
                        let v = (r[ix(d as u32)] as u32).wrapping_add(imm as i32 as u32);
                        r[ix(d as u32)] = v as u64;
                        if op.eval(v, r[ix(c as u32)] as u32) {
                            fuel!(cost);
                            pc = t as usize;
                        } else {
                            pc += 1;
                        }
                    }
                    Ins::I32StoreAddIBrCmp { op, v, d, imm, c, cost, t } => {
                        store!(r, heap, crate::ins::M { v: 0, a: d as u32, off: 0 }, (r[ix(v as u32)] as u32).to_le_bytes());
                        let x = (r[ix(d as u32)] as u32).wrapping_add(imm as i32 as u32);
                        r[ix(d as u32)] = x as u64;
                        if op.eval(x, r[ix(c as u32)] as u32) {
                            fuel!(cost);
                            pc = t as usize;
                        } else {
                            pc += 2;
                        }
                    }
                    Ins::I32AddIBrCmpI { op, d, imm, cost, k, t } => {
                        let v = (r[ix(d as u32)] as u32).wrapping_add(imm as i32 as u32);
                        r[ix(d as u32)] = v as u64;
                        if op.eval(v, k) {
                            fuel!(cost);
                            pc = t as usize;
                        } else {
                            pc += 1;
                        }
                    }
                    Ins::I32Load16SIdx { v, i, b, sh1, sh2, imm } => {
                        let k = u32::from_le_bytes(mload!(4, heap, shl_imm_ea(r[ix(i as u32)], sh1, imm, 0)));
                        let ea = (r[ix(b as u32)] as u32).wrapping_add(k.wrapping_shl(sh2 as u32)) as usize;
                        r[ix(v as u32)] = i16::from_le_bytes(mload!(2, heap, ea)) as i32 as u32 as u64;
                    }
                    Ins::I32Load16UIdx { v, i, b, sh1, sh2, imm } => {
                        let k = u32::from_le_bytes(mload!(4, heap, shl_imm_ea(r[ix(i as u32)], sh1, imm, 0)));
                        let ea = (r[ix(b as u32)] as u32).wrapping_add(k.wrapping_shl(sh2 as u32)) as usize;
                        r[ix(v as u32)] = u16::from_le_bytes(mload!(2, heap, ea)) as u64;
                    }
                    Ins::BrLoadNz { a, off, t } => {
                        if u32::from_le_bytes(mload!(4, heap, (r[ix(a)] as u32 as usize) + off as usize)) != 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::BrLoadZ { a, off, t } => {
                        if u32::from_le_bytes(mload!(4, heap, (r[ix(a)] as u32 as usize) + off as usize)) == 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::LoadBrNz { v, a, off, t } => {
                        let x = u32::from_le_bytes(mload!(4, heap, (r[ix(a as u32)] as u32 as usize) + off as usize));
                        r[ix(v as u32)] = x as u64;
                        pc = if x != 0 { t as usize } else { pc + 1 };
                    }
                    Ins::LoadBrZ { v, a, off, t } => {
                        let x = u32::from_le_bytes(mload!(4, heap, (r[ix(a as u32)] as u32 as usize) + off as usize));
                        r[ix(v as u32)] = x as u64;
                        pc = if x == 0 { t as usize } else { pc + 1 };
                    }
                    Ins::F32MulAdd { d, a, b, c } => {
                        let (x, y, z) = (<f32 as Get>::get(r[ix(a as u32)]), <f32 as Get>::get(r[ix(b as u32)]), <f32 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(x * y + z);
                    }
                    Ins::F32MulSub { d, a, b, c } => {
                        let (x, y, z) = (<f32 as Get>::get(r[ix(a as u32)]), <f32 as Get>::get(r[ix(b as u32)]), <f32 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(x * y - z);
                    }
                    Ins::F32SubMul { d, a, b, c } => {
                        let (x, y, z) = (<f32 as Get>::get(r[ix(a as u32)]), <f32 as Get>::get(r[ix(b as u32)]), <f32 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(z - x * y);
                    }
                    Ins::F32Mul2Add { d, a, b, c, e } => {
                        let (x, y) = (<f32 as Get>::get(r[ix(a as u32)]), <f32 as Get>::get(r[ix(b as u32)]));
                        let (z, w) = (<f32 as Get>::get(r[ix(c as u32)]), <f32 as Get>::get(r[ix(e as u32)]));
                        r[ix(d as u32)] = Put::put(x * y + z * w);
                    }
                    Ins::F32Mul2Sub { d, a, b, c, e } => {
                        let (x, y) = (<f32 as Get>::get(r[ix(a as u32)]), <f32 as Get>::get(r[ix(b as u32)]));
                        let (z, w) = (<f32 as Get>::get(r[ix(c as u32)]), <f32 as Get>::get(r[ix(e as u32)]));
                        r[ix(d as u32)] = Put::put(x * y - z * w);
                    }
                    Ins::F64MulAdd { d, a, b, c } => {
                        let (x, y, z) = (<f64 as Get>::get(r[ix(a as u32)]), <f64 as Get>::get(r[ix(b as u32)]), <f64 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(x * y + z);
                    }
                    Ins::F64MulSub { d, a, b, c } => {
                        let (x, y, z) = (<f64 as Get>::get(r[ix(a as u32)]), <f64 as Get>::get(r[ix(b as u32)]), <f64 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(x * y - z);
                    }
                    Ins::F64SubMul { d, a, b, c } => {
                        let (x, y, z) = (<f64 as Get>::get(r[ix(a as u32)]), <f64 as Get>::get(r[ix(b as u32)]), <f64 as Get>::get(r[ix(c as u32)]));
                        r[ix(d as u32)] = Put::put(z - x * y);
                    }
                    Ins::I32Add3 { d, a, b, c } => {
                        r[ix(d as u32)] = (r[ix(a as u32)] as u32).wrapping_add(r[ix(b as u32)] as u32).wrapping_add(r[ix(c as u32)] as u32) as u64;
                    }
                    Ins::I32CopyAddI { c, d, a, imm } => {
                        let x = r[ix(a as u32)];
                        r[ix(c as u32)] = x;
                        r[ix(d as u32)] = (x as u32).wrapping_add(imm) as u64;
                    }
                    Ins::I32AndNot(x) => bin!(r, x, u32, |a, b| !a & b),
                    Ins::I32ShlRI(x) => r[ix(x.d)] = x.imm.wrapping_shl(r[ix(x.a)] as u32) as u64,
                    Ins::I32AbsSign { d, s, a } => {
                        let x = r[ix(a as u32)] as u32 as i32;
                        let sv = x >> 31;
                        r[ix(s as u32)] = sv as u32 as u64;
                        r[ix(d as u32)] = (x.wrapping_add(sv) ^ sv) as u32 as u64;
                    }
                    Ins::BrIf { c, t } => {
                        if r[ix(c)] as u32 != 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::BrIfNot { c, t } => {
                        if r[ix(c)] as u32 == 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::BrCmp { op, a, b, t } => {
                        if op.eval(r[ix(a)] as u32, r[ix(b)] as u32) {
                            pc = t as usize;
                        }
                    }
                    Ins::BrCmpI { op, a, imm, t } => {
                        if op.eval(r[ix(a)] as u32, imm) {
                            pc = t as usize;
                        }
                    }
                    Ins::BrTable { i, n } => {
                        let k = (r[ix(i)] as u32).min(n);
                        pc += k as usize;
                    }
                    Ins::Return => {
                        self.frames.pop();
                        switch_frame!();
                    }
                    Ins::Call { f, base: b } | Ins::ReturnCall { f, base: b } => {
                        let sf = self.instances[inst_idx].funcs[f as usize];
                        if matches!(*ins, Ins::Call { .. }) {
                            fast_call!(sf, b);
                        }
                        let tail = matches!(*ins, Ins::ReturnCall { .. });
                        self.frames[depth - 1].pc = pc as u32;
                        drop(heap);
                        match self.do_call(host, stack, mem_id, mem, base + fs, sf, base, b as usize, tail, depth) {
                            Ok(()) => continue 'outer,
                            Err(Trap { kind: TrapKind::Exception(e) }) => {
                                pending = Some((e, pc as u32 - 1));
                                continue 'outer;
                            }
                            Err(t) => return Err(t),
                        }
                    }
                    Ins::CallIndirect { base: b, side } | Ins::ReturnCallIndirect { base: b, side } => {
                        let Side::CallIndirect { ty, table, idx } = code.side[side as usize] else { trap!(Unreachable) };
                        let inst = &self.instances[inst_idx];
                        let t = &self.tables[inst.tables[table as usize] as usize];
                        let i = if t.table64 { r[ix(idx)] } else { r[ix(idx)] as u32 as u64 };
                        let Some(&e) = usize::try_from(i).ok().and_then(|i| t.elems.get(i)) else { trap!(UndefinedElement) };
                        if e == 0 {
                            trap!(UninitializedElement);
                        }
                        let sf = (e - 1) as u32;
                        let want_ty = inst.types[ty as usize];
                        let have = self.funcs[sf as usize].ty();
                        if have != want_ty && !types::concrete_subtype(&self.registry.types, have, want_ty) {
                            trap!(IndirectCallTypeMismatch);
                        }
                        if matches!(*ins, Ins::CallIndirect { .. }) {
                            fast_call!(sf, b);
                        }
                        let tail = matches!(*ins, Ins::ReturnCallIndirect { .. });
                        self.frames[depth - 1].pc = pc as u32;
                        drop(heap);
                        match self.do_call(host, stack, mem_id, mem, base + fs, sf, base, b as usize, tail, depth) {
                            Ok(()) => continue 'outer,
                            Err(Trap { kind: TrapKind::Exception(e) }) => {
                                pending = Some((e, pc as u32 - 1));
                                continue 'outer;
                            }
                            Err(t) => return Err(t),
                        }
                    }
                    Ins::CallRef { base: b, side } | Ins::ReturnCallRef { base: b, side } => {
                        let Side::CallRef { r: rs, .. } = code.side[side as usize] else { trap!(Unreachable) };
                        let e = r[ix(rs)];
                        if e == 0 {
                            trap!(NullFunction);
                        }
                        let tail = matches!(*ins, Ins::ReturnCallRef { .. });
                        self.frames[depth - 1].pc = pc as u32;
                        drop(heap);
                        match self.do_call(host, stack, mem_id, mem, base + fs, (e - 1) as u32, base, b as usize, tail, depth) {
                            Ok(()) => continue 'outer,
                            Err(Trap { kind: TrapKind::Exception(e) }) => {
                                pending = Some((e, pc as u32 - 1));
                                continue 'outer;
                            }
                            Err(t) => return Err(t),
                        }
                    }
                    Ins::Throw { tag, base: b } => {
                        let st = self.instances[inst_idx].tags[tag as usize];
                        let n = slots(&self.registry.func(self.tags[st as usize]).params);
                        let vals = r[b as usize..b as usize + n].to_vec();
                        self.exns.push(crate::store::ExnInst { tag: st, vals });
                        self.frames[depth - 1].pc = pc as u32;
                        pending = Some((self.exns.len() as u32 - 1, pc as u32 - 1));
                        continue 'outer;
                    }
                    Ins::ThrowRef { a } => {
                        let e = r[ix(a)];
                        if e == 0 {
                            trap!(NullReference);
                        }
                        self.frames[depth - 1].pc = pc as u32;
                        pending = Some(((e - 1) as u32, pc as u32 - 1));
                        continue 'outer;
                    }
                    Ins::Copy { d, s } => r[ix(d)] = r[ix(s)],
                    Ins::Copy2 { d, s } => {
                        let (x, y) = (r[ix(s)], r[ix(s + 1)]);
                        r[ix(d)] = x;
                        r[ix(d + 1)] = y;
                    }
                    Ins::Const { d, v } => r[ix(d)] = v,
                    Ins::StoreI8 { a, off, imm } => store_imm::<1>(&mut heap, r[ix(a)], off, imm)?,
                    Ins::StoreI16 { a, off, imm } => store_imm::<2>(&mut heap, r[ix(a)], off, imm)?,
                    Ins::StoreI32 { a, off, imm } => store_imm::<4>(&mut heap, r[ix(a)], off, imm)?,
                    Ins::StoreI64 { a, off, imm } => store_imm::<8>(&mut heap, r[ix(a)], off, imm)?,
                    Ins::MemCopy4 { a, b, oa, ob } => {
                        let x = load!(r, heap, crate::ins::M { v: 0, a: a as u32, off: oa }, 4);
                        store!(r, heap, crate::ins::M { v: 0, a: b as u32, off: ob }, x);
                    }
                    Ins::MemCopy8 { a, b, oa, ob } => {
                        let x = load!(r, heap, crate::ins::M { v: 0, a: a as u32, off: oa }, 8);
                        store!(r, heap, crate::ins::M { v: 0, a: b as u32, off: ob }, x);
                    }
                    Ins::SelectR { d, a, b, c } => {
                        r[ix(d as u32)] = if r[ix(c as u32)] as u32 != 0 { r[ix(a as u32)] } else { r[ix(b as u32)] };
                    }
                    Ins::SelectRI { d, a, c, inv, imm } => {
                        r[ix(d as u32)] = if (r[ix(c as u32)] as u32 != 0) != inv { r[ix(a as u32)] } else { imm as u64 };
                    }
                    Ins::Select { d, b, c } => {
                        if r[ix(c)] as u32 == 0 {
                            r[ix(d)] = r[ix(b)];
                        }
                    }
                    Ins::Select2 { d, b, c } => {
                        if r[ix(c)] as u32 == 0 {
                            let (x, y) = (r[ix(b)], r[ix(b + 1)]);
                            r[ix(d)] = x;
                            r[ix(d + 1)] = y;
                        }
                    }
                    Ins::GlobalGet { d, g } => {
                        let gi = self.instances[inst_idx].globals[g as usize];
                        r[ix(d)] = self.globals[gi as usize].lo;
                    }
                    Ins::GlobalSet { s, g } => {
                        let gi = self.instances[inst_idx].globals[g as usize];
                        self.globals[gi as usize].lo = r[ix(s)];
                    }
                    Ins::GlobalGet2 { d, g } => {
                        let gi = &self.globals[self.instances[inst_idx].globals[g as usize] as usize];
                        r[ix(d)] = gi.lo;
                        r[ix(d + 1)] = gi.hi;
                    }
                    Ins::GlobalSet2 { s, g } => {
                        let gi = self.instances[inst_idx].globals[g as usize] as usize;
                        self.globals[gi].lo = r[ix(s)];
                        self.globals[gi].hi = r[ix(s + 1)];
                    }
                    Ins::I32Load(m) => r[ix(m.v)] = u32::from_le_bytes(load!(r, heap, m, 4)) as u64,
                    Ins::I32LoadAdd(x) => {
                        let base = (r[ix(x.b as u32)] as u32).wrapping_add((r[ix(x.a as u32)] as u32).wrapping_shl(x.sh as u32));
                        let ea = base as usize + x.off as usize;
                        match crate::mem::Heap::ld::<4>(&heap, ea) {
                            Some(b) => r[ix(x.v as u32)] = u32::from_le_bytes(b) as u64,
                            None => trap!(MemoryOutOfBounds),
                        }
                    }
                    Ins::I32Load8UAdd(x) => {
                        let base = (r[ix(x.b as u32)] as u32).wrapping_add((r[ix(x.a as u32)] as u32).wrapping_shl(x.sh as u32));
                        match crate::mem::Heap::ld::<1>(&heap, base as usize + x.off as usize) {
                            Some([b]) => r[ix(x.v as u32)] = b as u64,
                            None => trap!(MemoryOutOfBounds),
                        }
                    }
                    Ins::I32Load8SAdd(x) => {
                        let base = (r[ix(x.b as u32)] as u32).wrapping_add((r[ix(x.a as u32)] as u32).wrapping_shl(x.sh as u32));
                        match crate::mem::Heap::ld::<1>(&heap, base as usize + x.off as usize) {
                            Some([b]) => r[ix(x.v as u32)] = b as i8 as i32 as u32 as u64,
                            None => trap!(MemoryOutOfBounds),
                        }
                    }
                    Ins::I32Load16SAdd(x) => {
                        let b = mload!(2, heap, add_ea(r, x));
                        r[ix(x.v as u32)] = i16::from_le_bytes(b) as i32 as u32 as u64;
                    }
                    Ins::I32Load16UAdd(x) => {
                        let b = mload!(2, heap, add_ea(r, x));
                        r[ix(x.v as u32)] = u16::from_le_bytes(b) as u64;
                    }
                    Ins::F32LoadAdd(x) => {
                        let b = mload!(4, heap, add_ea(r, x));
                        r[ix(x.v as u32)] = u32::from_le_bytes(b) as u64;
                    }
                    Ins::I32LoadAddI(x) => {
                        let b = mload!(4, heap, add_imm_ea(r, x));
                        r[ix(x.v as u32)] = u32::from_le_bytes(b) as u64;
                    }
                    Ins::I32Load8SAddI(x) => {
                        let b = mload!(1, heap, add_imm_ea(r, x));
                        r[ix(x.v as u32)] = b[0] as i8 as i32 as u32 as u64;
                    }
                    Ins::I32Load8UAddI(x) => {
                        let b = mload!(1, heap, add_imm_ea(r, x));
                        r[ix(x.v as u32)] = b[0] as u64;
                    }
                    Ins::I32Load16SAddI(x) => {
                        let b = mload!(2, heap, add_imm_ea(r, x));
                        r[ix(x.v as u32)] = i16::from_le_bytes(b) as i32 as u32 as u64;
                    }
                    Ins::I32Load16UAddI(x) => {
                        let b = mload!(2, heap, add_imm_ea(r, x));
                        r[ix(x.v as u32)] = u16::from_le_bytes(b) as u64;
                    }
                    Ins::I32ShlAddI { d, a, sh, imm } => {
                        r[ix(d)] = (r[ix(a)] as u32).wrapping_shl(sh as u32).wrapping_add(imm) as u64;
                    }
                    Ins::LoadShl32 { sh, v, a, imm, off } => {
                        let b = mload!(4, heap, shl_imm_ea(r[ix(a as u32)], sh, imm, off));
                        r[ix(v as u32)] = u32::from_le_bytes(b) as u64;
                    }
                    Ins::LoadShl8S { sh, v, a, imm, off } => {
                        let b = mload!(1, heap, shl_imm_ea(r[ix(a as u32)], sh, imm, off));
                        r[ix(v as u32)] = b[0] as i8 as i32 as u32 as u64;
                    }
                    Ins::LoadShl8U { sh, v, a, imm, off } => {
                        let b = mload!(1, heap, shl_imm_ea(r[ix(a as u32)], sh, imm, off));
                        r[ix(v as u32)] = b[0] as u64;
                    }
                    Ins::LoadShl16S { sh, v, a, imm, off } => {
                        let b = mload!(2, heap, shl_imm_ea(r[ix(a as u32)], sh, imm, off));
                        r[ix(v as u32)] = i16::from_le_bytes(b) as i32 as u32 as u64;
                    }
                    Ins::LoadShl16U { sh, v, a, imm, off } => {
                        let b = mload!(2, heap, shl_imm_ea(r[ix(a as u32)], sh, imm, off));
                        r[ix(v as u32)] = u16::from_le_bytes(b) as u64;
                    }
                    Ins::I32SubShlI { d, a, b, sh } => {
                        r[ix(d)] = ((r[ix(a)] as u32).wrapping_sub(r[ix(b)] as u32).wrapping_shl(sh as u32)) as u64;
                    }
                    Ins::CmpSelR { op, c, p, q, d, a, b } => {
                        let k = op.eval(r[ix(p as u32)] as u32, r[ix(q as u32)] as u32);
                        r[ix(c as u32)] = k as u64;
                        r[ix(d as u32)] = if k { r[ix(a as u32)] } else { r[ix(b as u32)] };
                    }
                    Ins::I32ShlAdd { d, a, b, sh } => {
                        r[ix(d)] = (r[ix(b)] as u32).wrapping_add((r[ix(a)] as u32).wrapping_shl(sh as u32)) as u64;
                    }
                    Ins::I64Load(m) => r[ix(m.v)] = u64::from_le_bytes(load!(r, heap, m, 8)),
                    Ins::F32Load(m) => r[ix(m.v)] = u32::from_le_bytes(load!(r, heap, m, 4)) as u64,
                    Ins::F64Load(m) => r[ix(m.v)] = u64::from_le_bytes(load!(r, heap, m, 8)),
                    Ins::I32Load8S(m) => r[ix(m.v)] = load!(r, heap, m, 1)[0] as i8 as i32 as u32 as u64,
                    Ins::I32Load8U(m) => r[ix(m.v)] = load!(r, heap, m, 1)[0] as u64,
                    Ins::I32Load16S(m) => r[ix(m.v)] = i16::from_le_bytes(load!(r, heap, m, 2)) as i32 as u32 as u64,
                    Ins::I32Load16U(m) => r[ix(m.v)] = u16::from_le_bytes(load!(r, heap, m, 2)) as u64,
                    Ins::I64Load8S(m) => r[ix(m.v)] = load!(r, heap, m, 1)[0] as i8 as i64 as u64,
                    Ins::I64Load8U(m) => r[ix(m.v)] = load!(r, heap, m, 1)[0] as u64,
                    Ins::I64Load16S(m) => r[ix(m.v)] = i16::from_le_bytes(load!(r, heap, m, 2)) as i64 as u64,
                    Ins::I64Load16U(m) => r[ix(m.v)] = u16::from_le_bytes(load!(r, heap, m, 2)) as u64,
                    Ins::I64Load32S(m) => r[ix(m.v)] = i32::from_le_bytes(load!(r, heap, m, 4)) as i64 as u64,
                    Ins::I64Load32U(m) => r[ix(m.v)] = u32::from_le_bytes(load!(r, heap, m, 4)) as u64,
                    Ins::I32Store(m) | Ins::F32Store(m) => store!(r, heap, m, (r[ix(m.v)] as u32).to_le_bytes()),
                    Ins::I64Store(m) | Ins::F64Store(m) => store!(r, heap, m, r[ix(m.v)].to_le_bytes()),
                    Ins::I32Store8(m) | Ins::I64Store8(m) => store!(r, heap, m, [r[ix(m.v)] as u8]),
                    Ins::I32Store16(m) | Ins::I64Store16(m) => store!(r, heap, m, (r[ix(m.v)] as u16).to_le_bytes()),
                    Ins::I64Store32(m) => store!(r, heap, m, (r[ix(m.v)] as u32).to_le_bytes()),
                    Ins::MemOp { k, v, a, side } => {
                        let Side::Mem { mem: mi, off, lane } = code.side[side as usize] else { trap!(Unreachable) };
                        let id = self.instances[inst_idx].mems[mi as usize];
                        let mi = &mut self.memories[id as usize];
                        let m64 = mi.memory64;
                        let data = if *mem_id == id && mi.shm.is_none() { crate::mem::Heap::view(&mut heap) } else { mi.view() };
                        let addr = if m64 { r[ix(a)] } else { r[ix(a)] as u32 as u64 };
                        let Some(ea) = addr.checked_add(off) else { trap!(MemoryOutOfBounds) };
                        if k >= crate::ins::ATOMIC_K {
                            // Operandos seguidos desde la direccion (`pop_materialized`).
                            let v = ix(v);
                            if v + 3 > r.len() {
                                trap!(Unreachable);
                            }
                            crate::mem::atomic((k - crate::ins::ATOMIC_K) as u8, data, ea, r, v, host)?;
                        } else {
                            mem_op(k, data, ea, r, v as usize, lane)?;
                        }
                    }
                    Ins::Cold { op, base: b, x, y } => {
                        drop(heap);
                        put_back!();
                        self.cold(op, inst_idx as u32, r, b as usize, x, y)?;
                        continue_frame(&mut self.frames[depth - 1], pc);
                        continue 'outer;
                    }
                    Ins::RefFunc { d, f } => r[ix(d)] = self.instances[inst_idx].funcs[f as usize] as u64 + 1,
                    Ins::RefAsNonNull { a } => {
                        if r[ix(a)] == 0 {
                            trap!(NullReference);
                        }
                    }
                    Ins::RefTest { d, a, side } => {
                        let Side::Cast { nullable, heap } = code.side[side as usize] else { trap!(Unreachable) };
                        r[ix(d)] = self.ref_test(inst_idx, r[ix(a)], nullable, heap) as u64;
                    }
                    Ins::RefCast { a, side } => {
                        let Side::Cast { nullable, heap } = code.side[side as usize] else { trap!(Unreachable) };
                        if !self.ref_test(inst_idx, r[ix(a)], nullable, heap) {
                            trap!(CastFailure);
                        }
                    }
                    Ins::BrOnNull { a, t } => {
                        if r[ix(a)] == 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::BrOnNonNull { a, t } => {
                        if r[ix(a)] != 0 {
                            pc = t as usize;
                        }
                    }
                    Ins::Gc { op, base: b, x, y } => {
                        self.frames[depth - 1].pc = pc as u32;
                        // Solo la parte viva de la pila (hasta el final de este marco) cuenta como raiz.
                        self.gc_exec(op, inst_idx as u32, &mut stack[..base + fs], base + b as usize, x, y)?;
                        continue 'outer;
                    }
                    Ins::Simd { op, base: b, imm } => crate::simd::exec(op, r, b as usize, imm, &code.consts)?,
                    // Las operaciones v128 frecuentes, aqui mismo (llamar a una funcion cuesta mas
                    // que la operacion); las demas, en `simd::fast`.
                    Ins::V { op: op @ simd::bin_ops!(), d, a, b, .. } => {
                        let v = simd::bin(op, simd::rv(r, a), simd::rv(r, b));
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: op @ simd::un_ops!(), d, a, .. } => {
                        let v = simd::un(op, simd::rv(r, a));
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: op @ simd::shift_ops!(), d, a, b, .. } => {
                        let v = simd::shift(op, simd::rv(r, a), r[ix(b as u32)] as u32);
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: 12, d, imm, .. } => simd::wv(r, d, code.consts.get(imm as usize).copied().unwrap_or(0)),
                    Ins::V { op: 13, d, a, b, imm, .. } => {
                        let v = simd::shuffle(simd::rv(r, a), simd::rv(r, b), code.consts.get(imm as usize).copied().unwrap_or(0));
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: op @ simd::shuf_ops!(), d, a, b, imm, .. } => {
                        let v = simd::shuffle_op(op, simd::rv(r, a), simd::rv(r, b), imm);
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: op @ simd::splat_ops!(), d, a, .. } => simd::wv(r, d, simd::splat_of(op, r[ix(a as u32)])),
                    Ins::V { op: op @ simd::extract_ops!(), d, a, imm, .. } => r[ix(d as u32)] = simd::extract(op, simd::rv(r, a), imm),
                    Ins::V { op: op @ simd::replace_ops!(), d, a, b, imm, .. } => {
                        let v = simd::replace(op, simd::rv(r, a), r[ix(b as u32)], imm);
                        simd::wv(r, d, v);
                    }
                    Ins::V { op: 82, d, a, b, c, .. } => {
                        let m = simd::rv(r, c);
                        let v = (simd::rv(r, a) & m) | (simd::rv(r, b) & !m);
                        simd::wv(r, d, v);
                    }
                    Ins::V { op, d, a, b, c, imm } => simd::fast(op, r, d, a, b, c, imm, &code.consts)?,
                    Ins::V128Load(m) => {
                        let v = u128::from_le_bytes(load!(r, heap, m, 16));
                        r[ix(m.v)] = v as u64;
                        r[ix(m.v.wrapping_add(1))] = (v >> 64) as u64;
                    }
                    Ins::V128Store(m) => {
                        let v = r[ix(m.v)] as u128 | (r[ix(m.v.wrapping_add(1))] as u128) << 64;
                        store!(r, heap, m, v.to_le_bytes());
                    }
                    Ins::I32Eqz(u) => un!(r, u, u32, |a| a == 0),
                    Ins::I32Eq(x) => bin!(r, x, u32, |a, b| a == b),
                    Ins::I32Ne(x) => bin!(r, x, u32, |a, b| a != b),
                    Ins::I32LtS(x) => bin!(r, x, i32, |a, b| a < b),
                    Ins::I32LtU(x) => bin!(r, x, u32, |a, b| a < b),
                    Ins::I32GtS(x) => bin!(r, x, i32, |a, b| a > b),
                    Ins::I32GtU(x) => bin!(r, x, u32, |a, b| a > b),
                    Ins::I32LeS(x) => bin!(r, x, i32, |a, b| a <= b),
                    Ins::I32LeU(x) => bin!(r, x, u32, |a, b| a <= b),
                    Ins::I32GeS(x) => bin!(r, x, i32, |a, b| a >= b),
                    Ins::I32GeU(x) => bin!(r, x, u32, |a, b| a >= b),
                    Ins::I64Eqz(u) => un!(r, u, u64, |a| a == 0),
                    Ins::I64Eq(x) => bin!(r, x, u64, |a, b| a == b),
                    Ins::I64Ne(x) => bin!(r, x, u64, |a, b| a != b),
                    Ins::I64LtS(x) => bin!(r, x, i64, |a, b| a < b),
                    Ins::I64LtU(x) => bin!(r, x, u64, |a, b| a < b),
                    Ins::I64GtS(x) => bin!(r, x, i64, |a, b| a > b),
                    Ins::I64GtU(x) => bin!(r, x, u64, |a, b| a > b),
                    Ins::I64LeS(x) => bin!(r, x, i64, |a, b| a <= b),
                    Ins::I64LeU(x) => bin!(r, x, u64, |a, b| a <= b),
                    Ins::I64GeS(x) => bin!(r, x, i64, |a, b| a >= b),
                    Ins::I64GeU(x) => bin!(r, x, u64, |a, b| a >= b),
                    Ins::F32Eq(x) => bin!(r, x, f32, |a, b| a == b),
                    Ins::F32Ne(x) => bin!(r, x, f32, |a, b| a != b),
                    Ins::F32Lt(x) => bin!(r, x, f32, |a, b| a < b),
                    Ins::F32Gt(x) => bin!(r, x, f32, |a, b| a > b),
                    Ins::F32Le(x) => bin!(r, x, f32, |a, b| a <= b),
                    Ins::F32Ge(x) => bin!(r, x, f32, |a, b| a >= b),
                    Ins::F64Eq(x) => bin!(r, x, f64, |a, b| a == b),
                    Ins::F64Ne(x) => bin!(r, x, f64, |a, b| a != b),
                    Ins::F64Lt(x) => bin!(r, x, f64, |a, b| a < b),
                    Ins::F64Gt(x) => bin!(r, x, f64, |a, b| a > b),
                    Ins::F64Le(x) => bin!(r, x, f64, |a, b| a <= b),
                    Ins::F64Ge(x) => bin!(r, x, f64, |a, b| a >= b),
                    Ins::I32Clz(u) => un!(r, u, u32, |a| a.leading_zeros()),
                    Ins::I32Ctz(u) => un!(r, u, u32, |a| a.trailing_zeros()),
                    Ins::I32Popcnt(u) => un!(r, u, u32, |a| a.count_ones()),
                    Ins::I32Add(x) => bin!(r, x, u32, |a, b| a.wrapping_add(b)),
                    Ins::I32Sub(x) => bin!(r, x, u32, |a, b| a.wrapping_sub(b)),
                    Ins::I32Mul(x) => bin!(r, x, u32, |a, b| a.wrapping_mul(b)),
                    Ins::I32DivS(x) => {
                        let (a, b) = (r[ix(x.a)] as u32 as i32, r[ix(x.b)] as u32 as i32);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        if a == i32::MIN && b == -1 {
                            trap!(IntOverflow);
                        }
                        r[ix(x.d)] = (a / b) as u32 as u64;
                    }
                    Ins::I32DivU(x) => {
                        let (a, b) = (r[ix(x.a)] as u32, r[ix(x.b)] as u32);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = (a / b) as u64;
                    }
                    Ins::I32RemS(x) => {
                        let (a, b) = (r[ix(x.a)] as u32 as i32, r[ix(x.b)] as u32 as i32);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = a.wrapping_rem(b) as u32 as u64;
                    }
                    Ins::I32RemU(x) => {
                        let (a, b) = (r[ix(x.a)] as u32, r[ix(x.b)] as u32);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = (a % b) as u64;
                    }
                    Ins::I32And(x) => bin!(r, x, u32, |a, b| a & b),
                    Ins::I32Or(x) => bin!(r, x, u32, |a, b| a | b),
                    Ins::I32Xor(x) => bin!(r, x, u32, |a, b| a ^ b),
                    Ins::I32Shl(x) => bin!(r, x, u32, |a, b| a.wrapping_shl(b)),
                    Ins::I32ShrS(x) => bin!(r, x, u32, |a, b| (a as i32).wrapping_shr(b)),
                    Ins::I32ShrU(x) => bin!(r, x, u32, |a, b| a.wrapping_shr(b)),
                    Ins::I32Rotl(x) => bin!(r, x, u32, |a, b| a.rotate_left(b)),
                    Ins::I32Rotr(x) => bin!(r, x, u32, |a, b| a.rotate_right(b)),
                    Ins::I64Clz(u) => un!(r, u, u64, |a| a.leading_zeros() as u64),
                    Ins::I64Ctz(u) => un!(r, u, u64, |a| a.trailing_zeros() as u64),
                    Ins::I64Popcnt(u) => un!(r, u, u64, |a| a.count_ones() as u64),
                    Ins::I64Add(x) => bin!(r, x, u64, |a, b| a.wrapping_add(b)),
                    Ins::I64Sub(x) => bin!(r, x, u64, |a, b| a.wrapping_sub(b)),
                    Ins::I64Mul(x) => bin!(r, x, u64, |a, b| a.wrapping_mul(b)),
                    Ins::I64DivS(x) => {
                        let (a, b) = (r[ix(x.a)] as i64, r[ix(x.b)] as i64);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        if a == i64::MIN && b == -1 {
                            trap!(IntOverflow);
                        }
                        r[ix(x.d)] = (a / b) as u64;
                    }
                    Ins::I64DivU(x) => {
                        let (a, b) = (r[ix(x.a)], r[ix(x.b)]);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = a / b;
                    }
                    Ins::I64RemS(x) => {
                        let (a, b) = (r[ix(x.a)] as i64, r[ix(x.b)] as i64);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = a.wrapping_rem(b) as u64;
                    }
                    Ins::I64RemU(x) => {
                        let (a, b) = (r[ix(x.a)], r[ix(x.b)]);
                        if b == 0 {
                            trap!(DivByZero);
                        }
                        r[ix(x.d)] = a % b;
                    }
                    Ins::I64And(x) => bin!(r, x, u64, |a, b| a & b),
                    Ins::I64Or(x) => bin!(r, x, u64, |a, b| a | b),
                    Ins::I64Xor(x) => bin!(r, x, u64, |a, b| a ^ b),
                    Ins::I64Shl(x) => bin!(r, x, u64, |a, b| a.wrapping_shl(b as u32)),
                    Ins::I64ShrS(x) => bin!(r, x, u64, |a, b| (a as i64).wrapping_shr(b as u32)),
                    Ins::I64ShrU(x) => bin!(r, x, u64, |a, b| a.wrapping_shr(b as u32)),
                    Ins::I64Rotl(x) => bin!(r, x, u64, |a, b| a.rotate_left((b & 63) as u32)),
                    Ins::I64Rotr(x) => bin!(r, x, u64, |a, b| a.rotate_right((b & 63) as u32)),
                    Ins::F32Abs(u) => un!(r, u, u32, |a| a & 0x7fff_ffff),
                    Ins::F32Neg(u) => un!(r, u, u32, |a| a ^ 0x8000_0000),
                    Ins::F32Add(x) => bin!(r, x, f32, |a, b| a + b),
                    Ins::F32Sub(x) => bin!(r, x, f32, |a, b| a - b),
                    Ins::F32Mul(x) => bin!(r, x, f32, |a, b| a * b),
                    Ins::F32Div(x) => bin!(r, x, f32, |a, b| a / b),
                    Ins::F32Min(x) => bin!(r, x, f32, |a, b| f32_min(a, b)),
                    Ins::F32Max(x) => bin!(r, x, f32, |a, b| f32_max(a, b)),
                    Ins::F32Copysign(x) => bin!(r, x, u32, |a, b| (a & 0x7fff_ffff) | (b & 0x8000_0000)),
                    Ins::F64Abs(u) => un!(r, u, u64, |a| a & 0x7fff_ffff_ffff_ffff),
                    Ins::F64Neg(u) => un!(r, u, u64, |a| a ^ 0x8000_0000_0000_0000),
                    Ins::F64Add(x) => bin!(r, x, f64, |a, b| a + b),
                    Ins::F64Sub(x) => bin!(r, x, f64, |a, b| a - b),
                    Ins::F64Mul(x) => bin!(r, x, f64, |a, b| a * b),
                    Ins::F64Div(x) => bin!(r, x, f64, |a, b| a / b),
                    Ins::F64Min(x) => bin!(r, x, f64, |a, b| f64_min(a, b)),
                    Ins::F64Max(x) => bin!(r, x, f64, |a, b| f64_max(a, b)),
                    Ins::F64Copysign(x) => bin!(r, x, u64, |a, b| (a & 0x7fff_ffff_ffff_ffff) | (b & 0x8000_0000_0000_0000)),
                    Ins::I32WrapI64(u) => un!(r, u, u64, |a| a as u32),
                    Ins::Trunc { k, d, a } => r[ix(d)] = trunc(k, r[ix(a)])?,
                    Ins::Conv { k, d, a } => r[ix(d)] = conv(k, r[ix(a)]),
                    Ins::I64ExtendI32S(u) => un!(r, u, i32, |a| a as i64),
                    Ins::I64ExtendI32U(u) => un!(r, u, u32, |a| a as u64),
                    Ins::F32ConvertI32S(u) => un!(r, u, i32, |a| a as f32),
                    Ins::F64ConvertI32S(u) => un!(r, u, i32, |a| a as f64),
                    Ins::Reinterpret32(u) => un!(r, u, u32, |a| a),
                    Ins::I32Extend8S(u) => un!(r, u, u32, |a| a as i8 as i32),
                    Ins::I32Extend16S(u) => un!(r, u, u32, |a| a as i16 as i32),
                    Ins::I32AddI(x) => imm32!(r, x, |a, b| a.wrapping_add(b)),
                    Ins::I32MulI(x) => imm32!(r, x, |a, b| a.wrapping_mul(b)),
                    Ins::I32RSubI(x) => imm32!(r, x, |a, b| b.wrapping_sub(a)),
                    Ins::I32DivSI(x) => imm32!(r, x, |a, b| ((a as i32) / (b as i32)) as u32),
                    Ins::I32DivUI(x) => imm32!(r, x, |a, b| a / b),
                    Ins::I32RemSI(x) => imm32!(r, x, |a, b| ((a as i32) % (b as i32)) as u32),
                    Ins::I32RemUI(x) => imm32!(r, x, |a, b| a % b),
                    Ins::I32AndI(x) => imm32!(r, x, |a, b| a & b),
                    Ins::I32OrI(x) => imm32!(r, x, |a, b| a | b),
                    Ins::I32XorI(x) => imm32!(r, x, |a, b| a ^ b),
                    Ins::I32ShlI(x) => imm32!(r, x, |a, b| a.wrapping_shl(b)),
                    Ins::I32ShrSI(x) => imm32!(r, x, |a, b| (a as i32).wrapping_shr(b)),
                    Ins::I32ShrUI(x) => imm32!(r, x, |a, b| a.wrapping_shr(b)),
                    Ins::I32EqI(x) => imm32!(r, x, |a, b| a == b),
                    Ins::I32NeI(x) => imm32!(r, x, |a, b| a != b),
                    Ins::I32LtSI(x) => imm32!(r, x, |a, b| (a as i32) < (b as i32)),
                    Ins::I32LtUI(x) => imm32!(r, x, |a, b| a < b),
                    Ins::I32GtSI(x) => imm32!(r, x, |a, b| (a as i32) > (b as i32)),
                    Ins::I32GtUI(x) => imm32!(r, x, |a, b| a > b),
                    Ins::I32LeSI(x) => imm32!(r, x, |a, b| (a as i32) <= (b as i32)),
                    Ins::I32LeUI(x) => imm32!(r, x, |a, b| a <= b),
                    Ins::I32GeSI(x) => imm32!(r, x, |a, b| (a as i32) >= (b as i32)),
                    Ins::I32GeUI(x) => imm32!(r, x, |a, b| a >= b),
                    Ins::I64AddI(x) => imm64!(r, x, |a, b| a.wrapping_add(b)),
                    Ins::I64AndI(x) => imm64!(r, x, |a, b| a & b),
                    Ins::I64OrI(x) => imm64!(r, x, |a, b| a | b),
                    Ins::I64XorI(x) => imm64!(r, x, |a, b| a ^ b),
                    Ins::I64ShlI(x) => imm64!(r, x, |a, b| a.wrapping_shl(b as u32)),
                    Ins::I64ShrSI(x) => imm64!(r, x, |a, b| (a as i64).wrapping_shr(b as u32)),
                    Ins::I64ShrUI(x) => imm64!(r, x, |a, b| a.wrapping_shr(b as u32)),
                    Ins::I64EqI(x) => imm64!(r, x, |a, b| a == b),
                    Ins::I64NeI(x) => imm64!(r, x, |a, b| a != b),
                    Ins::I64LtSI(x) => imm64!(r, x, |a, b| (a as i64) < (b as i64)),
                    Ins::I64LtUI(x) => imm64!(r, x, |a, b| a < b),
                    Ins::I64GtSI(x) => imm64!(r, x, |a, b| (a as i64) > (b as i64)),
                    Ins::I64GtUI(x) => imm64!(r, x, |a, b| a > b),
                }
            }
        }
    }

    #[inline(never)]
    /// Llamada (o llamada de cola) a la funcion del almacen `sf` con los argumentos en `base + b`.
    #[allow(clippy::too_many_arguments)]
    fn do_call(
        &mut self,
        host: &mut dyn Host,
        stack: &mut Vec<u64>,
        mem_id: &mut u32,
        mem: &mut Vec<u8>,
        frame_end: usize,
        sf: u32,
        base: usize,
        b: usize,
        tail: bool,
        depth: usize,
    ) -> Result<(), Trap> {
        let fi = self.funcs[sf as usize].clone();
        // Una llamada gasta lo que mide la funcion llamada (sin bucles, no puede ejecutar mas).
        self.fuel -= match fi {
            FuncInst::Wasm { inst, idx, .. } => {
                let m = &self.instances[inst as usize].module;
                m.code[(idx - m.module.num_imported_funcs) as usize].len as i64
            }
            FuncInst::Host { .. } => 1,
        };
        if self.fuel <= 0 {
            self.fuel = FUEL_CHECK;
            host.check_interrupt()?;
        }
        match fi {
            FuncInst::Wasm { inst, idx, .. } => {
                if tail {
                    let i = &self.instances[inst as usize];
                    let n = i.module.code[(idx - i.module.module.num_imported_funcs) as usize].param_slots as usize;
                    stack.copy_within(base + b..base + b + n, base);
                    self.frames.pop();
                    self.push_frame(stack, inst, idx, base)
                } else {
                    let _ = depth;
                    self.push_frame(stack, inst, idx, base + b)
                }
            }
            FuncInst::Host { ty, id } => {
                let ft = self.registry.func(ty).clone();
                let mut args = Vec::with_capacity(ft.params.len());
                let mut k = base + b;
                for &t in &ft.params {
                    args.push(self.val_from_slots(t, &stack[k..]));
                    k += if t == types::ValType::V128 { 2 } else { 1 };
                }
                // El anfitrion puede volver a entrar: todo vuelve al almacen mientras tanto.
                if *mem_id != NONE {
                    self.memories[*mem_id as usize].data = std::mem::take(mem);
                    *mem_id = NONE;
                }
                let saved_sp = self.sp;
                // Las llamadas que haga el anfitrion empiezan despues del marco actual.
                self.sp = frame_end;
                self.stack = std::mem::take(stack);
                let res = host.call(self, id, &args);
                *stack = std::mem::take(&mut self.stack);
                self.sp = saved_sp;
                let res = res?;
                if res.len() != ft.results.len() {
                    return Err(Trap::new(TrapKind::Host("host function returned the wrong number of results".into())));
                }
                let mut s = Vec::new();
                for v in res {
                    Store::val_to_slots(v, &mut s);
                }
                let dst = if tail { base } else { base + b };
                if stack.len() < dst + s.len() {
                    stack.resize(dst + s.len(), 0);
                }
                stack[dst..dst + s.len()].copy_from_slice(&s);
                if tail {
                    self.frames.pop();
                }
                Ok(())
            }
        }
    }

    /// `ref.test` para las jerarquias de funciones, externas y excepciones.
    fn ref_test(&self, inst: usize, v: u64, nullable: bool, heap: types::HeapType) -> bool {
        use types::HeapType as H;
        if v == 0 {
            return nullable;
        }
        let want_func = |t: u32| {
            let c = self.instances[inst].types[t as usize];
            matches!(self.registry.types.get(c as usize).map(|t| &t.composite), Some(types::CompositeType::Func(_)))
        };
        match heap {
            H::Concrete(t) if want_func(t) => {
                let want = self.instances[inst].types[t as usize];
                let have = self.funcs.get((v - 1) as usize).map_or(NONE, |f| f.ty());
                have == want || types::concrete_subtype(&self.registry.types, have, want)
            }
            H::Concrete(_) | H::Eq | H::I31 | H::Struct | H::Array | H::Any => self.gc_test(inst, v, heap),
            H::NoFunc | H::NoExtern | H::NoExn | H::None => false,
            _ => true,
        }
    }

    #[inline(never)]
    fn cold(&mut self, op: Cold, inst: u32, r: &mut [u64], b: usize, x: u32, y: u32) -> Result<(), Trap> {
        let i = &self.instances[inst as usize];
        let mem = |k: u32| i.mems[k as usize] as usize;
        let oob = || Err(Trap::new(TrapKind::MemoryOutOfBounds));
        match op {
            Cold::MemorySize => {
                r[b] = self.memories[mem(x)].byte_len() / crate::limits::PAGE_SIZE;
            }
            Cold::AtomicFence => std::sync::atomic::fence(std::sync::atomic::Ordering::SeqCst),
            Cold::MemoryGrow => {
                let idx = mem(x);
                let m64 = self.memories[idx].memory64;
                let delta = if m64 { r[b] } else { r[b] as u32 as u64 };
                r[b] = match self.grow_mem(idx, delta) {
                    Some(old) => old,
                    None if m64 => u64::MAX,
                    None => u32::MAX as u64,
                };
            }
            Cold::MemoryFill => {
                let m = &mut self.memories[mem(x)];
                let (d, v, n) = (r[b], r[b + 1] as u8, r[b + 2]);
                match d.checked_add(n) {
                    Some(e) if e <= m.byte_len() => match &m.shm {
                        Some(sm) => {
                            sm.fill(d as usize, v, n as usize).ok_or(Trap::new(TrapKind::MemoryOutOfBounds))?;
                        }
                        None => m.data[d as usize..e as usize].fill(v),
                    },
                    _ => return oob(),
                }
            }
            Cold::MemoryCopy => {
                let (d, s, n) = (r[b], r[b + 1], r[b + 2]);
                let (md, ms) = (mem(x), mem(y));
                let dl = self.memories[md].byte_len();
                let sl = self.memories[ms].byte_len();
                if d.checked_add(n).is_none_or(|e| e > dl) || s.checked_add(n).is_none_or(|e| e > sl) {
                    return oob();
                }
                let (shd, shs) = (self.memories[md].shm.clone(), self.memories[ms].shm.clone());
                if shd.is_some() || shs.is_some() {
                    let fail = || Trap::new(TrapKind::MemoryOutOfBounds);
                    match (&shd, &shs) {
                        (Some(a), Some(b)) if std::sync::Arc::ptr_eq(a, b) => a.copy_within(s as usize, d as usize, n as usize).ok_or_else(fail)?,
                        _ => {
                            // Por trozos, para no copiar de golpe una memoria entera.
                            let mut buf = vec![0u8; (n as usize).min(1 << 16)];
                            let step = buf.len().max(1) as u64;
                            let mut done = 0u64;
                            while done < n {
                                let k = step.min(n - done) as usize;
                                self.memories[ms].view().get(s + done, &mut buf[..k])?;
                                self.memories[md].view().put(d + done, &buf[..k])?;
                                done += k as u64;
                            }
                        }
                    }
                } else if md == ms {
                    self.memories[md].data.copy_within(s as usize..(s + n) as usize, d as usize);
                } else {
                    let src = self.memories[ms].data[s as usize..(s + n) as usize].to_vec();
                    self.memories[md].data[d as usize..(d + n) as usize].copy_from_slice(&src);
                }
            }
            Cold::MemoryInit => self.memory_init(inst, y, x, r[b], r[b + 1] as u32 as u64, r[b + 2] as u32 as u64)?,
            Cold::DataDrop => self.instances[inst as usize].data_dropped[x as usize] = true,
            Cold::TableGet | Cold::TableSet | Cold::TableSize | Cold::TableGrow | Cold::TableFill => {
                let t = &mut self.tables[i.tables[x as usize] as usize];
                let idx = |v: u64| if t.table64 { v } else { v as u32 as u64 };
                let tob = Trap::new(TrapKind::TableOutOfBounds);
                match op {
                    Cold::TableGet => {
                        let k = idx(r[b]);
                        r[b] = *usize::try_from(k).ok().and_then(|k| t.elems.get(k)).ok_or(tob)?;
                    }
                    Cold::TableSet => {
                        let k = idx(r[b]);
                        let v = r[b + 1];
                        *usize::try_from(k).ok().and_then(|k| t.elems.get_mut(k)).ok_or(tob)? = v;
                    }
                    Cold::TableSize => r[b] = t.elems.len() as u64,
                    Cold::TableGrow => {
                        let n = idx(r[b + 1]);
                        let (t64, ti) = (t.table64, i.tables[x as usize] as usize);
                        r[b] = match self.grow_tab(ti, n, r[b]) {
                            Some(old) => old,
                            None if t64 => u64::MAX,
                            None => u32::MAX as u64,
                        };
                    }
                    _ => {
                        let (d, v, n) = (idx(r[b]), r[b + 1], idx(r[b + 2]));
                        match d.checked_add(n) {
                            Some(e) if e <= t.elems.len() as u64 => t.elems[d as usize..e as usize].fill(v),
                            _ => return Err(tob),
                        }
                    }
                }
            }
            Cold::TableCopy => {
                let (d, s, n) = (r[b], r[b + 1], r[b + 2]);
                let (td, ts) = (i.tables[x as usize] as usize, i.tables[y as usize] as usize);
                let dl = self.tables[td].elems.len() as u64;
                let sl = self.tables[ts].elems.len() as u64;
                if d.checked_add(n).is_none_or(|e| e > dl) || s.checked_add(n).is_none_or(|e| e > sl) {
                    return Err(Trap::new(TrapKind::TableOutOfBounds));
                }
                if td == ts {
                    self.tables[td].elems.copy_within(s as usize..(s + n) as usize, d as usize);
                } else {
                    let src = self.tables[ts].elems[s as usize..(s + n) as usize].to_vec();
                    self.tables[td].elems[d as usize..(d + n) as usize].copy_from_slice(&src);
                }
            }
            Cold::TableInit => self.table_init(inst, y, x, r[b], r[b + 1] as u32 as u64, r[b + 2] as u32 as u64)?,
            Cold::ElemDrop => self.instances[inst as usize].elems[x as usize] = Vec::new(),
        }
        Ok(())
    }
}

fn continue_frame(f: &mut Frame, pc: usize) {
    f.pc = pc as u32;
}

/// Acceso a memoria general (`MemOp`): escalares de otra memoria o de 64 bits y los de SIMD.
fn mem_op(k: u16, mut data: crate::mem::MemView, ea: u64, r: &mut [u64], v: usize, lane: u8) -> Result<(), Trap> {
    if k < 0x100 {
        let code = k as u8;
        if code <= 0x35 {
            let (n, signed) = match code {
                0x28 | 0x2a => (4, false),
                0x29 | 0x2b => (8, false),
                0x2c => (1, true),
                0x2d => (1, false),
                0x2e => (2, true),
                0x2f => (2, false),
                0x30 => (1, true),
                0x31 => (1, false),
                0x32 => (2, true),
                0x33 => (2, false),
                0x34 => (4, true),
                _ => (4, false),
            };
            let raw = data.get_le(ea, n)?;
            let i64res = matches!(code, 0x29 | 0x2b | 0x30..=0x35);
            let val = if signed {
                let sh = 64 - 8 * n as u32;
                let s = ((raw << sh) as i64) >> sh;
                if i64res { s as u64 } else { s as u32 as u64 }
            } else {
                raw
            };
            r[v] = val;
            return Ok(());
        }
        let n = match code {
            0x36 | 0x38 | 0x3e => 4,
            0x37 | 0x39 => 8,
            0x3a | 0x3c => 1,
            _ => 2,
        };
        let bytes = r[v].to_le_bytes();
        return data.put(ea, &bytes[..n]);
    }
    crate::simd::mem(k - 0x100, data, ea, r, v, lane)
}
