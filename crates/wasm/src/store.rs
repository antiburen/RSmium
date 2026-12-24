//! Almacen de ejecucion: funciones, tablas, memorias, globales, etiquetas, excepciones e instancias,
//! todo en arenas con indices `u32`. Instanciacion con comprobacion de tipos de las importaciones.

use crate::compile::{Code, compile_func};
use crate::limits;
use crate::module::{ConstOp, DataMode, ElemItems, ElemMode, ExternKind, ImportDesc, Module};
use crate::reach::{Node, Slots, place};
use crate::types::{self, CompositeType, FieldType, FuncType, GlobalType, HeapType, Limits, RefType, StorageType, SubType, ValType};
use crate::{Error, decode};
use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;

/// Modulo validado y traducido; se puede instanciar muchas veces.
#[derive(Debug, Default)]
pub struct CompiledModule {
    pub module: Module,
    pub(crate) code: Vec<Code>,
    shared_memory: bool,
}

impl CompiledModule {
    /// Si declara o importa una memoria compartida: el navegador solo lo acepta con
    /// `crossOriginIsolated`. Las atomicas sobre una memoria propia no la necesitan.
    pub fn uses_shared_memory(&self) -> bool {
        self.shared_memory
    }

    /// Bytes que ocupa aproximadamente (el binario, los tipos y el codigo traducido).
    pub fn memory_estimate(&self) -> usize {
        let code: usize = self
            .code
            .iter()
            .map(|c| c.ins.len() * std::mem::size_of::<crate::ins::Ins>() + c.side.len() * 24 + c.handlers.len() * 32 + c.consts.len() * 16 + 128)
            .sum();
        self.module.bytes.len() + self.module.types.len() * 96 + self.module.funcs.len() * 8 + code
    }
}

/// Decodifica, valida y traduce un modulo.
pub fn compile(bytes: &[u8]) -> Result<Arc<CompiledModule>, Error> {
    let module = decode(bytes)?;
    let mut code = Vec::with_capacity(module.code.len());
    for (i, body) in module.code.iter().enumerate() {
        let f = module.num_imported_funcs + i as u32;
        code.push(compile_func(&module, f, body)?);
    }
    let shared_memory = module.memories.iter().any(|m| m.shared);
    Ok(Arc::new(CompiledModule { module, code, shared_memory }))
}

/// Valor de WebAssembly. Las referencias llevan el indice en el almacen (o el asa del anfitrion).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Val {
    I32(i32),
    I64(i64),
    /// Bits del flotante.
    F32(u32),
    F64(u64),
    V128(u128),
    FuncRef(Option<u32>),
    /// Asa del anfitrion.
    ExternRef(Option<u32>),
    ExnRef(Option<u32>),
    /// Referencia de las jerarquias `any`/`extern` que no es un valor del anfitrion (`i31` u objeto de GC),
    /// codificada (ver [`Store::ref_kind`]). Un objeto se protege con [`Store::gc_root`].
    AnyRef(u64),
}

/// Algo exportable o importable, por su indice en el almacen.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Extern {
    Func(u32),
    Table(u32),
    Memory(u32),
    Global(u32),
    Tag(u32),
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum TrapKind {
    Unreachable,
    DivByZero,
    IntOverflow,
    InvalidConversion,
    MemoryOutOfBounds,
    TableOutOfBounds,
    UndefinedElement,
    UninitializedElement,
    IndirectCallTypeMismatch,
    NullFunction,
    NullReference,
    NullStruct,
    NullArray,
    NullI31,
    ArrayOutOfBounds,
    OutOfMemory,
    CastFailure,
    StackExhausted,
    /// Excepcion de WebAssembly sin atrapar (indice en el almacen).
    Exception(u32),
    /// Interrumpida por el anfitrion (presupuesto o peticion externa).
    Interrupted,
    /// Error del anfitrion (por ejemplo, una excepcion de JS).
    Host(String),
    /// Atomica en una direccion sin su alineacion natural.
    UnalignedAtomic,
    /// `memory.atomic.wait` en una memoria no compartida.
    ExpectedSharedMemory,
    /// `memory.atomic.wait` en un hilo que no puede bloquearse (el principal de una pagina).
    WaitNotAllowed,
    /// Instrucciones aun no soportadas.
    Unsupported(&'static str),
}

/// Trampa: detiene la ejecucion de WebAssembly.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Trap {
    pub kind: TrapKind,
}

impl Trap {
    pub fn new(kind: TrapKind) -> Trap {
        Trap { kind }
    }
}

impl fmt::Display for Trap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = match &self.kind {
            TrapKind::Unreachable => "unreachable",
            TrapKind::DivByZero => "integer divide by zero",
            TrapKind::IntOverflow => "integer overflow",
            TrapKind::InvalidConversion => "invalid conversion to integer",
            TrapKind::MemoryOutOfBounds => "out of bounds memory access",
            TrapKind::TableOutOfBounds => "out of bounds table access",
            TrapKind::UndefinedElement => "undefined element",
            TrapKind::UninitializedElement => "uninitialized element",
            TrapKind::IndirectCallTypeMismatch => "indirect call type mismatch",
            TrapKind::NullFunction => "null function reference",
            TrapKind::NullReference => "null reference",
            TrapKind::CastFailure => "cast failure",
            TrapKind::NullStruct => "null structure reference",
            TrapKind::NullArray => "null array reference",
            TrapKind::NullI31 => "null i31 reference",
            TrapKind::ArrayOutOfBounds => "out of bounds array access",
            TrapKind::OutOfMemory => "out of memory",
            TrapKind::StackExhausted => "call stack exhausted",
            TrapKind::Exception(_) => "uncaught exception",
            TrapKind::Interrupted => "interrupted",
            TrapKind::Host(s) => s,
            TrapKind::UnalignedAtomic => "unaligned atomic",
            TrapKind::ExpectedSharedMemory => "expected shared memory",
            TrapKind::WaitNotAllowed => "Atomics.wait cannot be called in this context",
            TrapKind::Unsupported(s) => s,
        };
        f.write_str(s)
    }
}

/// Fallo al instanciar.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum InstantiateError {
    /// Importacion que falta o de tipo incompatible (`LinkError` en JS).
    Link(String),
    /// Trampa al inicializar o en la funcion de inicio (`RuntimeError`).
    Trap(Trap),
    /// No hay memoria para las tablas o memorias pedidas (`RangeError`).
    Resource(String),
}

/// Lo que el almacen necesita del integrador.
pub trait Host {
    /// Llama a la funcion del anfitrion `id` (de [`Store::alloc_host_func`]).
    fn call(&mut self, store: &mut Store, id: u32, args: &[Val]) -> Result<Vec<Val>, Trap>;
    /// Se llama cada cierto numero de pasos: `Err` interrumpe la ejecucion.
    fn check_interrupt(&mut self) -> Result<(), Trap> {
        Ok(())
    }
    /// Si este hilo puede bloquearse en `memory.atomic.wait` (no el principal de una pagina).
    fn can_block(&self) -> bool {
        true
    }
}

#[derive(Clone, Debug)]
pub(crate) enum FuncInst {
    Wasm { inst: u32, idx: u32, ty: u32 },
    Host { ty: u32, id: u32 },
}

impl FuncInst {
    pub(crate) fn ty(&self) -> u32 {
        match self {
            FuncInst::Wasm { ty, .. } | FuncInst::Host { ty, .. } => *ty,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Instance {
    pub module: Arc<CompiledModule>,
    /// Identidad canonica de cada tipo del modulo.
    pub types: Vec<u32>,
    pub funcs: Vec<u32>,
    pub tables: Vec<u32>,
    pub mems: Vec<u32>,
    pub globals: Vec<u32>,
    pub tags: Vec<u32>,
    /// Elementos de cada segmento (vacio cuando se descarta).
    pub elems: Vec<Vec<u64>>,
    pub data_dropped: Vec<bool>,
    pub exports: Vec<(String, Extern)>,
}

impl Instance {
    /// Lo que queda en el hueco de una instancia soltada.
    pub(crate) fn empty(module: Arc<CompiledModule>) -> Instance {
        Instance {
            module,
            types: vec![],
            funcs: vec![],
            tables: vec![],
            mems: vec![],
            globals: vec![],
            tags: vec![],
            elems: vec![],
            data_dropped: vec![],
            exports: vec![],
        }
    }
}

#[derive(Debug)]
pub(crate) struct MemInst {
    /// Bytes de una memoria propia (vacio si es compartida).
    pub data: Vec<u8>,
    /// Memoria compartida entre hilos: sus bytes viven aqui y se cobran solos (`charged` es 0).
    pub shm: Option<Arc<rsm_shmem::SharedMemory>>,
    /// Bytes cobrados al presupuesto (la memoria puede estar prestada fuera y `data` vacio).
    pub charged: u64,
    pub max_pages: u64,
    /// Si el maximo se declaro (si no, `max_pages` es el limite del navegador).
    pub declared: bool,
    pub memory64: bool,
    pub shared: bool,
}

impl MemInst {
    pub(crate) fn byte_len(&self) -> u64 {
        match &self.shm {
            Some(m) => m.len() as u64,
            None => self.data.len() as u64,
        }
    }

    /// Bytes de la memoria aunque sus datos esten prestados al anfitrion (`data` vacio): de una propia,
    /// lo cobrado; de una compartida, su longitud.
    pub(crate) fn size(&self) -> u64 {
        match &self.shm {
            Some(m) => m.len() as u64,
            None => self.charged,
        }
    }

    pub(crate) fn view(&mut self) -> crate::mem::MemView<'_> {
        match &self.shm {
            Some(m) => crate::mem::MemView::Shared(m),
            None => crate::mem::MemView::Plain(&mut self.data),
        }
    }
}

#[derive(Debug)]
pub(crate) struct TableInst {
    pub elems: Vec<u64>,
    /// Bytes cobrados al presupuesto.
    pub charged: u64,
    pub max: Option<u64>,
    pub elem: RefType,
    pub table64: bool,
}

#[derive(Debug)]
pub(crate) struct GlobalInst {
    pub lo: u64,
    pub hi: u64,
    pub ty: GlobalType,
}

#[derive(Debug)]
pub(crate) struct ExnInst {
    pub tag: u32,
    pub vals: Vec<u64>,
}

/// Registro de tipos del almacen: igualdad iso-recursiva entre modulos.
#[derive(Default, Debug)]
pub(crate) struct Registry {
    pub types: Vec<SubType>,
    groups: HashMap<Vec<u32>, u32>,
}

/// Marco de llamada del interprete.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Frame {
    pub inst: u32,
    pub func: u32,
    pub pc: u32,
    pub base: u32,
}

/// Limite de activaciones anidadas (WebAssembly -> anfitrion -> WebAssembly...): cada una usa pila de
/// Rust, asi que se acota aunque los marcos de WebAssembly no la usen.
pub const MAX_ACTIVATIONS: u32 = 256;
/// Limite de marcos anidados (`call stack exhausted`).
pub const MAX_FRAMES: usize = 50_000;
/// Limite de ranuras de 64 bits de la pila de valores (64 MiB).
pub const MAX_STACK_SLOTS: usize = 8 << 20;
/// Presupuesto entre consultas al anfitrion, en instrucciones (cada vuelta de bucle gasta lo que mide su
/// cuerpo y cada llamada lo que mide la funcion): unos milisegundos de ejecucion.
pub const FUEL_CHECK: i64 = 1 << 22;

/// Clase de instruccion interna (para el perfil).
#[cfg(feature = "perfil")]
type InsKind = std::mem::Discriminant<crate::ins::Ins>;

/// Almacen: todo lo que existe en tiempo de ejecucion.
#[derive(Default, Debug)]
pub struct Store {
    pub(crate) registry: Registry,
    pub(crate) funcs: Vec<FuncInst>,
    pub(crate) instances: Vec<Instance>,
    pub(crate) memories: Vec<MemInst>,
    pub(crate) tables: Vec<TableInst>,
    pub(crate) globals: Vec<GlobalInst>,
    pub(crate) tags: Vec<u32>,
    pub(crate) exns: Vec<ExnInst>,
    pub(crate) stack: Vec<u64>,
    /// Fin de lo usado de `stack` (base de una llamada nueva desde el anfitrion).
    pub(crate) sp: usize,
    pub(crate) frames: Vec<Frame>,
    pub(crate) fuel: i64,
    pub(crate) activations: u32,
    pub(crate) heap: crate::gc::Heap,
    pub(crate) slots: Slots,
    budget: Option<Arc<MemoryBudget>>,
    /// Instrucciones ejecutadas por clase (con una de muestra).
    #[cfg(feature = "perfil")]
    pub(crate) prof: HashMap<InsKind, (u64, crate::ins::Ins)>,
    /// Pares de instrucciones consecutivas (para elegir fusiones).
    #[cfg(feature = "perfil")]
    pub(crate) prof_pairs: HashMap<(InsKind, InsKind), (u64, crate::ins::Ins, crate::ins::Ins)>,
    #[cfg(feature = "perfil")]
    pub(crate) prof_prev: Option<crate::ins::Ins>,
    /// Veces que se ejecuto cada instruccion: (instancia, funcion, pc).
    #[cfg(feature = "perfil")]
    pub(crate) prof_pc: HashMap<(u32, u32, u32), u64>,
}

fn wide(t: ValType) -> bool {
    t == ValType::V128
}

pub(crate) fn slots(ts: &[ValType]) -> usize {
    ts.iter().map(|t| if wide(*t) { 2 } else { 1 }).sum()
}

impl Registry {
    /// Registra los tipos de un modulo; devuelve la identidad canonica de cada uno.
    pub(crate) fn intern(&mut self, m: &Module) -> Vec<u32> {
        let mut map: Vec<u32> = Vec::with_capacity(m.types.len());
        let mut i = 0usize;
        while i < m.types.len() {
            let start = m.types[i].rec_start as usize;
            let mut end = i + 1;
            while end < m.types.len() && m.types[end].rec_start as usize == start {
                end += 1;
            }
            let group = &m.types[start..end];
            let ext = |t: u32, map: &Vec<u32>| -> (u32, u32) { if (t as usize) >= start { (1, t - start as u32) } else { (0, map[t as usize]) } };
            let mut key = vec![group.len() as u32];
            let enc_heap = |key: &mut Vec<u32>, h: HeapType, map: &Vec<u32>| match h {
                HeapType::Concrete(t) => {
                    let (a, b) = ext(t, map);
                    key.extend([a, b]);
                }
                h => key.extend([2, crate::decode::abstract_code(h)]),
            };
            let enc_val = |key: &mut Vec<u32>, v: ValType, map: &Vec<u32>| match v {
                ValType::Ref(r) => {
                    key.extend([7, r.nullable as u32]);
                    enc_heap(key, r.heap, map);
                }
                v => key.push(match v {
                    ValType::I32 => 2,
                    ValType::I64 => 3,
                    ValType::F32 => 4,
                    ValType::F64 => 5,
                    _ => 6,
                }),
            };
            let enc_field = |key: &mut Vec<u32>, f: &FieldType, map: &Vec<u32>| {
                key.push(f.mutable as u32);
                match f.storage {
                    StorageType::I8 => key.push(8),
                    StorageType::I16 => key.push(9),
                    StorageType::Val(v) => enc_val(key, v, map),
                }
            };
            for t in group {
                key.extend([t.is_final as u32, t.supertype.is_some() as u32]);
                if let Some(s) = t.supertype {
                    let (a, b) = ext(s, &map);
                    key.extend([a, b]);
                }
                match &t.composite {
                    CompositeType::Func(f) => {
                        key.extend([0x60, f.params.len() as u32, f.results.len() as u32]);
                        for v in f.params.iter().chain(&f.results) {
                            enc_val(&mut key, *v, &map);
                        }
                    }
                    CompositeType::Struct(fs) => {
                        key.extend([0x5f, fs.len() as u32]);
                        for f in fs {
                            enc_field(&mut key, f, &map);
                        }
                    }
                    CompositeType::Array(f) => {
                        key.push(0x5e);
                        enc_field(&mut key, f, &map);
                    }
                }
            }
            let base = match self.groups.get(&key) {
                Some(&b) => b,
                None => {
                    let b = self.types.len() as u32;
                    // Tipos en el espacio canonico: referencias a identidades canonicas.
                    let conv_heap = |h: HeapType, map: &Vec<u32>| match h {
                        HeapType::Concrete(t) if (t as usize) >= start => HeapType::Concrete(b + (t - start as u32)),
                        HeapType::Concrete(t) => HeapType::Concrete(map[t as usize]),
                        h => h,
                    };
                    let conv_val = |v: ValType, map: &Vec<u32>| match v {
                        ValType::Ref(r) => ValType::Ref(RefType { nullable: r.nullable, heap: conv_heap(r.heap, map) }),
                        v => v,
                    };
                    let conv_field = |f: &FieldType, map: &Vec<u32>| FieldType {
                        mutable: f.mutable,
                        storage: match f.storage {
                            StorageType::Val(v) => StorageType::Val(conv_val(v, map)),
                            s => s,
                        },
                    };
                    for (k, t) in group.iter().enumerate() {
                        let composite = match &t.composite {
                            CompositeType::Func(f) => CompositeType::Func(FuncType {
                                params: f.params.iter().map(|v| conv_val(*v, &map)).collect(),
                                results: f.results.iter().map(|v| conv_val(*v, &map)).collect(),
                            }),
                            CompositeType::Struct(fs) => CompositeType::Struct(fs.iter().map(|f| conv_field(f, &map)).collect()),
                            CompositeType::Array(f) => CompositeType::Array(conv_field(f, &map)),
                        };
                        let supertype = t.supertype.map(|s| if (s as usize) >= start { b + (s - start as u32) } else { map[s as usize] });
                        self.types.push(SubType { is_final: t.is_final, supertype, composite, rec_start: b, canon: b + k as u32, depth: t.depth });
                    }
                    self.groups.insert(key, b);
                    b
                }
            };
            for k in 0..group.len() {
                map.push(base + k as u32);
            }
            i = end;
        }
        map
    }

    pub(crate) fn func(&self, t: u32) -> &FuncType {
        static EMPTY: FuncType = FuncType { params: Vec::new(), results: Vec::new() };
        self.types.get(t as usize).and_then(|t| t.func()).unwrap_or(&EMPTY)
    }

    /// Registra un tipo de funcion suelto (funciones del anfitrion).
    pub(crate) fn intern_func(&mut self, f: &FuncType) -> u32 {
        let m = Module {
            types: vec![SubType { is_final: true, supertype: None, composite: CompositeType::Func(f.clone()), rec_start: 0, canon: 0, depth: 0 }],
            ..Module::default()
        };
        self.intern(&m)[0]
    }
}

/// Convierte un tipo del modulo al espacio canonico del almacen.
pub(crate) fn canon_val(map: &[u32], v: ValType) -> ValType {
    match v {
        ValType::Ref(r) => ValType::Ref(canon_ref(map, r)),
        v => v,
    }
}

pub(crate) fn canon_ref(map: &[u32], r: RefType) -> RefType {
    match r.heap {
        HeapType::Concrete(t) => RefType { nullable: r.nullable, heap: HeapType::Concrete(map.get(t as usize).copied().unwrap_or(t)) },
        _ => r,
    }
}

impl Store {
    pub fn new() -> Store {
        let mut s = Store::default();
        s.fuel = FUEL_CHECK;
        s
    }

    // ---------- valores ----------

    /// Escribe un valor en ranuras.
    pub(crate) fn val_to_slots(v: Val, out: &mut Vec<u64>) {
        match v {
            Val::I32(x) => out.push(x as u32 as u64),
            Val::I64(x) => out.push(x as u64),
            Val::F32(x) => out.push(x as u64),
            Val::F64(x) => out.push(x),
            Val::V128(x) => {
                out.push(x as u64);
                out.push((x >> 64) as u64);
            }
            Val::FuncRef(r) | Val::ExternRef(r) | Val::ExnRef(r) => out.push(r.map_or(0, |x| x as u64 + 1)),
            Val::AnyRef(v) => out.push(v),
        }
    }

    /// Lee un valor de tipo `t` (canonico) desde ranuras.
    pub(crate) fn val_from_slots(&self, t: ValType, s: &[u64]) -> Val {
        let r = |x: u64| if x == 0 { None } else { Some((x - 1) as u32) };
        match t {
            ValType::I32 => Val::I32(s[0] as u32 as i32),
            ValType::I64 => Val::I64(s[0] as i64),
            ValType::F32 => Val::F32(s[0] as u32),
            ValType::F64 => Val::F64(s[0]),
            ValType::V128 => Val::V128(s[0] as u128 | ((s[1] as u128) << 64)),
            ValType::Ref(rt) => match types::hierarchy(&self.registry.types, rt.heap) {
                types::Hierarchy::Func => Val::FuncRef(r(s[0])),
                types::Hierarchy::Exn => Val::ExnRef(r(s[0])),
                _ if s[0] & crate::gc::TAG_MASK != 0 => Val::AnyRef(s[0]),
                _ => Val::ExternRef(r(s[0])),
            },
        }
    }

    // ---------- huecos ----------

    fn put_func(&mut self, x: FuncInst) -> u32 {
        let i = place(&mut self.funcs, &mut self.slots.funcs, x);
        self.slots.note(Node::Func(i));
        i
    }

    fn put_memory(&mut self, x: MemInst) -> u32 {
        let i = place(&mut self.memories, &mut self.slots.memories, x);
        self.slots.note(Node::Memory(i));
        i
    }

    fn put_table(&mut self, x: TableInst) -> u32 {
        let i = place(&mut self.tables, &mut self.slots.tables, x);
        self.slots.note(Node::Table(i));
        i
    }

    fn put_global(&mut self, x: GlobalInst) -> u32 {
        let i = place(&mut self.globals, &mut self.slots.globals, x);
        self.slots.note(Node::Global(i));
        i
    }

    fn put_tag(&mut self, ty: u32) -> u32 {
        let i = place(&mut self.tags, &mut self.slots.tags, ty);
        self.slots.note(Node::Tag(i));
        i
    }

    pub(crate) fn put_exn(&mut self, x: ExnInst) -> u32 {
        let i = place(&mut self.exns, &mut self.slots.exns, x);
        self.slots.note(Node::Exn(i));
        i
    }

    // ---------- reservas del anfitrion ----------

    /// Funcion del anfitrion con su tipo; `id` es el que recibe [`Host::call`].
    pub fn alloc_host_func(&mut self, ty: &FuncType, id: u32) -> u32 {
        let t = self.registry.intern_func(ty);
        self.put_func(FuncInst::Host { ty: t, id })
    }

    /// Identidad canonica de cada tipo de un modulo en este almacen (para crear funciones del anfitrion y
    /// globales con los tipos exactos de sus importaciones).
    pub fn module_types(&mut self, m: &Module) -> Vec<u32> {
        self.registry.intern(m)
    }

    /// Tipo de valor de un modulo pasado a identidades canonicas (`map` de [`Store::module_types`]).
    pub fn canonical_val(map: &[u32], v: ValType) -> ValType {
        canon_val(map, v)
    }

    /// Funcion del anfitrion con un tipo canonico (de [`Store::module_types`]).
    pub fn alloc_host_func_canonical(&mut self, ty: u32, id: u32) -> u32 {
        self.put_func(FuncInst::Host { ty, id })
    }

    /// Indice de una funcion de WebAssembly dentro de su modulo, o el `id` de una del anfitrion.
    pub fn func_origin(&self, f: u32) -> Option<Result<u32, u32>> {
        Some(match self.funcs.get(f as usize)? {
            FuncInst::Wasm { idx, .. } => Ok(*idx),
            FuncInst::Host { id, .. } => Err(*id),
        })
    }

    /// Memoria nueva (tipos sin referencias a tipos del modulo).
    pub fn alloc_memory(&mut self, min: u64, max: Option<u64>, memory64: bool, shared: bool) -> Result<u32, InstantiateError> {
        let cap = if memory64 { limits::MAX_MEMORY64_PAGES } else { limits::MAX_MEMORY32_PAGES };
        if min > cap {
            return Err(InstantiateError::Resource("memory too large".into()));
        }
        if shared {
            // Las compartidas declaran maximo (lo exige el validador); sus trozos se cobran al crecer.
            let max_pages = max.unwrap_or(cap).min(cap);
            let too = || InstantiateError::Resource("memory too large".into());
            let max_bytes = usize::try_from(max_pages * limits::PAGE_SIZE).map_err(|_| too())?.min(rsm_shmem::MAX_BYTES);
            let budget = self.budget.clone().map(|b| b as Arc<dyn rsm_shmem::Budget>);
            let m = rsm_shmem::SharedMemory::with_budget((min * limits::PAGE_SIZE) as usize, max_bytes, budget).map_err(|e| match e {
                rsm_shmem::Error::TooLarge => too(),
                rsm_shmem::Error::Budget => InstantiateError::Resource("out of memory".into()),
            })?;
            return Ok(self.adopt_shared_memory(Arc::new(m), memory64));
        }
        let bytes = (min * limits::PAGE_SIZE) as usize;
        if !self.charge(bytes as u64) {
            return Err(InstantiateError::Resource("out of memory".into()));
        }
        let mut data = Vec::new();
        if data.try_reserve_exact(bytes).is_err() {
            self.release(bytes as u64);
            return Err(InstantiateError::Resource("out of memory".into()));
        }
        data.resize(bytes, 0);
        Ok(self.put_memory(MemInst {
            data,
            shm: None,
            charged: bytes as u64,
            max_pages: max.unwrap_or(cap).min(cap),
            declared: max.is_some(),
            memory64,
            shared,
        }))
    }

    /// Memoria compartida que viene de otro almacen (de otro hilo): la misma memoria, no una copia.
    pub fn adopt_shared_memory(&mut self, m: Arc<rsm_shmem::SharedMemory>, memory64: bool) -> u32 {
        let max_pages = m.max_len() as u64 / limits::PAGE_SIZE;
        self.put_memory(MemInst { data: Vec::new(), shm: Some(m), charged: 0, max_pages, declared: true, memory64, shared: true })
    }

    /// La memoria compartida `m` (para darla a otro hilo o verla desde JS); `None` si no lo es.
    pub fn shared_memory(&self, m: u32) -> Option<&Arc<rsm_shmem::SharedMemory>> {
        self.memories.get(m as usize)?.shm.as_ref()
    }

    /// Bytes de la memoria `m` (propia o compartida).
    pub fn memory_len(&self, m: u32) -> Option<u64> {
        self.memories.get(m as usize).map(MemInst::byte_len)
    }

    /// Tabla nueva de `funcref`/`externref`/`exnref` (o del tipo abstracto dado).
    pub fn alloc_table(&mut self, elem: RefType, min: u64, max: Option<u64>, table64: bool, init: Val) -> Result<u32, InstantiateError> {
        if min > limits::MAX_TABLE_SIZE {
            return Err(InstantiateError::Resource("table too large".into()));
        }
        let mut v = Vec::new();
        Self::val_to_slots(init, &mut v);
        let elems = self.table_elems(min, v[0])?;
        Ok(self.put_table(TableInst { elems, charged: min * 8, max, elem, table64 }))
    }

    /// Elementos de una tabla nueva, cobrados al presupuesto antes de reservar.
    fn table_elems(&mut self, n: u64, init: u64) -> Result<Vec<u64>, InstantiateError> {
        if !self.charge(n * 8) {
            return Err(InstantiateError::Resource("out of memory".into()));
        }
        let mut elems = Vec::new();
        if elems.try_reserve_exact(n as usize).is_err() {
            self.release(n * 8);
            return Err(InstantiateError::Resource("out of memory".into()));
        }
        elems.resize(n as usize, init);
        Ok(elems)
    }

    /// Hace crecer la tabla `t` cobrando el presupuesto antes; `None` si no cabe.
    pub(crate) fn grow_tab(&mut self, t: usize, delta: u64, init: u64) -> Option<u64> {
        let ti = &self.tables[t];
        let new = (ti.elems.len() as u64).checked_add(delta)?;
        if new > ti.max.unwrap_or(u32::MAX as u64).min(limits::MAX_TABLE_SIZE) {
            return None;
        }
        if !self.charge(delta * 8) {
            return None;
        }
        let ti = &mut self.tables[t];
        match grow_table(&mut ti.elems, ti.max, delta, init) {
            Some(o) => {
                ti.charged += delta * 8;
                Some(o)
            }
            None => {
                self.release(delta * 8);
                None
            }
        }
    }

    /// Instancias de este almacen que no se han soltado.
    pub fn instance_count(&self) -> usize {
        self.instances.len() - self.slots.instances.len()
    }

    /// Si la memoria `m` puede crecer `delta` paginas (maximo y presupuesto), sin intentarlo.
    pub fn memory_can_grow(&self, m: u32, delta: u64) -> bool {
        let Some(mi) = self.memories.get(m as usize) else { return false };
        let pages = mi.size() / limits::PAGE_SIZE;
        pages.checked_add(delta).is_some_and(|n| n <= mi.max_pages)
            && self.budget.as_ref().is_none_or(|b| b.used().saturating_add(delta * limits::PAGE_SIZE) <= b.cap())
    }

    pub fn alloc_global(&mut self, val: ValType, mutable: bool, v: Val) -> u32 {
        let mut s = Vec::new();
        Self::val_to_slots(v, &mut s);
        self.put_global(GlobalInst { lo: s[0], hi: s.get(1).copied().unwrap_or(0), ty: GlobalType { val, mutable } })
    }

    pub fn alloc_tag(&mut self, ty: &FuncType) -> u32 {
        let t = self.registry.intern_func(ty);
        self.put_tag(t)
    }

    // ---------- consultas ----------

    /// Instrucciones internas ejecutadas por clase, de mas a menos (feature `perfil`).
    #[cfg(feature = "perfil")]
    pub fn profile(&self) -> Vec<(u64, String)> {
        let mut v: Vec<(u64, String)> = self.prof.values().map(|(n, i)| (*n, format!("{i:?}"))).collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.0));
        v
    }

    /// Listado de las `n` funciones con mas instrucciones ejecutadas: cada instruccion con sus
    /// veces (feature `perfil`; para elegir fusiones a mano).
    #[cfg(feature = "perfil")]
    pub fn profile_listing(&self, n: usize) -> String {
        let mut per: HashMap<(u32, u32), u64> = HashMap::new();
        for (&(i, f, _), &c) in &self.prof_pc {
            *per.entry((i, f)).or_default() += c;
        }
        let mut fs: Vec<_> = per.into_iter().collect();
        fs.sort_by_key(|x| std::cmp::Reverse(x.1));
        let mut out = String::new();
        for ((i, f), total) in fs.into_iter().take(n) {
            let Some(inst) = self.instances.get(i as usize) else { continue };
            let cm = &inst.module;
            let Some(code) = f.checked_sub(cm.module.num_imported_funcs).and_then(|k| cm.code.get(k as usize)) else { continue };
            out += &format!("== funcion {f} de la instancia {i}: {total}\n");
            for (pc, ins) in code.ins[..code.len as usize].iter().enumerate() {
                let c = self.prof_pc.get(&(i, f, pc as u32)).copied().unwrap_or(0);
                out += &format!("{c:>10} {pc:>5} {ins:?}\n");
            }
        }
        out
    }

    /// Pares de instrucciones consecutivas mas frecuentes (feature `perfil`).
    #[cfg(feature = "perfil")]
    pub fn profile_pairs(&self) -> Vec<(u64, String)> {
        let mut v: Vec<(u64, String)> = self.prof_pairs.values().map(|(n, a, b)| (*n, format!("{a:?} -> {b:?}"))).collect();
        v.sort_by_key(|x| std::cmp::Reverse(x.0));
        v
    }

    pub fn func_type(&self, f: u32) -> Option<&FuncType> {
        Some(self.registry.func(self.funcs.get(f as usize)?.ty()))
    }

    pub fn exports(&self, inst: u32) -> &[(String, Extern)] {
        self.instances.get(inst as usize).map_or(&[], |i| &i.exports)
    }

    pub fn export(&self, inst: u32, name: &str) -> Option<Extern> {
        self.exports(inst).iter().find(|(n, _)| n == name).map(|(_, e)| *e)
    }

    pub fn global_get(&self, g: u32) -> Option<Val> {
        let gi = self.globals.get(g as usize)?;
        Some(self.val_from_slots(gi.ty.val, &[gi.lo, gi.hi]))
    }

    pub fn global_type(&self, g: u32) -> Option<GlobalType> {
        self.globals.get(g as usize).map(|g| g.ty)
    }

    pub fn global_set(&mut self, g: u32, v: Val) -> bool {
        let mut s = Vec::new();
        Self::val_to_slots(v, &mut s);
        match self.globals.get_mut(g as usize) {
            Some(gi) => {
                gi.lo = s[0];
                gi.hi = s.get(1).copied().unwrap_or(0);
                true
            }
            None => false,
        }
    }

    /// Bytes de una memoria propia (una compartida da una porcion vacia: ver [`Store::shared_memory`]).
    pub fn memory(&self, m: u32) -> Option<&[u8]> {
        self.memories.get(m as usize).map(|m| &m.data[..])
    }

    pub fn memory_mut(&mut self, m: u32) -> Option<&mut [u8]> {
        self.memories.get_mut(m as usize).map(|m| &mut m.data[..])
    }

    /// Hace crecer una memoria `delta` paginas; devuelve las paginas anteriores o `None`.
    pub fn memory_grow(&mut self, m: u32, delta: u64) -> Option<u64> {
        if m as usize >= self.memories.len() {
            return None;
        }
        self.grow_mem(m as usize, delta)
    }

    /// Hace crecer la memoria `m` cobrando el presupuesto antes de reservar; `None` si no cabe.
    pub(crate) fn grow_mem(&mut self, m: usize, delta: u64) -> Option<u64> {
        if let Some(sm) = &self.memories[m].shm {
            // Desde el tamano de ahora, bajo el cerrojo de la memoria (otro hilo puede crecer a la vez);
            // cobra los trozos nuevos al presupuesto con que se creo. El maximo es el de `sm`.
            let bytes = usize::try_from(delta.checked_mul(limits::PAGE_SIZE)?).ok()?;
            return sm.grow_by(bytes).ok().map(|o| o as u64 / limits::PAGE_SIZE);
        }
        let (len, max) = (self.memories[m].data.len() as u64, self.memories[m].max_pages);
        let old = len / limits::PAGE_SIZE;
        let new = old.checked_add(delta).filter(|n| *n <= max)?;
        let add = (new - old) * limits::PAGE_SIZE;
        if !self.charge(add) {
            return None;
        }
        let mi = &mut self.memories[m];
        match grow_memory(&mut mi.data, mi.max_pages, delta) {
            Some(o) => {
                mi.charged += add;
                Some(o)
            }
            None => {
                self.release(add);
                None
            }
        }
    }

    /// Bytes de la memoria `m`, para que el integrador los cambie por los suyos (prestamo de la memoria
    /// a un buffer de JS). La longitud solo debe cambiar por [`Store::memory_grow`].
    pub fn memory_data_mut(&mut self, m: u32) -> Option<&mut Vec<u8>> {
        self.memories.get_mut(m as usize).map(|m| &mut m.data)
    }

    /// Fija el presupuesto de memoria lineal (compartido con otros almacenes). Va antes de crear memorias.
    pub fn set_memory_budget(&mut self, b: Arc<MemoryBudget>) {
        self.budget = Some(b);
    }

    pub(crate) fn charge(&self, n: u64) -> bool {
        self.budget.as_ref().is_none_or(|b| b.try_charge(n))
    }

    pub(crate) fn release(&self, n: u64) {
        if let Some(b) = &self.budget {
            b.release(n);
        }
    }

    pub fn table_size(&self, t: u32) -> Option<u64> {
        self.tables.get(t as usize).map(|t| t.elems.len() as u64)
    }

    pub fn table_get(&self, t: u32, i: u64) -> Option<Val> {
        let ti = self.tables.get(t as usize)?;
        let v = *ti.elems.get(usize::try_from(i).ok()?)?;
        Some(self.val_from_slots(ValType::Ref(ti.elem), &[v]))
    }

    pub fn table_set(&mut self, t: u32, i: u64, v: Val) -> bool {
        let mut s = Vec::new();
        Self::val_to_slots(v, &mut s);
        match self.tables.get_mut(t as usize).and_then(|ti| ti.elems.get_mut(usize::try_from(i).ok()?)) {
            Some(e) => {
                *e = s[0];
                true
            }
            None => false,
        }
    }

    pub fn table_grow(&mut self, t: u32, delta: u64, init: Val) -> Option<u64> {
        let mut s = Vec::new();
        Self::val_to_slots(init, &mut s);
        if t as usize >= self.tables.len() {
            return None;
        }
        self.grow_tab(t as usize, delta, s[0])
    }

    /// Etiqueta y valores de una excepcion.
    pub fn exception(&self, e: u32) -> Option<(u32, Vec<Val>)> {
        let x = self.exns.get(e as usize)?;
        let ft = self.registry.func(self.tags[x.tag as usize]);
        let mut out = Vec::new();
        let mut k = 0;
        for &t in &ft.params {
            out.push(self.val_from_slots(t, &x.vals[k..]));
            k += if wide(t) { 2 } else { 1 };
        }
        Some((x.tag, out))
    }

    /// Crea una excepcion con la etiqueta y los valores dados.
    pub fn alloc_exception(&mut self, tag: u32, vals: &[Val]) -> u32 {
        let mut s = Vec::new();
        for v in vals {
            Self::val_to_slots(*v, &mut s);
        }
        self.put_exn(ExnInst { tag, vals: s })
    }

    // ---------- instanciacion ----------

    fn link_err<T>(msg: impl Into<String>) -> Result<T, InstantiateError> {
        Err(InstantiateError::Link(msg.into()))
    }

    /// Instancia un modulo con sus importaciones (en el orden del modulo).
    pub fn instantiate(&mut self, cm: &Arc<CompiledModule>, imports: &[Extern], host: &mut dyn Host) -> Result<u32, InstantiateError> {
        let outer = self.slots.journal.replace(Vec::new());
        let r = self.instantiate_inner(cm, imports, host);
        // Deshace una instanciacion fallida que no dejo escapar nada (queda el diario): suelta lo creado
        // y lo devuelve al presupuesto.
        if let Some(created) = std::mem::replace(&mut self.slots.journal, outer)
            && r.is_err()
        {
            for n in created {
                self.free_slot(n);
            }
        }
        r
    }

    /// El diario se abandona en cuanto algo de la instancia puede quedar al alcance de fuera aunque
    /// falle (un segmento que escribe en una tabla importada, o la funcion de inicio): desde ahi no se
    /// deshace.
    fn instantiate_inner(&mut self, cm: &Arc<CompiledModule>, imports: &[Extern], host: &mut dyn Host) -> Result<u32, InstantiateError> {
        let m = &cm.module;
        let tmap = self.registry.intern(m);
        if imports.len() != m.imports.len() {
            return Self::link_err("wrong number of imports");
        }
        let inst_idx = self.slots.instances.first().copied().unwrap_or(self.instances.len() as u32);
        let mut inst = Instance {
            module: cm.clone(),
            types: tmap.clone(),
            funcs: vec![],
            tables: vec![],
            mems: vec![],
            globals: vec![],
            tags: vec![],
            elems: vec![],
            data_dropped: vec![false; m.datas.len()],
            exports: vec![],
        };
        let rt = &self.registry.types;
        for (imp, ext) in m.imports.iter().zip(imports) {
            match (&imp.desc, *ext) {
                (ImportDesc::Func(t), Extern::Func(f)) => {
                    let Some(fi) = self.funcs.get(f as usize) else { return Self::link_err("unknown function") };
                    if !types::concrete_subtype(rt, fi.ty(), tmap[*t as usize]) {
                        return Self::link_err("incompatible import type");
                    }
                    inst.funcs.push(f);
                }
                (ImportDesc::Table(tt), Extern::Table(t)) => {
                    let Some(ti) = self.tables.get(t as usize) else { return Self::link_err("unknown table") };
                    let want = canon_ref(&tmap, tt.elem);
                    let lim = Limits { min: ti.elems.len() as u64, max: ti.max };
                    if ti.elem != want || ti.table64 != tt.table64 || !types::limits_match(lim, tt.limits) {
                        return Self::link_err("incompatible import type");
                    }
                    inst.tables.push(t);
                }
                (ImportDesc::Memory(mt), Extern::Memory(mm)) => {
                    let Some(mi) = self.memories.get(mm as usize) else { return Self::link_err("unknown memory") };
                    let max = if mi.declared { Some(mi.max_pages) } else { None };
                    let lim = Limits { min: mi.byte_len() / limits::PAGE_SIZE, max };
                    if mi.memory64 != mt.memory64 || mi.shared != mt.shared || !types::limits_match(lim, mt.limits) {
                        return Self::link_err("incompatible import type");
                    }
                    inst.mems.push(mm);
                }
                (ImportDesc::Global(gt), Extern::Global(g)) => {
                    let Some(gi) = self.globals.get(g as usize) else { return Self::link_err("unknown global") };
                    let want = canon_val(&tmap, gt.val);
                    let ok = gi.ty.mutable == gt.mutable && if gt.mutable { gi.ty.val == want } else { types::val_subtype(rt, gi.ty.val, want) };
                    if !ok {
                        return Self::link_err("incompatible import type");
                    }
                    inst.globals.push(g);
                }
                (ImportDesc::Tag(tt), Extern::Tag(t)) => {
                    let Some(&ty) = self.tags.get(t as usize) else { return Self::link_err("unknown tag") };
                    if ty != tmap[tt.type_index as usize] {
                        return Self::link_err("incompatible import type");
                    }
                    inst.tags.push(t);
                }
                _ => return Self::link_err("incompatible import type"),
            }
        }
        // Funciones definidas.
        for i in m.num_imported_funcs..m.funcs.len() as u32 {
            inst.funcs.push(self.put_func(FuncInst::Wasm { inst: inst_idx, idx: i, ty: tmap[m.funcs[i as usize] as usize] }));
        }
        // Etiquetas.
        for t in &m.tags[m.num_imported_tags as usize..] {
            inst.tags.push(self.put_tag(tmap[t.type_index as usize]));
        }
        // Globales, en orden (cada una ve las anteriores).
        for g in &m.globals[m.num_imported_globals as usize..] {
            let v = self.eval_const(&inst, &g.init.ops).map_err(InstantiateError::Trap)?;
            inst.globals.push(self.put_global(GlobalInst { lo: v.0, hi: v.1, ty: GlobalType { val: canon_val(&tmap, g.ty.val), mutable: g.ty.mutable } }));
        }
        // Tablas.
        for t in &m.tables[m.num_imported_tables as usize..] {
            let init = match &t.init {
                Some(e) => self.eval_const(&inst, &e.ops).map_err(InstantiateError::Trap)?.0,
                None => 0,
            };
            if t.ty.limits.min > limits::MAX_TABLE_SIZE {
                return Err(InstantiateError::Resource("table too large".into()));
            }
            let elems = self.table_elems(t.ty.limits.min, init)?;
            let table = TableInst { elems, charged: t.ty.limits.min * 8, max: t.ty.limits.max, elem: canon_ref(&tmap, t.ty.elem), table64: t.ty.table64 };
            inst.tables.push(self.put_table(table));
        }
        // Memorias.
        for mt in &m.memories[m.num_imported_memories as usize..] {
            let id = self.alloc_memory(mt.limits.min, mt.limits.max, mt.memory64, mt.shared)?;
            inst.mems.push(id);
        }
        // Segmentos de elementos.
        for e in &m.elems {
            let items = match &e.items {
                ElemItems::Funcs(f) => f.iter().map(|&f| inst.funcs[f as usize] as u64 + 1).collect(),
                ElemItems::Exprs(x) => {
                    let mut v = Vec::with_capacity(x.len());
                    for ex in x {
                        v.push(self.eval_const(&inst, &ex.ops).map_err(InstantiateError::Trap)?.0);
                    }
                    v
                }
            };
            inst.elems.push(items);
        }
        for (name, kind, index) in m.exports.iter().map(|e| (&e.name, e.kind, e.index)) {
            let x = match kind {
                ExternKind::Func => Extern::Func(inst.funcs[index as usize]),
                ExternKind::Table => Extern::Table(inst.tables[index as usize]),
                ExternKind::Memory => Extern::Memory(inst.mems[index as usize]),
                ExternKind::Global => Extern::Global(inst.globals[index as usize]),
                ExternKind::Tag => Extern::Tag(inst.tags[index as usize]),
            };
            inst.exports.push((name.clone(), x));
        }
        // Desplazamientos de los segmentos activos (con la instancia aun aparte).
        let mut elem_off = Vec::with_capacity(m.elems.len());
        for e in &m.elems {
            elem_off.push(match &e.mode {
                ElemMode::Active { offset, .. } => self.eval_const(&inst, &offset.ops).map_err(InstantiateError::Trap)?.0,
                _ => 0,
            });
        }
        let mut data_off = Vec::with_capacity(m.datas.len());
        for d in &m.datas {
            data_off.push(match &d.mode {
                DataMode::Active { offset, .. } => self.eval_const(&inst, &offset.ops).map_err(InstantiateError::Trap)?.0,
                _ => 0,
            });
        }
        let placed = place(&mut self.instances, &mut self.slots.instances, inst);
        assert_eq!(placed, inst_idx, "las funciones de la instancia ya la nombran por este indice");
        self.slots.note(Node::Instance(placed));
        // Segmentos activos: elementos y despues datos, en orden; una trampa detiene la instanciacion.
        for (i, e) in m.elems.iter().enumerate() {
            match &e.mode {
                ElemMode::Active { table, .. } => {
                    let off = elem_off[i];
                    let n = self.instances[inst_idx as usize].elems[i].len() as u64;
                    if *table < m.num_imported_tables {
                        self.slots.journal = None;
                    }
                    self.table_init(inst_idx, *table, i as u32, off, 0, n).map_err(InstantiateError::Trap)?;
                    self.instances[inst_idx as usize].elems[i] = Vec::new();
                }
                ElemMode::Declarative => self.instances[inst_idx as usize].elems[i] = Vec::new(),
                ElemMode::Passive => {}
            }
        }
        for (i, d) in m.datas.iter().enumerate() {
            if let DataMode::Active { mem, .. } = &d.mode {
                let off = data_off[i];
                let n = d.range.len() as u64;
                self.memory_init(inst_idx, *mem, i as u32, off, 0, n).map_err(InstantiateError::Trap)?;
                self.instances[inst_idx as usize].data_dropped[i] = true;
            }
        }
        if let Some(s) = m.start {
            self.slots.journal = None;
            let f = self.instances[inst_idx as usize].funcs[s as usize];
            // Sin marco propio (una importada) nada retendria la instancia mientras corre.
            let pinned = self.pin(Node::Instance(inst_idx));
            let r = self.call(f, &[], host);
            self.unpin(pinned);
            r.map_err(InstantiateError::Trap)?;
        }
        Ok(inst_idx)
    }

    /// Evalua una expresion constante: (bits bajos, bits altos de un v128).
    fn eval_const(&mut self, inst: &Instance, ops: &[ConstOp]) -> Result<(u64, u64), Trap> {
        let mut st: Vec<(u64, u64)> = Vec::new();
        for op in ops {
            let v = match op {
                ConstOp::I32(v) => (*v as u32 as u64, 0),
                ConstOp::I64(v) => (*v as u64, 0),
                ConstOp::F32(v) => (*v as u64, 0),
                ConstOp::F64(v) => (*v, 0),
                ConstOp::V128(b) => {
                    let x = u128::from_le_bytes(*b);
                    (x as u64, (x >> 64) as u64)
                }
                ConstOp::RefNull(_) => (0, 0),
                ConstOp::RefFunc(f) => (inst.funcs[*f as usize] as u64 + 1, 0),
                ConstOp::GlobalGet(g) => {
                    let gi = &self.globals[inst.globals[*g as usize] as usize];
                    (gi.lo, gi.hi)
                }
                ConstOp::I32Add | ConstOp::I32Sub | ConstOp::I32Mul | ConstOp::I64Add | ConstOp::I64Sub | ConstOp::I64Mul => {
                    let b = st.pop().unwrap_or_default().0;
                    let a = st.pop().unwrap_or_default().0;
                    let r = match op {
                        ConstOp::I32Add => (a as u32).wrapping_add(b as u32) as u64,
                        ConstOp::I32Sub => (a as u32).wrapping_sub(b as u32) as u64,
                        ConstOp::I32Mul => (a as u32).wrapping_mul(b as u32) as u64,
                        ConstOp::I64Add => a.wrapping_add(b),
                        ConstOp::I64Sub => a.wrapping_sub(b),
                        _ => a.wrapping_mul(b),
                    };
                    (r, 0)
                }
                ConstOp::RefI31 => (crate::gc::TAG_I31 | (st.pop().unwrap_or_default().0 & 0x7fff_ffff), 0),
                ConstOp::AnyConvertExtern | ConstOp::ExternConvertAny => st.pop().unwrap_or_default(),
                ConstOp::StructNew(t) | ConstOp::StructNewDefault(t) => {
                    let ty = inst.types[*t as usize];
                    let n = match self.registry.types.get(ty as usize).map(|t| &t.composite) {
                        Some(CompositeType::Struct(f)) => f.len(),
                        _ => 0,
                    };
                    let default = matches!(op, ConstOp::StructNewDefault(_));
                    let vals = if default { Vec::new() } else { st.split_off(st.len().saturating_sub(n)) };
                    (self.const_struct(ty, &vals, default)?, 0)
                }
                ConstOp::ArrayNewFixed(t, n) => {
                    let ty = inst.types[*t as usize];
                    let vals = st.split_off(st.len().saturating_sub(*n as usize));
                    (self.const_array(ty, &vals)?, 0)
                }
                ConstOp::ArrayNew(t) | ConstOp::ArrayNewDefault(t) => {
                    let ty = inst.types[*t as usize];
                    let n = st.pop().unwrap_or_default().0 as u32 as u64;
                    let v = if matches!(op, ConstOp::ArrayNew(_)) { Some(st.pop().unwrap_or_default()) } else { None };
                    (self.const_array_fill(ty, n, v)?, 0)
                }
            };
            st.push(v);
        }
        Ok(st.pop().unwrap_or_default())
    }

    // ---------- operaciones de segmentos (tambien las usa el interprete) ----------

    pub(crate) fn table_init(&mut self, inst: u32, table: u32, elem: u32, d: u64, s: u64, n: u64) -> Result<(), Trap> {
        let i = &self.instances[inst as usize];
        let seg = &i.elems[elem as usize];
        let t = &mut self.tables[i.tables[table as usize] as usize];
        let oob = Trap::new(TrapKind::TableOutOfBounds);
        if s.checked_add(n).is_none_or(|e| e > seg.len() as u64) || d.checked_add(n).is_none_or(|e| e > t.elems.len() as u64) {
            return Err(oob);
        }
        t.elems[d as usize..(d + n) as usize].copy_from_slice(&seg[s as usize..(s + n) as usize]);
        Ok(())
    }

    pub(crate) fn memory_init(&mut self, inst: u32, mem: u32, data: u32, d: u64, s: u64, n: u64) -> Result<(), Trap> {
        let i = &self.instances[inst as usize];
        let dseg = &i.module.module.datas[data as usize];
        let bytes: &[u8] = if i.data_dropped[data as usize] { &[] } else { &i.module.module.bytes[dseg.range.clone()] };
        let mm = &mut self.memories[i.mems[mem as usize] as usize];
        if s.checked_add(n).is_none_or(|e| e > bytes.len() as u64) || d.checked_add(n).is_none_or(|e| e > mm.byte_len()) {
            return Err(Trap::new(TrapKind::MemoryOutOfBounds));
        }
        mm.view().put(d, &bytes[s as usize..(s + n) as usize])
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        let total: u64 = self.memories.iter().map(|m| m.charged).sum::<u64>() + self.tables.iter().map(|t| t.charged).sum::<u64>() + self.heap_bytes() as u64;
        self.release(total);
    }
}

/// Presupuesto de memoria lineal compartido por varios almacenes (por ejemplo, todo un proceso): cada
/// memoria se cobra al crearse y al crecer, antes de reservar, y se devuelve al soltar su almacen.
#[derive(Debug, Default)]
pub struct MemoryBudget {
    used: std::sync::atomic::AtomicU64,
    cap: std::sync::atomic::AtomicU64,
}

impl MemoryBudget {
    pub fn new(cap: u64) -> MemoryBudget {
        MemoryBudget { used: 0.into(), cap: cap.into() }
    }

    pub fn set_cap(&self, cap: u64) {
        self.cap.store(cap, std::sync::atomic::Ordering::Relaxed);
    }

    pub fn cap(&self) -> u64 {
        self.cap.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn used(&self) -> u64 {
        self.used.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Cobra `n` bytes si caben.
    pub fn try_charge(&self, n: u64) -> bool {
        use std::sync::atomic::Ordering;
        let cap = self.cap();
        self.used.try_update(Ordering::AcqRel, Ordering::Acquire, |u| u.checked_add(n).filter(|t| *t <= cap)).is_ok()
    }

    pub fn release(&self, n: u64) {
        use std::sync::atomic::Ordering;
        let _ = self.used.try_update(Ordering::AcqRel, Ordering::Acquire, |u| Some(u.saturating_sub(n)));
    }
}

/// Hace crecer una memoria; `None` si pasa del maximo o no hay memoria.
impl rsm_shmem::Budget for MemoryBudget {
    fn try_charge(&self, n: u64) -> bool {
        MemoryBudget::try_charge(self, n)
    }
    fn release(&self, n: u64) {
        MemoryBudget::release(self, n)
    }
}

pub(crate) fn grow_memory(data: &mut Vec<u8>, max_pages: u64, delta: u64) -> Option<u64> {
    let old = data.len() as u64 / limits::PAGE_SIZE;
    let new = old.checked_add(delta)?;
    if new > max_pages {
        return None;
    }
    let bytes = usize::try_from(new * limits::PAGE_SIZE).ok()?;
    data.try_reserve_exact(bytes - data.len()).ok()?;
    data.resize(bytes, 0);
    Some(old)
}

pub(crate) fn grow_table(elems: &mut Vec<u64>, max: Option<u64>, delta: u64, init: u64) -> Option<u64> {
    let old = elems.len() as u64;
    let new = old.checked_add(delta)?;
    if new > max.unwrap_or(u32::MAX as u64).min(limits::MAX_TABLE_SIZE) {
        return None;
    }
    elems.try_reserve_exact(delta as usize).ok()?;
    elems.resize(new as usize, init);
    Some(old)
}
