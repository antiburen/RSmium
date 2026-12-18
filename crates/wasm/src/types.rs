//! Tipos de WebAssembly: valores, referencias (con las de GC y excepciones), funciones, estructuras,
//! arrays, tablas, memorias, globales y etiquetas, y la relacion de subtipos.

/// Tipo de valor.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ValType {
    I32,
    I64,
    F32,
    F64,
    V128,
    Ref(RefType),
}

/// Tipo de referencia: `(ref null? heap)`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RefType {
    pub nullable: bool,
    pub heap: HeapType,
}

/// Tipo de monton: uno abstracto o un tipo definido del modulo (indice).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HeapType {
    Func,
    Extern,
    Any,
    Eq,
    I31,
    Struct,
    Array,
    Exn,
    None,
    NoFunc,
    NoExtern,
    NoExn,
    /// Indice de tipo del modulo.
    Concrete(u32),
}

impl RefType {
    pub const FUNCREF: RefType = RefType { nullable: true, heap: HeapType::Func };
    pub const EXTERNREF: RefType = RefType { nullable: true, heap: HeapType::Extern };
    pub const EXNREF: RefType = RefType { nullable: true, heap: HeapType::Exn };
}

impl ValType {
    pub const FUNCREF: ValType = ValType::Ref(RefType::FUNCREF);
    pub const EXTERNREF: ValType = ValType::Ref(RefType::EXTERNREF);

    /// Si tiene valor por defecto (cero o null): todo menos las referencias no nulas.
    pub fn defaultable(self) -> bool {
        !matches!(self, ValType::Ref(RefType { nullable: false, .. }))
    }

    pub fn is_num(self) -> bool {
        matches!(self, ValType::I32 | ValType::I64 | ValType::F32 | ValType::F64)
    }

    pub fn is_ref(self) -> bool {
        matches!(self, ValType::Ref(_))
    }
}

/// Jerarquia a la que pertenece un tipo de monton abstracto.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hierarchy {
    Func,
    Extern,
    Any,
    Exn,
}

/// Tipo de almacen de un campo de estructura o array.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum StorageType {
    I8,
    I16,
    Val(ValType),
}

impl StorageType {
    /// Tipo con el que se lee el campo (los empaquetados se leen como i32).
    pub fn unpacked(self) -> ValType {
        match self {
            StorageType::I8 | StorageType::I16 => ValType::I32,
            StorageType::Val(v) => v,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct FieldType {
    pub storage: StorageType,
    pub mutable: bool,
}

/// Firma de funcion.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct FuncType {
    pub params: Vec<ValType>,
    pub results: Vec<ValType>,
}

/// Tipo compuesto.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum CompositeType {
    Func(FuncType),
    Struct(Vec<FieldType>),
    Array(FieldType),
}

/// Tipo definido: compuesto, con su supertipo declarado y si es final.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SubType {
    pub is_final: bool,
    pub supertype: Option<u32>,
    pub composite: CompositeType,
    /// Grupo recursivo: indice del primer tipo del grupo.
    pub rec_start: u32,
    /// Identidad canonica dentro del modulo: dos tipos son iguales si y solo si la tienen igual.
    pub canon: u32,
    /// Profundidad en la cadena de supertipos (0 sin supertipo).
    pub depth: u32,
}

impl SubType {
    pub fn func(&self) -> Option<&FuncType> {
        match &self.composite {
            CompositeType::Func(f) => Some(f),
            _ => None,
        }
    }
}

/// Limites de una tabla o memoria.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limits {
    pub min: u64,
    pub max: Option<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TableType {
    pub elem: RefType,
    pub limits: Limits,
    /// Tabla de 64 bits (memory64): indices i64.
    pub table64: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct MemoryType {
    pub limits: Limits,
    pub memory64: bool,
    pub shared: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct GlobalType {
    pub val: ValType,
    pub mutable: bool,
}

/// Etiqueta de excepcion: indice de un tipo de funcion sin resultados.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct TagType {
    pub type_index: u32,
}

/// Contexto de tipos de un modulo para comprobar subtipos.
pub trait TypeContext {
    fn sub_type(&self, idx: u32) -> Option<&SubType>;
}

impl TypeContext for [SubType] {
    fn sub_type(&self, idx: u32) -> Option<&SubType> {
        self.get(idx as usize)
    }
}

impl TypeContext for Vec<SubType> {
    fn sub_type(&self, idx: u32) -> Option<&SubType> {
        self.get(idx as usize)
    }
}

/// Jerarquia de un tipo de monton.
pub fn hierarchy<C: TypeContext + ?Sized>(ctx: &C, h: HeapType) -> Hierarchy {
    match h {
        HeapType::Func | HeapType::NoFunc => Hierarchy::Func,
        HeapType::Extern | HeapType::NoExtern => Hierarchy::Extern,
        HeapType::Exn | HeapType::NoExn => Hierarchy::Exn,
        HeapType::Any | HeapType::Eq | HeapType::I31 | HeapType::Struct | HeapType::Array | HeapType::None => Hierarchy::Any,
        HeapType::Concrete(i) => match ctx.sub_type(i).map(|t| &t.composite) {
            Some(CompositeType::Func(_)) => Hierarchy::Func,
            _ => Hierarchy::Any,
        },
    }
}

/// Tipo inferior de la jerarquia de `h` (`none`, `nofunc`, `noextern`, `noexn`).
pub fn bottom_of<C: TypeContext + ?Sized>(ctx: &C, h: HeapType) -> HeapType {
    match hierarchy(ctx, h) {
        Hierarchy::Func => HeapType::NoFunc,
        Hierarchy::Extern => HeapType::NoExtern,
        Hierarchy::Exn => HeapType::NoExn,
        Hierarchy::Any => HeapType::None,
    }
}

/// Tipo superior de la jerarquia de `h` (`func`, `extern`, `any`, `exn`).
pub fn top_of<C: TypeContext + ?Sized>(ctx: &C, h: HeapType) -> HeapType {
    match hierarchy(ctx, h) {
        Hierarchy::Func => HeapType::Func,
        Hierarchy::Extern => HeapType::Extern,
        Hierarchy::Exn => HeapType::Exn,
        Hierarchy::Any => HeapType::Any,
    }
}

/// `a <: b` entre tipos de monton.
pub fn heap_subtype<C: TypeContext + ?Sized>(ctx: &C, a: HeapType, b: HeapType) -> bool {
    use HeapType as H;
    if a == b {
        return true;
    }
    match (a, b) {
        (H::Concrete(x), H::Concrete(y)) => concrete_subtype(ctx, x, y),
        (H::Concrete(x), _) => {
            let Some(t) = ctx.sub_type(x) else { return false };
            matches!(
                (&t.composite, b),
                (CompositeType::Func(_), H::Func)
                    | (CompositeType::Struct(_), H::Struct | H::Eq | H::Any)
                    | (CompositeType::Array(_), H::Array | H::Eq | H::Any)
            )
        }
        (H::None, H::Concrete(y)) => matches!(ctx.sub_type(y).map(|t| &t.composite), Some(CompositeType::Struct(_) | CompositeType::Array(_))),
        (H::NoFunc, H::Concrete(y)) => matches!(ctx.sub_type(y).map(|t| &t.composite), Some(CompositeType::Func(_))),
        (_, H::Concrete(_)) => false,
        (H::None, H::Any | H::Eq | H::I31 | H::Struct | H::Array) => true,
        (H::I31 | H::Struct | H::Array, H::Eq | H::Any) => true,
        (H::Eq, H::Any) => true,
        (H::NoFunc, H::Func) => true,
        (H::NoExtern, H::Extern) => true,
        (H::NoExn, H::Exn) => true,
        _ => false,
    }
}

/// `x <: y` entre tipos definidos: igualdad canonica o supertipo declarado en la cadena.
pub fn concrete_subtype<C: TypeContext + ?Sized>(ctx: &C, x: u32, y: u32) -> bool {
    let Some(ty) = ctx.sub_type(y) else { return false };
    let target = ty.canon;
    let mut cur = x;
    // La cadena esta acotada por MAX_SUBTYPE_DEPTH (validado al decodificar).
    for _ in 0..=crate::limits::MAX_SUBTYPE_DEPTH + 1 {
        let Some(t) = ctx.sub_type(cur) else { return false };
        if t.canon == target {
            return true;
        }
        match t.supertype {
            Some(s) => cur = s,
            None => return false,
        }
    }
    false
}

pub fn ref_subtype<C: TypeContext + ?Sized>(ctx: &C, a: RefType, b: RefType) -> bool {
    (!a.nullable || b.nullable) && heap_subtype(ctx, a.heap, b.heap)
}

pub fn val_subtype<C: TypeContext + ?Sized>(ctx: &C, a: ValType, b: ValType) -> bool {
    match (a, b) {
        (ValType::Ref(x), ValType::Ref(y)) => ref_subtype(ctx, x, y),
        _ => a == b,
    }
}

pub fn storage_subtype<C: TypeContext + ?Sized>(ctx: &C, a: StorageType, b: StorageType) -> bool {
    match (a, b) {
        (StorageType::Val(x), StorageType::Val(y)) => val_subtype(ctx, x, y),
        _ => a == b,
    }
}

pub fn field_subtype<C: TypeContext + ?Sized>(ctx: &C, a: FieldType, b: FieldType) -> bool {
    if a.mutable != b.mutable {
        return false;
    }
    if a.mutable {
        storage_subtype(ctx, a.storage, b.storage) && storage_subtype(ctx, b.storage, a.storage)
    } else {
        storage_subtype(ctx, a.storage, b.storage)
    }
}

/// Si el compuesto `a` puede declararse subtipo de `b`.
pub fn composite_subtype<C: TypeContext + ?Sized>(ctx: &C, a: &CompositeType, b: &CompositeType) -> bool {
    match (a, b) {
        (CompositeType::Func(fa), CompositeType::Func(fb)) => {
            fa.params.len() == fb.params.len()
                && fa.results.len() == fb.results.len()
                && fa.params.iter().zip(&fb.params).all(|(x, y)| val_subtype(ctx, *y, *x))
                && fa.results.iter().zip(&fb.results).all(|(x, y)| val_subtype(ctx, *x, *y))
        }
        (CompositeType::Struct(sa), CompositeType::Struct(sb)) => sa.len() >= sb.len() && sa.iter().zip(sb).all(|(x, y)| field_subtype(ctx, *x, *y)),
        (CompositeType::Array(x), CompositeType::Array(y)) => field_subtype(ctx, *x, *y),
        _ => false,
    }
}

/// Limites de importacion: `a` encaja en `b` si su minimo no es menor y su maximo no es mayor.
pub fn limits_match(a: Limits, b: Limits) -> bool {
    if a.min < b.min {
        return false;
    }
    match (a.max, b.max) {
        (_, None) => true,
        (Some(x), Some(y)) => x <= y,
        (None, Some(_)) => false,
    }
}
