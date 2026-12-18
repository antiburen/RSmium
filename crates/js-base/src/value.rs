//! Valor JS de 8 bytes (NaN-boxing sin `unsafe`) y claves de propiedad.

use std::fmt;

// Interno de rsm-js: lo usa tambien el heap (`CodeId`).
#[doc(hidden)]
#[macro_export]
macro_rules! ids {
    ($($(#[$m:meta])* $n:ident),* $(,)?) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, PartialOrd, Ord, Default)]
        pub struct $n(pub u32);
    )*};
}
pub use ids;
ids!(StrId, SymId, BigId, ObjId, CellId, ShapeId);

const SPECIAL: u64 = 0xFFF9 << 48;
const T_STR: u64 = 0xFFFA;
const T_SYM: u64 = 0xFFFB;
const T_BIG: u64 = 0xFFFC;
const T_OBJ: u64 = 0xFFFD;
const T_CELL: u64 = 0xFFFE;

/// Valor JavaScript. Es `Copy` y no mantiene vivo lo que referencia: para
/// conservarlo fuera de una llamada hay que crear una raiz con `Runtime::root`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Value(u64);

/// Vista desempaquetada para `match`.
#[derive(Clone, Copy, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum V {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(StrId),
    Sym(SymId),
    Big(BigId),
    Obj(ObjId),
    Cell(CellId),
    /// Hueco de array, variable en zona muerta temporal o marca interna.
    Empty,
}

impl Value {
    pub const UNDEFINED: Value = Value(SPECIAL);
    pub const NULL: Value = Value(SPECIAL | 1);
    pub const FALSE: Value = Value(SPECIAL | 2);
    pub const TRUE: Value = Value(SPECIAL | 3);
    #[doc(hidden)] // interno de rsm-js
    pub const EMPTY: Value = Value(SPECIAL | 4);
    /// Excepcion no capturable: interrupcion del anfitrion.
    #[doc(hidden)] // interno de rsm-js
    pub const TERMINATE: Value = Value(SPECIAL | 5);

    #[inline(always)]
    pub fn number(n: f64) -> Value {
        if n.is_nan() { Value(0x7FF8 << 48) } else { Value(n.to_bits()) }
    }
    /// Resultado de una operacion aritmetica sobre valores del motor. Los NaN que generan
    /// las operaciones basicas no llevan datos, asi que no se confunden con las etiquetas.
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn num(n: f64) -> Value {
        let b = n.to_bits();
        debug_assert!(b < SPECIAL);
        Value(b)
    }
    #[inline(always)]
    pub fn boolean(b: bool) -> Value {
        if b { Value::TRUE } else { Value::FALSE }
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn int(n: i32) -> Value {
        Value((n as f64).to_bits())
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn str(s: StrId) -> Value {
        Value(T_STR << 48 | s.0 as u64)
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn sym(s: SymId) -> Value {
        Value(T_SYM << 48 | s.0 as u64)
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn big(s: BigId) -> Value {
        Value(T_BIG << 48 | s.0 as u64)
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn obj(s: ObjId) -> Value {
        Value(T_OBJ << 48 | s.0 as u64)
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn cell(s: CellId) -> Value {
        Value(T_CELL << 48 | s.0 as u64)
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn bits(self) -> u64 {
        self.0
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn v(self) -> V {
        if self.0 < SPECIAL {
            return V::Num(f64::from_bits(self.0));
        }
        let id = self.0 as u32;
        match self.0 >> 48 {
            T_STR => V::Str(StrId(id)),
            T_SYM => V::Sym(SymId(id)),
            T_BIG => V::Big(BigId(id)),
            T_OBJ => V::Obj(ObjId(id)),
            T_CELL => V::Cell(CellId(id)),
            _ => match id {
                0 => V::Undef,
                1 => V::Null,
                2 => V::Bool(false),
                3 => V::Bool(true),
                _ => V::Empty,
            },
        }
    }
    #[inline(always)]
    pub fn is_number(self) -> bool {
        self.0 < SPECIAL
    }
    #[inline(always)]
    pub fn as_number(self) -> Option<f64> {
        if self.0 < SPECIAL { Some(f64::from_bits(self.0)) } else { None }
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn as_obj(self) -> Option<ObjId> {
        if self.0 >> 48 == T_OBJ { Some(ObjId(self.0 as u32)) } else { None }
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn as_str(self) -> Option<StrId> {
        if self.0 >> 48 == T_STR { Some(StrId(self.0 as u32)) } else { None }
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn as_cell(self) -> Option<CellId> {
        if self.0 >> 48 == T_CELL { Some(CellId(self.0 as u32)) } else { None }
    }
    /// Indice de array si el valor es un entero en `0..2^32-1`.
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn as_index(self) -> Option<u32> {
        let n = self.as_number()?;
        let i = n as u32;
        if i as f64 == n && i != u32::MAX { Some(i) } else { None }
    }
    #[inline(always)]
    pub fn is_undefined(self) -> bool {
        self == Value::UNDEFINED
    }
    #[inline(always)]
    pub fn is_null(self) -> bool {
        self == Value::NULL
    }
    #[inline(always)]
    pub fn is_nullish(self) -> bool {
        self.0 & !1 == SPECIAL
    }
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn is_empty(self) -> bool {
        self == Value::EMPTY
    }
    /// Marca que no es un valor JS: celda (accesores en las ranuras) o EMPTY.
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn is_internal(self) -> bool {
        self.0 >> 48 == T_CELL || self.0 == SPECIAL | 4
    }
    #[inline(always)]
    pub fn is_string(self) -> bool {
        self.0 >> 48 == T_STR
    }
    #[inline(always)]
    pub fn is_object(self) -> bool {
        self.0 >> 48 == T_OBJ
    }
    pub fn is_symbol(self) -> bool {
        self.0 >> 48 == T_SYM
    }
    pub fn is_bigint(self) -> bool {
        self.0 >> 48 == T_BIG
    }
    pub fn as_bool(self) -> Option<bool> {
        match self {
            Value::TRUE => Some(true),
            Value::FALSE => Some(false),
            _ => None,
        }
    }
    /// Verdadero si apunta a algo gestionado por el GC.
    #[inline(always)]
    #[doc(hidden)] // interno de rsm-js
    pub fn is_heap(self) -> bool {
        self.0 >= T_STR << 48
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.v())
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Value {
        Value::number(n)
    }
}
impl From<i32> for Value {
    fn from(n: i32) -> Value {
        Value::int(n)
    }
}
impl From<u32> for Value {
    fn from(n: u32) -> Value {
        Value::number(n as f64)
    }
}
impl From<bool> for Value {
    fn from(b: bool) -> Value {
        Value::boolean(b)
    }
}

/// Clave de propiedad. `Str` siempre es una cadena internada que no es un
/// indice canonico; esos van en `Index` (0..=2^32-2).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[doc(hidden)] // interno de rsm-js
pub enum PropKey {
    Str(StrId),
    Sym(SymId),
    Index(u32),
}

/// Hasher para identificadores internos (no controlados por el contenido).
#[derive(Default, Clone, Copy)]
#[doc(hidden)] // interno de rsm-js
pub struct IdHasher(u64);
impl std::hash::Hasher for IdHasher {
    fn finish(&self) -> u64 {
        self.0 ^ (self.0 >> 32)
    }
    fn write(&mut self, b: &[u8]) {
        for &x in b {
            self.write_u64(x as u64);
        }
    }
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n as u64);
    }
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64);
    }
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}
/// Hasher rapido para claves elegidas por el script: parte de una semilla aleatoria
/// del proceso para que no se puedan preparar colisiones.
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-js
pub struct SeedHasher(u64, u64);
impl SeedHasher {
    #[inline]
    fn mix(&mut self, n: u64) {
        let p = (self.0 ^ n) as u128 * self.1 as u128;
        self.0 = p as u64 ^ (p >> 64) as u64;
    }
}
impl std::hash::Hasher for SeedHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0 ^ self.0.rotate_right(29)
    }
    fn write(&mut self, b: &[u8]) {
        let (chunks, rest) = b.as_chunks::<8>();
        for c in chunks {
            self.mix(u64::from_le_bytes(*c));
        }
        let mut x = [0; 8];
        x[..rest.len()].copy_from_slice(rest);
        self.mix(u64::from_le_bytes(x) ^ (b.len() as u64).rotate_left(56));
    }
    #[inline]
    fn write_u8(&mut self, n: u8) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn write_u16(&mut self, n: u16) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.mix(n);
    }
    #[inline]
    fn write_isize(&mut self, n: isize) {
        self.write_u64(n as u64);
    }
    #[inline]
    fn write_usize(&mut self, n: usize) {
        self.write_u64(n as u64);
    }
}
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-js
pub struct SeedBuild(u64, u64);
impl Default for SeedBuild {
    fn default() -> SeedBuild {
        static SEED: std::sync::OnceLock<(u64, u64)> = std::sync::OnceLock::new();
        let s = SEED.get_or_init(|| {
            use std::hash::{BuildHasher, Hasher};
            let r = || std::collections::hash_map::RandomState::new().build_hasher().finish();
            (r(), r() | 1)
        });
        SeedBuild(s.0, s.1)
    }
}
impl std::hash::BuildHasher for SeedBuild {
    type Hasher = SeedHasher;
    #[inline]
    fn build_hasher(&self) -> SeedHasher {
        SeedHasher(self.0, self.1)
    }
}
#[doc(hidden)] // interno de rsm-js
pub type SeedMap<K, T> = std::collections::HashMap<K, T, SeedBuild>;

#[doc(hidden)] // interno de rsm-js
pub type IdBuild = std::hash::BuildHasherDefault<IdHasher>;
#[doc(hidden)] // interno de rsm-js
pub type IdMap<K, T> = std::collections::HashMap<K, T, IdBuild>;
#[doc(hidden)] // interno de rsm-js
pub type IdSet<K> = std::collections::HashSet<K, IdBuild>;

impl Default for Value {
    fn default() -> Value {
        Value::UNDEFINED
    }
}
