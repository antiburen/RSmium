//! Heap por arenas con handles indexados, shapes compartidos y GC mark-sweep
//! con marcado iterativo.

use crate::bigint::Big;
use crate::bytecode::{Handler, Op, UpDesc};
use crate::regexp::Regex;
use crate::strings::{Str, StrBuf, View};
use crate::value::*;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

ids!(CodeId);

/// Longitud maxima de una cadena en unidades UTF-16.
pub(crate) const MAX_STR_LEN: usize = 1 << 28;
/// Por debajo de esta longitud la concatenacion copia en vez de crear un rope.
const ROPE_MIN: usize = 40;
/// Propiedades a partir de las cuales un objeto pasa a modo diccionario.
const DICT_THRESHOLD: u32 = 96;
/// Transiciones maximas por shape antes de dejar de compartir.
const MAX_TRANSITIONS: usize = 256;
const CACHE_SIZE: usize = 1 << 12;

pub(crate) const A_W: u8 = 1;
pub(crate) const A_E: u8 = 2;
pub(crate) const A_C: u8 = 4;
pub(crate) const A_ACC: u8 = 8;
pub(crate) const A_WEC: u8 = 7;
pub(crate) const A_WC: u8 = 5;

pub(crate) struct Arena<T> {
    pub items: Vec<T>,
    free: Vec<u32>,
    live: Vec<u64>,
    marks: Vec<u64>,
}

impl<T: Default> Arena<T> {
    fn new() -> Arena<T> {
        Arena { items: Vec::new(), free: Vec::new(), live: Vec::new(), marks: Vec::new() }
    }
    fn alloc(&mut self, v: T) -> u32 {
        let i = match self.free.pop() {
            Some(i) => {
                self.items[i as usize] = v;
                i
            }
            None => {
                self.items.push(v);
                if self.items.len() > self.live.len() * 64 {
                    self.live.push(0);
                    self.marks.push(0);
                }
                self.items.len() as u32 - 1
            }
        };
        self.live[i as usize / 64] |= 1 << (i % 64);
        i
    }
    #[inline]
    fn mark(&mut self, i: u32) -> bool {
        let Some(w) = self.marks.get_mut(i as usize / 64) else { return false };
        let b = 1u64 << (i % 64);
        let new = *w & b == 0;
        *w |= b;
        new
    }
    fn is_marked(&self, i: u32) -> bool {
        self.marks.get(i as usize / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
    pub fn is_live(&self, i: u32) -> bool {
        self.live.get(i as usize / 64).is_some_and(|w| w & (1 << (i % 64)) != 0)
    }
    /// Libera lo no marcado y borra las marcas. `f` ve cada elemento liberado.
    fn sweep(&mut self, mut f: impl FnMut(u32, T)) {
        for w in 0..self.live.len() {
            let mut dead = self.live[w] & !self.marks[w];
            self.live[w] &= self.marks[w];
            self.marks[w] = 0;
            while dead != 0 {
                let i = (w * 64) as u32 + dead.trailing_zeros();
                dead &= dead - 1;
                f(i, std::mem::take(&mut self.items[i as usize]));
                self.free.push(i);
            }
        }
    }
    pub fn count(&self) -> usize {
        self.items.len() - self.free.len()
    }
}

#[derive(Default)]
pub(crate) struct Symbol {
    pub desc: Option<StrId>,
    /// Nombre privado de clase: invisible para la reflexion.
    pub private: bool,
    /// Clave en el registro global de `Symbol.for`.
    pub registered: bool,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct CellData(pub Value, pub Value);

impl Default for Value {
    fn default() -> Value {
        Value::UNDEFINED
    }
}
impl Default for Str {
    fn default() -> Str {
        Str::EMPTY
    }
}

#[derive(Default)]
pub(crate) struct DictTable {
    pub map: HashMap<PropKey, (u32, u8, u32)>,
    pub order: Vec<Option<PropKey>>,
    pub free_slots: Vec<u32>,
    pub nslots: u32,
}

#[derive(Default)]
pub(crate) struct Shape {
    parent: ShapeId,
    key: Option<PropKey>,
    attrs: u8,
    pub count: u32,
    table: Option<Box<IdMap<PropKey, (u32, u8)>>>,
    trans: Vec<(PropKey, u8, ShapeId)>,
    trans_map: Option<Box<IdMap<(PropKey, u8), ShapeId>>>,
    pub dict: Option<Box<DictTable>>,
}
pub(crate) const ROOT_SHAPE: ShapeId = ShapeId(0);

pub(crate) mod oflags {
    pub const EXTENSIBLE: u8 = 1;
    pub const CALLABLE: u8 = 2;
    pub const CTOR: u8 = 4;
    /// Tiene propiedades con clave de indice fuera de `elems`.
    pub const SPARSE: u8 = 8;
    /// Array cuya longitud no es escribible.
    pub const LEN_RO: u8 = 16;
    /// Emula `undefined` (document.all).
    pub const HTMLDDA: u8 = 32;
}

#[derive(Default)]
pub(crate) struct Object {
    pub shape: ShapeId,
    pub proto: Value,
    pub slots: Vec<Value>,
    pub elems: Vec<Value>,
    pub kind: Kind,
    pub flags: u8,
    /// Longitud de los arrays.
    pub len: u32,
}

pub(crate) type NativeFn = fn(&mut crate::Runtime, Args) -> Result<Value, Value>;

/// Argumentos de una funcion nativa: residen en la pila de la VM.
#[derive(Clone, Copy)]
pub(crate) struct Args {
    pub this: Value,
    pub base: u32,
    pub argc: u32,
    /// EMPTY si no es una construccion.
    pub new_target: Value,
    pub callee: ObjId,
}

pub(crate) struct Code {
    pub ops: Vec<Op>,
    pub keys: Vec<PropKey>,
    pub consts: Rc<UnitData>,
    pub handlers: Vec<Handler>,
    pub pos: Vec<u8>,
    pub nparams: u16,
    pub nregs: u16,
    pub length: u16,
    pub flags: u16,
    pub name: StrId,
    pub args_reg: u16,
    pub rest_reg: u16,
    pub upvals: Vec<UpDesc>,
    pub src: (u32, u32),
    pub children: Vec<CodeId>,
    pub evals: Vec<crate::bytecode::EvalSite>,
    pub templates: Vec<Vec<(Option<StrId>, StrId)>>,
    pub tpl_cache: RefCell<Vec<Value>>,
}

/// Datos compartidos por las funciones de una misma unidad de compilacion.
pub(crate) struct UnitData {
    pub consts: Vec<Value>,
    pub source: Rc<Source>,
    /// Declaraciones globales de la unidad.
    pub globals: Vec<(StrId, crate::bytecode::GlobalKind)>,
    /// Codigo de `eval`: sus variables globales son configurables.
    pub eval: bool,
    epoch: Cell<u32>,
}
impl UnitData {
    pub fn new(consts: Vec<Value>, source: Rc<Source>, globals: Vec<(StrId, crate::bytecode::GlobalKind)>, eval: bool) -> UnitData {
        UnitData { consts, source, globals, eval, epoch: Cell::new(0) }
    }
}

pub(crate) struct Source {
    pub name: String,
    pub text: Str,
    /// Posicion de inicio de cada linea.
    pub lines: Vec<u32>,
}
impl Source {
    pub fn new(name: &str, text: &[u16]) -> Source {
        let mut lines = vec![0];
        let mut i = 0;
        while i < text.len() {
            let c = text[i];
            if c == 13 && text.get(i + 1) == Some(&10) {
                i += 1;
            }
            if crate::strings::is_newline(c) {
                lines.push(i as u32 + 1);
            }
            i += 1;
        }
        Source { name: name.into(), text: Str::from_u16(text), lines }
    }
    /// Linea y columna, ambas desde 1.
    pub fn line_col(&self, pos: u32) -> (u32, u32) {
        let l = self.lines.partition_point(|&s| s <= pos).max(1);
        (l as u32, pos - self.lines[l - 1] + 1)
    }
}

pub(crate) struct FuncData {
    pub code: Rc<Code>,
    pub code_id: CodeId,
    pub upvals: Rc<[Value]>,
    pub home: Value,
    /// Funcion que inicializa los campos de instancia (clases).
    pub fields: Value,
    /// Metodos privados de instancia: (nombre, valor, banderas DP_*).
    pub priv_methods: Vec<(SymId, Value, u8)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum GenState {
    Start,
    Suspended,
    Running,
    Done,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum CoKind {
    Generator,
    Async,
    AsyncGen,
}
pub(crate) struct GenData {
    pub kind: CoKind,
    pub state: GenState,
    pub regs: Vec<Value>,
    pub pc: u32,
    pub func: ObjId,
    pub this: Value,
    pub new_target: Value,
    /// Promesa resultado (funciones async).
    pub promise: Value,
    /// Peticiones pendientes de un generador asincrono: (modo, valor, promesa).
    pub queue: VecDeque<(u8, Value, Value)>,
    /// La corrutina esta suspendida en un `await`.
    pub awaiting: bool,
    /// El ultimo valor cedido es un resultado de iterador ya formado (yield*).
    pub raw: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum Cap {
    /// Promesa nativa: se resuelve directamente.
    Promise(ObjId),
    Funcs(Value, Value),
    /// Reanuda una corrutina suspendida en `await`.
    Co(ObjId),
}
#[derive(Clone, Copy)]
pub(crate) struct Reaction {
    pub on_ok: Value,
    pub on_err: Value,
    pub cap: Cap,
}
#[derive(Default)]
pub(crate) struct PromiseData {
    /// 0 pendiente, 1 cumplida, 2 rechazada.
    pub state: u8,
    pub value: Value,
    pub reactions: Vec<Reaction>,
    pub handled: bool,
    /// Ya se resolvio con otra promesa o thenable.
    pub locked: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum MapKey {
    V(u64),
    Big(bool, Vec<u32>),
}
#[derive(Default)]
pub(crate) struct MapData {
    /// Clave EMPTY: entrada borrada.
    pub entries: Vec<(Value, Value)>,
    pub index: HashMap<MapKey, u32>,
    pub live: u32,
    /// Iteradores activos, para reajustarlos al compactar.
    pub iters: Vec<ObjId>,
    /// Compactacion bloqueada (recorrido nativo en curso).
    pub lock: u32,
}

pub(crate) struct BufData {
    pub data: Vec<u8>,
    pub detached: bool,
}
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum TKind {
    I8,
    U8,
    U8C,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
    I64,
    U64,
}
impl TKind {
    pub fn size(self) -> usize {
        match self {
            TKind::I8 | TKind::U8 | TKind::U8C => 1,
            TKind::I16 | TKind::U16 => 2,
            TKind::I32 | TKind::U32 | TKind::F32 => 4,
            _ => 8,
        }
    }
}
#[derive(Clone, Copy)]
pub(crate) struct TypedData {
    pub buffer: ObjId,
    pub offset: usize,
    /// En elementos (bytes en DataView); None si sigue la longitud del buffer.
    pub length: Option<usize>,
    pub kind: TKind,
}

pub(crate) struct IterData {
    pub kind: u8,
    pub target: Value,
    pub index: usize,
    pub extra: Value,
}
pub(crate) struct ForInData {
    pub obj: Value,
    pub keys: Vec<PropKey>,
    pub i: usize,
}
pub(crate) struct RegExpData {
    pub re: Rc<Regex>,
    pub source: StrId,
    pub flags: StrId,
}

#[derive(Default)]
pub(crate) enum Kind {
    #[default]
    Plain,
    Array,
    Func(Box<FuncData>),
    /// funcion, selector, dato asociado
    Native(NativeFn, i32, Value),
    /// Funcion del anfitrion: indice en la tabla del runtime.
    HostFn(u32),
    /// destino, this, argumentos
    Bound(Box<(Value, Value, Vec<Value>)>),
    Error,
    /// Envoltorio de primitivo.
    Prim(Value),
    Date(f64),
    RegExp(Box<RegExpData>),
    Map(Box<MapData>),
    Set(Box<MapData>),
    WeakMap(Box<HashMap<u64, Value>>),
    WeakSet(Box<HashMap<u64, Value>>),
    WeakRef(Value),
    Promise(Box<PromiseData>),
    Gen(Box<GenData>),
    /// destino, manejador (NULL si revocado)
    Proxy(Value, Value),
    Buffer(Box<BufData>),
    Typed(Box<TypedData>),
    DataView(Box<TypedData>),
    /// Celdas de los parametros mapeados (EMPTY si no hay).
    Arguments(Box<Vec<Value>>),
    Iter(Box<IterData>),
    ForIn(Box<ForInData>),
    /// clase, dato opaco
    Host(u32, u64),
}

pub(crate) struct Heap {
    pub strs: Arena<Str>,
    /// Bit 0: clave canonica no indice; bit 1: esta en la tabla de internado.
    str_flags: Vec<u8>,
    pub syms: Arena<Symbol>,
    pub bigs: Arena<Big>,
    pub objs: Arena<Object>,
    pub cells: Arena<CellData>,
    pub shapes: Arena<Shape>,
    pub codes: Arena<Option<Rc<Code>>>,
    intern: HashMap<StrKey, StrId>,
    cache: Vec<(ShapeId, PropKey, u32, u8)>,
    /// Bytes estimados en uso.
    pub bytes: usize,
    pub threshold: usize,
    /// Limite vigente: el configurado mas un margen si la pagina ya lo habia agotado.
    pub limit: usize,
    pub base_limit: usize,
    pub gc_pending: bool,
    pub stress: bool,
    pub gc_count: u64,
    gray: Vec<Gray>,
    weak: Vec<ObjId>,
    epoch: u32,
    /// Cadenas fijas (atomos) que nunca se liberan.
    pub pinned: u32,
    /// (clase, dato) de objetos del anfitrion liberados, pendientes de finalizar.
    pub finalize: Vec<(u32, u64)>,
}

struct StrKey(Str);
impl std::hash::Hash for StrKey {
    fn hash<H: std::hash::Hasher>(&self, h: &mut H) {
        match self.0.view() {
            View::L1(b) => b.hash(h),
            View::U16(b) => b.hash(h),
        }
    }
}
impl PartialEq for StrKey {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl Eq for StrKey {}

#[derive(Clone, Copy)]
enum Gray {
    Obj(ObjId),
    Cell(CellId),
    Str(StrId),
    Code(CodeId),
}

const NO_CACHE: (ShapeId, PropKey, u32, u8) = (ShapeId(u32::MAX), PropKey::Index(0), 0, 0);
/// Marca de ausencia en la cache de busquedas.
const ABSENT: u32 = u32::MAX;

/// Indice de array canonico ("0", "123"; no "01" ni "4294967295").
pub(crate) fn index_of(v: View<'_>) -> Option<u32> {
    let n = v.len();
    if n == 0 || n > 10 {
        return None;
    }
    let first = v.at(0)?;
    if first == 48 {
        return (n == 1).then_some(0);
    }
    let mut x = 0u64;
    for c in v.iter() {
        if !(48..58).contains(&c) {
            return None;
        }
        x = x * 10 + (c - 48) as u64;
    }
    (x < u32::MAX as u64).then_some(x as u32)
}

impl Heap {
    pub fn new(limit: usize) -> Heap {
        let mut h = Heap {
            strs: Arena::new(),
            str_flags: Vec::new(),
            syms: Arena::new(),
            bigs: Arena::new(),
            objs: Arena::new(),
            cells: Arena::new(),
            shapes: Arena::new(),
            codes: Arena::new(),
            intern: HashMap::new(),
            cache: vec![NO_CACHE; CACHE_SIZE],
            bytes: 0,
            threshold: (limit / 8).clamp(64 << 10, 4 << 20),
            limit,
            base_limit: limit,
            gc_pending: false,
            stress: false,
            gc_count: 0,
            gray: Vec::new(),
            weak: Vec::new(),
            epoch: 0,
            pinned: 0,
            finalize: Vec::new(),
        };
        h.shapes.alloc(Shape::default());
        h
    }

    /// Anota memoria usada. Devuelve false si se supera el limite.
    #[inline]
    pub fn charge(&mut self, n: usize) -> bool {
        self.bytes = self.bytes.saturating_add(n);
        if self.bytes > self.threshold {
            self.gc_pending = true;
        }
        self.bytes <= self.limit
    }

    // ---- cadenas ----
    pub fn alloc_str(&mut self, s: Str) -> StrId {
        self.charge(24 + s.ext_bytes());
        let i = self.strs.alloc(s);
        if self.str_flags.len() <= i as usize {
            self.str_flags.resize(i as usize + 1, 0);
        }
        self.str_flags[i as usize] = 0;
        StrId(i)
    }
    /// Cadena canonica con ese contenido.
    pub fn intern(&mut self, s: Str) -> StrId {
        let key = StrKey(s);
        if let Some(&id) = self.intern.get(&key) {
            return id;
        }
        let is_key = index_of(key.0.view()).is_none();
        let id = self.alloc_str(key.0.clone());
        self.charge(48);
        self.str_flags[id.0 as usize] = 2 | is_key as u8;
        self.intern.insert(key, id);
        id
    }
    pub fn intern_str(&mut self, s: &str) -> StrId {
        self.intern(Str::from_utf8(s))
    }
    #[inline]
    pub fn is_key(&self, s: StrId) -> bool {
        self.str_flags.get(s.0 as usize).is_some_and(|f| f & 1 != 0)
    }
    pub fn str_len(&self, s: StrId) -> usize {
        self.strs.items[s.0 as usize].len()
    }
    /// Contenido plano de la cadena (aplana los ropes).
    pub fn str(&mut self, id: StrId) -> Str {
        if let Str::Rope(..) = self.strs.items[id.0 as usize] {
            self.flatten(id);
        }
        self.strs.items[id.0 as usize].clone()
    }
    /// Contenido si ya es plano.
    pub fn str_flat(&self, id: StrId) -> Option<&Str> {
        match &self.strs.items[id.0 as usize] {
            Str::Rope(..) => None,
            s => Some(s),
        }
    }
    fn flatten(&mut self, id: StrId) {
        let Str::Rope(_, _, len, wide) = self.strs.items[id.0 as usize] else { return };
        let mut buf = if wide { StrBuf::U16(Vec::with_capacity(len as usize)) } else { StrBuf::with_capacity(len as usize) };
        let mut stack = vec![id];
        while let Some(s) = stack.pop() {
            match &self.strs.items[s.0 as usize] {
                &Str::Rope(a, b, ..) => {
                    stack.push(b);
                    stack.push(a);
                }
                flat => buf.push_str(flat),
            }
        }
        let s = buf.finish();
        self.charge(s.ext_bytes());
        self.strs.items[id.0 as usize] = s;
    }
    /// Concatena; None si el resultado excede la longitud maxima.
    pub fn concat(&mut self, a: StrId, b: StrId) -> Option<StrId> {
        let (la, lb) = (self.str_len(a), self.str_len(b));
        if la == 0 {
            return Some(b);
        }
        if lb == 0 {
            return Some(a);
        }
        let len = la + lb;
        if len > MAX_STR_LEN {
            return None;
        }
        if len < ROPE_MIN {
            let (sa, sb) = (self.str(a), self.str(b));
            let mut buf = StrBuf::with_capacity(len);
            buf.push_str(&sa);
            buf.push_str(&sb);
            return Some(self.alloc_str(buf.finish()));
        }
        let wide = |s: &Str| matches!(s, Str::U16(_) | Str::Rope(_, _, _, true));
        let w = wide(&self.strs.items[a.0 as usize]) || wide(&self.strs.items[b.0 as usize]);
        Some(self.alloc_str(Str::Rope(a, b, len as u32, w)))
    }

    // ---- shapes ----
    /// Busca una propiedad propia: (ranura, atributos).
    #[inline]
    pub fn lookup(&mut self, shape: ShapeId, key: PropKey) -> Option<(u32, u8)> {
        let sh = &self.shapes.items[shape.0 as usize];
        if sh.count == 0 {
            return None;
        }
        if let Some(d) = &sh.dict {
            return d.map.get(&key).map(|e| (e.0, e.1));
        }
        let kh = match key {
            PropKey::Str(s) => s.0,
            PropKey::Sym(s) => s.0.wrapping_mul(31) ^ 0x5555,
            PropKey::Index(i) => i ^ 0xAAAA,
        };
        let h = (shape.0.wrapping_mul(0x9E37_79B1) ^ kh.wrapping_mul(0x85EB_CA6B)) as usize >> 7 & (CACHE_SIZE - 1);
        let c = self.cache[h];
        if c.0 == shape && c.1 == key {
            return (c.2 != ABSENT).then_some((c.2, c.3));
        }
        let r = self.lookup_slow(shape, key);
        self.cache[h] = (shape, key, r.map_or(ABSENT, |x| x.0), r.map_or(0, |x| x.1));
        r
    }
    fn lookup_slow(&mut self, shape: ShapeId, key: PropKey) -> Option<(u32, u8)> {
        let sh = &self.shapes.items[shape.0 as usize];
        if let Some(t) = &sh.table {
            return t.get(&key).copied();
        }
        if sh.count > 8 {
            let mut t: IdMap<PropKey, (u32, u8)> = IdMap::default();
            let mut s = shape;
            while s != ROOT_SHAPE {
                let x = &self.shapes.items[s.0 as usize];
                if let Some(k) = x.key {
                    t.insert(k, (x.count - 1, x.attrs));
                }
                s = x.parent;
            }
            let r = t.get(&key).copied();
            self.charge(t.len() * 24 + 32);
            self.shapes.items[shape.0 as usize].table = Some(Box::new(t));
            return r;
        }
        let mut s = shape;
        while s != ROOT_SHAPE {
            let x = &self.shapes.items[s.0 as usize];
            if x.key == Some(key) {
                return Some((x.count - 1, x.attrs));
            }
            s = x.parent;
        }
        None
    }
    fn to_dict(&mut self, o: ObjId) {
        let shape = self.objs.items[o.0 as usize].shape;
        if self.shapes.items[shape.0 as usize].dict.is_some() {
            return;
        }
        let keys = self.shape_keys(shape);
        let mut d = DictTable::default();
        for (i, (k, a)) in keys.into_iter().enumerate() {
            d.map.insert(k, (i as u32, a, i as u32));
            d.order.push(Some(k));
        }
        d.nslots = d.order.len() as u32;
        self.charge(d.order.len() * 48 + 96);
        let count = d.order.len() as u32;
        let id = self.shapes.alloc(Shape { count, dict: Some(Box::new(d)), ..Shape::default() });
        self.objs.items[o.0 as usize].shape = ShapeId(id);
    }
    fn shape_keys(&self, shape: ShapeId) -> Vec<(PropKey, u8)> {
        let sh = &self.shapes.items[shape.0 as usize];
        if let Some(d) = &sh.dict {
            return d.order.iter().flatten().map(|k| (*k, d.map.get(k).map_or(0, |e| e.1))).collect();
        }
        let mut v = Vec::with_capacity(sh.count as usize);
        let mut s = shape;
        while s != ROOT_SHAPE {
            let x = &self.shapes.items[s.0 as usize];
            if let Some(k) = x.key {
                v.push((k, x.attrs));
            }
            s = x.parent;
        }
        v.reverse();
        v
    }
    /// Claves propias en orden de insercion.
    pub fn own_shape_keys(&self, o: ObjId) -> Vec<(PropKey, u8)> {
        self.shape_keys(self.objs.items[o.0 as usize].shape)
    }
    /// Anade una propiedad que no existe.
    pub fn add_prop(&mut self, o: ObjId, key: PropKey, attrs: u8, v: Value) {
        let shape = self.objs.items[o.0 as usize].shape;
        let sh = &self.shapes.items[shape.0 as usize];
        let shared = sh.dict.is_none()
            && sh.count < DICT_THRESHOLD
            && !matches!(key, PropKey::Index(_))
            && (sh.trans.len() < 8 || sh.trans_map.as_ref().is_none_or(|m| m.len() < MAX_TRANSITIONS));
        if shared {
            let found = match &sh.trans_map {
                Some(m) => m.get(&(key, attrs)).copied(),
                None => sh.trans.iter().find(|t| t.0 == key && t.1 == attrs).map(|t| t.2),
            };
            let next = match found {
                Some(n) => n,
                None => {
                    let count = sh.count + 1;
                    let n = ShapeId(self.shapes.alloc(Shape { parent: shape, key: Some(key), attrs, count, ..Shape::default() }));
                    self.charge(96);
                    let sh = &mut self.shapes.items[shape.0 as usize];
                    if let Some(m) = &mut sh.trans_map {
                        m.insert((key, attrs), n);
                    } else if sh.trans.len() >= 8 {
                        let mut m: IdMap<(PropKey, u8), ShapeId> = sh.trans.drain(..).map(|t| ((t.0, t.1), t.2)).collect();
                        m.insert((key, attrs), n);
                        sh.trans_map = Some(Box::new(m));
                    } else {
                        sh.trans.push((key, attrs, n));
                    }
                    n
                }
            };
            let ob = &mut self.objs.items[o.0 as usize];
            ob.shape = next;
            ob.slots.push(v);
            self.charge(8);
            return;
        }
        self.to_dict(o);
        let ob = &mut self.objs.items[o.0 as usize];
        let sh = &mut self.shapes.items[ob.shape.0 as usize];
        sh.count += 1;
        let Some(d) = &mut sh.dict else { return };
        let slot = d.free_slots.pop().unwrap_or_else(|| {
            d.nslots += 1;
            d.nslots - 1
        });
        d.map.insert(key, (slot, attrs, d.order.len() as u32));
        d.order.push(Some(key));
        if ob.slots.len() <= slot as usize {
            ob.slots.resize(slot as usize + 1, Value::EMPTY);
        }
        ob.slots[slot as usize] = v;
        if matches!(key, PropKey::Index(_)) {
            ob.flags |= oflags::SPARSE;
        }
        self.charge(64);
    }
    pub fn remove_prop(&mut self, o: ObjId, key: PropKey) {
        self.to_dict(o);
        let ob = &mut self.objs.items[o.0 as usize];
        let sh = &mut self.shapes.items[ob.shape.0 as usize];
        let Some(d) = &mut sh.dict else { return };
        let Some((slot, _, ord)) = d.map.remove(&key) else { return };
        sh.count -= 1;
        d.order[ord as usize] = None;
        d.free_slots.push(slot);
        ob.slots[slot as usize] = Value::EMPTY;
        // Compacta el orden cuando la mitad son huecos.
        if d.order.len() > 16 && d.order.len() > d.map.len() * 2 {
            d.order.retain(|k| k.is_some());
            for (i, k) in d.order.iter().enumerate() {
                if let Some(e) = k.and_then(|k| d.map.get_mut(&k)) {
                    e.2 = i as u32;
                }
            }
        }
    }
    pub fn set_attrs(&mut self, o: ObjId, key: PropKey, attrs: u8) {
        self.to_dict(o);
        let shape = self.objs.items[o.0 as usize].shape;
        if let Some(d) = &mut self.shapes.items[shape.0 as usize].dict
            && let Some(e) = d.map.get_mut(&key)
        {
            e.1 = attrs;
        }
    }

    // ---- reservas ----
    pub fn alloc_obj(&mut self, o: Object) -> ObjId {
        self.charge(96);
        ObjId(self.objs.alloc(o))
    }
    pub fn alloc_cell(&mut self, a: Value, b: Value) -> CellId {
        self.charge(16);
        CellId(self.cells.alloc(CellData(a, b)))
    }
    pub fn alloc_sym(&mut self, s: Symbol) -> SymId {
        self.charge(16);
        SymId(self.syms.alloc(s))
    }
    pub fn alloc_big(&mut self, b: Big) -> BigId {
        self.charge(32 + b.mag.len() * 4);
        BigId(self.bigs.alloc(b))
    }
    pub fn alloc_code(&mut self, c: Rc<Code>) -> CodeId {
        self.charge(160 + c.ops.len() * 8 + c.keys.len() * 8 + c.pos.len());
        CodeId(self.codes.alloc(Some(c)))
    }
    #[inline]
    pub fn obj(&self, o: ObjId) -> &Object {
        &self.objs.items[o.0 as usize]
    }
    #[inline]
    pub fn obj_mut(&mut self, o: ObjId) -> &mut Object {
        &mut self.objs.items[o.0 as usize]
    }
    #[inline]
    pub fn cell(&self, c: CellId) -> Value {
        self.cells.items[c.0 as usize].0
    }
    #[inline]
    pub fn set_cell(&mut self, c: CellId, v: Value) {
        self.cells.items[c.0 as usize].0 = v;
    }

    // ---- recoleccion ----
    #[inline]
    pub fn mark(&mut self, v: Value) {
        if !v.is_heap() {
            return;
        }
        match v.v() {
            V::Obj(o) => {
                if self.objs.mark(o.0) {
                    self.gray.push(Gray::Obj(o));
                }
            }
            V::Str(s) => {
                if self.strs.mark(s.0) && matches!(self.strs.items[s.0 as usize], Str::Rope(..)) {
                    self.gray.push(Gray::Str(s));
                }
            }
            V::Cell(c) => {
                if self.cells.mark(c.0) {
                    self.gray.push(Gray::Cell(c));
                }
            }
            V::Sym(s) => {
                if self.syms.mark(s.0)
                    && let Some(d) = self.syms.items[s.0 as usize].desc
                {
                    self.mark(Value::str(d));
                }
            }
            V::Big(b) => {
                self.bigs.mark(b.0);
            }
            _ => {}
        }
    }
    pub fn mark_key(&mut self, k: PropKey) {
        match k {
            PropKey::Str(s) => {
                self.strs.mark(s.0);
            }
            PropKey::Sym(s) => self.mark(Value::sym(s)),
            PropKey::Index(_) => {}
        }
    }
    pub fn mark_code(&mut self, c: CodeId) {
        if self.codes.mark(c.0) {
            self.gray.push(Gray::Code(c));
        }
    }
    pub fn mark_shape(&mut self, mut s: ShapeId) {
        while self.shapes.mark(s.0) {
            let sh = &self.shapes.items[s.0 as usize];
            let (key, parent) = (sh.key, sh.parent);
            if let Some(d) = &sh.dict {
                let keys: Vec<PropKey> = d.order.iter().flatten().copied().collect();
                for k in keys {
                    self.mark_key(k);
                }
            }
            if let Some(k) = key {
                self.mark_key(k);
            }
            s = parent;
        }
    }

    fn trace_obj(&mut self, id: ObjId) {
        // Se extraen temporalmente los vectores para no clonar.
        let ob = &mut self.objs.items[id.0 as usize];
        let (shape, proto) = (ob.shape, ob.proto);
        let slots = std::mem::take(&mut ob.slots);
        let elems = std::mem::take(&mut ob.elems);
        let kind = std::mem::take(&mut ob.kind);
        self.mark_shape(shape);
        self.mark(proto);
        for &v in slots.iter().chain(&elems) {
            self.mark(v);
        }
        match &kind {
            Kind::Plain | Kind::Array | Kind::Error | Kind::Date(_) | Kind::Buffer(_) | Kind::Host(..) | Kind::HostFn(_) => {}
            Kind::Func(f) => {
                self.mark_code(f.code_id);
                for &v in f.upvals.iter() {
                    self.mark(v);
                }
                self.mark(f.home);
                self.mark(f.fields);
                for &(s, v, _) in &f.priv_methods {
                    self.mark(Value::sym(s));
                    self.mark(v);
                }
            }
            &Kind::Native(_, _, v) | &Kind::Prim(v) => self.mark(v),
            Kind::Bound(b) => {
                self.mark(b.0);
                self.mark(b.1);
                for &v in &b.2 {
                    self.mark(v);
                }
            }
            Kind::RegExp(r) => {
                self.mark(Value::str(r.source));
                self.mark(Value::str(r.flags));
            }
            Kind::Map(m) | Kind::Set(m) => {
                for &(k, v) in &m.entries {
                    self.mark(k);
                    self.mark(v);
                }
            }
            Kind::WeakMap(_) | Kind::WeakSet(_) | Kind::WeakRef(_) => self.weak.push(id),
            Kind::Promise(p) => {
                self.mark(p.value);
                for r in &p.reactions {
                    self.mark_reaction(r);
                }
            }
            Kind::Gen(g) => {
                for &v in &g.regs {
                    self.mark(v);
                }
                self.mark(Value::obj(g.func));
                self.mark(g.this);
                self.mark(g.new_target);
                self.mark(g.promise);
                for &(_, v, p) in &g.queue {
                    self.mark(v);
                    self.mark(p);
                }
            }
            &Kind::Proxy(a, b) => {
                self.mark(a);
                self.mark(b);
            }
            Kind::Typed(t) | Kind::DataView(t) => self.mark(Value::obj(t.buffer)),
            Kind::Arguments(v) => {
                for &c in v.iter() {
                    self.mark(c);
                }
            }
            Kind::Iter(i) => {
                self.mark(i.target);
                self.mark(i.extra);
            }
            Kind::ForIn(f) => {
                self.mark(f.obj);
                for &k in &f.keys {
                    self.mark_key(k);
                }
            }
        }
        let ob = &mut self.objs.items[id.0 as usize];
        ob.slots = slots;
        ob.elems = elems;
        ob.kind = kind;
    }
    pub fn mark_reaction(&mut self, r: &Reaction) {
        self.mark(r.on_ok);
        self.mark(r.on_err);
        match r.cap {
            Cap::Promise(o) | Cap::Co(o) => self.mark(Value::obj(o)),
            Cap::Funcs(a, b) => {
                self.mark(a);
                self.mark(b);
            }
        }
    }

    fn drain(&mut self) {
        while let Some(g) = self.gray.pop() {
            match g {
                Gray::Obj(o) => self.trace_obj(o),
                Gray::Cell(c) => {
                    let d = self.cells.items[c.0 as usize];
                    self.mark(d.0);
                    self.mark(d.1);
                }
                Gray::Str(s) => {
                    if let Str::Rope(a, b, ..) = self.strs.items[s.0 as usize] {
                        self.mark(Value::str(a));
                        self.mark(Value::str(b));
                    }
                }
                Gray::Code(c) => {
                    let Some(code) = self.codes.items[c.0 as usize].clone() else { continue };
                    self.strs.mark(code.name.0);
                    for &k in &code.keys {
                        self.mark_key(k);
                    }
                    for &ch in &code.children {
                        self.mark_code(ch);
                    }
                    for t in &code.templates {
                        for &(a, b) in t {
                            if let Some(a) = a {
                                self.strs.mark(a.0);
                            }
                            self.strs.mark(b.0);
                        }
                    }
                    for &v in code.tpl_cache.borrow().iter() {
                        self.mark(v);
                    }
                    if code.consts.epoch.get() != self.epoch {
                        code.consts.epoch.set(self.epoch);
                        for &v in &code.consts.consts {
                            self.mark(v);
                        }
                    }
                }
            }
        }
    }

    fn is_marked(&self, v: Value) -> bool {
        match v.v() {
            V::Obj(o) => self.objs.is_marked(o.0),
            V::Sym(s) => self.syms.is_marked(s.0),
            V::Str(s) => self.strs.is_marked(s.0),
            V::Big(b) => self.bigs.is_marked(b.0),
            V::Cell(c) => self.cells.is_marked(c.0),
            _ => true,
        }
    }

    /// Empieza un ciclo: tras esto se marcan las raices con `mark` y se llama a `finish_gc`.
    pub fn begin_gc(&mut self) {
        self.epoch = self.epoch.wrapping_add(1).max(1);
        self.gray.clear();
        self.weak.clear();
        for i in 0..self.pinned {
            self.strs.mark(i);
        }
        self.shapes.mark(0);
    }

    pub fn finish_gc(&mut self) {
        self.drain();
        // Efemerones: el valor de un WeakMap vive solo si vive su clave.
        loop {
            let mut found = Vec::new();
            for &w in &self.weak {
                if let Kind::WeakMap(m) = &self.objs.items[w.0 as usize].kind {
                    for (&k, &v) in m.iter() {
                        if v.is_heap() && self.is_marked(key_value(k)) && !self.is_marked(v) {
                            found.push(v);
                        }
                    }
                }
            }
            if found.is_empty() {
                break;
            }
            for v in found {
                self.mark(v);
            }
            self.drain();
        }
        for w in std::mem::take(&mut self.weak) {
            let mut kind = std::mem::take(&mut self.objs.items[w.0 as usize].kind);
            match &mut kind {
                Kind::WeakMap(m) | Kind::WeakSet(m) => m.retain(|&k, _| self.is_marked(key_value(k))),
                Kind::WeakRef(t) if !self.is_marked(*t) => *t = Value::UNDEFINED,
                _ => {}
            }
            self.objs.items[w.0 as usize].kind = kind;
        }
        // Barrido.
        let mut bytes = 0usize;
        let strs = &self.strs;
        self.intern.retain(|_, id| strs.is_marked(id.0));
        self.strs.sweep(|_, _| {});
        for (i, s) in self.strs.items.iter().enumerate() {
            if self.strs.is_live(i as u32) {
                bytes += 24 + s.ext_bytes();
            }
        }
        bytes += self.intern.len() * 48;
        self.syms.sweep(|_, _| {});
        self.bigs.sweep(|_, _| {});
        self.cells.sweep(|_, _| {});
        bytes += self.syms.count() * 16 + self.cells.count() * 16;
        let finalize = &mut self.finalize;
        self.objs.sweep(|_, o| {
            match o.kind {
                Kind::Host(class, data) => finalize.push((class, data)),
                Kind::HostFn(i) => finalize.push((u32::MAX, i as u64)),
                _ => {}
            }
        });
        // Los iteradores muertos se retiran de sus colecciones.
        let mut dead_iters: Vec<(u32, Vec<ObjId>)> = Vec::new();
        for (i, o) in self.objs.items.iter().enumerate() {
            if !self.objs.is_live(i as u32) {
                continue;
            }
            bytes += 96 + (o.slots.capacity() + o.elems.capacity()) * 8;
            bytes += match &o.kind {
                Kind::Map(m) | Kind::Set(m) => {
                    if m.iters.iter().any(|it| !self.objs.is_live(it.0)) {
                        dead_iters.push((i as u32, m.iters.iter().copied().filter(|it| self.objs.is_live(it.0)).collect()));
                    }
                    m.entries.capacity() * 16 + m.index.capacity() * 48
                }
                Kind::Buffer(b) => b.data.capacity(),
                Kind::Gen(g) => g.regs.capacity() * 8 + 96,
                Kind::Func(f) => f.upvals.len() * 8 + 64,
                Kind::WeakMap(m) | Kind::WeakSet(m) => m.capacity() * 24,
                Kind::Promise(p) => p.reactions.capacity() * 40 + 48,
                Kind::ForIn(f) => f.keys.capacity() * 8,
                Kind::Bound(b) => b.2.capacity() * 8 + 40,
                // Compartido entre objetos: se reparte.
                Kind::RegExp(r) => r.re.bytes() / Rc::strong_count(&r.re).max(1) + 32,
                _ => 0,
            };
        }
        for (i, v) in dead_iters {
            if let Kind::Map(m) | Kind::Set(m) = &mut self.objs.items[i as usize].kind {
                m.iters = v;
            }
        }
        for b in self.bigs.items.iter() {
            bytes += 32 + b.mag.len() * 4;
        }
        self.codes.sweep(|_, _| {});
        let mut units: IdSet<usize> = IdSet::default();
        for c in self.codes.items.iter().flatten() {
            if units.insert(Rc::as_ptr(&c.consts) as usize) {
                let src = &c.consts.source;
                bytes += c.consts.consts.len() * 8 + src.text.ext_bytes() + src.lines.len() * 4;
            }
            bytes += 160 + c.ops.len() * 8 + c.keys.len() * 8 + c.pos.len();
        }
        self.shapes.sweep(|_, _| {});
        for i in 0..self.shapes.items.len() {
            if !self.shapes.is_live(i as u32) {
                continue;
            }
            let mut trans = std::mem::take(&mut self.shapes.items[i].trans);
            trans.retain(|t| self.shapes.is_live(t.2.0));
            let mut tm = self.shapes.items[i].trans_map.take();
            if let Some(m) = &mut tm {
                m.retain(|_, s| self.shapes.is_live(s.0));
            }
            let sh = &mut self.shapes.items[i];
            bytes += 96 + sh.table.as_ref().map_or(0, |t| t.len() * 24 + 32) + sh.dict.as_ref().map_or(0, |d| d.order.len() * 48 + 96);
            sh.trans = trans;
            sh.trans_map = tm;
        }
        self.cache.fill(NO_CACHE);
        self.bytes = bytes;
        let room = self.limit.saturating_sub(bytes);
        self.threshold = bytes + (bytes / 2).clamp(256 << 10, 64 << 20).min(room / 2).max(self.base_limit / 64);
        self.gc_pending = self.stress;
        self.gc_count += 1;
    }
}

/// Claves de colecciones debiles: los bits del valor (objeto o simbolo).
pub(crate) fn key_value(bits: u64) -> Value {
    let id = bits as u32;
    if bits >> 32 == 1 { Value::sym(SymId(id)) } else { Value::obj(ObjId(id)) }
}
pub(crate) fn weak_key(v: Value) -> Option<u64> {
    match v.v() {
        V::Obj(o) => Some(o.0 as u64),
        V::Sym(s) => Some(1 << 32 | s.0 as u64),
        _ => None,
    }
}
