//! Decodificacion de instrucciones: de bytes a [`Op`], con sus inmediatos. La validacion de tipos va
//! aparte (`validate.rs`); aqui solo se rechaza lo que esta mal codificado.

use crate::Error;
use crate::limits;
use crate::numsig::{SAT, SIMD};
use crate::reader::Reader;
use crate::types::{HeapType, RefType, ValType};

/// Tipo de bloque.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BlockType {
    Empty,
    Val(ValType),
    /// Indice de un tipo de funcion.
    Func(u32),
}

/// Argumento de memoria: alineacion (log2), memoria y desplazamiento.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemArg {
    pub align: u32,
    pub mem: u32,
    pub offset: u64,
}

/// Clausula de `try_table`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Catch {
    Tag { tag: u32, label: u32 },
    TagRef { tag: u32, label: u32 },
    All { label: u32 },
    AllRef { label: u32 },
}

/// Instruccion decodificada.
#[derive(Clone, PartialEq, Debug)]
pub enum Op {
    Unreachable,
    Nop,
    Block(BlockType),
    Loop(BlockType),
    If(BlockType),
    Else,
    End,
    // Excepciones (propuesta final y la heredada que aun emiten muchos compiladores).
    TryTable(BlockType, Vec<Catch>),
    Throw(u32),
    ThrowRef,
    Try(BlockType),
    Catch(u32),
    CatchAll,
    Delegate(u32),
    Rethrow(u32),
    Br(u32),
    BrIf(u32),
    BrTable(Vec<u32>, u32),
    Return,
    Call(u32),
    CallIndirect {
        ty: u32,
        table: u32,
    },
    ReturnCall(u32),
    ReturnCallIndirect {
        ty: u32,
        table: u32,
    },
    CallRef(u32),
    ReturnCallRef(u32),
    Drop,
    Select,
    SelectT(ValType),
    LocalGet(u32),
    LocalSet(u32),
    LocalTee(u32),
    GlobalGet(u32),
    GlobalSet(u32),
    TableGet(u32),
    TableSet(u32),
    TableSize(u32),
    TableGrow(u32),
    TableFill(u32),
    TableCopy {
        dst: u32,
        src: u32,
    },
    TableInit {
        elem: u32,
        table: u32,
    },
    ElemDrop(u32),
    /// Carga escalar: el opcode (0x28..=0x35).
    Load(u8, MemArg),
    /// Almacen escalar: el opcode (0x36..=0x3e).
    Store(u8, MemArg),
    MemorySize(u32),
    MemoryGrow(u32),
    MemoryFill(u32),
    MemoryCopy {
        dst: u32,
        src: u32,
    },
    MemoryInit {
        data: u32,
        mem: u32,
    },
    DataDrop(u32),
    I32Const(i32),
    I64Const(i64),
    F32Const(u32),
    F64Const(u64),
    V128Const([u8; 16]),
    /// Numerica o vectorial sin inmediatos (codigos de `numsig`).
    Num(u16),
    RefNull(HeapType),
    RefIsNull,
    RefFunc(u32),
    RefEq,
    RefAsNonNull,
    BrOnNull(u32),
    BrOnNonNull(u32),
    /// Atomica de hilos (prefijo 0xfe): el subopcode (0x00..=0x02 y 0x10..=0x4e).
    Atomic(u8, MemArg),
    AtomicFence,
    // SIMD con inmediatos: el subopcode de 0xfd.
    SimdLoad(u16, MemArg),
    SimdStore(MemArg),
    SimdLoadLane(u16, MemArg, u8),
    SimdStoreLane(u16, MemArg, u8),
    SimdExtract(u16, u8),
    SimdReplace(u16, u8),
    Shuffle([u8; 16]),
    // GC.
    StructNew(u32),
    StructNewDefault(u32),
    StructGet {
        ty: u32,
        field: u32,
        ext: Ext,
    },
    StructSet {
        ty: u32,
        field: u32,
    },
    ArrayNew(u32),
    ArrayNewDefault(u32),
    ArrayNewFixed(u32, u32),
    ArrayNewData(u32, u32),
    ArrayNewElem(u32, u32),
    ArrayGet(u32, Ext),
    ArraySet(u32),
    ArrayLen,
    ArrayFill(u32),
    ArrayCopy {
        dst: u32,
        src: u32,
    },
    ArrayInitData(u32, u32),
    ArrayInitElem(u32, u32),
    RefTest(RefType),
    RefCast(RefType),
    BrOnCast {
        label: u32,
        from: RefType,
        to: RefType,
    },
    BrOnCastFail {
        label: u32,
        from: RefType,
        to: RefType,
    },
    AnyConvertExtern,
    ExternConvertAny,
    RefI31,
    I31Get(Ext),
}

/// Extension de un campo empaquetado al leerlo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ext {
    None,
    Signed,
    Unsigned,
}

fn heap_abstract(b: i64) -> Option<HeapType> {
    Some(match b {
        -0x10 => HeapType::Func,     // 0x70
        -0x11 => HeapType::Extern,   // 0x6f
        -0x12 => HeapType::Any,      // 0x6e
        -0x13 => HeapType::Eq,       // 0x6d
        -0x14 => HeapType::I31,      // 0x6c
        -0x15 => HeapType::Struct,   // 0x6b
        -0x16 => HeapType::Array,    // 0x6a
        -0x17 => HeapType::Exn,      // 0x69
        -0x0f => HeapType::None,     // 0x71
        -0x0e => HeapType::NoExtern, // 0x72
        -0x0d => HeapType::NoFunc,   // 0x73
        -0x0c => HeapType::NoExn,    // 0x74
        _ => return None,
    })
}

/// Tipo de monton (s33: negativo abstracto, no negativo indice de tipo).
pub(crate) fn read_heap_type(r: &mut Reader) -> Result<HeapType, Error> {
    let v = r.s33()?;
    if v >= 0 {
        if v > u32::MAX as i64 {
            return Err(r.malformed("type index too large"));
        }
        return Ok(HeapType::Concrete(v as u32));
    }
    heap_abstract(v).ok_or_else(|| r.malformed("malformed reference type"))
}

fn abbrev_ref(b: u8) -> Option<RefType> {
    let heap = heap_abstract(b as i64 - 0x80)?;
    Some(RefType { nullable: true, heap })
}

/// Tipo de referencia a partir de su primer byte ya leido.
fn ref_type_from(b: u8, r: &mut Reader) -> Result<RefType, Error> {
    match b {
        0x64 => Ok(RefType { nullable: false, heap: read_heap_type(r)? }),
        0x63 => Ok(RefType { nullable: true, heap: read_heap_type(r)? }),
        _ => abbrev_ref(b).ok_or_else(|| r.malformed("malformed reference type")),
    }
}

pub(crate) fn read_ref_type(r: &mut Reader) -> Result<RefType, Error> {
    let b = r.u8()?;
    ref_type_from(b, r)
}

fn val_type_from(b: u8, r: &mut Reader) -> Result<ValType, Error> {
    Ok(match b {
        0x7f => ValType::I32,
        0x7e => ValType::I64,
        0x7d => ValType::F32,
        0x7c => ValType::F64,
        0x7b => ValType::V128,
        _ => ValType::Ref(ref_type_from(b, r).map_err(|_| r.malformed("malformed value type"))?),
    })
}

pub(crate) fn read_val_type(r: &mut Reader) -> Result<ValType, Error> {
    let b = r.u8()?;
    val_type_from(b, r)
}

fn read_block_type(r: &mut Reader) -> Result<BlockType, Error> {
    match r.peek() {
        Some(0x40) => {
            r.u8()?;
            Ok(BlockType::Empty)
        }
        Some(b) if b & 0xc0 == 0x40 => {
            // Un solo byte con el bit de signo: tipo de valor.
            r.u8()?;
            Ok(BlockType::Val(val_type_from(b, r)?))
        }
        _ => {
            let v = r.s33()?;
            if v < 0 {
                return Err(r.malformed("malformed block type"));
            }
            if v > u32::MAX as i64 {
                return Err(r.malformed("type index too large"));
            }
            Ok(BlockType::Func(v as u32))
        }
    }
}

fn read_memarg(r: &mut Reader) -> Result<MemArg, Error> {
    let flags = r.u32()?;
    // El bit 6 indica que sigue el indice de memoria (multi-memory).
    let (align, mem) = if flags & 0x40 != 0 { (flags & !0x40, r.u32()?) } else { (flags, 0) };
    if align >= 64 {
        return Err(r.malformed("malformed memop flags"));
    }
    let offset = r.u64()?;
    Ok(MemArg { align, mem, offset })
}

fn read_catch(r: &mut Reader) -> Result<Catch, Error> {
    Ok(match r.u8()? {
        0 => Catch::Tag { tag: r.u32()?, label: r.u32()? },
        1 => Catch::TagRef { tag: r.u32()?, label: r.u32()? },
        2 => Catch::All { label: r.u32()? },
        3 => Catch::AllRef { label: r.u32()? },
        _ => return Err(r.malformed("malformed catch clause")),
    })
}

/// Lee una instruccion.
pub(crate) fn read_op(r: &mut Reader) -> Result<Op, Error> {
    let b = r.u8()?;
    Ok(match b {
        0x00 => Op::Unreachable,
        0x01 => Op::Nop,
        0x02 => Op::Block(read_block_type(r)?),
        0x03 => Op::Loop(read_block_type(r)?),
        0x04 => Op::If(read_block_type(r)?),
        0x05 => Op::Else,
        0x06 => Op::Try(read_block_type(r)?),
        0x07 => Op::Catch(r.u32()?),
        0x08 => Op::Throw(r.u32()?),
        0x09 => Op::Rethrow(r.u32()?),
        0x0a => Op::ThrowRef,
        0x0b => Op::End,
        0x0c => Op::Br(r.u32()?),
        0x0d => Op::BrIf(r.u32()?),
        0x0e => {
            let n = r.count(1, limits::MAX_BR_TABLE_TARGETS, "too many br_table targets")?;
            let mut t = Vec::with_capacity(n as usize);
            for _ in 0..n {
                t.push(r.u32()?);
            }
            Op::BrTable(t, r.u32()?)
        }
        0x0f => Op::Return,
        0x10 => Op::Call(r.u32()?),
        0x11 => {
            let ty = r.u32()?;
            Op::CallIndirect { ty, table: r.u32()? }
        }
        0x12 => Op::ReturnCall(r.u32()?),
        0x13 => {
            let ty = r.u32()?;
            Op::ReturnCallIndirect { ty, table: r.u32()? }
        }
        0x14 => Op::CallRef(r.u32()?),
        0x15 => Op::ReturnCallRef(r.u32()?),
        0x18 => Op::Delegate(r.u32()?),
        0x19 => Op::CatchAll,
        0x1a => Op::Drop,
        0x1b => Op::Select,
        0x1c => {
            let n = r.u32()?;
            if n != 1 {
                return Err(r.invalid("invalid result arity"));
            }
            Op::SelectT(read_val_type(r)?)
        }
        0x1f => {
            let bt = read_block_type(r)?;
            let n = r.count(2, u32::MAX, "too many catch clauses")?;
            let mut c = Vec::with_capacity(n as usize);
            for _ in 0..n {
                c.push(read_catch(r)?);
            }
            Op::TryTable(bt, c)
        }
        0x20 => Op::LocalGet(r.u32()?),
        0x21 => Op::LocalSet(r.u32()?),
        0x22 => Op::LocalTee(r.u32()?),
        0x23 => Op::GlobalGet(r.u32()?),
        0x24 => Op::GlobalSet(r.u32()?),
        0x25 => Op::TableGet(r.u32()?),
        0x26 => Op::TableSet(r.u32()?),
        0x28..=0x35 => Op::Load(b, read_memarg(r)?),
        0x36..=0x3e => Op::Store(b, read_memarg(r)?),
        0x3f => Op::MemorySize(r.u32()?),
        0x40 => Op::MemoryGrow(r.u32()?),
        0x41 => Op::I32Const(r.s32()?),
        0x42 => Op::I64Const(r.s64()?),
        0x43 => Op::F32Const(r.f32_bits()?),
        0x44 => Op::F64Const(r.f64_bits()?),
        0x45..=0xc4 => Op::Num(b as u16),
        0xd0 => Op::RefNull(read_heap_type(r)?),
        0xd1 => Op::RefIsNull,
        0xd2 => Op::RefFunc(r.u32()?),
        0xd3 => Op::RefEq,
        0xd4 => Op::RefAsNonNull,
        0xd5 => Op::BrOnNull(r.u32()?),
        0xd6 => Op::BrOnNonNull(r.u32()?),
        0xfb => read_gc(r)?,
        0xfc => read_fc(r)?,
        0xfd => read_simd(r)?,
        0xfe => read_atomic(r)?,
        _ => return Err(Error::malformed(r.offset() - 1, "illegal opcode")),
    })
}

/// Clase de una atomica (prefijo 0xfe).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum AtomicKind {
    Notify,
    Wait,
    Load,
    Store,
    /// Lectura-modificacion-escritura: 0 add, 1 sub, 2 and, 3 or, 4 xor, 5 xchg.
    Rmw(u8),
    Cmpxchg,
}

/// Clase, bytes de memoria y tipo del valor de la atomica `sub` (de `Op::Atomic`).
pub(crate) fn atomic_info(sub: u8) -> (AtomicKind, u8, crate::types::ValType) {
    use crate::types::ValType::{I32, I64};
    // Anchos de cada grupo de 7: i32, i64, i32 8, i32 16, i64 8, i64 16, i64 32.
    const W: [(u8, crate::types::ValType); 7] = [(4, I32), (8, I64), (1, I32), (2, I32), (1, I64), (2, I64), (4, I64)];
    match sub {
        0 => (AtomicKind::Notify, 4, I32),
        1 => (AtomicKind::Wait, 4, I32),
        2 => (AtomicKind::Wait, 8, I64),
        0x10..=0x16 => (AtomicKind::Load, W[(sub - 0x10) as usize].0, W[(sub - 0x10) as usize].1),
        0x17..=0x1d => (AtomicKind::Store, W[(sub - 0x17) as usize].0, W[(sub - 0x17) as usize].1),
        _ => {
            let k = sub.saturating_sub(0x1e);
            let (n, t) = W[(k % 7) as usize];
            (if k / 7 >= 6 { AtomicKind::Cmpxchg } else { AtomicKind::Rmw(k / 7) }, n, t)
        }
    }
}

fn read_atomic(r: &mut Reader) -> Result<Op, Error> {
    let n = r.u32()?;
    Ok(match n {
        0..=2 | 0x10..=0x4e => Op::Atomic(n as u8, read_memarg(r)?),
        3 => {
            if r.u8()? != 0 {
                return Err(r.malformed("malformed atomic.fence"));
            }
            Op::AtomicFence
        }
        _ => return Err(r.malformed("illegal opcode")),
    })
}

fn read_fc(r: &mut Reader) -> Result<Op, Error> {
    let n = r.u32()?;
    Ok(match n {
        0..=7 => Op::Num(SAT + n as u16),
        8 => {
            let data = r.u32()?;
            Op::MemoryInit { data, mem: r.u32()? }
        }
        9 => Op::DataDrop(r.u32()?),
        10 => {
            let dst = r.u32()?;
            Op::MemoryCopy { dst, src: r.u32()? }
        }
        11 => Op::MemoryFill(r.u32()?),
        12 => {
            let elem = r.u32()?;
            Op::TableInit { elem, table: r.u32()? }
        }
        13 => Op::ElemDrop(r.u32()?),
        14 => {
            let dst = r.u32()?;
            Op::TableCopy { dst, src: r.u32()? }
        }
        15 => Op::TableGrow(r.u32()?),
        16 => Op::TableSize(r.u32()?),
        17 => Op::TableFill(r.u32()?),
        _ => return Err(r.malformed("illegal opcode")),
    })
}

fn read_simd(r: &mut Reader) -> Result<Op, Error> {
    let n = r.u32()?;
    if n > 0x113 {
        return Err(r.malformed("illegal opcode"));
    }
    let n = n as u16;
    Ok(match n {
        0..=10 | 92 | 93 => Op::SimdLoad(n, read_memarg(r)?),
        11 => Op::SimdStore(read_memarg(r)?),
        12 => Op::V128Const(r.v128()?),
        13 => {
            let l = r.v128()?;
            Op::Shuffle(l)
        }
        21 | 22 | 24 | 25 | 27 | 29 | 31 | 33 => Op::SimdExtract(n, r.u8()?),
        23 | 26 | 28 | 30 | 32 | 34 => Op::SimdReplace(n, r.u8()?),
        84..=87 => {
            let m = read_memarg(r)?;
            Op::SimdLoadLane(n, m, r.u8()?)
        }
        88..=91 => {
            let m = read_memarg(r)?;
            Op::SimdStoreLane(n, m, r.u8()?)
        }
        _ => {
            if crate::numsig::num_sig(SIMD + n).is_none() {
                return Err(r.malformed("illegal opcode"));
            }
            Op::Num(SIMD + n)
        }
    })
}

fn read_cast_flags(r: &mut Reader) -> Result<(bool, bool), Error> {
    let f = r.u8()?;
    if f > 3 {
        return Err(r.malformed("malformed cast flags"));
    }
    Ok((f & 1 != 0, f & 2 != 0))
}

fn read_gc(r: &mut Reader) -> Result<Op, Error> {
    let n = r.u32()?;
    Ok(match n {
        0 => Op::StructNew(r.u32()?),
        1 => Op::StructNewDefault(r.u32()?),
        2..=4 => {
            let ty = r.u32()?;
            let field = r.u32()?;
            let ext = [Ext::None, Ext::Signed, Ext::Unsigned][n as usize - 2];
            Op::StructGet { ty, field, ext }
        }
        5 => {
            let ty = r.u32()?;
            Op::StructSet { ty, field: r.u32()? }
        }
        6 => Op::ArrayNew(r.u32()?),
        7 => Op::ArrayNewDefault(r.u32()?),
        8 => {
            let t = r.u32()?;
            Op::ArrayNewFixed(t, r.u32()?)
        }
        9 => {
            let t = r.u32()?;
            Op::ArrayNewData(t, r.u32()?)
        }
        10 => {
            let t = r.u32()?;
            Op::ArrayNewElem(t, r.u32()?)
        }
        11..=13 => {
            let t = r.u32()?;
            Op::ArrayGet(t, [Ext::None, Ext::Signed, Ext::Unsigned][n as usize - 11])
        }
        14 => Op::ArraySet(r.u32()?),
        15 => Op::ArrayLen,
        16 => Op::ArrayFill(r.u32()?),
        17 => {
            let dst = r.u32()?;
            Op::ArrayCopy { dst, src: r.u32()? }
        }
        18 => {
            let t = r.u32()?;
            Op::ArrayInitData(t, r.u32()?)
        }
        19 => {
            let t = r.u32()?;
            Op::ArrayInitElem(t, r.u32()?)
        }
        20 | 21 => Op::RefTest(RefType { nullable: n == 21, heap: read_heap_type(r)? }),
        22 | 23 => Op::RefCast(RefType { nullable: n == 23, heap: read_heap_type(r)? }),
        24 | 25 => {
            let (n1, n2) = read_cast_flags(r)?;
            let label = r.u32()?;
            let from = RefType { nullable: n1, heap: read_heap_type(r)? };
            let to = RefType { nullable: n2, heap: read_heap_type(r)? };
            if n == 24 { Op::BrOnCast { label, from, to } } else { Op::BrOnCastFail { label, from, to } }
        }
        26 => Op::AnyConvertExtern,
        27 => Op::ExternConvertAny,
        28 => Op::RefI31,
        29 => Op::I31Get(Ext::Signed),
        30 => Op::I31Get(Ext::Unsigned),
        _ => return Err(r.malformed("illegal opcode")),
    })
}
