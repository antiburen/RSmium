//! Estructura de un modulo decodificado y validado.

use crate::types::{GlobalType, HeapType, MemoryType, RefType, SubType, TableType, TagType, ValType};
use std::ops::Range;

/// Tipo de lo que se importa o exporta.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ExternKind {
    Func,
    Table,
    Memory,
    Global,
    Tag,
}

/// Descripcion de una importacion.
#[derive(Clone, PartialEq, Debug)]
pub enum ImportDesc {
    /// Indice de tipo.
    Func(u32),
    Table(TableType),
    Memory(MemoryType),
    Global(GlobalType),
    Tag(TagType),
}

impl ImportDesc {
    pub fn kind(&self) -> ExternKind {
        match self {
            ImportDesc::Func(_) => ExternKind::Func,
            ImportDesc::Table(_) => ExternKind::Table,
            ImportDesc::Memory(_) => ExternKind::Memory,
            ImportDesc::Global(_) => ExternKind::Global,
            ImportDesc::Tag(_) => ExternKind::Tag,
        }
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Import {
    pub module: String,
    pub name: String,
    pub desc: ImportDesc,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Export {
    pub name: String,
    pub kind: ExternKind,
    pub index: u32,
}

/// Instruccion de una expresion constante.
#[derive(Clone, PartialEq, Debug)]
pub enum ConstOp {
    I32(i32),
    I64(i64),
    F32(u32),
    F64(u64),
    V128([u8; 16]),
    RefNull(HeapType),
    RefFunc(u32),
    GlobalGet(u32),
    I32Add,
    I32Sub,
    I32Mul,
    I64Add,
    I64Sub,
    I64Mul,
    StructNew(u32),
    StructNewDefault(u32),
    ArrayNew(u32),
    ArrayNewDefault(u32),
    ArrayNewFixed(u32, u32),
    RefI31,
    AnyConvertExtern,
    ExternConvertAny,
}

/// Expresion constante (inicializadores de globales, tablas y desplazamientos de segmentos).
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ConstExpr {
    pub ops: Vec<ConstOp>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Table {
    pub ty: TableType,
    /// Valor inicial de los elementos (si no, null).
    pub init: Option<ConstExpr>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct Global {
    pub ty: GlobalType,
    pub init: ConstExpr,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ElemMode {
    Passive,
    Active { table: u32, offset: ConstExpr },
    Declarative,
}

#[derive(Clone, PartialEq, Debug)]
pub enum ElemItems {
    Funcs(Vec<u32>),
    Exprs(Vec<ConstExpr>),
}

#[derive(Clone, PartialEq, Debug)]
pub struct ElemSegment {
    pub mode: ElemMode,
    pub ty: RefType,
    pub items: ElemItems,
}

impl ElemSegment {
    pub fn len(&self) -> usize {
        match &self.items {
            ElemItems::Funcs(f) => f.len(),
            ElemItems::Exprs(e) => e.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, PartialEq, Debug)]
pub enum DataMode {
    Passive,
    Active { mem: u32, offset: ConstExpr },
}

#[derive(Clone, PartialEq, Debug)]
pub struct DataSegment {
    pub mode: DataMode,
    /// Bytes dentro de [`Module::bytes`].
    pub range: Range<usize>,
}

/// Cuerpo de una funcion definida.
#[derive(Clone, PartialEq, Debug)]
pub struct FuncBody {
    /// Locales declaradas (sin los parametros), agrupadas como en el binario.
    pub locals: Vec<(u32, ValType)>,
    /// Instrucciones dentro de [`Module::bytes`] (tras las locales, hasta el `end` incluido).
    pub code: Range<usize>,
}

#[derive(Clone, PartialEq, Debug)]
pub struct CustomSection {
    pub name: String,
    /// Contenido (sin el nombre) dentro de [`Module::bytes`].
    pub range: Range<usize>,
}

/// Modulo decodificado y validado.
#[derive(Clone, Debug, Default)]
pub struct Module {
    pub bytes: Vec<u8>,
    pub types: Vec<SubType>,
    pub imports: Vec<Import>,
    /// Indice de tipo de cada funcion (primero las importadas).
    pub funcs: Vec<u32>,
    pub num_imported_funcs: u32,
    /// Tablas (primero las importadas, cuyo `init` es `None`).
    pub tables: Vec<Table>,
    pub num_imported_tables: u32,
    pub memories: Vec<MemoryType>,
    pub num_imported_memories: u32,
    /// Globales; las importadas tienen el inicializador vacio.
    pub globals: Vec<Global>,
    pub num_imported_globals: u32,
    pub tags: Vec<TagType>,
    pub num_imported_tags: u32,
    pub exports: Vec<Export>,
    pub start: Option<u32>,
    pub elems: Vec<ElemSegment>,
    pub datas: Vec<DataSegment>,
    pub data_count: Option<u32>,
    pub code: Vec<FuncBody>,
    pub customs: Vec<CustomSection>,
}

impl Module {
    /// Tipo de funcion de la funcion `f`.
    pub fn func_type(&self, f: u32) -> Option<&crate::types::FuncType> {
        let t = *self.funcs.get(f as usize)?;
        self.types.get(t as usize)?.func()
    }

    /// Contenido de una seccion personalizada.
    pub fn custom_bytes(&self, c: &CustomSection) -> &[u8] {
        &self.bytes[c.range.clone()]
    }

    pub fn data_bytes(&self, d: &DataSegment) -> &[u8] {
        &self.bytes[d.range.clone()]
    }
}
