//! Estado del motor, conversiones de tipos, errores y recoleccion.

use crate::bigint::Big;
use crate::heap::*;
use crate::numconv;
use crate::object::Own;
use crate::strings::{Str, StrBuf, View};
use crate::value::*;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

pub(crate) type Res<T> = Result<T, Value>;

macro_rules! atoms {
    ($($id:ident = $s:expr),* $(,)?) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        #[repr(u32)]
        enum AtomIdx { $($id),* }
        /// Cadenas fijas: su identificador se conoce en compilacion.
        #[allow(dead_code)]
        pub(crate) mod atom {
            use crate::value::{PropKey, StrId};
            $(pub const $id: PropKey = PropKey::Str(StrId(super::AtomIdx::$id as u32));)*
        }
        const ATOMS: &[&str] = &[$($s),*];
    };
}
atoms! {
    EMPTY = "", LENGTH = "length", PROTOTYPE = "prototype", CONSTRUCTOR = "constructor", NAME = "name",
    MESSAGE = "message", STACK = "stack", CAUSE = "cause", TO_STRING = "toString", VALUE_OF = "valueOf",
    NEXT = "next", DONE = "done", VALUE = "value", RETURN = "return", THROW = "throw", THEN = "then",
    GET = "get", SET = "set", ENUMERABLE = "enumerable", CONFIGURABLE = "configurable", WRITABLE = "writable",
    CALLEE = "callee", INDEX = "index", INPUT = "input", GROUPS = "groups", INDICES = "indices",
    LAST_INDEX = "lastIndex", SOURCE = "source", FLAGS = "flags", RAW = "raw", ERRORS = "errors",
    TO_JSON = "toJSON", UNDEFINED = "undefined", NULL = "null", TRUE = "true", FALSE = "false",
    OBJECT = "object", FUNCTION = "function", NUMBER = "number", STRING = "string", BOOLEAN = "boolean",
    SYMBOL = "symbol", BIGINT = "bigint", DEFAULT = "default", EXEC = "exec", JOIN = "join",
    RESOLVE = "resolve", HAS = "has", ADD = "add", DELETE_PROPERTY = "deleteProperty",
    DEFINE_PROPERTY = "defineProperty", GET_OWN_PROPERTY_DESCRIPTOR = "getOwnPropertyDescriptor",
    OWN_KEYS = "ownKeys", APPLY = "apply", CONSTRUCT = "construct", GET_PROTOTYPE_OF = "getPrototypeOf",
    SET_PROTOTYPE_OF = "setPrototypeOf", IS_EXTENSIBLE = "isExtensible", PREVENT_EXTENSIONS = "preventExtensions",
    PROXY = "proxy", REVOKE = "revoke", STATUS = "status", REASON = "reason", FULFILLED = "fulfilled",
    REJECTED = "rejected", GLOBAL = "global", IGNORE_CASE = "ignoreCase", MULTILINE = "multiline",
    DOT_ALL = "dotAll", UNICODE = "unicode", UNICODE_SETS = "unicodeSets", STICKY = "sticky",
    HAS_INDICES = "hasIndices", BUFFER = "buffer", BYTE_LENGTH = "byteLength", BYTE_OFFSET = "byteOffset",
    NAN = "NaN", INFINITY = "Infinity", NEG_INFINITY = "-Infinity", ZERO = "0", GLOBAL_THIS = "globalThis",
    ANONYMOUS = "anonymous", EVAL = "eval", CALLER = "caller", ARGUMENTS = "arguments", SIZE = "size",
    KEYS = "keys", THIS = "this", AT = "at", MAX_BYTE_LENGTH = "maxByteLength",
}

pub(crate) mod sym {
    use crate::value::{PropKey, SymId};
    pub const ITERATOR: PropKey = PropKey::Sym(SymId(0));
    pub const ASYNC_ITERATOR: PropKey = PropKey::Sym(SymId(1));
    pub const HAS_INSTANCE: PropKey = PropKey::Sym(SymId(2));
    pub const TO_PRIMITIVE: PropKey = PropKey::Sym(SymId(3));
    pub const TO_STRING_TAG: PropKey = PropKey::Sym(SymId(4));
    pub const SPECIES: PropKey = PropKey::Sym(SymId(5));
    pub const IS_CONCAT_SPREADABLE: PropKey = PropKey::Sym(SymId(6));
    pub const UNSCOPABLES: PropKey = PropKey::Sym(SymId(7));
    pub const MATCH: PropKey = PropKey::Sym(SymId(8));
    pub const MATCH_ALL: PropKey = PropKey::Sym(SymId(9));
    pub const REPLACE: PropKey = PropKey::Sym(SymId(10));
    pub const SEARCH: PropKey = PropKey::Sym(SymId(11));
    pub const SPLIT: PropKey = PropKey::Sym(SymId(12));
    pub const DISPOSE: PropKey = PropKey::Sym(SymId(13));
    pub const ASYNC_DISPOSE: PropKey = PropKey::Sym(SymId(14));
    pub const NAMES: [&str; 15] = [
        "iterator",
        "asyncIterator",
        "hasInstance",
        "toPrimitive",
        "toStringTag",
        "species",
        "isConcatSpreadable",
        "unscopables",
        "match",
        "matchAll",
        "replace",
        "search",
        "split",
        "dispose",
        "asyncDispose",
    ];
}

/// Prototipos y objetos intrinsecos.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum P {
    Object,
    Function,
    Array,
    String,
    Number,
    Boolean,
    Symbol,
    BigInt,
    Error,
    EvalError,
    RangeError,
    ReferenceError,
    SyntaxError,
    TypeError,
    UriError,
    AggregateError,
    Iterator,
    AsyncIterator,
    ArrayIter,
    StringIter,
    MapIter,
    SetIter,
    RegExpIter,
    Generator,
    AsyncGenerator,
    GeneratorFn,
    AsyncGeneratorFn,
    AsyncFn,
    Promise,
    PromiseCtor,
    RegExp,
    Date,
    Map,
    Set,
    WeakMap,
    WeakSet,
    WeakRef,
    ArrayBuffer,
    SharedArrayBuffer,
    SharedArrayBufferCtor,
    DataView,
    TypedArray,
    TypedArrayCtor,
    Int8,
    Uint8,
    Uint8C,
    Int16,
    Uint16,
    Int32,
    Uint32,
    F32,
    F64,
    BigI64,
    BigU64,
    F16,
    ArrayCtor,
    EvalFn,
    ThrowTypeError,
    AsyncFromSync,
    ArrayValues,
    ArrayIterNext,
    MapIterNext,
    SetIterNext,
    GeneratorNext,
    /// Accesor de Array[Symbol.species].
    ArraySpecies,
    RegExpCtor,
    RegExpExec,
    IntlLocale,
    IntlCollator,
    IntlNumberFormat,
    IntlDateTimeFormat,
    IntlPluralRules,
    IntlRelativeTimeFormat,
    IntlListFormat,
    IntlDisplayNames,
    IntlSegmenter,
    IntlSegments,
    IntlDurationFormat,
    IntlSegmentIter,
    FinRegistry,
    /// El constructor `Error` (de el se lee `Error.stackTraceLimit`).
    ErrorCtor,
    /// %IteratorHelperPrototype% y %WrapForValidIteratorPrototype%.
    IteratorHelper,
    WrapIterator,
    SuppressedError,
    DisposableStack,
    AsyncDisposableStack,
    Count,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ErrKind {
    Error,
    Range,
    Reference,
    Syntax,
    Type,
    Uri,
    Eval,
}

pub(crate) struct Frame {
    pub pc: u32,
    pub base: u32,
    /// Siempre una funcion de bytecode.
    pub func: ObjId,
    pub this: Value,
    pub new_target: Value,
    /// Posicion absoluta en la pila donde dejar el resultado.
    pub dst: u32,
    pub flags: u8,
    /// Corrutina (generador o funcion async) a la que pertenece el marco.
    pub co: Option<ObjId>,
    /// Con [`F_REALM`]: realm al que se vuelve al retirar el marco.
    pub realm: u16,
}
pub(crate) const F_CONSTRUCT: u8 = 1;
pub(crate) const F_RESUMED: u8 = 2;
/// El marco cambio de realm al entrar.
pub(crate) const F_REALM: u8 = 4;
pub(crate) const NO_DST: u32 = u32::MAX;

/// Unidades de un nombre que un mensaje de error muestra enteras. V8 escribe enteras las cadenas
/// (medido en Chrome 159 hasta 16 M), pero una clave de cientos de MB se copiaria entera en cada
/// error: las mas largas se abrevian como V8 abrevia las descripciones de simbolo.
const ERR_KEY_MAX: usize = 1024;
/// V8 (medido en Chrome 159): una descripcion de simbolo de mas de 128 unidades se escribe como
/// sus primeras 56, `...<omitted>...` y las ultimas 56.
const ERR_SYMBOL_MAX: usize = 128;
const ERR_CLIP_SIDE: usize = 56;
/// V8 (medido en Chrome 159): un BigInt de mas de 100 palabras de 64 bits no se escribe.
const ERR_BIGINT_BITS: usize = 100 * 64;
const BIG_TOO_LARGE: &str = "<a very large BigInt>";

/// Un nombre o texto de la pagina para un mensaje de error, acotado como una clave.
pub(crate) fn clip_name(v: View<'_>) -> String {
    clip(v, ERR_KEY_MAX)
}

/// `v` como texto si cabe en `max` unidades; si no, solo su principio y su final (lo demas ni se
/// convierte).
fn clip(v: View<'_>, max: usize) -> String {
    let n = v.len();
    if n <= max {
        return v.to_utf8();
    }
    format!("{}...<omitted>...{}", v.slice(0, ERR_CLIP_SIDE).to_utf8(), v.slice(n - ERR_CLIP_SIDE, n).to_utf8())
}

pub(crate) enum Job {
    Reaction(Reaction, bool, Value),
    /// promesa, objeto con `then`, funcion `then`
    Thenable(ObjId, Value, Value),
    /// Funcion a llamar sin argumentos (queueMicrotask).
    Call(Value),
}

impl Heap {
    pub(crate) fn typeof_key(&self, v: Value) -> PropKey {
        match v.v() {
            V::Undef | V::Empty | V::Cell(_) => atom::UNDEFINED,
            V::Null => atom::OBJECT,
            V::Bool(_) => atom::BOOLEAN,
            V::Num(_) => atom::NUMBER,
            V::Str(_) => atom::STRING,
            V::Sym(_) => atom::SYMBOL,
            V::Big(_) => atom::BIGINT,
            V::Obj(o) => {
                let f = self.obj(o).flags;
                if f & oflags::HTMLDDA != 0 {
                    atom::UNDEFINED
                } else if f & oflags::CALLABLE != 0 {
                    atom::FUNCTION
                } else {
                    atom::OBJECT
                }
            }
        }
    }
}

/// Motivo de una terminacion no capturable.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stop {
    Interrupted,
    Timeout,
}

/// Limites de recursos de un `Runtime`.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Bytes maximos del heap gestionado.
    pub heap_bytes: usize,
    /// Valores maximos en la pila de la maquina virtual.
    pub stack_values: usize,
    /// Marcos de llamada JS maximos.
    pub call_depth: usize,
    /// Reentradas nativas maximas (funciones nativas que llaman a JS).
    pub native_depth: u32,
    /// Pruebas: el runtime recolecta en cada punto seguro desde que se crea
    /// ([`Runtime::set_gc_stress`]).
    pub gc_stress: bool,
    /// Profundidad maxima de anidamiento sintactico. El analisis de fuentes anidados
    /// se hace en un hilo auxiliar con pila amplia; se acota a 4000.
    pub parse_depth: u32,
}
impl Default for Limits {
    fn default() -> Limits {
        Limits { heap_bytes: 256 << 20, stack_values: 1 << 20, call_depth: 10_000, native_depth: 200, parse_depth: 2000, gc_stress: false }
    }
}

/// Lo que el guardian de compilacion sabe de la llamada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Compile {
    /// `Function` o uno de sus parientes (si no, `eval`).
    pub function: bool,
    /// Todo el codigo salio de objetos con codigo ([`CodeForEval`]), ninguna parte de una cadena.
    pub trusted: bool,
}
/// Ver [`Runtime::set_compile_guard`].
pub type CompileGuard = Rc<dyn Fn(&mut Runtime, Value, Compile) -> Option<String>>;
/// Ver [`Runtime::set_code_for_eval`].
pub type CodeForEval = Rc<dyn Fn(&mut Runtime, Value) -> Option<Value>>;
pub(crate) type HostFn = Rc<dyn Fn(&mut Runtime, &crate::CallInfo) -> Result<Value, Value>>;

/// Realms que puede crear un runtime a lo largo de su vida (los retirados no se reutilizan).
pub const MAX_REALMS: usize = 4096;
/// Realm de las clases del anfitrion cuyo realm se solto: no se marcan ni se usan.
pub(crate) const DEAD_REALM: u16 = u16::MAX;

/// Estado propio de un realm que no esta activo. El del activo vive en el propio [`Runtime`].
pub(crate) struct RealmState {
    protos: [ObjId; P::Count as usize],
    pub(crate) global: ObjId,
    lex_vals: Vec<(Value, bool)>,
    lex: IdMap<StrId, u32>,
    typed_ctors: Vec<ObjId>,
    fn_shapes: [Option<ShapeId>; 2],
    regex_shapes: Option<(ShapeId, ShapeId, u32)>,
    grow_proto: ProtoRef,
    compile_guard: Option<CompileGuard>,
}

pub(crate) enum RealmSlot {
    /// Es el realm activo.
    Active,
    Parked(Box<RealmState>),
    /// Retirado: sus funciones ya no se pueden llamar.
    Gone,
}

/// Una funcion de [`Runtime::on_signal`].
pub(crate) type SignalHook = Rc<dyn Fn(&mut Runtime) -> bool>;

/// Runtime de JavaScript: un heap, un objeto global y una cola de microtareas.
pub struct Runtime {
    pub(crate) heap: Heap,
    pub(crate) stack: Vec<Value>,
    pub(crate) frames: Vec<Frame>,
    /// Datos de funcion de los marcos llamantes que `run_fast` ha entrado (ver alli).
    pub(crate) callers: Vec<Rc<FuncData>>,
    /// Funciones de la biblioteca sin terminar, de fuera adentro: las lineas nativas de la pila.
    pub(crate) natives: Vec<NativeAt>,
    /// Raices temporales: valores en uso por codigo nativo.
    pub(crate) tmp: Vec<Value>,
    /// Pila de valores que el anfitrion sujeta mientras dura una llamada (`with_pinned`).
    pub(crate) pinned: Vec<Value>,
    /// Objetivos de `WeakRef` creados o leidos en el trabajo en curso (KeepDuringJob): raices
    /// hasta que acaba el trabajo.
    pub(crate) kept: Vec<Value>,
    /// Perfil por funcion de JS, si esta activado.
    pub(crate) prof: Option<Box<crate::perfil::Profiler>>,
    /// Texto de un objeto "con codigo" para `eval` (HostGetCodeForEval), del anfitrion.
    pub(crate) code_for_eval: Option<CodeForEval>,
    /// HostEnsureCanCompileStrings del realm activo.
    pub(crate) compile_guard: Option<CompileGuard>,
    /// Los mismos, para no repetirlos.
    pub(crate) kept_set: IdSet<u64>,
    /// Bytes por debajo de los que `enter` no repite la recoleccion por falta de memoria: la
    /// anterior no libero bastante.
    pub(crate) pressure_floor: usize,
    /// Veces que se ha entrado en la maquina: dice si una llamada del anfitrion ejecuto codigo.
    pub(crate) runs: u64,
    /// `runs` y longitud de `tmp` al entrar desde el anfitrion.
    pub(crate) entry: (u64, usize),
    pub(crate) roots: Vec<Root>,
    pub(crate) free_roots: Rc<std::cell::RefCell<Vec<u32>>>,
    /// Valores que los anfitriones guardan sin retenerlos; `None` sin ninguno (la mayoria de paginas).
    pub(crate) embed: Option<Box<crate::embed::Embed>>,
    pub(crate) protos: [ObjId; P::Count as usize],
    pub(crate) global: ObjId,
    /// Declaraciones lexicas globales: valor (EMPTY sin inicializar) y si es constante.
    pub(crate) lex_vals: Vec<(Value, bool)>,
    /// Posicion de cada una en `lex_vals`; nunca se retiran.
    pub(crate) lex: IdMap<StrId, u32>,
    pub(crate) jobs: VecDeque<Job>,
    pub(crate) limits: Limits,
    /// Funciones precompiladas en otros hilos, que se sueltan en la recoleccion en reposo.
    pub(crate) precompiled: Vec<std::sync::Weak<crate::eval::PreMap>>,
    /// Ver [`Runtime::set_source_origin`].
    pub(crate) next_origin: (u32, u32),
    pub(crate) interrupt: Arc<AtomicBool>,
    pub(crate) deadline: Option<Instant>,
    pub(crate) ticks: u32,
    pub(crate) stop: Option<Stop>,
    /// Traza de donde se agoto el presupuesto de tiempo, para informar de ella.
    pub(crate) stop_trace: String,
    /// Trazas completas de los ultimos errores a cuya `stack` se le quitaron lineas de guiones
    /// del navegador: para la consola de diagnostico. Sin raiz: se vacia al recoger.
    pub(crate) full_traces: Vec<(Value, String)>,
    pub(crate) native_depth: u32,
    /// Preparativos del anfitrion en curso ([`Runtime::hold_values`]).
    pub(crate) held: u32,
    pub(crate) host_fns: Vec<Option<HostFn>>,
    pub(crate) free_host_fns: Vec<u32>,
    pub(crate) spare_roots: Vec<u32>,
    /// Ver [`Runtime::signal`] y [`Runtime::on_signal`].
    pub(crate) signal: Rc<std::cell::Cell<bool>>,
    pub(crate) signal_hooks: Vec<SignalHook>,
    pub(crate) budget: Option<std::time::Duration>,
    /// Reloj del presupuesto (tiempo de CPU del hilo) y su lectura al entrar: si lo hay, el
    /// presupuesto cuenta trabajo y no espera (otro proceso con turno, una respuesta sincrona).
    pub(crate) budget_clock: Option<crate::BudgetClock>,
    pub(crate) budget_start: Option<std::time::Duration>,
    // Caja a proposito: la tabla guarda punteros y una clase de mas no vuelve a costar la tabla.
    #[allow(clippy::vec_box)]
    pub(crate) classes: Vec<Box<crate::api::HostClass>>,
    /// Huecos de `classes` libres, y los que lo seran al acabar la recoleccion en curso.
    pub(crate) free_classes: Vec<u32>,
    pub(crate) dying_classes: Vec<u32>,
    pub(crate) sym_registry: HashMap<StrId, SymId>,
    pub(crate) rng: u64,
    /// Promesas rechazadas sin manejador, para avisar al anfitrion.
    pub(crate) unhandled: Vec<ObjId>,
    pub(crate) regex_cache: HashMap<(Vec<u16>, Vec<u16>), Rc<crate::regexp::Regex>>,
    pub(crate) regex_scratch: crate::regexp::Scratch,
    /// Ultima coincidencia, para `RegExp.$1`, `RegExp.lastMatch`... (Annex B de hecho): el
    /// texto, sus capturas y lo que se haya asignado a `RegExp.input`.
    pub(crate) legacy_match: Option<(crate::strings::Str, Vec<usize>)>,
    pub(crate) legacy_input: Option<crate::strings::Str>,
    /// Forma inicial de los RegExp, forma de RegExp.prototype y ranura de su `exec`.
    pub(crate) regex_shapes: Option<(ShapeId, ShapeId, u32)>,
    pub(crate) small_ints: Vec<StrId>,
    pub(crate) in_gc: bool,
    /// Arrays en proceso de `join` (corta los ciclos).
    pub(crate) join_stack: Vec<ObjId>,
    /// Receptor y longitud fijados por un metodo de typed array que reutiliza el de Array.
    pub(crate) forced_len: Option<(ObjId, usize)>,
    /// Array.prototype u Object.prototype tienen propiedades de indice.
    pub(crate) index_protos: bool,
    /// Array.prototype mientras `index_protos` sea falso.
    pub(crate) grow_proto: ProtoRef,
    /// Constructores intrinsecos de ArrayBuffer y los typed arrays.
    pub(crate) typed_ctors: Vec<ObjId>,
    /// Formas iniciales de las funciones sin y con `prototype`.
    pub(crate) fn_shapes: [Option<ShapeId>; 2],
    /// Datos compartidos de las funciones sin capturas, por codigo (cache directa de
    /// [`SHARED_FNS`] entradas; se vacia en cada completa para no retener codigo).
    pub(crate) shared_fns: Option<Box<[Option<Rc<FuncData>>; SHARED_FNS]>>,
    /// Ultima forma de constructor vista por `new` y la ranura de su `prototype` (de datos):
    /// evita buscar la clave en cada `new`. Se vacia en cada completa (las formas se reutilizan).
    pub(crate) ctor_proto: (ShapeId, u32),
    /// Desplazamiento de la hora local respecto a UTC, en minutos.
    pub(crate) tz_offset_min: i32,
    /// Cambios de desplazamiento de la zona local: (instante UTC en ms, minutos al este).
    pub(crate) tz_table: Vec<(i64, i32)>,
    /// Nombres de la zona local ya calculados para `Date.prototype.toString`, por desplazamiento.
    pub(crate) tz_labels: Vec<(i32, String)>,
    /// Idioma por defecto de `Intl`, tal como lo dio el anfitrion.
    pub(crate) default_locale: String,
    pub(crate) modules: crate::modules::Modules,
    /// Realms por identificador; el activo es `heap.realm`.
    pub(crate) realms: Vec<RealmSlot>,
    /// Realms retirados que siguen vivos mientras se alcance alguno de sus objetos.
    pub(crate) detached: Vec<u16>,
    /// Realms soltados que el anfitrion aun no ha recogido (ver [`Runtime::take_released_realms`]).
    pub(crate) released: Vec<crate::api::RealmId>,
    /// Generacion de cada hueco de `realms` (ver `RealmId`).
    pub(crate) realm_gens: Vec<u16>,

    // ---- SharedArrayBuffer y Atomics ----
    /// Si este hilo puede bloquearse en `Atomics.wait` (no el principal de una pagina).
    pub(crate) can_block: bool,
    /// Promesas de `Atomics.waitAsync` pendientes y el aviso para sus `notify`.
    pub(crate) async_waits: Vec<crate::buffers::AsyncWait>,
    pub(crate) async_waker: Option<rsm_shmem::Waker>,
    /// Presupuesto (de todo el proceso) al que se cobran los `SharedArrayBuffer`.
    pub(crate) shared_budget: Option<Arc<dyn rsm_shmem::Budget>>,
}

pub(crate) const TICKS: u32 = 2048;

/// Raiz del anfitrion (ver [`crate::Rooted`]). El dueno es el realm que estaba activo al crearla:
/// es quien la tiene, apunte a un objeto suyo o de otro. Retirado el dueno, no sostiene nada salvo
/// que su realm se alcance desde fuera.
#[derive(Clone, Copy)]
pub(crate) struct Root {
    pub(crate) value: Value,
    pub(crate) owner: u16,
    pub(crate) used: bool,
}

#[inline]
pub(crate) fn sk(k: PropKey) -> StrId {
    match k {
        PropKey::Str(s) => s,
        _ => StrId(0),
    }
}

impl Runtime {
    pub(crate) fn new_bare(limits: Limits) -> Runtime {
        let mut heap = Heap::new(limits.heap_bytes);
        for a in ATOMS {
            heap.intern_str(a);
        }
        heap.pinned = ATOMS.len() as u32;
        for n in sym::NAMES {
            let d = heap.intern_str(&format!("Symbol.{n}"));
            heap.alloc_sym(Symbol { desc: Some(d), private: false, registered: false });
        }
        let dummy = heap.alloc_obj(Object::default());
        let seed = {
            use std::hash::{BuildHasher, Hasher};
            std::collections::hash_map::RandomState::new().build_hasher().finish() | 1
        };
        let mut rt = Runtime {
            heap,
            stack: Vec::new(),
            frames: Vec::new(),
            callers: Vec::new(),
            natives: Vec::new(),
            tmp: Vec::new(),
            pinned: Vec::new(),
            kept: Vec::new(),
            prof: None,
            code_for_eval: None,
            compile_guard: None,
            kept_set: IdSet::default(),
            pressure_floor: 0,
            runs: 0,
            entry: (0, 0),
            roots: Vec::new(),
            free_roots: Rc::default(),
            embed: None,
            protos: [dummy; P::Count as usize],
            global: dummy,
            lex_vals: Vec::new(),
            lex: IdMap::default(),
            jobs: VecDeque::new(),
            limits,
            precompiled: Vec::new(),
            next_origin: (0, 0),
            interrupt: Arc::new(AtomicBool::new(false)),
            deadline: None,
            ticks: TICKS,
            stop: None,
            stop_trace: String::new(),
            full_traces: Vec::new(),
            native_depth: 0,
            held: 0,
            host_fns: Vec::new(),
            free_host_fns: Vec::new(),
            spare_roots: Vec::new(),
            signal: Default::default(),
            signal_hooks: Vec::new(),
            budget: None,
            budget_clock: None,
            budget_start: None,
            classes: Vec::new(),
            free_classes: Vec::new(),
            dying_classes: Vec::new(),
            sym_registry: HashMap::new(),
            rng: seed,
            unhandled: Vec::new(),
            regex_cache: HashMap::new(),
            regex_scratch: Default::default(),
            legacy_match: None,
            legacy_input: None,
            regex_shapes: None,
            small_ints: Vec::new(),
            in_gc: false,
            join_stack: Vec::new(),
            forced_len: None,
            index_protos: false,
            grow_proto: ProtoRef::NONE,
            typed_ctors: Vec::new(),
            fn_shapes: [None; 2],
            shared_fns: None,
            ctor_proto: (EXOTIC_SHAPE, 0),
            tz_offset_min: 0,
            tz_table: Vec::new(),
            tz_labels: Vec::new(),
            default_locale: String::new(),
            modules: Default::default(),
            realms: vec![RealmSlot::Active],
            detached: Vec::new(),
            released: Vec::new(),
            realm_gens: vec![0],

            can_block: true,
            async_waits: Vec::new(),
            async_waker: None,
            shared_budget: None,
        };
        crate::builtins::init(&mut rt);
        rt.tmp.clear();
        rt.index_protos = false;
        rt.grow_proto = Value::obj(rt.proto(P::Array)).into();
        rt
    }

    #[inline]
    pub(crate) fn proto(&self, p: P) -> ObjId {
        self.protos[p as usize]
    }

    // ---- realms ----
    /// Saca el estado del realm activo, dejando el runtime sin realm hasta instalar otro.
    fn take_realm(&mut self) -> RealmState {
        RealmState {
            protos: self.protos,
            global: self.global,
            lex_vals: std::mem::take(&mut self.lex_vals),
            lex: std::mem::take(&mut self.lex),
            typed_ctors: std::mem::take(&mut self.typed_ctors),
            fn_shapes: std::mem::take(&mut self.fn_shapes),
            regex_shapes: self.regex_shapes.take(),
            grow_proto: self.grow_proto,
            compile_guard: self.compile_guard.take(),
        }
    }
    fn install_realm(&mut self, st: RealmState) {
        self.protos = st.protos;
        self.global = st.global;
        self.lex_vals = st.lex_vals;
        self.lex = st.lex;
        self.typed_ctors = st.typed_ctors;
        self.fn_shapes = st.fn_shapes;
        self.regex_shapes = st.regex_shapes;
        self.compile_guard = st.compile_guard;
        // Si algun prototipo intrinseco tiene indices, ningun realm usa el camino rapido.
        self.grow_proto = if self.index_protos { ProtoRef::NONE } else { st.grow_proto };
    }

    /// Activa el realm `to`; devuelve el que estaba activo. Falla si `to` no existe o se retiro.
    pub(crate) fn switch_realm(&mut self, to: u16) -> Result<u16, ()> {
        let cur = self.heap.realm;
        if to == cur {
            return Ok(cur);
        }
        let st = match self.realms.get_mut(to as usize) {
            Some(slot @ RealmSlot::Parked(_)) => match std::mem::replace(slot, RealmSlot::Active) {
                RealmSlot::Parked(st) => st,
                _ => return Err(()),
            },
            _ => return Err(()),
        };
        let old = self.take_realm();
        self.realms[cur as usize] = RealmSlot::Parked(Box::new(old));
        self.install_realm(*st);
        self.heap.realm = to;
        Ok(cur)
    }

    /// Vuelve al realm `to` al salir de algo que cambio de realm. Los realms solo se retiran con
    /// el runtime en reposo, asi que `to` sigue existiendo.
    #[cold]
    #[inline(never)]
    pub(crate) fn restore_realm(&mut self, to: u16) {
        let _ = self.switch_realm(to);
    }

    /// Activa el realm de la funcion `f` si no es el activo; devuelve el anterior si cambio.
    #[inline]
    pub(crate) fn enter_fn_realm(&mut self, f: ObjId) -> Res<Option<u16>> {
        let r = self.heap.obj(f).realm;
        if r == self.heap.realm {
            return Ok(None);
        }
        self.enter_other_realm(r)
    }
    #[cold]
    #[inline(never)]
    fn enter_other_realm(&mut self, r: u16) -> Res<Option<u16>> {
        match self.switch_realm(r) {
            Ok(prev) => Ok(Some(prev)),
            Err(()) => Err(self.type_err("The realm of this function was removed")),
        }
    }

    /// Retira el marco superior, volviendo al realm de quien lo llamo.
    #[inline]
    pub(crate) fn pop_frame(&mut self) -> Option<Frame> {
        let f = self.frames.pop()?;
        if f.flags & F_REALM != 0 {
            self.restore_realm(f.realm);
        }
        Some(f)
    }

    /// Intrinseco `p` del realm `realm` (el activo si ya no existe).
    pub(crate) fn intrinsic_in(&self, realm: u16, p: P) -> ObjId {
        match self.realms.get(realm as usize) {
            Some(RealmSlot::Parked(st)) => st.protos[p as usize],
            _ => self.proto(p),
        }
    }

    /// GetFunctionRealm: el realm de una funcion, mirando a traves de funciones ligadas y proxies.
    pub(crate) fn function_realm(&mut self, f: ObjId) -> Res<u16> {
        let mut f = f;
        // La cadena la construye el propio script: se acota como el resto de recursiones.
        for _ in 0..self.limits.native_depth.max(1) * 64 {
            match &self.heap.obj(f).kind {
                Kind::Bound(b) => match b.0.as_obj() {
                    Some(t) => f = t,
                    None => break,
                },
                Kind::Proxy(t, h) => {
                    if h.is_null() {
                        return Err(self.type_err("Cannot get the realm of a revoked proxy"));
                    }
                    match t.as_obj() {
                        Some(t) => f = t,
                        None => break,
                    }
                }
                _ => return Ok(self.heap.obj(f).realm),
            }
        }
        Ok(self.heap.obj(f).realm)
    }

    /// Algun realm tiene a `o` como `Array.prototype` u `Object.prototype`.
    pub(crate) fn is_index_guard(&self, o: ObjId) -> bool {
        let own = |p: &[ObjId; P::Count as usize]| o == p[P::Array as usize] || o == p[P::Object as usize];
        own(&self.protos) || self.realms.iter().any(|r| matches!(r, RealmSlot::Parked(st) if own(&st.protos)))
    }
    /// Algun realm tiene a `o` como `Array.prototype`.
    pub(crate) fn is_array_proto(&self, o: ObjId) -> bool {
        o == self.proto(P::Array) || self.realms.iter().any(|r| matches!(r, RealmSlot::Parked(st) if st.protos[P::Array as usize] == o))
    }

    /// Crea un realm con sus intrinsecos y su objeto global, sin activarlo.
    pub(crate) fn new_realm(&mut self) -> Option<u16> {
        // Un hueco de un realm ya soltado: de el no queda ningun objeto ni clase viva.
        // Uno que agoto sus generaciones no se reutiliza: nunca vuelve un identificador viejo.
        let reuse = self.realms.iter().enumerate().position(|(i, r)| matches!(r, RealmSlot::Gone) && self.realm_gens[i] < u16::MAX);
        if reuse.is_none() && self.realms.len() >= MAX_REALMS {
            return None;
        }
        let id = reuse.unwrap_or(self.realms.len()) as u16;
        let cur = self.heap.realm;
        let old = self.take_realm();
        self.realms[cur as usize] = RealmSlot::Parked(Box::new(old));
        match reuse {
            Some(i) => {
                self.realms[i] = RealmSlot::Active;
                self.realm_gens[i] += 1;
            }
            None => {
                self.realms.push(RealmSlot::Active);
                self.realm_gens.push(0);
            }
        }
        self.heap.realm = id;
        // Lo que este en uso por codigo en marcha sigue en `tmp`; lo nuevo cuelga del realm.
        let keep = self.tmp.len();
        crate::builtins::init(self);
        self.tmp.truncate(keep);
        self.grow_proto = if self.index_protos { ProtoRef::NONE } else { Value::obj(self.proto(P::Array)).into() };
        self.restore_realm(cur);
        Some(id)
    }

    /// Marca el estado de un realm aparcado y lo que el anfitrion guarda de el (raices y clases).
    fn mark_realm(&mut self, r: u16) {
        if let Some(RealmSlot::Parked(st)) = self.realms.get(r as usize) {
            for &p in &st.protos {
                self.heap.mark(Value::obj(p));
            }
            for &s in st.fn_shapes.iter().flatten() {
                self.heap.mark_shape(s);
            }
            if let Some((a, b, _)) = st.regex_shapes {
                self.heap.mark_shape(a);
                self.heap.mark_shape(b);
            }
            for &c in &st.typed_ctors {
                self.heap.mark(Value::obj(c));
            }
            self.heap.mark(Value::obj(st.global));
            for &k in st.lex.keys() {
                self.heap.mark(Value::str(k));
            }
            for &(v, _) in &st.lex_vals {
                self.heap.mark(v);
            }
        }
    }

    /// Realm de un valor si es un objeto.
    fn value_realm(&self, v: Value) -> Option<u16> {
        // Comprobado: una raiz soltada puede guardar un identificador ya barrido.
        v.as_obj().and_then(|o| self.heap.objs.items.get(o.0 as usize)).map(|x| x.realm)
    }

    /// Un realm retirado vive mientras se alcance alguno de sus objetos desde fuera de el: las
    /// raices que son suyas y sus clases no cuentan, porque el anfitrion suele guardar ahi
    /// funciones que a su vez guardan su estado. Los que nadie alcanza se sueltan aqui.
    fn trace_detached(&mut self) {
        let (want, reached) = self.reach_detached();
        let n = self.realms.len();
        self.retire_unreached(n, &want, &reached);
    }

    /// Marca los realms retirados alcanzables (y lo suyo) sin cambiar su estado: (retirados
    /// que cuentan, alcanzados).
    fn reach_detached(&mut self) -> (Vec<bool>, Vec<bool>) {
        let n = self.realms.len();
        let cur = self.heap.realm;
        let mut want = vec![false; n];
        for &r in &self.detached {
            if r != cur && matches!(self.realms.get(r as usize), Some(RealmSlot::Parked(_))) {
                want[r as usize] = true;
            }
        }
        let mut reached = vec![false; n];
        // Los marcos que volveran a un realm lo necesitan.
        let mut new: Vec<u16> =
            self.frames.iter().filter(|f| f.flags & F_REALM != 0).map(|f| f.realm).filter(|&r| want.get(r as usize).copied().unwrap_or(false)).collect();
        loop {
            new.sort_unstable();
            new.dedup();
            for &r in &new {
                reached[r as usize] = true;
                self.mark_realm(r);
                for root in self.roots.iter().filter(|x| x.used && x.owner == r) {
                    self.heap.mark(root.value);
                }
                for c in self.classes.iter().filter(|c| c.realm == r) {
                    c.mark(&mut self.heap);
                }
            }
            if self.embed.is_some() {
                self.trace_all();
            } else {
                self.heap.trace();
            }
            let m = self.heap.marked_realms(&want);
            new = (0..n).filter(|&r| want[r] && m[r] && !reached[r]).map(|r| r as u16).collect();
            if new.is_empty() {
                break;
            }
        }
        (want, reached)
    }

    /// Los realms retirados que no se alcanzaron se sueltan.
    fn retire_unreached(&mut self, n: usize, want: &[bool], reached: &[bool]) {
        for r in 0..n {
            if want[r] && !reached[r] {
                self.realms[r] = RealmSlot::Gone;
                // Las raices suyas y las que apunten a sus objetos (que se barren ahora) pasan a
                // `undefined`.
                for i in 0..self.roots.len() {
                    let root = self.roots[i];
                    if root.used && (root.owner == r as u16 || self.value_realm(root.value) == Some(r as u16)) {
                        self.roots[i].value = Value::UNDEFINED;
                    }
                }
                self.released.push(self.realm_id(r as u16));
                self.modules.forget_realm(r as u16);
                // Lo que el anfitrion dejo en sus clases (cierres con su estado) se suelta, y
                // dejan de ser del hueco, que otro realm puede ocupar.
                for (i, c) in self.classes.iter_mut().enumerate() {
                    if c.realm as usize == r {
                        c.retire();
                        c.realm = DEAD_REALM;
                        self.dying_classes.push(i as u32);
                    }
                }
            }
        }
        let realms = &self.realms;
        self.detached.retain(|&r| matches!(realms.get(r as usize), Some(RealmSlot::Parked(_) | RealmSlot::Active)));
    }

    /// El realm se retiro (o se solto): lo que el anfitrion guarda como suyo no lo sostiene. El
    /// activo no cuenta: no se puede soltar mientras lo esta, y sus raices deben seguir validas.
    fn host_root_skipped(&self, r: u16) -> bool {
        r != self.heap.realm && (self.detached.contains(&r) || matches!(self.realms.get(r as usize), Some(RealmSlot::Gone)))
    }

    /// KeepDuringJob: el objetivo de un `WeakRef` sigue vivo hasta que acaba el trabajo.
    pub(crate) fn keep_during_job(&mut self, v: Value) {
        if v.is_heap() && self.kept_set.insert(v.bits()) {
            self.kept.push(v);
            self.heap.charge(24);
        }
    }
    /// Fin del trabajo: los objetivos de `WeakRef` dejan de estar retenidos.
    pub(crate) fn clear_kept(&mut self) {
        self.kept.clear();
        self.kept_set.clear();
    }

    // ---- raices y recoleccion ----
    #[inline]
    pub(crate) fn keep(&mut self, v: Value) -> Value {
        // El ultimo ya protegido no se repite: llamadas repetidas con el mismo valor no hacen
        // crecer la lista.
        if v.is_heap() && self.tmp.last() != Some(&v) {
            self.tmp.push(v);
        }
        v
    }
    pub(crate) fn keep_key(&mut self, k: PropKey) {
        match k {
            PropKey::Str(s) => self.tmp.push(Value::str(s)),
            PropKey::Sym(s) => self.tmp.push(Value::sym(s)),
            PropKey::Index(_) => {}
        }
    }

    /// Marca las raices. Sin `precise` (recolecciones menores) cuentan tambien las de los
    /// realms retirados: se conserva de mas, nunca de menos.
    fn mark_roots(&mut self, precise: bool) {
        for i in 0..sym::NAMES.len() {
            self.heap.mark(Value::sym(SymId(i as u32)));
        }
        for i in 0..self.stack.len() {
            self.heap.mark(self.stack[i]);
        }
        if !precise {
            self.mark_embedded();
        }
        for i in 0..self.tmp.len() {
            self.heap.mark(self.tmp[i]);
        }
        for i in 0..self.pinned.len() {
            self.heap.mark(self.pinned[i]);
        }
        for i in 0..self.kept.len() {
            self.heap.mark(self.kept[i]);
        }
        for f in &self.frames {
            self.heap.mark(Value::obj(f.func));
            self.heap.mark(f.this);
            self.heap.mark(f.new_target);
            if let Some(c) = f.co {
                self.heap.mark(Value::obj(c));
            }
        }
        // Las raices de un realm retirado solo cuentan si el realm sigue alcanzable (ver
        // `trace_detached`); las de uno vivo cuentan aunque apunten a objetos de uno retirado.
        let special = precise && (!self.detached.is_empty() || self.realms.iter().any(|r| matches!(r, RealmSlot::Gone)));
        for i in 0..self.roots.len() {
            let root = self.roots[i];
            if root.used && !(special && self.host_root_skipped(root.owner)) {
                self.heap.mark(root.value);
            }
        }
        for &p in &self.protos {
            self.heap.mark(Value::obj(p));
        }
        for &s in self.fn_shapes.iter().flatten() {
            self.heap.mark_shape(s);
        }
        if let Some((a, b, _)) = self.regex_shapes {
            self.heap.mark_shape(a);
            self.heap.mark_shape(b);
        }
        for &c in &self.typed_ctors {
            self.heap.mark(Value::obj(c));
        }
        self.heap.mark(Value::obj(self.global));
        for &k in self.lex.keys() {
            self.heap.mark(Value::str(k));
        }
        for &(v, _) in &self.lex_vals {
            self.heap.mark(v);
        }
        // Una menor no decide que realms retirados siguen alcanzables: los conserva todos.
        for r in 0..self.realms.len() as u16 {
            if !precise || !self.detached.contains(&r) {
                self.mark_realm(r);
            }
        }
        for j in &self.jobs {
            match j {
                Job::Reaction(r, _, v) => {
                    self.heap.mark_reaction(r);
                    self.heap.mark(*v);
                }
                Job::Thenable(p, a, b) => {
                    self.heap.mark(Value::obj(*p));
                    self.heap.mark(*a);
                    self.heap.mark(*b);
                }
                Job::Call(f) => self.heap.mark(*f),
            }
        }
        for (&k, &s) in &self.sym_registry {
            self.heap.mark(Value::str(k));
            self.heap.mark(Value::sym(s));
        }
        for c in &self.classes {
            if c.realm == DEAD_REALM || special && self.host_root_skipped(c.realm) {
                continue;
            }
            c.mark(&mut self.heap);
        }
        self.modules.mark(&mut self.heap);
        for &p in &self.unhandled {
            self.heap.mark(Value::obj(p));
        }
        for &s in &self.small_ints {
            self.heap.mark(Value::str(s));
        }
    }

    pub(crate) fn gc(&mut self) {
        if self.in_gc {
            return;
        }
        let prof_start = self.prof.is_some().then(|| {
            self.prof_sample();
            std::time::Instant::now()
        });
        self.in_gc = true;
        self.full_traces.clear();
        // Menor si no toca la completa: la completa cuando el heap supera su umbral, cuando
        // se pide y, en estres, una de cada tres.
        let full = self.heap.want_full || self.heap.bytes > self.heap.threshold || self.heap.stress && self.heap.gc_count.is_multiple_of(3);
        self.heap.want_full = false;
        if full {
            self.shared_fns = None;
            self.ctor_proto = (EXOTIC_SHAPE, 0);
        }
        self.heap.begin_gc(!full);
        self.mark_roots(full);
        if !full {
            self.heap.trace_minor();
            if self.heap.verify {
                // Con las raices exactas de una completa: un fallo de raices de la menor
                // tambien aparece.
                self.heap.verify_begin();
                self.mark_roots(true);
                if !self.detached.is_empty() {
                    self.reach_detached();
                }
                self.heap.verify_end();
            }
            self.heap.finish_minor();
            self.in_gc = false;
            self.after_gc(false);
            if let Some(t) = prof_start {
                self.prof_gc(t);
            }
            return;
        }
        let embedded = self.embed.is_some();
        if embedded {
            self.begin_embedded();
        }
        if !self.detached.is_empty() {
            self.trace_detached();
        }
        if embedded {
            self.trace_all();
            self.sweep_embedded();
        }
        self.heap.finish_gc();
        self.in_gc = false;
        self.after_gc(true);
        if let Some(t) = prof_start {
            self.prof_gc(t);
        }
    }

    /// Lo que se hace fuera del barrido: limpiezas pendientes y finalizadores.
    fn after_gc(&mut self, full: bool) {
        // Una recoleccion completa tarda mas que mirar el reloj: el siguiente paso comprueba el
        // presupuesto de tiempo (con muchas seguidas, como en estres, se pasaria sin verlo).
        if full {
            self.ticks = 1;
        }
        // Limpieza de los `FinalizationRegistry` con objetivos recogidos: en una tarea aparte.
        if full {
            self.heap.trim_lease();
        }
        for r in std::mem::take(&mut self.heap.fin_ready) {
            crate::builtins::schedule_cleanup(self, r);
        }
        // Finalizadores del anfitrion: se ejecutan fuera del barrido y no reciben el runtime.
        let fin = std::mem::take(&mut self.heap.finalize);
        for (class, data) in fin {
            if class == u32::MAX {
                // Funcion del anfitrion liberada: su cierre se suelta.
                if let Some(slot) = self.host_fns.get_mut(data as usize) {
                    *slot = None;
                    self.free_host_fns.push(data as u32);
                }
                continue;
            }
            if let Some(f) = self.class_mut(class).and_then(|c| c.finalizer.as_mut()) {
                f(data);
            }
        }
        // Las clases de los realms soltados en esta recoleccion ya no tienen objetos: sus
        // huecos quedan libres. Solo lo sabe una completa.
        if !full {
            return;
        }
        for i in std::mem::take(&mut self.dying_classes) {
            if let Some(c) = self.classes.get_mut(i as usize) {
                c.finalizer = None;
                if c.generation + 1 < crate::api::CLASS_GENS {
                    self.free_classes.push(i);
                }
            }
        }
    }

    /// Anota memoria nativa; lanza RangeError si se supera el limite.
    pub(crate) fn charge(&mut self, n: usize) -> Res<()> {
        if self.heap.charge(n) { Ok(()) } else { Err(self.oom()) }
    }
    pub(crate) fn oom(&mut self) -> Value {
        // Se deja margen para poder construir el propio error subiendo el limite hasta lo usado
        // (como mucho un 50 % sobre el configurado; `enter` lo repone), sin falsear la cuenta.
        let cap = self.heap.base_limit + self.heap.base_limit / 2;
        // Con un fondo comun, hasta lo tomado de el (la reserva) y no mas.
        let upto = self.heap.taken().unwrap_or(self.heap.bytes);
        self.heap.limit = self.heap.limit.max(upto.min(cap));
        self.heap.gc_pending = true;
        self.err(ErrKind::Range, "Out of memory")
    }

    // ---- creacion de valores ----
    pub(crate) fn alloc(&mut self, o: Object) -> ObjId {
        let id = self.heap.alloc_obj(o);
        self.tmp.push(Value::obj(id));
        id
    }
    pub(crate) fn new_obj(&mut self, proto: P, kind: Kind) -> ObjId {
        let proto = Value::obj(self.proto(proto));
        self.alloc(Object { proto: proto.into(), kind, flags: oflags::EXTENSIBLE, ..Object::default() })
    }
    pub(crate) fn new_obj_proto(&mut self, proto: Value, kind: Kind) -> ObjId {
        self.alloc(Object { proto: proto.into(), kind, flags: oflags::EXTENSIBLE, ..Object::default() })
    }
    pub(crate) fn new_object(&mut self) -> ObjId {
        self.new_obj(P::Object, Kind::Plain)
    }
    pub(crate) fn new_array(&mut self, elems: Vec<Value>) -> ObjId {
        // Se cuenta por capacidad, como al recolectar.
        self.heap.charge(elems.capacity() * 8);
        self.new_array_counted(elems)
    }
    /// [`Self::new_array`] con un vector ya cargado en la cuenta (de [`Heap::values`]).
    pub(crate) fn new_array_counted(&mut self, elems: Vec<Value>) -> ObjId {
        let len = elems.len() as u32;
        let proto = Value::obj(self.proto(P::Array));
        self.alloc(Object { proto: proto.into(), kind: Kind::Array(elems), flags: oflags::EXTENSIBLE, len, ..Object::default() })
    }
    /// Array vacio para un literal de `n` elementos.
    pub(crate) fn new_array_for(&mut self, n: usize) -> ObjId {
        let v = self.heap.values(n.min(1024));
        self.new_array_counted(v)
    }
    pub(crate) fn new_string(&mut self, s: Str) -> Value {
        let id = self.heap.alloc_str(s);
        self.tmp.push(Value::str(id));
        Value::str(id)
    }
    pub(crate) fn str(&mut self, s: &str) -> Value {
        self.new_string(Str::from_utf8(s))
    }
    pub(crate) fn intern(&mut self, s: &str) -> StrId {
        let id = self.heap.intern_str(s);
        self.tmp.push(Value::str(id));
        id
    }
    /// Clave de propiedad para un nombre.
    pub(crate) fn key(&mut self, s: &str) -> PropKey {
        let k = self.heap.name_key(s);
        if let PropKey::Str(id) = k {
            self.tmp.push(Value::str(id));
        }
        k
    }
    pub(crate) fn key_of_str(&mut self, s: Str) -> PropKey {
        match index_of(s.view()) {
            Some(i) => PropKey::Index(i),
            None => {
                let id = self.heap.intern(s);
                self.tmp.push(Value::str(id));
                PropKey::Str(id)
            }
        }
    }
    pub(crate) fn key_value(&mut self, k: PropKey) -> Value {
        match k {
            PropKey::Str(s) => Value::str(s),
            PropKey::Sym(s) => Value::sym(s),
            PropKey::Index(i) => self.num_to_str(i as f64),
        }
    }
    pub(crate) fn new_big(&mut self, b: Big) -> Res<Value> {
        if b.mag.len() > crate::bigint::MAX_LIMBS {
            return Err(self.err(ErrKind::Range, "Maximum BigInt size exceeded"));
        }
        let id = self.heap.alloc_big(b);
        self.tmp.push(Value::big(id));
        Ok(Value::big(id))
    }
    pub(crate) fn big(&self, b: BigId) -> &Big {
        &self.heap.bigs.items[b.0 as usize]
    }
    pub(crate) fn new_symbol(&mut self, desc: Option<StrId>, private: bool) -> Value {
        let id = self.heap.alloc_sym(Symbol { desc, private, registered: false });
        self.tmp.push(Value::sym(id));
        Value::sym(id)
    }
    /// Contenido de una cadena del heap.
    #[inline]
    pub(crate) fn s(&mut self, id: StrId) -> Str {
        self.heap.str(id)
    }
    pub(crate) fn concat(&mut self, a: StrId, b: StrId) -> Res<Value> {
        match self.heap.concat(a, b) {
            Some(s) => {
                if !self.heap.fits(0) {
                    return Err(self.oom());
                }
                Ok(self.keep(Value::str(s)))
            }
            None => Err(self.err(ErrKind::Range, "Invalid string length")),
        }
    }
    pub(crate) fn finish_buf(&mut self, b: StrBuf) -> Res<Value> {
        if b.len() > MAX_STR_LEN {
            return Err(self.err(ErrKind::Range, "Invalid string length"));
        }
        self.charge(0)?;
        Ok(self.new_string(b.finish()))
    }
    /// Comprueba que una cadena de `len` unidades se pueda crear.
    pub(crate) fn check_str_len(&mut self, len: usize) -> Res<()> {
        if len > MAX_STR_LEN {
            return Err(self.err(ErrKind::Range, "Invalid string length"));
        }
        if !self.heap.fits(len) {
            return Err(self.oom());
        }
        Ok(())
    }

    // ---- errores ----
    pub(crate) fn err(&mut self, kind: ErrKind, msg: &str) -> Value {
        let p = match kind {
            ErrKind::Error => P::Error,
            ErrKind::Range => P::RangeError,
            ErrKind::Reference => P::ReferenceError,
            ErrKind::Syntax => P::SyntaxError,
            ErrKind::Type => P::TypeError,
            ErrKind::Uri => P::UriError,
            ErrKind::Eval => P::EvalError,
        };
        let o = self.new_obj(p, Kind::Error);
        let m = self.str(msg);
        self.heap.add_prop(o, atom::MESSAGE, A_WC, m);
        self.capture_stack(o);
        Value::obj(o)
    }
    pub(crate) fn type_err(&mut self, msg: &str) -> Value {
        self.err(ErrKind::Type, msg)
    }
    pub(crate) fn range_err(&mut self, msg: &str) -> Value {
        self.err(ErrKind::Range, msg)
    }
    /// Cadena guardada en una propiedad de datos, propia o heredada. No ejecuta codigo del script.
    pub(crate) fn data_string(&mut self, o: ObjId, key: PropKey) -> Option<String> {
        let mut cur = o;
        for _ in 0..32 {
            if matches!(self.heap.obj(cur).kind, Kind::Proxy(..) | Kind::Host(..) | Kind::Namespace(_)) {
                return None;
            }
            match self.own(cur, key) {
                Own::Data(v, _) => {
                    let s = v.as_str()?;
                    return Some(self.s(s).to_string());
                }
                Own::Acc(..) | Own::Pending(_) => return None,
                Own::None => cur = self.heap.obj(cur).proto.as_obj()?,
            }
        }
        None
    }
    /// Primera linea de `stack`: `Nombre: mensaje`, como en los demas navegadores. Muchas
    /// paginas solo registran la traza y sin ella el error quedaria sin describir.
    pub(crate) fn stack_header(&mut self, o: ObjId) -> String {
        let name = self.data_string(o, atom::NAME).unwrap_or_else(|| "Error".into());
        match self.data_string(o, atom::MESSAGE) {
            Some(m) if !m.is_empty() => format!("{name}: {}\n", m.chars().take(4096).collect::<String>()),
            _ => format!("{name}\n"),
        }
    }
    /// Anade la propiedad `stack` con la descripcion del error y la traza actual.
    pub(crate) fn capture_stack(&mut self, o: ObjId) {
        let s = self.stack_text(o, 0);
        self.heap.add_prop(o, atom::STACK, A_WC, s);
    }
    /// Texto de `stack` para `o`: cabecera y las lineas de la pila (sin las `skip` de arriba),
    /// tantas como diga `Error.stackTraceLimit` del realm, como V8. Si no es un numero, no hay
    /// traza: `undefined`.
    pub(crate) fn stack_text(&mut self, o: ObjId, skip: usize) -> Value {
        let limit = self.stack_trace_limit();
        let Some(limit) = limit else { return Value::UNDEFINED };
        let mut out = self.stack_header(o);
        let (trace, hidden) = self.trace_view(skip, limit, false);
        out.push_str(&trace);
        if hidden {
            let mut full = self.trace_view(skip, limit, true).0;
            full.truncate(full.trim_end().len());
            if self.full_traces.len() == 8 {
                self.full_traces.remove(0);
            }
            self.full_traces.push((Value::obj(o), full));
        }
        if out.ends_with('\n') {
            out.pop();
        }
        self.str(&out)
    }
    /// `Error.stackTraceLimit` del realm actual, si es un numero (leido sin ejecutar codigo).
    fn stack_trace_limit(&mut self) -> Option<usize> {
        let err = self.proto(P::ErrorCtor);
        let k = self.key("stackTraceLimit");
        match self.own(err, k) {
            // La conversion satura: NaN y negativos dan 0, Infinity el maximo.
            Own::Data(v, _) => Some(v.as_number()? as usize),
            _ => None,
        }
    }
    /// Lineas `    at nombre (fuente:linea:columna)` de la pila actual, cada una con su salto.
    pub(crate) fn trace(&mut self) -> String {
        self.trace_view(0, 10, false).0
    }
    /// Como [`Self::trace`], sin las `skip` lineas de arriba y con `limit` como mucho. Como V8:
    /// `new F` para constructores y sin nombre (`at fuente:l:c`) para el codigo de nivel
    /// superior y las funciones anonimas.
    /// Las funciones de la biblioteca en curso salen como `at Array.map (<anonymous>)` encima del
    /// marco que las llamo; `skip` cuenta marcos del script (con las nativas que tengan encima).
    /// Sin `internal`, como la ve la pagina: no salen los marcos de los guiones del navegador ni
    /// las nativas que ellos llaman (en Chrome el DOM no deja marcos). Dice si quito alguno.
    pub(crate) fn trace_view(&mut self, skip: usize, limit: usize, internal: bool) -> (String, bool) {
        let mut out = String::new();
        let mut hidden = false;
        let n = self.frames.len();
        let natives: Vec<NativeAt> = self.natives.iter().filter(|a| a.f != u32::MAX).copied().collect();
        let mut k = natives.len();
        let mut lines = 0;
        for i in (0..n).rev() {
            let hide = !internal && self.heap.func(self.frames[i].func).is_some_and(|d| d.code.consts.source.is_builtin());
            hidden |= hide;
            // Las nativas que llamo este marco, de la mas reciente a la mas antigua.
            while k > 0 && natives[k - 1].depth as usize > i {
                k -= 1;
                // Si otra nativa visible la llamo sin script por medio y es un metodo de protocolo
                // (`String.replace` delega en `[Symbol.replace]`) no sale, como en V8.
                let delegated = k > 0
                    && natives[k - 1].depth == natives[k].depth
                    && self.data_name(ObjId(natives[k].f)).is_some_and(|name| name.starts_with("[Symbol."))
                    && self.native_line(natives[k - 1]).is_some();
                if let Some(l) = self.native_line(natives[k]).filter(|_| !hide && !delegated && n - i > skip && lines < limit) {
                    out.push_str(&l);
                    lines += 1;
                }
            }
            if hide || n - i <= skip {
                continue;
            }
            if lines >= limit {
                break;
            }
            let (func, pc, flags, this) = (self.frames[i].func, self.frames[i].pc, self.frames[i].flags, self.frames[i].this);
            let Some(code) = self.heap.func(func).map(|d| d.code.clone()) else { continue };
            lines += 1;
            let src = &code.consts.source;
            let pos = crate::bytecode::find_pos(&code.pos, pc.saturating_sub(1));
            let (l, c) = src.line_col(pos.max(code.src.0));
            let name = self.heap.str_flat(code.name).map(|s| s.to_string()).unwrap_or_default();
            if name.is_empty() {
                out.push_str(&format!("    at {}:{l}:{c}\n", src.shown()));
            } else if flags & F_CONSTRUCT != 0 {
                out.push_str(&format!("    at new {name} ({}:{l}:{c})\n", src.shown()));
            } else if let Some(acc) = self.data_name(func).filter(|n| (n.starts_with("get ") || n.starts_with("set ")) && n[4..] == name) {
                // Los accesores, como V8: `at get x`, sin el tipo del receptor.
                out.push_str(&format!("    at {acc} ({}:{l}:{c})\n", src.shown()));
            } else {
                let ty = self.receiver_type(this).map(|t| t + ".").unwrap_or_default();
                let alias = self.method_alias(this, func, &name).map(|k| format!(" [as {k}]")).unwrap_or_default();
                out.push_str(&format!("    at {ty}{name}{alias} ({}:{l}:{c})\n", src.shown()));
            }
        }
        (out, hidden)
    }
    /// Clave con la que se llamo a un metodo si no es su nombre, como el `[as toString]` de V8:
    /// la propiedad de datos del receptor (o de sus prototipos) que guarda la funcion, si la que
    /// tiene su nombre no la guarda. Sin ejecutar codigo.
    fn method_alias(&mut self, this: Value, func: ObjId, name: &str) -> Option<String> {
        let o = this.as_obj()?;
        if o == self.global || matches!(self.heap.obj(o).kind, Kind::Proxy(..)) {
            return None;
        }
        let f = Value::obj(func);
        let own = self.key(name);
        let mut found = None;
        let mut cur = Some(o);
        for _ in 0..32 {
            let Some(p) = cur else { break };
            if matches!(self.heap.obj(p).kind, Kind::Proxy(..)) {
                break;
            }
            if self.own_data(p, own) == Some(f) {
                return None;
            }
            if found.is_none() {
                let keys = self.heap.own_shape_keys(p);
                if keys.len() <= 256 {
                    found = keys.into_iter().map(|(k, _)| k).find(|&k| matches!(k, PropKey::Str(_)) && self.own_data(p, k) == Some(f));
                }
            }
            cur = self.heap.obj(p).proto.as_obj();
        }
        match found? {
            PropKey::Str(s) => self.heap.str_flat(s).map(|s| s.to_string()),
            _ => None,
        }
    }
    /// Linea de una funcion de la biblioteca, como V8: `at Array.map (<anonymous>)`, `at new Map
    /// (<anonymous>)`, `at JSON.parse (<anonymous>)`. Las que solo pasan la llamada (`call`,
    /// `apply`, `Reflect.apply`...) no salen, como en V8.
    fn native_line(&mut self, at: NativeAt) -> Option<String> {
        let f = ObjId(at.f);
        if !self.heap.objs.is_live(at.f) {
            return None;
        }
        let name = self.data_name(f).unwrap_or_default();
        if at.ctor {
            return Some(format!("    at new {} (<anonymous>)\n", if name.is_empty() { "<anonymous>" } else { &name }));
        }
        let this = at.this;
        let callable_this = this.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::CALLABLE != 0);
        let ty = match this.v() {
            V::Str(_) => Some("String".to_string()),
            V::Num(_) => Some("Number".to_string()),
            V::Bool(_) => Some("Boolean".to_string()),
            V::Sym(_) => Some("Symbol".to_string()),
            V::Big(_) => Some("BigInt".to_string()),
            // Un generador lleva el nombre de su funcion: `at g.next`.
            V::Obj(o) if matches!(self.heap.obj(o).kind, Kind::Gen(_)) => {
                let Kind::Gen(g) = &self.heap.obj(o).kind else { return None };
                let (func, kind) = (g.func, g.kind);
                let anon = if kind == CoKind::AsyncGen { "AsyncGenerator" } else { "Generator" };
                Some(self.data_name(func).filter(|n| !n.is_empty()).unwrap_or_else(|| anon.into()))
            }
            V::Obj(o) => {
                // `JSON`, `Math`, `Reflect`...: su etiqueta propia.
                let tag = self.own_data(o, sym::TO_STRING_TAG);
                match tag.and_then(|t| t.as_str()) {
                    Some(t) if !callable_this => self.heap.str_flat(t).map(|s| s.to_string()),
                    _ => self.receiver_type(this),
                }
            }
            _ => None,
        };
        if (name == "call" || name == "apply") && callable_this || ty.as_deref() == Some("Reflect") && (name == "apply" || name == "construct") {
            return None;
        }
        let name = if name.is_empty() { "<anonymous>" } else { &name };
        // Los metodos de clave simbolo (`[Symbol.split]`) salen sin tipo, como en V8.
        Some(match ty.filter(|_| !name.starts_with("[Symbol.")) {
            Some(t) => format!("    at {t}.{name} (<anonymous>)\n"),
            None => format!("    at {name} (<anonymous>)\n"),
        })
    }
    /// Tipo del receptor de un metodo en una linea de la pila, como V8 (`Object.m`, `P.meth`):
    /// el nombre de la funcion si lo es, si no el de su `constructor` (`Object` si no tiene),
    /// sin ejecutar codigo. Nada para llamadas sin receptor (el global de cualquier realm).
    fn receiver_type(&mut self, this: Value) -> Option<String> {
        let o = this.as_obj()?;
        if o == self.global || self.realms.iter().any(|r| matches!(r, RealmSlot::Parked(s) if s.global == o)) {
            return None;
        }
        let ob = self.heap.obj(o);
        if matches!(ob.kind, Kind::Proxy(..)) {
            return Some("Proxy".into());
        }
        if ob.flags & oflags::CALLABLE != 0 {
            return self.data_name(o);
        }
        let mut cur = ob.proto.as_obj();
        for _ in 0..32 {
            let Some(p) = cur else { break };
            if let Some(c) = self.own_data(p, atom::CONSTRUCTOR) {
                return c.as_obj().and_then(|c| self.data_name(c)).or_else(|| Some("Object".into()));
            }
            cur = self.heap.obj(p).proto.as_obj();
        }
        Some("Object".into())
    }
    /// Propiedad propia de datos guardada en la forma, sin ejecutar codigo.
    fn own_data(&mut self, o: ObjId, key: PropKey) -> Option<Value> {
        let (slot, attrs) = self.heap.lookup(self.heap.obj(o).shape, key)?;
        if attrs & A_ACC != 0 {
            return None;
        }
        self.heap.obj(o).slots.get(slot as usize).copied()
    }
    /// `name` propio de datos, si es una cadena no vacia.
    fn data_name(&mut self, f: ObjId) -> Option<String> {
        let s = self.own_data(f, atom::NAME)?.as_str()?;
        self.heap.str_flat(s).map(|s| clip(s.view(), ERR_KEY_MAX)).filter(|s| !s.is_empty())
    }
    /// La clave de una propiedad como la nombran los errores de V8 (`(reading 'x')`): su texto como
    /// clave, entre comillas simples (`'0'`, `'Symbol(s)'`, `'[object Object]'`...), acotado (ver
    /// [`ERR_KEY_MAX`]). No llama a codigo del script: un objeto se nombra sin convertirlo.
    pub(crate) fn show_key(&mut self, v: Value) -> String {
        let t: String = match v.v() {
            V::Str(s) => clip(self.s(s).view(), ERR_KEY_MAX),
            V::Sym(s) => {
                let d = self.heap.syms.items[s.0 as usize].desc;
                let d: String = d.map(|d| clip(self.s(d).view(), ERR_SYMBOL_MAX)).unwrap_or_default();
                format!("Symbol({d})")
            }
            V::Big(b) => self.show_big(b).unwrap_or_else(|| BIG_TOO_LARGE.into()),
            V::Obj(_) => "[object Object]".into(),
            _ => return format!("'{}'", self.show(v)),
        };
        format!("'{t}'")
    }
    /// Cifras de un BigInt para un mensaje de error; `None` si es tan grande que V8 no las escribe.
    fn show_big(&self, b: BigId) -> Option<String> {
        let b = self.big(b);
        (b.bits() <= ERR_BIGINT_BITS).then(|| b.to_string_radix(10))
    }
    /// Un nombre de la pagina para un mensaje de error, acotado como una clave.
    pub(crate) fn show_name(&mut self, s: StrId) -> String {
        clip_name(self.s(s).view())
    }
    /// Descripcion corta de un valor para mensajes de error.
    pub(crate) fn show(&mut self, v: Value) -> String {
        match v.v() {
            V::Undef => "undefined".into(),
            V::Null => "null".into(),
            V::Bool(b) => b.to_string(),
            V::Num(n) => numconv::num_to_string(n),
            V::Str(s) => {
                let s = self.s(s);
                // 40 caracteres ocupan como mucho 80 unidades: no se convierte el resto.
                let view = s.view();
                let t: String = view.slice(0, view.len().min(80)).to_utf8().chars().take(40).collect();
                format!("\"{t}\"")
            }
            V::Sym(_) => "Symbol()".into(),
            V::Big(b) => self.show_big(b).map_or_else(|| BIG_TOO_LARGE.into(), |t| format!("{t}n")),
            V::Obj(o) => {
                if self.heap.obj(o).flags & oflags::CALLABLE != 0 {
                    let name = self.heap.lookup(self.heap.obj(o).shape, atom::NAME).map(|(s, _)| self.heap.obj(o).slots[s as usize]);
                    match name.and_then(|n| n.as_str()) {
                        Some(s) if self.heap.str_len(s) > 0 => format!("function {}", self.show_name(s)),
                        _ => "function".into(),
                    }
                } else if matches!(self.heap.obj(o).kind, Kind::Array(_)) {
                    "#<Array>".into()
                } else {
                    "#<Object>".into()
                }
            }
            _ => "?".into(),
        }
    }
    /// Como [`Runtime::not_fn`], para una llamada del propio script: nombra lo llamado con su
    /// texto, como los demas navegadores (`o.metodo is not a function`).
    pub(crate) fn call_site_not_fn(&mut self, v: Value) -> Value {
        let callee = self.frames.last().and_then(|f| {
            let code = &self.heap.func(f.func)?.code;
            let pos = crate::bytecode::find_pos(&code.pos, f.pc.saturating_sub(1)) as usize;
            callee_text(&code.consts.source.text, pos)
        });
        match callee {
            Some(c) => self.type_err(&format!("{c} is not a function")),
            None => self.not_fn(v),
        }
    }
    /// "x is not a constructor" para un `new` del script, con el texto de lo construido como
    /// V8 (`o.foo`, `a[0]`; `o['foo']` y `(o.foo)` como `o.foo`). Sin texto de referencia, el
    /// valor si es primitivo y `(intermediate value)` si no.
    pub(crate) fn new_site_not_ctor(&mut self, v: Value) -> Value {
        let callee = self.frames.last().and_then(|f| {
            let code = &self.heap.func(f.func)?.code;
            let pos = crate::bytecode::find_pos(&code.pos, f.pc.saturating_sub(1)) as usize;
            new_callee_text(&code.consts.source.text, pos)
        });
        let s = match callee {
            Some(c) => c,
            None if v.is_object() => "(intermediate value)".into(),
            None => self.show(v),
        };
        self.type_err(&format!("{s} is not a constructor"))
    }
    pub(crate) fn not_fn(&mut self, v: Value) -> Value {
        let s = self.show(v);
        self.type_err(&format!("{s} is not a function"))
    }

    // ---- interrupcion ----
    /// Comprueba la bandera de interrupcion y el presupuesto de tiempo.
    #[cold]
    pub(crate) fn check_interrupt(&mut self) -> Res<()> {
        self.ticks = TICKS;
        if self.prof.is_some() {
            self.prof_sample();
        }
        if self.interrupt.load(Ordering::Relaxed) {
            self.stop = Some(Stop::Interrupted);
            // Ver abajo.
            self.ticks = 1;
            return Err(Value::TERMINATE);
        }
        if let Some(d) = self.deadline
            && Instant::now() >= d
        {
            // Con reloj de CPU, el plazo de pared es solo cuando mirarlo: el hilo no puede haber
            // gastado mas CPU que tiempo ha pasado. Si aun le queda, se vuelve a mirar entonces.
            // Si el reloj no se puede leer, manda el de pared.
            if let (Some(clock), Some(budget), Some(start)) = (self.budget_clock, self.budget, self.budget_start)
                && let Some(now) = clock()
            {
                let used = now.saturating_sub(start);
                if used < budget {
                    self.deadline = Some(Instant::now() + (budget - used));
                    return Ok(());
                }
            }
            self.stop = Some(Stop::Timeout);
            self.stop_trace = self.trace_view(0, 10, true).0;
            // Cortado, hasta la siguiente entrada cada comprobacion corta otra vez: un anfitrion que
            // llamo a codigo y se traga este error no salva al script que lo llamo a el.
            self.ticks = 1;
            return Err(Value::TERMINATE);
        }
        Ok(())
    }
    #[inline]
    pub(crate) fn tick(&mut self) -> Res<()> {
        self.ticks -= 1;
        if self.ticks == 0 { self.check_interrupt() } else { Ok(()) }
    }
    /// Descuenta `n` pasos de trabajo nativo.
    pub(crate) fn work(&mut self, n: usize) -> Res<()> {
        if !self.heap.fits(0) {
            return Err(self.oom());
        }
        let n = (n / 64 + 1) as u32;
        if self.ticks <= n {
            return self.check_interrupt();
        }
        self.ticks -= n;
        Ok(())
    }

    // ---- conversiones ----
    #[inline]
    pub(crate) fn truthy(&self, v: Value) -> bool {
        self.heap.truthy(v)
    }
    pub(crate) fn is_callable(&self, v: Value) -> bool {
        v.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::CALLABLE != 0)
    }
    pub(crate) fn is_ctor(&self, v: Value) -> bool {
        v.as_obj().is_some_and(|o| self.heap.obj(o).flags & oflags::CTOR != 0)
    }
    /// hint: 0 por defecto, 1 numero, 2 cadena.
    pub(crate) fn to_primitive(&mut self, v: Value, hint: u8) -> Res<Value> {
        let Some(o) = v.as_obj() else { return Ok(v) };
        let ex = self.get(o, sym::TO_PRIMITIVE, v)?;
        if !ex.is_nullish() {
            if !self.is_callable(ex) {
                return Err(self.type_err("Symbol.toPrimitive is not a function"));
            }
            let h = [atom::DEFAULT, atom::NUMBER, atom::STRING][hint as usize];
            let r = self.call(ex, v, &[Value::str(sk(h))])?;
            if r.is_object() {
                return Err(self.type_err("Cannot convert object to primitive value"));
            }
            return Ok(r);
        }
        let order = if hint == 2 { [atom::TO_STRING, atom::VALUE_OF] } else { [atom::VALUE_OF, atom::TO_STRING] };
        for k in order {
            let f = self.get(o, k, v)?;
            if self.is_callable(f) {
                let r = self.call(f, v, &[])?;
                if !r.is_object() {
                    return Ok(r);
                }
            }
        }
        Err(self.type_err("Cannot convert object to primitive value"))
    }

    pub(crate) fn to_number(&mut self, v: Value) -> Res<f64> {
        match v.v() {
            V::Num(n) => Ok(n),
            V::Undef | V::Empty | V::Cell(_) => Ok(f64::NAN),
            V::Null => Ok(0.0),
            V::Bool(b) => Ok(b as u8 as f64),
            V::Str(s) => {
                let s = self.s(s);
                Ok(numconv::str_to_num(&s))
            }
            V::Sym(_) => Err(self.type_err("Cannot convert a Symbol value to a number")),
            V::Big(_) => Err(self.type_err("Cannot convert a BigInt value to a number")),
            V::Obj(_) => {
                let p = self.to_primitive(v, 1)?;
                self.to_number(p)
            }
        }
    }
    /// Numero o BigInt.
    pub(crate) fn to_numeric(&mut self, v: Value) -> Res<Value> {
        if v.is_number() || v.is_bigint() {
            return Ok(v);
        }
        let p = self.to_primitive(v, 1)?;
        if p.is_bigint() {
            return Ok(p);
        }
        Ok(Value::number(self.to_number(p)?))
    }
    pub(crate) fn to_int32(&mut self, v: Value) -> Res<i32> {
        if let Some(n) = v.as_number() {
            return Ok(numconv::to_int32(n));
        }
        Ok(numconv::to_int32(self.to_number(v)?))
    }
    pub(crate) fn to_uint32(&mut self, v: Value) -> Res<u32> {
        Ok(self.to_int32(v)? as u32)
    }
    /// ToIntegerOrInfinity.
    pub(crate) fn to_integer(&mut self, v: Value) -> Res<f64> {
        let n = self.to_number(v)?;
        Ok(if n.is_nan() { 0.0 } else { n.trunc() + 0.0 })
    }
    pub(crate) fn to_length(&mut self, v: Value) -> Res<f64> {
        let n = self.to_integer(v)?;
        Ok(n.clamp(0.0, 9007199254740991.0))
    }
    /// ToIndex: entero en 0..=2^53-1 o RangeError.
    pub(crate) fn to_index(&mut self, v: Value) -> Res<usize> {
        if v.is_undefined() {
            return Ok(0);
        }
        let n = self.to_integer(v)?;
        if !(0.0..=9007199254740991.0).contains(&n) {
            return Err(self.range_err("Invalid index"));
        }
        Ok(n as usize)
    }
    /// Indice relativo acotado a 0..=len (para slice, at, etc.).
    pub(crate) fn rel_index(&mut self, v: Value, len: usize, default: usize) -> Res<usize> {
        if v.is_undefined() {
            return Ok(default);
        }
        let n = self.to_integer(v)?;
        Ok(if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize })
    }

    pub(crate) fn num_to_str(&mut self, n: f64) -> Value {
        let i = n as u32;
        if i as f64 == n && i < 256 {
            if self.small_ints.is_empty() {
                for k in 0..256 {
                    let id = self.heap.intern_str(&k.to_string());
                    self.small_ints.push(id);
                }
            }
            return Value::str(self.small_ints[i as usize]);
        }
        if n.trunc() == n && n.abs() < 9e15 {
            return self.new_string(Str::from_int(n as i64));
        }
        self.str(numconv::num_text(n).as_str())
    }
    pub(crate) fn to_string(&mut self, v: Value) -> Res<Value> {
        Ok(match v.v() {
            V::Str(_) => v,
            V::Num(n) => self.num_to_str(n),
            V::Undef | V::Empty | V::Cell(_) => Value::str(sk(atom::UNDEFINED)),
            V::Null => Value::str(sk(atom::NULL)),
            V::Bool(true) => Value::str(sk(atom::TRUE)),
            V::Bool(false) => Value::str(sk(atom::FALSE)),
            V::Sym(_) => return Err(self.type_err("Cannot convert a Symbol value to a string")),
            V::Big(b) => {
                let s = self.big(b).to_string_radix(10);
                self.str(&s)
            }
            V::Obj(_) => {
                let p = self.to_primitive(v, 2)?;
                return self.to_string(p);
            }
        })
    }
    pub(crate) fn to_str_id(&mut self, v: Value) -> Res<StrId> {
        let s = self.to_string(v)?;
        Ok(s.as_str().unwrap_or(sk(atom::EMPTY)))
    }
    /// ToString con el contenido listo para leer.
    pub(crate) fn to_str(&mut self, v: Value) -> Res<Str> {
        let id = self.to_str_id(v)?;
        Ok(self.s(id))
    }
    /// Texto UTF-8 (con perdida para surrogates sueltos).
    pub(crate) fn to_rust_string(&mut self, v: Value) -> Res<String> {
        // Directo: `to_string` formatearia la conversion en una segunda cadena.
        Ok(self.to_str(v)?.view().to_utf8())
    }

    pub(crate) fn to_object(&mut self, v: Value) -> Res<ObjId> {
        let p = match v.v() {
            V::Obj(o) => return Ok(o),
            V::Undef | V::Null | V::Empty | V::Cell(_) => {
                return Err(self.type_err("Cannot convert undefined or null to object"));
            }
            V::Bool(_) => P::Boolean,
            V::Num(_) => P::Number,
            V::Str(_) => P::String,
            V::Sym(_) => P::Symbol,
            V::Big(_) => P::BigInt,
        };
        Ok(self.new_obj(p, Kind::Prim(v)))
    }
    /// Prototipo donde buscar las propiedades de un primitivo.
    pub(crate) fn proto_of_prim(&self, v: Value) -> Option<ObjId> {
        Some(self.proto(match v.v() {
            V::Bool(_) => P::Boolean,
            V::Num(_) => P::Number,
            V::Str(_) => P::String,
            V::Sym(_) => P::Symbol,
            V::Big(_) => P::BigInt,
            _ => return None,
        }))
    }

    pub(crate) fn to_key(&mut self, v: Value) -> Res<PropKey> {
        match v.v() {
            V::Str(s) => Ok(self.str_key(s)),
            V::Num(n) => {
                if let Some(i) = v.as_index() {
                    return Ok(PropKey::Index(i));
                }
                let s = numconv::num_to_string(n);
                Ok(self.key(&s))
            }
            V::Sym(s) => Ok(PropKey::Sym(s)),
            V::Obj(_) => {
                let p = self.to_primitive(v, 2)?;
                self.to_key(p)
            }
            _ => {
                let s = self.to_str_id(v)?;
                Ok(self.str_key(s))
            }
        }
    }
    #[inline]
    pub(crate) fn str_key(&mut self, s: StrId) -> PropKey {
        if self.heap.is_key(s) {
            return PropKey::Str(s);
        }
        let st = self.s(s);
        self.key_of_str(st)
    }

    // ---- comparaciones ----
    pub(crate) fn str_eq(&mut self, a: StrId, b: StrId) -> bool {
        self.heap.str_eq(a, b)
    }
    pub(crate) fn strict_eq(&mut self, a: Value, b: Value) -> bool {
        match (a.v(), b.v()) {
            (V::Num(x), V::Num(y)) => x == y,
            (V::Str(x), V::Str(y)) => self.str_eq(x, y),
            (V::Big(x), V::Big(y)) => self.big(x) == self.big(y),
            _ => a == b,
        }
    }
    pub(crate) fn same_value_zero(&mut self, a: Value, b: Value) -> bool {
        match (a.v(), b.v()) {
            (V::Num(x), V::Num(y)) => x == y || (x.is_nan() && y.is_nan()),
            _ => self.strict_eq(a, b),
        }
    }
    pub(crate) fn same_value(&mut self, a: Value, b: Value) -> bool {
        match (a.v(), b.v()) {
            (V::Num(x), V::Num(y)) => (x == y && x.is_sign_negative() == y.is_sign_negative()) || (x.is_nan() && y.is_nan()),
            _ => self.strict_eq(a, b),
        }
    }
    pub(crate) fn str_to_big(&mut self, s: StrId) -> Option<Big> {
        let st = crate::strings::trim(&self.s(s), true, true);
        let View::L1(b) = st.view() else { return None };
        if b.is_empty() {
            return Some(Big::default());
        }
        let (radix, d) = match b {
            [b'0', b'x' | b'X', r @ ..] => (16, r),
            [b'0', b'o' | b'O', r @ ..] => (8, r),
            [b'0', b'b' | b'B', r @ ..] => (2, r),
            _ => (10, b),
        };
        let (neg, d) = match d {
            [b'-', r @ ..] if radix == 10 => (true, r),
            [b'+', r @ ..] if radix == 10 => (false, r),
            _ => (false, d),
        };
        let mut r = Big::parse(d, radix)?;
        r.neg = neg && !r.is_zero();
        Some(r)
    }
    pub(crate) fn loose_eq(&mut self, a: Value, b: Value) -> Res<bool> {
        let (mut a, mut b) = (a, b);
        loop {
            return Ok(match (a.v(), b.v()) {
                (V::Num(x), V::Num(y)) => x == y,
                (V::Undef | V::Null, V::Undef | V::Null) => true,
                (V::Undef | V::Null, V::Obj(o)) | (V::Obj(o), V::Undef | V::Null) => self.heap.obj(o).flags & oflags::HTMLDDA != 0,
                (V::Undef | V::Null, _) | (_, V::Undef | V::Null) => false,
                (V::Str(_), V::Str(_)) | (V::Big(_), V::Big(_)) | (V::Bool(_), V::Bool(_)) | (V::Sym(_), V::Sym(_)) | (V::Obj(_), V::Obj(_)) => {
                    self.strict_eq(a, b)
                }
                (V::Num(x), V::Str(s)) | (V::Str(s), V::Num(x)) => {
                    let st = self.s(s);
                    x == numconv::str_to_num(&st)
                }
                (V::Big(x), V::Str(s)) | (V::Str(s), V::Big(x)) => match self.str_to_big(s) {
                    Some(y) => *self.big(x) == y,
                    None => false,
                },
                (V::Bool(x), _) => {
                    a = Value::int(x as i32);
                    continue;
                }
                (_, V::Bool(y)) => {
                    b = Value::int(y as i32);
                    continue;
                }
                (V::Obj(_), _) => {
                    a = self.to_primitive(a, 0)?;
                    continue;
                }
                (_, V::Obj(_)) => {
                    b = self.to_primitive(b, 0)?;
                    continue;
                }
                (V::Big(x), V::Num(y)) | (V::Num(y), V::Big(x)) => !y.is_nan() && self.big(x).cmp_f64(y) == std::cmp::Ordering::Equal,
                _ => false,
            });
        }
    }

    pub(crate) fn random(&mut self) -> f64 {
        // xorshift64*: suficiente para Math.random (no es criptografico).
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        (self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Lo construido en `new <callee>(...)` a partir de la posicion del `new`: una cadena de
/// identificadores, `.x`, `#x` y `[...]`, quizas entre parentesis. `['x']` pasa a `.x`.
fn new_callee_text(text: &crate::heap::SrcText, pos: usize) -> Option<String> {
    // Como los nombres en los demas mensajes: enteros hasta aqui.
    const MAX: usize = 1024;
    // Cabe `new `, el nombre mas largo y lo que lo sigue.
    let end = (pos + 5 + MAX).min(text.len());
    let u = String::from_utf16_lossy(&text.units(pos.min(end), end));
    let rest = u.strip_prefix("new")?;
    if !rest.starts_with(char::is_whitespace) && !rest.starts_with('(') {
        return None;
    }
    let mut s = rest.trim_start();
    let mut parens = 0;
    while let Some(r) = s.strip_prefix('(') {
        s = r.trim_start();
        parens += 1;
    }
    let ident = |c: char| c == '$' || c == '_' || c.is_alphanumeric();
    let first = s.chars().next()?;
    if !(first.is_alphabetic() || first == '$' || first == '_') {
        return None;
    }
    let mut out = String::new();
    let mut chars = s.char_indices().peekable();
    while let Some(&(i, c)) = chars.peek() {
        if ident(c) || c == '.' || c == '#' {
            out.push(c);
            chars.next();
        } else if c.is_whitespace() && (out.ends_with('.') || s[i..].trim_start().starts_with(['.', '['])) {
            // `a . b`, o la cadena partida en lineas.
            chars.next();
        } else if c == '[' {
            // Hasta el `]` que lo cierra.
            let mut depth = 0;
            let close = s[i..].find(|c| {
                depth += match c {
                    '[' => 1,
                    ']' => -1,
                    _ => 0,
                };
                depth == 0
            })?;
            let inner = s[i + 1..i + close].trim();
            match ['\'', '"'].into_iter().find_map(|q| inner.strip_prefix(q)?.strip_suffix(q)) {
                Some(name) if !name.contains(['\'', '"', '\\']) => {
                    out.push('.');
                    out.push_str(name);
                }
                _ if inner.contains(['(', '\'', '"', '`']) => return None,
                _ => {
                    out.push('[');
                    out.push_str(inner);
                    out.push(']');
                }
            }
            for _ in 0..s[i..=i + close].chars().count() {
                chars.next();
            }
        } else {
            break;
        }
    }
    // Lo que sigue: si estaba entre parentesis, tienen que cerrarse ya.
    let tail = s[chars.peek().map_or(s.len(), |&(i, _)| i)..].trim_start();
    if parens > 0 && !tail.starts_with(')') {
        return None;
    }
    // Cortado por el limite de lectura: un principio no se da por el todo.
    if tail.is_empty() && end < text.len() {
        return None;
    }
    (out.len() <= MAX && !out.ends_with('.')).then_some(out)
}

/// Texto de lo que se llama en la llamada cuyo `(` esta en `pos`: hacia atras, nombres, puntos
/// y corchetes o parentesis equilibrados. `None` si no parece una expresion sencilla.
fn callee_text(text: &crate::heap::SrcText, pos: usize) -> Option<String> {
    const MAX: usize = 120;
    // La posicion de la llamada es la del nombre llamado (`f` en `f()`, `b` en `a.b()`), como
    // las columnas de V8; si no, la del parentesis.
    let at = |i: usize| (i < text.len()).then(|| text.units(i, i + 1)[0]);
    let is_ident = |c: u16| c == u16::from(b'$') || c == u16::from(b'_') || char::from_u32(c.into()).is_some_and(char::is_alphanumeric);
    let start = pos;
    let mut pos = pos;
    while at(pos).is_some_and(is_ident) && pos - start < MAX {
        pos += 1;
    }
    while at(pos).is_some_and(|c| c == u16::from(b' ') || c == u16::from(b'\t')) {
        pos += 1;
    }
    if at(pos) != Some(u16::from(b'(')) {
        return None;
    }
    let from = pos.saturating_sub(MAX);
    let u = text.units(from, pos);
    let mut i = u.len();
    let mut depth: Vec<u16> = Vec::new();
    while i > 0 {
        let c = u[i - 1];
        let ident = is_ident(c);
        if c == u16::from(b']') || c == u16::from(b')') {
            depth.push(c);
        } else if c == u16::from(b'[') || c == u16::from(b'(') {
            let want = if c == u16::from(b'[') { u16::from(b']') } else { u16::from(b')') };
            if depth.pop() != Some(want) {
                break;
            }
        } else if depth.is_empty() && !(ident || c == u16::from(b'.') || c == u16::from(b'?') || c == u16::from(b'#')) {
            break;
        }
        i -= 1;
    }
    if !depth.is_empty() || i == 0 && from > 0 {
        return None;
    }
    let s = String::from_utf16_lossy(&u[i..]);
    let s = s.trim_start_matches(['.', '?']);
    let first = s.chars().next()?;
    (first.is_alphabetic() || matches!(first, '$' | '_' | '#' | '(' | '[')).then(|| s.to_string())
}
