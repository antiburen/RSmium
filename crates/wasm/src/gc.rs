//! GC de WebAssembly: montón de estructuras y arrays del almacén, `i31` y recolector propio.
//!
//! Codificación de las referencias de las jerarquías `any` y `extern` en una ranura de 64 bits:
//! `0` es null; con el bit 63, un `i31` (sus 31 bits abajo); con el bit 62, un objeto del montón (su
//! índice abajo); sin marca, el asa de un valor del anfitrión más uno. Así `any.convert_extern` y
//! `extern.convert_any` son la identidad y un valor siempre vuelve tal cual.
//!
//! Recolección por marcado y barrido, con lista de trabajo (sin recursión). Raíces: la pila de valores
//! (de forma conservadora: cualquier ranura con la marca de objeto y un índice vivo), las globales, las
//! tablas, los segmentos de elementos, las cargas de las excepciones y las raíces que registre el
//! anfitrión. Los campos de los objetos se recorren con precisión según su tipo.

use crate::ops::Ext;
use crate::store::{Store, Trap, TrapKind};
use crate::types::{CompositeType, FieldType, StorageType, ValType};
use std::collections::HashMap;

pub(crate) const TAG_MASK: u64 = 0xc000_0000_0000_0000;
pub(crate) const TAG_I31: u64 = 0x8000_0000_0000_0000;
pub(crate) const TAG_OBJ: u64 = 0x4000_0000_0000_0000;

/// Tope del montón de GC por almacén.
pub const MAX_GC_HEAP_BYTES: usize = 1 << 30;
/// Coste fijo estimado de un objeto (cabecera y vector).
const OBJ_OVERHEAD: usize = 48;
/// Se recolecta cuando lo reservado desde la última vez pasa de esto o de lo vivo.
const GC_MIN_TRIGGER: usize = 16 << 20;

/// Datos de un array, con el tamaño de su elemento.
#[derive(Debug)]
pub(crate) enum Data {
    I8(Vec<u8>),
    I16(Vec<u16>),
    W32(Vec<u32>),
    W64(Vec<u64>),
    W128(Vec<u128>),
}

impl Data {
    fn len(&self) -> usize {
        match self {
            Data::I8(v) => v.len(),
            Data::I16(v) => v.len(),
            Data::W32(v) => v.len(),
            Data::W64(v) => v.len(),
            Data::W128(v) => v.len(),
        }
    }

    fn elem_bytes(&self) -> usize {
        match self {
            Data::I8(_) => 1,
            Data::I16(_) => 2,
            Data::W32(_) => 4,
            Data::W64(_) => 8,
            Data::W128(_) => 16,
        }
    }

    /// Lee el elemento `i` como (bits bajos, bits altos).
    fn get(&self, i: usize, ext: Ext) -> (u64, u64) {
        match self {
            Data::I8(v) => (if ext == Ext::Signed { v[i] as i8 as i32 as u32 as u64 } else { v[i] as u64 }, 0),
            Data::I16(v) => (if ext == Ext::Signed { v[i] as i16 as i32 as u32 as u64 } else { v[i] as u64 }, 0),
            Data::W32(v) => (v[i] as u64, 0),
            Data::W64(v) => (v[i], 0),
            Data::W128(v) => (v[i] as u64, (v[i] >> 64) as u64),
        }
    }

    fn set(&mut self, i: usize, lo: u64, hi: u64) {
        match self {
            Data::I8(v) => v[i] = lo as u8,
            Data::I16(v) => v[i] = lo as u16,
            Data::W32(v) => v[i] = lo as u32,
            Data::W64(v) => v[i] = lo,
            Data::W128(v) => v[i] = lo as u128 | ((hi as u128) << 64),
        }
    }

    fn fill(&mut self, d: usize, n: usize, lo: u64, hi: u64) {
        match self {
            Data::I8(v) => v[d..d + n].fill(lo as u8),
            Data::I16(v) => v[d..d + n].fill(lo as u16),
            Data::W32(v) => v[d..d + n].fill(lo as u32),
            Data::W64(v) => v[d..d + n].fill(lo),
            Data::W128(v) => v[d..d + n].fill(lo as u128 | ((hi as u128) << 64)),
        }
    }

    /// Lee `n` elementos desde bytes en little endian (`array.new_data`, `array.init_data`).
    fn load_bytes(&mut self, d: usize, bytes: &[u8]) {
        let w = self.elem_bytes();
        for (k, c) in bytes.chunks_exact(w).enumerate() {
            let mut a = [0u8; 16];
            a[..w].copy_from_slice(c);
            let x = u128::from_le_bytes(a);
            self.set(d + k, x as u64, (x >> 64) as u64);
        }
    }

    fn new(storage: StorageType, n: usize) -> Data {
        match storage {
            StorageType::I8 => Data::I8(vec![0; n]),
            StorageType::I16 => Data::I16(vec![0; n]),
            StorageType::Val(ValType::I32 | ValType::F32) => Data::W32(vec![0; n]),
            StorageType::Val(ValType::V128) => Data::W128(vec![0; n]),
            StorageType::Val(_) => Data::W64(vec![0; n]),
        }
    }
}

#[derive(Debug)]
pub(crate) enum ObjKind {
    /// Campos en ranuras (dos para un v128); los empaquetados, truncados.
    Struct(Vec<u64>),
    Array(Data),
}

#[derive(Debug)]
pub(crate) struct Obj {
    /// Identidad canónica de su tipo.
    pub ty: u32,
    pub kind: ObjKind,
    bytes: usize,
    mark: bool,
}

/// Montón de GC del almacén.
#[derive(Debug, Default)]
pub(crate) struct Heap {
    objs: Vec<Option<Obj>>,
    free: Vec<u32>,
    bytes: usize,
    since_gc: usize,
    /// Raíces del anfitrión (valor codificado -> cuenta).
    roots: HashMap<u64, u32>,
    /// Objetos que el anfitrión envuelve: el recolector de la ejecución no los toca, pero no son raíz
    /// para [`Store::sweep`].
    held: std::collections::HashSet<u64>,
}

fn slots_of(s: StorageType) -> usize {
    if s == StorageType::Val(ValType::V128) { 2 } else { 1 }
}

/// Trunca un valor al campo empaquetado.
fn pack(s: StorageType, v: u64) -> u64 {
    match s {
        StorageType::I8 => v & 0xff,
        StorageType::I16 => v & 0xffff,
        _ => v,
    }
}

fn unpack(s: StorageType, v: u64, ext: Ext) -> u64 {
    match (s, ext) {
        (StorageType::I8, Ext::Signed) => v as u8 as i8 as i32 as u32 as u64,
        (StorageType::I16, Ext::Signed) => v as u16 as i16 as i32 as u32 as u64,
        _ => v,
    }
}

/// Operaciones de GC del intérprete (operandos desde una base, como `Cold`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum GcOp {
    StructNew,
    StructNewDefault,
    StructGet(Ext),
    StructSet,
    ArrayNew,
    ArrayNewDefault,
    ArrayNewFixed,
    ArrayNewData,
    ArrayNewElem,
    ArrayGet(Ext),
    ArraySet,
    ArrayLen,
    ArrayFill,
    ArrayCopy,
    ArrayInitData,
    ArrayInitElem,
    RefI31,
    I31Get(Ext),
}

fn trap(k: TrapKind) -> Trap {
    Trap::new(k)
}

impl Store {
    pub(crate) fn obj(&self, v: u64) -> Option<&Obj> {
        if v & TAG_MASK != TAG_OBJ {
            return None;
        }
        self.heap.objs.get((v & !TAG_MASK) as usize)?.as_ref()
    }

    fn obj_mut(&mut self, v: u64) -> Option<&mut Obj> {
        if v & TAG_MASK != TAG_OBJ {
            return None;
        }
        self.heap.objs.get_mut((v & !TAG_MASK) as usize)?.as_mut()
    }

    fn fields(&self, canon: u32) -> &[FieldType] {
        match self.registry.types.get(canon as usize).map(|t| &t.composite) {
            Some(CompositeType::Struct(f)) => f,
            _ => &[],
        }
    }

    fn array_field(&self, canon: u32) -> FieldType {
        match self.registry.types.get(canon as usize).map(|t| &t.composite) {
            Some(CompositeType::Array(f)) => *f,
            _ => FieldType { storage: StorageType::I8, mutable: false },
        }
    }

    /// Bytes del montón de GC (cobrados al presupuesto del almacen).
    pub(crate) fn heap_bytes(&self) -> usize {
        self.heap.bytes
    }

    /// Cobra `bytes` del montón (y del presupuesto del proceso) antes de reservar nada; recolecta antes
    /// si toca o si no cabe (`stack` son raíces conservadoras).
    pub(crate) fn gc_reserve(&mut self, bytes: usize, stack: Option<&[u64]>) -> Result<(), Trap> {
        if let Some(stack) = stack
            && self.heap.since_gc > GC_MIN_TRIGGER.max(self.heap.bytes / 2)
        {
            self.gc_collect(stack);
        }
        let fits = |s: &Store| s.heap.bytes + bytes <= MAX_GC_HEAP_BYTES;
        if !(fits(self) && self.charge(bytes as u64)) {
            let Some(stack) = stack else { return Err(trap(TrapKind::OutOfMemory)) };
            self.gc_collect(stack);
            if !(fits(self) && self.charge(bytes as u64)) {
                return Err(trap(TrapKind::OutOfMemory));
            }
        }
        self.heap.bytes += bytes;
        self.heap.since_gc += bytes;
        Ok(())
    }

    /// Reserva un objeto; recolecta antes si toca (`stack` son raíces conservadoras).
    pub(crate) fn gc_alloc(&mut self, obj_ty: u32, kind: ObjKind, stack: Option<&[u64]>) -> Result<u64, Trap> {
        let bytes = OBJ_OVERHEAD
            + match &kind {
                ObjKind::Struct(f) => f.len() * 8,
                ObjKind::Array(d) => d.len() * d.elem_bytes(),
            };
        self.gc_reserve(bytes, stack)?;
        Ok(self.gc_insert(obj_ty, kind, bytes))
    }

    /// Anade un objeto ya cobrado.
    fn gc_insert(&mut self, obj_ty: u32, kind: ObjKind, bytes: usize) -> u64 {
        let o = Obj { ty: obj_ty, kind, bytes, mark: false };
        let idx = match self.heap.free.pop() {
            Some(i) => {
                self.heap.objs[i as usize] = Some(o);
                i
            }
            None => {
                self.heap.objs.push(Some(o));
                self.heap.objs.len() as u32 - 1
            }
        };
        TAG_OBJ | idx as u64
    }

    /// Comprueba que un array de `n` elementos de `w` bytes cabe antes de reservar sus datos.
    fn check_array_size(&self, n: u64, w: usize) -> Result<usize, Trap> {
        let bytes = n.checked_mul(w as u64).ok_or(trap(TrapKind::OutOfMemory))?;
        if bytes > MAX_GC_HEAP_BYTES as u64 {
            return Err(trap(TrapKind::OutOfMemory));
        }
        Ok(n as usize)
    }

    /// Marca y barre. Las ranuras de `stack` cuentan si parecen un objeto vivo.
    pub(crate) fn gc_collect(&mut self, stack: &[u64]) {
        let mut work: Vec<u32> = Vec::new();
        let consider = |v: u64, heap: &mut Heap, work: &mut Vec<u32>| {
            if v & TAG_MASK == TAG_OBJ {
                let i = (v & !TAG_MASK) as usize;
                if let Some(Some(o)) = heap.objs.get_mut(i)
                    && !o.mark
                {
                    o.mark = true;
                    work.push(i as u32);
                }
            }
        };
        for &v in stack {
            consider(v, &mut self.heap, &mut work);
        }
        for g in &self.globals {
            consider(g.lo, &mut self.heap, &mut work);
        }
        for t in &self.tables {
            for &v in &t.elems {
                consider(v, &mut self.heap, &mut work);
            }
        }
        for inst in &self.instances {
            for seg in &inst.elems {
                for &v in seg {
                    consider(v, &mut self.heap, &mut work);
                }
            }
        }
        for e in &self.exns {
            for &v in &e.vals {
                consider(v, &mut self.heap, &mut work);
            }
        }
        let roots: Vec<u64> = self.heap.roots.keys().chain(&self.heap.held).copied().collect();
        for v in roots {
            consider(v, &mut self.heap, &mut work);
        }
        // Campos de los objetos marcados, con precisión según su tipo.
        while let Some(i) = work.pop() {
            let mut children = Vec::new();
            self.gc_children(TAG_OBJ | i as u64, |_, c| children.push(c));
            for c in children {
                consider(c, &mut self.heap, &mut work);
            }
        }
        let mut freed = 0usize;
        for (i, slot) in self.heap.objs.iter_mut().enumerate() {
            match slot {
                Some(o) if o.mark => o.mark = false,
                Some(o) => {
                    freed += o.bytes;
                    *slot = None;
                    self.heap.free.push(i as u32);
                }
                None => {}
            }
        }
        self.heap.bytes -= freed;
        self.release(freed as u64);
        self.heap.since_gc = 0;
    }

    /// Las referencias que guarda el objeto `v`, cada una con su tipo.
    pub(crate) fn gc_children(&self, v: u64, mut each: impl FnMut(crate::types::RefType, u64)) {
        let Some(o) = self.obj(v) else { return };
        match &o.kind {
            ObjKind::Struct(slots) => {
                let mut k = 0;
                for f in self.fields(o.ty) {
                    if let StorageType::Val(ValType::Ref(r)) = f.storage {
                        each(r, slots[k]);
                    }
                    k += slots_of(f.storage);
                }
            }
            ObjKind::Array(Data::W64(d)) => {
                if let StorageType::Val(ValType::Ref(r)) = self.array_field(o.ty).storage {
                    d.iter().for_each(|&c| each(r, c));
                }
            }
            ObjKind::Array(_) => {}
        }
    }

    pub(crate) fn gc_host_roots(&self) -> impl Iterator<Item = u64> + '_ {
        self.heap.roots.keys().copied()
    }

    /// Suelta los objetos que `live` no nombra (lo usa [`Store::sweep`], con el marcado completo).
    pub(crate) fn gc_drop_unless(&mut self, live: impl Fn(u64) -> bool) {
        let mut freed = 0usize;
        for (i, slot) in self.heap.objs.iter_mut().enumerate() {
            let v = TAG_OBJ | i as u64;
            if let Some(o) = slot
                && !live(v)
            {
                freed += o.bytes;
                *slot = None;
                self.heap.free.push(i as u32);
                self.heap.held.remove(&v);
            }
        }
        self.heap.bytes -= freed;
        self.release(freed as u64);
    }

    /// El anfitrion envuelve el objeto `v`: vive mientras lo diga (ver [`Store::sweep`]).
    pub fn gc_hold(&mut self, v: u64) {
        self.heap.held.insert(v);
    }

    pub fn gc_unhold(&mut self, v: u64) {
        self.heap.held.remove(&v);
    }

    /// Protege un valor (de [`crate::Val::AnyRef`]) frente al recolector hasta [`Store::gc_unroot`].
    pub fn gc_root(&mut self, v: u64) {
        *self.heap.roots.entry(v).or_insert(0) += 1;
    }

    pub fn gc_unroot(&mut self, v: u64) {
        if let Some(c) = self.heap.roots.get_mut(&v) {
            *c -= 1;
            if *c == 0 {
                self.heap.roots.remove(&v);
            }
        }
    }

    /// Objetos vivos y bytes estimados del montón de GC.
    pub fn gc_stats(&self) -> (usize, usize) {
        (self.heap.objs.iter().filter(|o| o.is_some()).count(), self.heap.bytes)
    }

    /// Recolecta ya. Fuera de la ejecucion no hay pila viva; desde una funcion del anfitrion, la de las
    /// activaciones en curso (hasta `sp`).
    pub fn gc_collect_now(&mut self) {
        let stack = std::mem::take(&mut self.stack);
        let live = self.sp.min(stack.len());
        self.gc_collect(&stack[..live]);
        self.stack = stack;
    }

    /// Clase de una referencia de las jerarquías `any`/`extern` (para el anfitrión y las pruebas).
    pub fn ref_kind(&self, v: u64) -> RefKind {
        if v == 0 {
            return RefKind::Null;
        }
        match v & TAG_MASK {
            TAG_I31 => RefKind::I31(((v as u32) << 1) as i32 >> 1),
            TAG_OBJ => match self.obj(v).map(|o| &o.kind) {
                Some(ObjKind::Struct(_)) => RefKind::Struct,
                Some(ObjKind::Array(_)) => RefKind::Array,
                None => RefKind::Null,
            },
            _ => RefKind::Host((v - 1) as u32),
        }
    }

    /// `ref.test` en la jerarquía `any` para un tipo de montón.
    pub(crate) fn gc_test(&self, inst: usize, v: u64, heap: crate::types::HeapType) -> bool {
        use crate::types::HeapType as H;
        let tag = v & TAG_MASK;
        let obj = self.obj(v);
        match heap {
            H::Any => true,
            H::Eq => tag == TAG_I31 || obj.is_some(),
            H::I31 => tag == TAG_I31,
            H::Struct => matches!(obj.map(|o| &o.kind), Some(ObjKind::Struct(_))),
            H::Array => matches!(obj.map(|o| &o.kind), Some(ObjKind::Array(_))),
            H::Concrete(t) => {
                let want = self.instances[inst].types[t as usize];
                obj.is_some_and(|o| o.ty == want || crate::types::concrete_subtype(&self.registry.types, o.ty, want))
            }
            _ => false,
        }
    }

    /// Ejecuta una operación de GC con operandos en `stack[b..]` (posiciones absolutas).
    pub(crate) fn gc_exec(&mut self, op: GcOp, inst: u32, stack: &mut [u64], b: usize, x: u32, y: u32) -> Result<(), Trap> {
        let canon = |s: &Store, t: u32| s.instances[inst as usize].types.get(t as usize).copied().unwrap_or(0);
        let null_struct = || trap(TrapKind::NullStruct);
        let null_array = || trap(TrapKind::NullArray);
        let aoob = || trap(TrapKind::ArrayOutOfBounds);
        match op {
            GcOp::StructNew | GcOp::StructNewDefault => {
                let ty = canon(self, x);
                let fields = self.fields(ty).to_vec();
                let mut slots = Vec::with_capacity(fields.len());
                let mut k = b;
                for f in &fields {
                    let w = slots_of(f.storage);
                    if op == GcOp::StructNew {
                        slots.push(pack(f.storage, stack[k]));
                        if w == 2 {
                            slots.push(stack[k + 1]);
                        }
                    } else {
                        slots.extend(std::iter::repeat_n(0, w));
                    }
                    k += w;
                }
                let r = self.gc_alloc(ty, ObjKind::Struct(slots), Some(stack))?;
                stack[b] = r;
            }
            GcOp::StructGet(ext) => {
                let ty = canon(self, x);
                let fields = self.fields(ty);
                let f = fields[y as usize];
                let off: usize = fields[..y as usize].iter().map(|f| slots_of(f.storage)).sum();
                let Some(ObjKind::Struct(s)) = self.obj(stack[b]).map(|o| &o.kind) else { return Err(null_struct()) };
                stack[b] = unpack(f.storage, s[off], ext);
                if slots_of(f.storage) == 2 {
                    stack[b + 1] = s[off + 1];
                }
            }
            GcOp::StructSet => {
                let ty = canon(self, x);
                let fields = self.fields(ty);
                let f = fields[y as usize];
                let off: usize = fields[..y as usize].iter().map(|f| slots_of(f.storage)).sum();
                let (lo, hi) = (pack(f.storage, stack[b + 1]), stack.get(b + 2).copied().unwrap_or(0));
                let Some(Obj { kind: ObjKind::Struct(s), .. }) = self.obj_mut(stack[b]) else { return Err(null_struct()) };
                s[off] = lo;
                if slots_of(f.storage) == 2 {
                    s[off + 1] = hi;
                }
            }
            GcOp::ArrayNew | GcOp::ArrayNewDefault | GcOp::ArrayNewFixed => {
                let ty = canon(self, x);
                let f = self.array_field(ty);
                let w = slots_of(f.storage);
                let data = match op {
                    GcOp::ArrayNew => {
                        let n = self.check_array_size(stack[b + w] as u32 as u64, Data::new(f.storage, 0).elem_bytes())?;
                        let mut d = Data::new(f.storage, n);
                        d.fill(0, n, pack(f.storage, stack[b]), if w == 2 { stack[b + 1] } else { 0 });
                        d
                    }
                    GcOp::ArrayNewDefault => {
                        let n = self.check_array_size(stack[b] as u32 as u64, Data::new(f.storage, 0).elem_bytes())?;
                        Data::new(f.storage, n)
                    }
                    _ => {
                        let n = y as usize;
                        let mut d = Data::new(f.storage, n);
                        for i in 0..n {
                            let k = b + i * w;
                            d.set(i, pack(f.storage, stack[k]), if w == 2 { stack[k + 1] } else { 0 });
                        }
                        d
                    }
                };
                let r = self.gc_alloc(ty, ObjKind::Array(data), Some(stack))?;
                stack[b] = r;
            }
            GcOp::ArrayNewData | GcOp::ArrayNewElem => {
                let ty = canon(self, x);
                let f = self.array_field(ty);
                let (s, n) = (stack[b] as u32 as u64, stack[b + 1] as u32 as u64);
                let mut d = Data::new(f.storage, 0);
                let w = d.elem_bytes() as u64;
                // Primero los limites del segmento (que tambien acotan el tamano), despues la reserva.
                if op == GcOp::ArrayNewData {
                    let bytes = self.data_segment(inst, y);
                    let end = n.checked_mul(w).and_then(|l| s.checked_add(l)).filter(|e| *e <= bytes.len() as u64).ok_or(trap(TrapKind::MemoryOutOfBounds))?;
                    let src = bytes[s as usize..end as usize].to_vec();
                    let n = self.check_array_size(n, w as usize)?;
                    d = Data::new(f.storage, n);
                    d.load_bytes(0, &src);
                } else {
                    let seg = &self.instances[inst as usize].elems[y as usize];
                    let end = s.checked_add(n).filter(|e| *e <= seg.len() as u64).ok_or(trap(TrapKind::TableOutOfBounds))?;
                    d = Data::W64(seg[s as usize..end as usize].to_vec());
                }
                let r = self.gc_alloc(ty, ObjKind::Array(d), Some(stack))?;
                stack[b] = r;
            }
            GcOp::ArrayGet(ext) => {
                let i = stack[b + 1] as u32 as usize;
                let Some(ObjKind::Array(d)) = self.obj(stack[b]).map(|o| &o.kind) else { return Err(null_array()) };
                if i >= d.len() {
                    return Err(aoob());
                }
                let (lo, hi) = d.get(i, ext);
                stack[b] = lo;
                if matches!(d, Data::W128(_)) {
                    stack[b + 1] = hi;
                }
            }
            GcOp::ArraySet => {
                let i = stack[b + 1] as u32 as usize;
                let (lo, hi) = (stack[b + 2], stack.get(b + 3).copied().unwrap_or(0));
                let Some(Obj { kind: ObjKind::Array(d), .. }) = self.obj_mut(stack[b]) else { return Err(null_array()) };
                if i >= d.len() {
                    return Err(aoob());
                }
                d.set(i, lo, hi);
            }
            GcOp::ArrayLen => {
                let Some(ObjKind::Array(d)) = self.obj(stack[b]).map(|o| &o.kind) else { return Err(null_array()) };
                stack[b] = d.len() as u64;
            }
            GcOp::ArrayFill => {
                let ty = canon(self, x);
                let w = slots_of(self.array_field(ty).storage);
                let d0 = stack[b + 1] as u32 as usize;
                let (lo, hi) = (stack[b + 2], if w == 2 { stack[b + 3] } else { 0 });
                let n = stack[b + 2 + w] as u32 as usize;
                let Some(Obj { kind: ObjKind::Array(d), .. }) = self.obj_mut(stack[b]) else { return Err(null_array()) };
                if d0.checked_add(n).is_none_or(|e| e > d.len()) {
                    return Err(aoob());
                }
                d.fill(d0, n, lo, hi);
            }
            GcOp::ArrayCopy => {
                let (dst, d0, src, s0, n) = (stack[b], stack[b + 1] as u32 as usize, stack[b + 2], stack[b + 3] as u32 as usize, stack[b + 4] as u32 as usize);
                let dl = match self.obj(dst).map(|o| &o.kind) {
                    Some(ObjKind::Array(d)) => d.len(),
                    _ => return Err(null_array()),
                };
                let sl = match self.obj(src).map(|o| &o.kind) {
                    Some(ObjKind::Array(d)) => d.len(),
                    _ => return Err(null_array()),
                };
                if d0.checked_add(n).is_none_or(|e| e > dl) || s0.checked_add(n).is_none_or(|e| e > sl) {
                    return Err(aoob());
                }
                // Copia por un temporal: vale tambien si es el mismo array y las zonas se solapan.
                let tmp: Vec<(u64, u64)> = match self.obj(src).map(|o| &o.kind) {
                    Some(ObjKind::Array(d)) => (0..n).map(|k| d.get(s0 + k, Ext::Unsigned)).collect(),
                    _ => return Err(null_array()),
                };
                if let Some(Obj { kind: ObjKind::Array(d), .. }) = self.obj_mut(dst) {
                    for (k, (lo, hi)) in tmp.into_iter().enumerate() {
                        d.set(d0 + k, lo, hi);
                    }
                }
            }
            GcOp::ArrayInitData | GcOp::ArrayInitElem => {
                let (arr, d0, s, n) = (stack[b], stack[b + 1] as u32 as usize, stack[b + 2] as u32 as u64, stack[b + 3] as u32 as usize);
                let (len, w) = match self.obj(arr).map(|o| &o.kind) {
                    Some(ObjKind::Array(d)) => (d.len(), d.elem_bytes() as u64),
                    _ => return Err(null_array()),
                };
                if d0.checked_add(n).is_none_or(|e| e > len) {
                    return Err(aoob());
                }
                if op == GcOp::ArrayInitData {
                    let bytes = self.data_segment(inst, y);
                    let end = s.checked_add(n as u64 * w).filter(|e| *e <= bytes.len() as u64).ok_or(trap(TrapKind::MemoryOutOfBounds))?;
                    let src = bytes[s as usize..end as usize].to_vec();
                    if let Some(Obj { kind: ObjKind::Array(d), .. }) = self.obj_mut(arr) {
                        d.load_bytes(d0, &src);
                    }
                } else {
                    let seg = &self.instances[inst as usize].elems[y as usize];
                    let end = s.checked_add(n as u64).filter(|e| *e <= seg.len() as u64).ok_or(trap(TrapKind::TableOutOfBounds))?;
                    let src = seg[s as usize..end as usize].to_vec();
                    if let Some(Obj { kind: ObjKind::Array(d), .. }) = self.obj_mut(arr) {
                        for (k, v) in src.into_iter().enumerate() {
                            d.set(d0 + k, v, 0);
                        }
                    }
                }
            }
            GcOp::RefI31 => stack[b] = TAG_I31 | (stack[b] & 0x7fff_ffff),
            GcOp::I31Get(ext) => {
                let v = stack[b];
                if v == 0 {
                    return Err(trap(TrapKind::NullI31));
                }
                let x = (v & 0x7fff_ffff) as u32;
                stack[b] = if ext == Ext::Signed { (((x << 1) as i32) >> 1) as u32 as u64 } else { x as u64 };
            }
        }
        Ok(())
    }

    /// Bytes de un segmento de datos (vacío si se descartó).
    fn data_segment(&self, inst: u32, d: u32) -> &[u8] {
        let i = &self.instances[inst as usize];
        if i.data_dropped[d as usize] {
            return &[];
        }
        &i.module.module.bytes[i.module.module.datas[d as usize].range.clone()]
    }

    /// Objetos de las expresiones constantes (instanciación: sin recolectar, nada está aún en raíces).
    pub(crate) fn const_struct(&mut self, ty: u32, vals: &[(u64, u64)], default: bool) -> Result<u64, Trap> {
        let fields = self.fields(ty).to_vec();
        let mut slots = Vec::new();
        for (k, f) in fields.iter().enumerate() {
            let (lo, hi) = if default { (0, 0) } else { vals.get(k).copied().unwrap_or_default() };
            slots.push(pack(f.storage, lo));
            if slots_of(f.storage) == 2 {
                slots.push(hi);
            }
        }
        self.gc_alloc(ty, ObjKind::Struct(slots), None)
    }

    pub(crate) fn const_array(&mut self, ty: u32, vals: &[(u64, u64)]) -> Result<u64, Trap> {
        let f = self.array_field(ty);
        let mut d = Data::new(f.storage, vals.len());
        for (i, (lo, hi)) in vals.iter().enumerate() {
            d.set(i, pack(f.storage, *lo), *hi);
        }
        self.gc_alloc(ty, ObjKind::Array(d), None)
    }

    pub(crate) fn const_array_fill(&mut self, ty: u32, n: u64, v: Option<(u64, u64)>) -> Result<u64, Trap> {
        let f = self.array_field(ty);
        let n = self.check_array_size(n, Data::new(f.storage, 0).elem_bytes())?;
        let mut d = Data::new(f.storage, n);
        if let Some((lo, hi)) = v {
            d.fill(0, n, pack(f.storage, lo), hi);
        }
        self.gc_alloc(ty, ObjKind::Array(d), None)
    }
}

/// Referencia `i31` con el valor `n` (sus 31 bits bajos).
pub fn i31_ref(n: i32) -> crate::Val {
    crate::Val::AnyRef(TAG_I31 | (n as u32 as u64 & 0x7fff_ffff))
}

impl Store {
    /// Si un valor de referencia es del tipo `t` (canonico, de [`Store::func_type`] o de una global, tabla
    /// o etiqueta del almacen). Los numericos solo encajan con su tipo.
    pub fn val_matches(&self, v: &crate::Val, t: ValType) -> bool {
        use crate::Val;
        use crate::types::{HeapType as H, Hierarchy, hierarchy};
        let ValType::Ref(rt) = t else {
            return matches!(
                (v, t),
                (Val::I32(_), ValType::I32)
                    | (Val::I64(_), ValType::I64)
                    | (Val::F32(_), ValType::F32)
                    | (Val::F64(_), ValType::F64)
                    | (Val::V128(_), ValType::V128)
            );
        };
        let h = hierarchy(&self.registry.types, rt.heap);
        match (v, h) {
            (Val::FuncRef(None), Hierarchy::Func) | (Val::ExternRef(None), Hierarchy::Extern | Hierarchy::Any) | (Val::ExnRef(None), Hierarchy::Exn) => {
                rt.nullable
            }
            (Val::AnyRef(0), Hierarchy::Extern | Hierarchy::Any) => rt.nullable,
            (Val::FuncRef(Some(f)), Hierarchy::Func) => match rt.heap {
                H::Func => true,
                H::Concrete(c) => {
                    self.funcs.get(*f as usize).is_some_and(|fi| fi.ty() == c || crate::types::concrete_subtype(&self.registry.types, fi.ty(), c))
                }
                _ => false,
            },
            (Val::ExternRef(Some(_)), Hierarchy::Extern) => rt.heap == H::Extern,
            (Val::ExternRef(Some(_)), Hierarchy::Any) => rt.heap == H::Any,
            (Val::AnyRef(_), Hierarchy::Extern) => rt.heap == H::Extern,
            (Val::AnyRef(raw), Hierarchy::Any) => match rt.heap {
                H::Any => true,
                H::Eq => raw & TAG_MASK == TAG_I31 || self.obj(*raw).is_some(),
                H::I31 => raw & TAG_MASK == TAG_I31,
                H::Struct => matches!(self.obj(*raw).map(|o| &o.kind), Some(ObjKind::Struct(_))),
                H::Array => matches!(self.obj(*raw).map(|o| &o.kind), Some(ObjKind::Array(_))),
                H::Concrete(c) => self.obj(*raw).is_some_and(|o| o.ty == c || crate::types::concrete_subtype(&self.registry.types, o.ty, c)),
                _ => false,
            },
            (Val::ExnRef(Some(_)), Hierarchy::Exn) => rt.heap == H::Exn,
            _ => false,
        }
    }

    /// Jerarquia de un tipo de monton canonico.
    pub fn heap_hierarchy(&self, h: crate::types::HeapType) -> crate::types::Hierarchy {
        crate::types::hierarchy(&self.registry.types, h)
    }

    /// Tipo de una global (canonico).
    pub fn global_val_type(&self, g: u32) -> Option<ValType> {
        self.globals.get(g as usize).map(|g| g.ty.val)
    }

    /// Tipo de los elementos de una tabla (canonico).
    pub fn table_elem_type(&self, t: u32) -> Option<crate::types::RefType> {
        self.tables.get(t as usize).map(|t| t.elem)
    }

    /// Parametros de una etiqueta.
    pub fn tag_params(&self, t: u32) -> Option<Vec<ValType>> {
        let ty = *self.tags.get(t as usize)?;
        Some(self.registry.func(ty).params.clone())
    }

    /// Etiqueta de una excepcion.
    pub fn exception_tag(&self, e: u32) -> Option<u32> {
        self.exns.get(e as usize).map(|x| x.tag)
    }

    /// Paginas actuales y maximo de una memoria (y si es de 64 bits).
    pub fn memory_info(&self, m: u32) -> Option<(u64, Option<u64>, bool)> {
        let mi = self.memories.get(m as usize)?;
        Some((mi.size() / crate::limits::PAGE_SIZE, if mi.declared { Some(mi.max_pages) } else { None }, mi.memory64))
    }
}

/// Clase de una referencia `any`/`extern`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RefKind {
    Null,
    I31(i32),
    Struct,
    Array,
    /// Asa de un valor del anfitrión.
    Host(u32),
}
