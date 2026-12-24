//! API publica para el integrador: evaluacion, valores, funciones y clases del
//! anfitrion, promesas, microtareas, interrupcion y memoria.

use crate::heap::*;
use crate::object::*;
use crate::runtime::*;
use crate::value::*;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// Reloj del presupuesto de tiempo de un script (ver [`Runtime::set_budget_clock`]): lo lee el
/// anfitrion (p. ej. el tiempo de CPU del hilo); `None` si no puede, y entonces manda el de pared.
pub type BudgetClock = fn() -> Option<Duration>;

/// Memoria de fuera del heap que, acumulada, adelanta una recoleccion.
const EXTERNAL_STEP: usize = 16 << 20;

/// Resultado de una funcion del anfitrion: `Err` lleva el valor JS lanzado.
pub type HostResult = Result<Value, Value>;

/// Datos de una llamada a una funcion del anfitrion.
pub struct CallInfo {
    /// Valor de `this`.
    pub this: Value,
    /// Argumentos recibidos.
    pub args: HostArgs,
    /// `new.target` si la funcion se invoco con `new`.
    pub new_target: Option<Value>,
    /// La propia funcion invocada.
    pub callee: Value,
}
/// Argumentos de una llamada al anfitrion: hasta [`HostArgs::INLINE`] sin reservar memoria.
/// Se usan como un `&[Value]`.
pub struct HostArgs {
    inline: [Value; HostArgs::INLINE],
    len: usize,
    more: Vec<Value>,
}
impl HostArgs {
    /// Argumentos que caben sin reservar memoria.
    pub const INLINE: usize = 4;
    fn new(v: &[Value]) -> HostArgs {
        let mut a = HostArgs { inline: [Value::UNDEFINED; HostArgs::INLINE], len: v.len(), more: Vec::new() };
        if v.len() <= HostArgs::INLINE {
            a.inline[..v.len()].copy_from_slice(v);
        } else {
            a.more = v.to_vec();
        }
        a
    }
}
impl std::ops::Deref for HostArgs {
    type Target = [Value];
    fn deref(&self) -> &[Value] {
        if self.len <= HostArgs::INLINE { &self.inline[..self.len] } else { &self.more }
    }
}
impl<'a> IntoIterator for &'a HostArgs {
    type Item = &'a Value;
    type IntoIter = std::slice::Iter<'a, Value>;
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}
impl CallInfo {
    /// Argumento `i` o `undefined` si no se paso.
    pub fn arg(&self, i: usize) -> Value {
        self.args.get(i).copied().unwrap_or(Value::UNDEFINED)
    }
}

/// Identificador de un realm de un [`Runtime`]: un objeto global con sus propios intrinsecos
/// (`Object`, `Array`, `Error`...). Ver [`Runtime::create_realm`].
///
/// Los huecos de los realms que se sueltan se reutilizan: la generacion distingue un realm del
/// que ocupo antes su hueco, y lo que se pida con un identificador viejo no hace nada.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct RealmId(pub(crate) u16, pub(crate) u16);

/// Identificador de una clase registrada por el anfitrion. Los huecos de las clases de realms
/// soltados se reutilizan; la generacion que lleva distingue la clase de la que estuvo antes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct ClassId(pub(crate) u32);

/// El nombre de una propiedad para los ganchos del anfitrion, sin copiarlo si es ASCII.
fn name_text(s: &crate::strings::Str) -> Cow<'_, str> {
    match s.view() {
        crate::strings::View::L1(b) if b.is_ascii() => String::from_utf8_lossy(b),
        _ => Cow::Owned(s.to_string()),
    }
}

/// Nombre de una propiedad que ve un interceptor (ver `Runtime::host_name`).
enum HostName {
    Str(crate::strings::Str),
    Index(String),
}

impl HostName {
    fn text(&self) -> Cow<'_, str> {
        match self {
            HostName::Str(s) => name_text(s),
            HostName::Index(i) => Cow::Borrowed(i),
        }
    }
}

type NamedGet = Rc<dyn Fn(&mut Runtime, u64, &str) -> Result<Option<Value>, Value>>;
type NamedSet = Rc<dyn Fn(&mut Runtime, u64, &str, Value) -> Result<bool, Value>>;
type NamedDelete = Rc<dyn Fn(&mut Runtime, u64, &str) -> Result<bool, Value>>;
type NamedEnum = Rc<dyn Fn(&mut Runtime, u64) -> Vec<String>>;
type IndexGet = Rc<dyn Fn(&mut Runtime, u64, u32) -> Result<Option<Value>, Value>>;
type IndexSet = Rc<dyn Fn(&mut Runtime, u64, u32, Value) -> Result<bool, Value>>;
type IndexLen = Rc<dyn Fn(&mut Runtime, u64) -> u32>;

/// Descripcion de una clase del anfitrion. Se construye encadenando metodos y
/// se registra con [`Runtime::register_class`].
#[derive(Default)]
pub struct ClassBuilder {
    name: String,
    parent: Option<ClassId>,
    ctor: Option<HostFn>,
    ctor_length: u32,
    methods: Vec<(String, u32, HostFn, bool)>,
    accessors: Vec<(String, Option<HostFn>, Option<HostFn>)>,
    named_get: Option<NamedGet>,
    named_set: Option<NamedSet>,
    named_delete: Option<NamedDelete>,
    named_enum: Option<NamedEnum>,
    index_get: Option<IndexGet>,
    index_set: Option<IndexSet>,
    index_len: Option<IndexLen>,
    finalizer: Option<Box<dyn FnMut(u64)>>,
    movable: bool,
    error_data: bool,
    named_first: bool,
    own_indices: bool,
    named_as_data: bool,
    caller: Option<HostFn>,
}

/// Lo que se hace con una clase recien construida: recibe su constructor y su prototipo.
type BuildStep = Box<dyn FnOnce(&mut Runtime, Value, Value)>;

impl ClassBuilder {
    /// Clase nueva con el nombre que vera el script.
    pub fn new(name: &str) -> ClassBuilder {
        ClassBuilder { name: name.into(), ..ClassBuilder::default() }
    }
    /// Sus instancias son errores (tienen [[ErrorData]]), como `DOMException`: `Error.isError`
    /// las reconoce.
    pub fn error_data(mut self) -> Self {
        self.error_data = true;
        self
    }
    /// Sus instancias ademas se pueden llamar, como `document.all` (un `[[Call]]` heredado).
    pub fn legacy_caller(mut self, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Self {
        self.caller = Some(Rc::new(f));
        self
    }
    /// Clase de la que hereda el prototipo.
    pub fn parent(mut self, parent: ClassId) -> Self {
        self.parent = Some(parent);
        self
    }
    /// Funcion que atiende `new Clase(...)`. Sin ella, construir lanza TypeError.
    pub fn constructor(mut self, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Self {
        self.ctor = Some(Rc::new(f));
        self
    }
    /// El `length` del constructor: los argumentos que exige.
    pub fn constructor_length(mut self, length: u32) -> Self {
        self.ctor_length = length;
        self
    }
    /// Metodo de instancia (en el prototipo). Es enumerable, como en WebIDL.
    pub fn method(mut self, name: &str, arity: u32, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Self {
        self.push_method(name, arity, Rc::new(f), false);
        self
    }
    /// Metodo estatico (en el constructor).
    pub fn static_method(mut self, name: &str, arity: u32, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Self {
        self.push_method(name, arity, Rc::new(f), true);
        self
    }
    /// Propiedad con getter en el prototipo.
    pub fn getter(mut self, name: &str, get: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Self {
        self.push_accessor(name, Rc::new(get), None);
        self
    }
    /// Propiedad con getter y setter en el prototipo.
    pub fn accessor(
        mut self,
        name: &str,
        get: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static,
        set: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static,
    ) -> Self {
        self.push_accessor(name, Rc::new(get), Some(Rc::new(set)));
        self
    }
    // Aparte y sin genericos: cada funcion nativa solo anade su propio codigo.
    fn push_method(&mut self, name: &str, arity: u32, f: HostFn, is_static: bool) {
        self.methods.push((name.into(), arity, f, is_static));
    }
    fn push_accessor(&mut self, name: &str, get: HostFn, set: Option<HostFn>) {
        self.accessors.push((name.into(), Some(get), set));
    }
    /// Interceptor de lectura de propiedades con nombre que el objeto no tiene
    /// como propias ni hereda de su prototipo (salvo con [`ClassBuilder::named_properties_first`]).
    /// `Ok(None)` deja seguir la busqueda por el prototipo.
    pub fn named_getter(mut self, f: impl Fn(&mut Runtime, u64, &str) -> Result<Option<Value>, Value> + 'static) -> Self {
        self.named_get = Some(Rc::new(f));
        self
    }
    /// El getter con nombre se consulta antes que el prototipo, como en las interfaces de
    /// WebIDL con `[LegacyOverrideBuiltIns]` (`<form>`, `dataset`).
    pub fn named_properties_first(mut self) -> Self {
        self.named_first = true;
        self
    }
    /// Las propiedades con nombre son como las de `document`: datos escribibles y enumerables, que
    /// escribir, redefinir o borrar no cambia, y que tapan las del objeto y su cadena. El getter solo
    /// se consulta para los nombres dados con [`Runtime::add_named`]: lo demas se lee como en un
    /// objeto corriente, del cache, este o no.
    pub fn named_as_data(mut self) -> Self {
        self.named_as_data = true;
        self
    }
    /// Interceptor de escritura; `Ok(false)` deja seguir la asignacion ordinaria.
    pub fn named_setter(mut self, f: impl Fn(&mut Runtime, u64, &str, Value) -> Result<bool, Value> + 'static) -> Self {
        self.named_set = Some(Rc::new(f));
        self
    }
    /// Interceptor de borrado; devuelve si la propiedad quedo borrada.
    pub fn named_deleter(mut self, f: impl Fn(&mut Runtime, u64, &str) -> Result<bool, Value> + 'static) -> Self {
        self.named_delete = Some(Rc::new(f));
        self
    }
    /// Nombres que el interceptor expone a la enumeracion.
    pub fn named_enumerator(mut self, f: impl Fn(&mut Runtime, u64) -> Vec<String> + 'static) -> Self {
        self.named_enum = Some(Rc::new(f));
        self
    }
    /// Interceptor de lectura por indice entero.
    pub fn indexed_getter(mut self, f: impl Fn(&mut Runtime, u64, u32) -> Result<Option<Value>, Value> + 'static) -> Self {
        self.index_get = Some(Rc::new(f));
        self
    }
    /// Interceptor de escritura por indice entero.
    pub fn indexed_setter(mut self, f: impl Fn(&mut Runtime, u64, u32, Value) -> Result<bool, Value> + 'static) -> Self {
        self.index_set = Some(Rc::new(f));
        self
    }
    /// Sus indices son propiedades propias que pone el anfitrion (una lista que no lee por
    /// interceptor): el script no puede crearlos, cambiarlos ni borrarlos, como los de uno.
    pub fn own_indices(mut self) -> Self {
        self.own_indices = true;
        self
    }
    /// Numero de indices que el interceptor expone a la enumeracion.
    pub fn indexed_length(mut self, f: impl Fn(&mut Runtime, u64) -> u32 + 'static) -> Self {
        self.index_len = Some(Rc::new(f));
        self
    }
    /// Se llama con el dato opaco cuando el GC libera un objeto de la clase o se
    /// destruye el runtime.
    /// No recibe el runtime: no puede crear ni tocar valores JS.
    pub fn finalizer(mut self, f: impl FnMut(u64) + 'static) -> Self {
        self.finalizer = Some(Box::new(f));
        self
    }
    /// Sus objetos pueden pasar a otra clase marcada igual con
    /// [`Runtime::rehome_host_object`] (nodos que cambian de documento).
    pub fn movable(mut self) -> Self {
        self.movable = true;
        self
    }
}

/// Nombre, getter y setter de un accesor aun sin poner.
type PendingAccessor = (PropKey, Option<HostFn>, Option<HostFn>);

/// Lo que falta para construir una clase registrada (ver [`Runtime::built_class`]).
struct PendingClass {
    name: Box<str>,
    parent: Option<ClassId>,
    ctor: Option<HostFn>,
    ctor_length: u32,
    // Los nombres ya internados: la clave es del runtime y no se copia en cada ventana, que
    // declara miles.
    methods: Box<[(PropKey, u32, HostFn, bool)]>,
    accessors: Box<[PendingAccessor]>,
    then: Vec<BuildStep>,
}

pub(crate) struct HostClass {
    /// Prototipo y constructor, desde que se construye.
    pub built: Option<(ObjId, ObjId)>,
    pending: Option<Box<PendingClass>>,
    named_get: Option<NamedGet>,
    named_set: Option<NamedSet>,
    named_delete: Option<NamedDelete>,
    named_enum: Option<NamedEnum>,
    index_get: Option<IndexGet>,
    index_set: Option<IndexSet>,
    index_len: Option<IndexLen>,
    /// Los accesores de la clase aun sin funciones (ver `lazy`).
    pub lazy: Vec<crate::lazy::LazyMember>,
    pub finalizer: Option<Box<dyn FnMut(u64)>>,
    /// Realm donde se registro ([`crate::runtime::DEAD_REALM`] si ese realm se solto).
    pub realm: u16,
    pub movable: bool,
    pub error_data: bool,
    named_first: bool,
    own_indices: bool,
    pub(crate) named_as_data: bool,
    pub(crate) caller: Option<HostFn>,
    /// Los nombres de [`Runtime::add_named`], con la raiz que mantiene su cadena.
    names: std::collections::HashMap<PropKey, Option<Rooted>>,
    /// Generacion del hueco (ver [`ClassId`]).
    pub generation: u32,
}

/// Bits del indice de una clase en su identificador; el resto es la generacion del hueco.
pub(crate) const CLASS_INDEX_BITS: u32 = 22;
/// Valores entregados al anfitrion sin ejecutar codigo a partir de los que, si el heap pide
/// recolectar, se sueltan los de llamadas anteriores.
const TMP_SOFT: usize = 1 << 14;
/// Sitio que la pila de `with_pinned` conserva entre llamadas.
const PINNED_KEPT: usize = 1024;
/// Valores entregados sin ejecutar codigo a partir de los que se sueltan los anteriores siempre.
const TMP_HARD: usize = 1 << 20;
/// Reservas de la API de hasta este tamano (bytes estimados) que nunca dan error de memoria.
const API_SMALL: usize = 512;
/// Desde este tamano, una reserva que no cabe pedida con codigo en marcha recoge antes de fallar.
const API_COLLECT: usize = 1 << 20;
/// Cadenas de la API de hasta este tamano que se internan.
const API_INTERN: usize = 32;
const CLASS_INDEX_MASK: u32 = (1 << CLASS_INDEX_BITS) - 1;
/// Generaciones por hueco. La ultima no se usa: `u32::MAX` marca las funciones del anfitrion
/// en la lista de finalizacion.
pub(crate) const CLASS_GENS: u32 = (1 << (32 - CLASS_INDEX_BITS)) - 1;

impl HostClass {
    /// Lo que la clase sujeta: su prototipo y su constructor, o los nombres pendientes.
    pub(crate) fn mark(&self, heap: &mut Heap) {
        if let Some((proto, ctor)) = self.built {
            heap.mark(Value::obj(proto));
            heap.mark(Value::obj(ctor));
        }
        if let Some(p) = &self.pending {
            let methods = p.methods.iter().map(|m| m.0);
            for key in methods.chain(p.accessors.iter().map(|a| a.0)) {
                if let PropKey::Str(s) = key {
                    heap.mark(Value::str(s));
                }
            }
        }
    }
    /// El realm de la clase se retiro: solo queda el finalizador para sus objetos.
    pub(crate) fn retire(&mut self) {
        self.named_get = None;
        self.named_set = None;
        self.named_delete = None;
        self.named_enum = None;
        self.index_get = None;
        self.index_set = None;
        self.index_len = None;
        self.lazy = Vec::new();
        self.pending = None;
    }
}

/// Raiz persistente: mantiene vivo un valor frente al GC hasta que se suelta.
pub struct Rooted {
    idx: u32,
    free: Rc<RefCell<Vec<u32>>>,
}
impl Rooted {
    /// Valor protegido. `rt` debe ser el runtime que creo la raiz.
    pub fn get(&self, rt: &Runtime) -> Value {
        rt.roots.get(self.idx as usize).map_or(Value::UNDEFINED, |r| r.value)
    }
}
impl Drop for Rooted {
    fn drop(&mut self) {
        self.free.borrow_mut().push(self.idx);
    }
}

/// Permite interrumpir desde otro hilo un script en ejecucion.
#[derive(Clone)]
pub struct InterruptHandle(Arc<AtomicBool>);
impl InterruptHandle {
    /// Pide la interrupcion: el script termina con un error no capturable.
    pub fn interrupt(&self) {
        self.0.store(true, Ordering::Relaxed);
    }
    /// Retira una peticion pendiente.
    pub fn clear(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// Clase de fallo de una operacion del motor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorKind {
    /// Excepcion JS no capturada.
    Thrown,
    /// Interrumpido por [`InterruptHandle::interrupt`].
    Interrupted,
    /// Se agoto el presupuesto de tiempo.
    Timeout,
}

/// Reparto del heap por tipos, con las cuentas exactas del recolector (no por muestreo).
/// Cada par es (cuantos, bytes). Los bytes de un objeto incluyen su cabecera de 64 bytes y lo que
/// posee (elementos, datos de un buffer...), salvo el vector de ranuras de sus propiedades, que va
/// en [`HeapStats::slot_vectors`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HeapStats {
    /// Bytes que el heap cuenta en total (lo mismo que [`Runtime::memory_usage`]).
    pub total: usize,
    /// Objetos corrientes con 2 propiedades o menos.
    pub small_plain: (usize, usize),
    /// Objetos corrientes con mas.
    pub plain: (usize, usize),
    pub arrays: (usize, usize),
    /// Funciones del script, nativas, del anfitrion y ligadas.
    pub functions: (usize, usize),
    /// `ArrayBuffer`, vistas tipadas y `DataView`.
    pub buffers: (usize, usize),
    /// Objetos de clases del anfitrion, con los bytes que declara fuera del heap.
    pub host: (usize, usize),
    /// El resto de objetos (errores, mapas, promesas, generadores...).
    pub other: (usize, usize),
    /// Vectores de ranuras de las propiedades de todos los objetos, por capacidad.
    pub slot_vectors: (usize, usize),
    /// Bytes de vectores de ranuras de los objetos corrientes con 2 propiedades o menos.
    pub small_vectors: usize,
    /// Objetos por numero de ranuras: 0, 1, ... 8 y 9 o mas.
    pub slot_counts: [usize; 10],
    pub strings: (usize, usize),
    /// Formas de los objetos, con sus tablas y diccionarios.
    pub shapes: (usize, usize),
    /// Bytecode, constantes y fuentes de las funciones compiladas.
    pub code: (usize, usize),
    pub cells: (usize, usize),
    pub symbols: (usize, usize),
    pub bigints: (usize, usize),
    /// Vectores pequenos guardados para reutilizar.
    pub pool: usize,
}

impl std::fmt::Display for HeapStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let kb = |b: usize| b as f64 / 1024.0;
        writeln!(f, "heap JS: {:.1} KiB", kb(self.total))?;
        let rows = [
            ("objetos <=2 props", self.small_plain),
            ("objetos >2 props", self.plain),
            ("arrays", self.arrays),
            ("funciones", self.functions),
            ("buffers", self.buffers),
            ("anfitrion", self.host),
            ("otros objetos", self.other),
            ("vectores de ranuras", self.slot_vectors),
            ("cadenas", self.strings),
            ("formas", self.shapes),
            ("codigo", self.code),
            ("celdas", self.cells),
            ("simbolos", self.symbols),
            ("bigint", self.bigints),
        ];
        for (name, (n, b)) in rows {
            writeln!(f, "  {name}: {n} = {:.1} KiB ({:.1} %)", kb(b), b as f64 * 100.0 / self.total.max(1) as f64)?;
        }
        writeln!(f, "  vectores de objetos <=2 props: {:.1} KiB", kb(self.small_vectors))?;
        writeln!(f, "  reserva: {:.1} KiB", kb(self.pool))?;
        write!(f, "  objetos por ranuras (0..8, 9+):")?;
        for n in self.slot_counts {
            write!(f, " {n}")?;
        }
        writeln!(f)
    }
}

/// Error devuelto al anfitrion.
#[derive(Clone, Debug)]
pub struct JsError {
    /// Clase de fallo.
    pub kind: ErrorKind,
    /// Nombre del error JS (`TypeError`, `SyntaxError`...), si lo tiene.
    pub name: String,
    /// Mensaje.
    pub message: String,
    /// Nombre de la fuente donde se produjo.
    pub source: String,
    /// Linea (desde 1) o 0 si se desconoce.
    pub line: u32,
    /// Columna (desde 1) o 0 si se desconoce.
    pub column: u32,
    /// Traza de llamadas.
    pub stack: String,
    /// Valor lanzado; valido hasta la siguiente llamada al runtime.
    pub value: Value,
}

/// Para propagar con `?` un error del runtime desde una funcion del anfitrion: se lanza el valor.
impl From<JsError> for Value {
    fn from(e: JsError) -> Value {
        e.value
    }
}
impl std::fmt::Display for JsError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.name.is_empty() {
            write!(f, "{}", self.message)?;
        } else {
            write!(f, "{}: {}", self.name, self.message)?;
        }
        if self.line > 0 {
            write!(f, " ({}:{}:{})", self.source, self.line, self.column)?;
        }
        Ok(())
    }
}
impl std::error::Error for JsError {}

/// Tipo de error integrado para [`Runtime::new_error`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ErrorType {
    Error,
    RangeError,
    ReferenceError,
    SyntaxError,
    TypeError,
}

/// Resultado de `typeof` sobre un valor.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ValueType {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    Symbol,
    BigInt,
    Object,
    Function,
}

impl Drop for Runtime {
    /// Los objetos del anfitrion aun vivos se finalizan con el runtime.
    fn drop(&mut self) {
        let classes = &mut self.classes;
        for (i, o) in self.heap.objs.items.iter().enumerate() {
            if let Kind::Host(class, data, ..) = o.kind
                && self.heap.objs.is_live(i as u32)
                && let Some(f) = classes
                    .get_mut((class & CLASS_INDEX_MASK) as usize)
                    .filter(|e| e.generation == class >> CLASS_INDEX_BITS)
                    .and_then(|c| c.finalizer.as_mut())
            {
                f(data);
            }
        }
    }
}

impl Runtime {
    /// Crea un runtime con los limites indicados.
    pub fn new(limits: Limits) -> Runtime {
        let stress = limits.gc_stress;
        let mut rt = Runtime::new_bare(limits);
        rt.set_gc_stress(stress);
        // Diagnostico: con `RSM_JS_PERFIL` en el entorno, perfil por funcion y `__rsmPerfilJs()` en
        // el global para leerlo (y vaciarlo).
        if std::env::var_os("RSM_JS_PERFIL").is_some() {
            rt.set_js_profiling(true);
            rt.register_function("__rsmPerfilJs", 0, |rt, _| {
                let r = rt.js_profile_report(200);
                rt.string(&r).map_err(Value::from)
            });
        }
        rt
    }

    // ---- entrada y salida de la maquina ----
    pub(crate) fn enter(&mut self) {
        if self.frames.is_empty() && self.native_depth == 0 {
            crate::eval::note_stack_base();
            // Los valores entregados antes siguen validos hasta una llamada que ejecute codigo
            // (`leave` suelta los anteriores si la hubo).
            self.entry = (self.runs, self.tmp.len());
            self.prof_enter();
            self.ticks = TICKS;
            self.stop = None;
            self.deadline = self.budget.map(|d| Instant::now() + d);
            self.budget_start = self.budget_clock.filter(|_| self.budget.is_some()).and_then(|clock| clock());
            self.drain_roots();
            // Si el script anterior agoto la memoria, se recolecta y se concede un
            // margen para que el anfitrion (o la pagina) pueda soltar datos.
            let base = self.heap.base_limit;
            self.heap.limit = self.heap.entry_limit(base);
            // No se repite mientras lo retenido no crezca: si la anterior no libero nada, otra
            // tampoco (y cada entrada pagaria una completa).
            if self.heap.bytes > base - base / 8 {
                if self.heap.bytes >= self.pressure_floor {
                    self.heap.want_full = true;
                    self.gc();
                    self.pressure_floor = self.heap.bytes + base / 16;
                }
                let margin = (self.heap.bytes + base / 8).clamp(base, base + base / 2);
                if self.heap.lease.is_none() {
                    self.heap.limit = margin;
                } else {
                    self.heap.lease_to(margin, base + base / 2);
                }
            } else {
                self.pressure_floor = 0;
            }
        }
        if self.signal.get() {
            self.run_signal_hooks();
        }
    }
    /// El aviso de [`Runtime::on_signal`]: quien lo pone a `true` hace que esas funciones corran al
    /// volver de la siguiente funcion del anfitrion o al entrar en la maquina.
    pub fn signal(&self) -> Rc<Cell<bool>> {
        self.signal.clone()
    }
    /// Anade una funcion a las que atienden [`Runtime::signal`]; la que devuelve `false` se quita.
    /// No puede ejecutar codigo de la pagina.
    pub fn on_signal(&mut self, f: impl Fn(&mut Runtime) -> bool + 'static) {
        self.signal_hooks.push(Rc::new(f));
    }
    #[inline(never)]
    fn run_signal_hooks(&mut self) {
        self.signal.set(false);
        let hooks = self.signal_hooks.clone();
        let tmp = self.tmp.len();
        // Lo que llamen no es una entrada nueva: no suelta los valores del que esta dentro.
        self.native_depth += 1;
        for h in &hooks {
            if !h(self) {
                self.signal_hooks.retain(|x| !Rc::ptr_eq(x, h));
            }
        }
        self.native_depth -= 1;
        self.tmp.truncate(tmp);
    }
    /// `name` pasa a ser un nombre de la clase de `obj` ([`ClassBuilder::named_as_data`]): desde
    /// ahora se le pide a su getter antes que a `obj` y a su cadena, que solo se ven cuando el getter
    /// no lo da. Una propiedad propia no configurable de `obj` no se puede tapar.
    pub fn add_named(&mut self, obj: Value, name: &str) {
        let Some(o) = obj.as_obj() else { return };
        let Kind::Host(class, ..) = self.heap.obj(o).kind else { return };
        let key = self.key(name);
        if self.added_name(class, key) {
            return;
        }
        match self.own(o, key) {
            Own::None => {}
            // Lo que se leyo de ella puede estar en el cache.
            Own::Data(_, a) | Own::Acc(_, _, a) | Own::Pending(a) if a & A_C != 0 => self.heap.unshare(o),
            _ => return,
        }
        let root = match key {
            PropKey::Str(id) => Some(self.root(Value::str(id))),
            _ => None,
        };
        if let Some(c) = self.class_mut(class) {
            c.names.insert(key, root);
        }
        self.heap.bump(key);
    }
    /// Cuantos nombres de [`Runtime::add_named`] tiene la clase de `obj`.
    pub fn named_len(&self, obj: Value) -> usize {
        let class = obj.as_obj().and_then(|o| match self.heap.obj(o).kind {
            Kind::Host(class, ..) => self.class_ref(class),
            _ => None,
        });
        class.map_or(0, |c| c.names.len())
    }
    /// `name` deja de ser un nombre de la clase de `obj`: no se le vuelve a pedir a su getter.
    pub fn remove_named(&mut self, obj: Value, name: &str) {
        let Some(o) = obj.as_obj() else { return };
        let Kind::Host(class, ..) = self.heap.obj(o).kind else { return };
        let key = self.key(name);
        let Some(c) = self.class_mut(class) else { return };
        if c.names.remove(&key).is_some() {
            if c.names.capacity() > c.names.len() * 4 + 64 {
                c.names.shrink_to_fit();
            }
            self.heap.bump(key);
        }
    }
    /// `key` es uno de los nombres de [`Runtime::add_named`].
    pub(crate) fn added_name(&self, class: u32, key: PropKey) -> bool {
        self.class_ref(class).is_some_and(|c| !c.names.is_empty() && c.names.contains_key(&key))
    }
    /// Buscar `key` en un objeto de la clase pasa por sus interceptores.
    pub(crate) fn intercepts(&self, class: u32, key: PropKey) -> bool {
        self.host_hooks(class) && self.class_ref(class).is_some_and(|c| !c.named_as_data || c.names.contains_key(&key))
    }

    fn drain_roots(&mut self) {
        let free: Vec<u32> = std::mem::take(&mut *self.free_roots.borrow_mut());
        for i in free {
            if let Some(r) = self.roots.get_mut(i as usize) {
                r.used = false;
                r.value = Value::UNDEFINED;
                self.spare_roots.push(i);
            }
        }
    }
    pub(crate) fn leave<T>(&mut self, r: Res<T>) -> Result<T, JsError> {
        let top = self.may_drop_values();
        let out = match r {
            Ok(v) => Ok(v),
            Err(e) => Err(self.to_js_error(e)),
        };
        // Solo si la llamada ejecuto codigo: las demas no invalidan lo entregado antes. Un
        // anfitrion que encadena muchas llamadas sin codigo cuando el heap ya pide recolectar
        // tambien suelta lo anterior (ver "Validez de los valores" en lib.rs).
        let ran = self.runs != self.entry.0;
        if top && ran {
            let keep = self.entry.1.min(self.tmp.len());
            self.tmp.drain(..keep);
            if self.jobs.is_empty() {
                self.clear_kept();
            }
            if self.heap.gc_pending {
                // Los valores entregados al anfitrion siguen protegidos como temporales.
                self.gc();
            }
        } else if top {
            let from = self.entry.1;
            self.relieve(from, 0);
        }
        out
    }

    /// Sin ejecutar codigo, lo entregado antes sigue valido (ver "Validez de los valores" en
    /// lib.rs): solo se suelta lo anterior a `from` cuando hay demasiados temporales. Pasado el
    /// limite se recolecta sin soltar nada, y no se repite hasta que lo retenido crezca.
    fn relieve(&mut self, from: usize, need: usize) {
        let many = self.tmp.len() > TMP_HARD || self.tmp.len() > TMP_SOFT && self.heap.bytes > self.heap.threshold;
        if many {
            let n = from.min(self.tmp.len());
            self.tmp.drain(..n);
        }
        let over = self.heap.bytes.saturating_add(need) > self.heap.cap() && self.heap.bytes >= self.pressure_floor;
        if many || over {
            self.heap.want_full |= over;
            self.gc();
            if over {
                self.pressure_floor = self.heap.bytes + self.heap.base_limit / 16;
            }
        }
    }

    /// Ejecuta `f`, preparativos del anfitrion fuera de una tarea, sin que las llamadas de dentro
    /// suelten lo ya entregado: todo valor obtenido en `f` sigue valido hasta que termina, aunque
    /// se ejecute codigo por medio. Al terminar, si no hay nada en marcha, se suelta lo de dentro
    /// (lo que deba seguir vivo se enraiza): solo para trabajo acotado por el anfitrion, como
    /// instalar su API.
    pub fn hold_values<T>(&mut self, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let mark = self.tmp.len();
        self.held += 1;
        let out = f(self);
        self.held -= 1;
        if self.may_drop_values() {
            self.tmp.truncate(mark);
        }
        out
    }

    /// Mantiene vivos `values` frente al recolector mientras corre `f`. Van a una pila del
    /// runtime que vuelve a su altura al salir, devuelva `f` lo que devuelva; una llamada anidada
    /// apila encima y no suelta lo de fuera. No reserva memoria en cada llamada, y el sitio de
    /// un pico no se queda ocupado.
    pub fn with_pinned<T>(&mut self, values: impl IntoIterator<Item = Value>, f: impl FnOnce(&mut Runtime) -> T) -> T {
        let mark = self.pinned.len();
        self.pinned.extend(values);
        let out = f(self);
        self.pinned.truncate(mark);
        if self.pinned.capacity() > PINNED_KEPT && mark <= PINNED_KEPT / 2 {
            self.pinned.shrink_to(PINNED_KEPT);
        }
        out
    }

    /// Valores sujetos ahora por `with_pinned` y sitio reservado para ellos.
    #[doc(hidden)] // para las pruebas
    pub fn pinned_usage(&self) -> (usize, usize) {
        (self.pinned.len(), self.pinned.capacity())
    }

    /// Nada en marcha ni en preparacion: se puede soltar lo entregado al anfitrion.
    fn may_drop_values(&self) -> bool {
        self.frames.is_empty() && self.native_depth == 0 && self.held == 0
    }

    /// Reserva de la API fuera de `enter` (cadenas, objetos y arrays nuevos): como `leave` sin
    /// codigo, conservando el valor recien creado.
    fn api_alloc(&mut self, v: Value) -> Value {
        if self.may_drop_values() && (self.heap.bytes > self.heap.cap() || self.tmp.len() > TMP_SOFT) {
            let from = self.tmp.len().saturating_sub(1);
            self.relieve(from, 0);
        }
        v
    }
    /// Antes de una reserva de la API de `n` bytes dictados por los datos: si con ella el heap
    /// pasa del limite y recolectar (con freno) no deja sitio, error de memoria en vez de crecer.
    fn api_room(&mut self, n: usize) -> Result<(), JsError> {
        // En estres se recoge siempre que hay codigo en marcha, quepa o no: un valor que el
        // anfitrion tenga sin sujetar cae aqui, y su uso despues falla (ver `Heap::set_stress`).
        if self.heap.stress && !self.may_drop_values() {
            self.heap.want_full = true;
            self.gc();
        }
        // Las pequenas (nombres, tipos, constantes) no fallan: su crecimiento lo acota el tope de
        // temporales.
        if n <= API_SMALL || self.heap.fits(n) {
            return Ok(());
        }
        if self.may_drop_values() {
            let from = self.tmp.len();
            self.relieve(from, n);
        } else if n >= API_COLLECT && self.heap.grown_since_full() {
            // Con codigo en marcha no se sueltan temporales, pero la basura si se recoge: lo
            // entregado al anfitrion sigue en ellos. Solo las grandes, y si desde la ultima
            // completa se ha reservado algo, para que una pagina pegada al tope no recoja en
            // cada llamada.
            self.heap.want_full = true;
            self.gc();
        }
        if self.heap.fits(n) {
            return Ok(());
        }
        let e = self.oom();
        Err(self.to_js_error(e))
    }

    /// Convierte un valor lanzado en un error para el anfitrion.
    pub fn to_js_error(&mut self, e: Value) -> JsError {
        let mut err = JsError {
            kind: ErrorKind::Thrown,
            name: String::new(),
            message: String::new(),
            source: String::new(),
            line: 0,
            column: 0,
            stack: String::new(),
            value: e,
        };
        if e == Value::TERMINATE {
            let stop = self.stop.take().unwrap_or(Stop::Interrupted);
            err.kind = if stop == Stop::Timeout { ErrorKind::Timeout } else { ErrorKind::Interrupted };
            err.message = if stop == Stop::Timeout { "Script exceeded its time budget".into() } else { "Script interrupted".into() };
            err.value = Value::UNDEFINED;
            // Dentro de otra ejecucion la peticion sigue en pie: quien reciba este error puede
            // tragarselo.
            if stop == Stop::Interrupted && self.frames.is_empty() && self.native_depth == 0 {
                self.interrupt.store(false, Ordering::Relaxed);
            }
            return err;
        }
        self.keep(e);
        if let Some(o) = e.as_obj() {
            err.name = self.data_string(o, atom::NAME).unwrap_or_default();
            err.message = self.data_string(o, atom::MESSAGE).unwrap_or_default();
            let stack = self.data_string(o, atom::STACK).unwrap_or_default();
            // Sin la cabecera `Nombre: mensaje`, que puede ocupar varias lineas.
            err.stack = match stack.find("    at ") {
                Some(i) => stack[i..].to_string(),
                None => String::new(),
            };
            if err.name.is_empty() && err.message.is_empty() {
                err.message = self.show(e);
            }
        } else {
            err.message = match e.v() {
                V::Str(s) => self.s(s).to_string(),
                _ => self.show(e),
            };
        }
        // La primera linea de la traza termina en `fuente:linea:columna`.
        if let Some(first) = err.stack.lines().next() {
            let t = first.trim().trim_start_matches("at ").trim_end_matches(')');
            let t = t.rsplit_once('(').map_or(t, |x| x.1);
            let mut parts = t.rsplitn(3, ':');
            if let (Some(c), Some(l), Some(src)) = (parts.next(), parts.next(), parts.next())
                && let (Ok(c), Ok(l)) = (c.parse(), l.parse())
            {
                (err.column, err.line, err.source) = (c, l, src.to_string());
            }
        }
        // El sitio es el de la pagina; el texto para la consola, con los guiones del navegador.
        if let Some((_, full)) = self.full_traces.iter().rev().find(|(v, _)| *v == e) {
            err.stack.clone_from(full);
        }
        err
    }

    // ---- evaluacion ----
    /// Evalua un script global. `name` identifica la fuente en errores y trazas.
    /// No vacia la cola de microtareas: vease [`Runtime::run_microtasks`].
    pub fn eval(&mut self, source: &str, name: &str) -> Result<Value, JsError> {
        let text: Vec<u16> = source.encode_utf16().collect();
        self.eval_utf16(&text, name)
    }
    /// El siguiente script o modulo que se compile empieza en esa linea y columna (desde 1) de su
    /// documento, y sus pilas las cuentan desde ahi; `None` anula lo dicho.
    pub fn set_source_origin(&mut self, at: Option<(u32, u32)>) {
        self.next_origin = at.map_or((0, 0), |(l, c)| (l.saturating_sub(1), c.saturating_sub(1)));
    }
    /// Como [`Runtime::eval`] con el fuente en unidades UTF-16.
    pub fn eval_utf16(&mut self, source: &[u16], name: &str) -> Result<Value, JsError> {
        self.enter();
        let r = self.eval_script(source, name);
        self.leave(r)
    }
    /// Limites con que se creo el runtime.
    pub fn limits(&self) -> &Limits {
        &self.limits
    }
    /// Comprueba la sintaxis sin ejecutar. Con `module`, como modulo ES.
    pub fn check_syntax_of(&mut self, source: &str, name: &str, module: bool) -> Result<(), JsError> {
        self.enter();
        let text: Vec<u16> = source.encode_utf16().collect();
        let r = self.check_syntax(&text, name, module);
        self.leave(r)
    }

    // ---- valores ----
    /// Objeto global.
    pub fn global_object(&self) -> Value {
        Value::obj(self.global)
    }

    /// Hace de `global` el global de una ventana (`WindowProxy` en HTML): su prototipo ya no
    /// cambia y `preventExtensions` falla.
    pub fn pin_window(&mut self, global: Value) {
        if let Some(o) = global.as_obj() {
            self.heap.obj_mut(o).flags |= oflags::PINNED;
        }
    }

    // ---- realms ----
    /// Realm activo: el de [`Runtime::global_object`], donde se evalua lo que pida el anfitrion
    /// y al que pertenecen los objetos que se creen. Al llamar a una funcion se activa el suyo.
    pub fn current_realm(&self) -> RealmId {
        self.realm_id(self.heap.realm)
    }
    /// Crea un realm nuevo, con intrinsecos y objeto global propios, sin activarlo. Comparte con
    /// los demas el heap, los limites, la cola de microtareas, el registro de simbolos y las
    /// clases del anfitrion ya registradas (que no se publican en su global). `None` si se
    /// alcanzo [`crate::MAX_REALMS`].
    pub fn create_realm(&mut self) -> Option<RealmId> {
        self.new_realm().map(|r| self.realm_id(r))
    }
    /// Activa `realm` y devuelve el que estaba activo, para volver a el despues. `None` (sin
    /// cambiar nada) si `realm` no existe o se retiro.
    pub fn enter_realm(&mut self, realm: RealmId) -> Option<RealmId> {
        if !self.realm_current_gen(realm) {
            return None;
        }
        self.switch_realm(realm.0).ok().map(|r| self.realm_id(r))
    }
    /// Retira `realm` (como el documento de un marco que se quita): su codigo sigue funcionando
    /// mientras algo de fuera alcance alguno de sus objetos, y cuando nada lo alcanza el
    /// recolector lo suelta entero. Las raices creadas con el activo ([`Runtime::root`]) y sus
    /// clases del anfitrion no lo mantienen vivo; las creadas con otro realm activo si, aunque
    /// apunten a un objeto suyo. Si se suelta, sus raices dejan de ser validas y el anfitrion se
    /// entera con [`Runtime::take_released_realms`]. Devuelve si existia.
    pub fn remove_realm(&mut self, realm: RealmId) -> bool {
        if !self.realm_is_alive(realm) || !self.realm_current_gen(realm) {
            return false;
        }
        if !self.detached.contains(&realm.0) {
            self.detached.push(realm.0);
        }
        true
    }
    /// Los realms retirados que el recolector ha soltado desde la llamada anterior, para que el
    /// anfitrion suelte lo que guarde de ellos.
    pub fn take_released_realms(&mut self) -> Vec<RealmId> {
        std::mem::take(&mut self.released)
    }
    /// El realm existe y no se ha pedido retirarlo.
    pub fn realm_is_alive(&self, realm: RealmId) -> bool {
        self.realm_current_gen(realm)
            && matches!(self.realms.get(realm.0 as usize), Some(crate::runtime::RealmSlot::Active | crate::runtime::RealmSlot::Parked(_)))
            && !self.detached.contains(&realm.0)
    }
    /// Realm del script que llamo a la funcion del anfitrion en curso (el del marco JS mas
    /// interno); el activo si no hay JS en marcha. Es lo que la web llama realm "incumbent".
    pub fn caller_realm(&self) -> RealmId {
        self.realm_id(self.frames.last().map_or(self.heap.realm, |f| self.heap.obj(f.func).realm))
    }
    /// HostGetCodeForEval: `f` recibe el objeto que se pasa a `eval` y devuelve su codigo (una
    /// cadena) si es un objeto "con codigo" del anfitrion (`TrustedScript`), o `None` si no lo es
    /// (entonces `eval` lo devuelve tal cual, como a cualquier otro objeto).
    pub fn set_code_for_eval(&mut self, f: crate::runtime::CodeForEval) {
        self.code_for_eval = Some(f);
    }
    /// El enganche de [`Runtime::set_code_for_eval`] en uso, para encadenar otro delante.
    pub fn code_for_eval_hook(&self) -> Option<crate::runtime::CodeForEval> {
        self.code_for_eval.clone()
    }
    /// HostEnsureCanCompileStrings del realm activo: `f` recibe el codigo (una cadena) antes de que
    /// `eval`, `Function` o uno de sus parientes lo compilen; si devuelve un mensaje, se lanza un
    /// `EvalError` con el. No afecta a lo que compila el anfitrion (scripts y modulos). El tercer
    /// argumento dice quien compila y si el codigo venia de objetos con codigo (Trusted Types).
    pub fn set_compile_guard(&mut self, f: crate::runtime::CompileGuard) {
        self.compile_guard = Some(f);
    }
    /// `Function` y un `eval` indirecto del realm activo que no consultan al guardian, para los
    /// guiones del anfitrion (manejadores en linea, temporizadores ya admitidos). No estan en
    /// ningun global: quien los pida no debe dejarlos al alcance de la pagina.
    pub fn unguarded_compilers(&mut self) -> Result<(Value, Value), JsError> {
        self.api_room(1024)?;
        Ok(self.make_unguarded_compilers())
    }
    /// Pregunta al guardian del realm activo si `code` se puede compilar.
    pub(crate) fn check_compile(&mut self, code: Value, how: crate::runtime::Compile) -> Res<()> {
        let Some(guard) = self.compile_guard.clone() else { return Ok(()) };
        match guard(self, code, how) {
            Some(message) => Err(self.err(crate::runtime::ErrKind::Eval, &message)),
            None => Ok(()),
        }
    }
    /// Codigo de `x` para `eval`: la propia cadena, el de un objeto con codigo o `None`.
    pub(crate) fn code_for_eval(&mut self, x: Value) -> Option<crate::value::StrId> {
        if let Some(s) = x.as_str() {
            return Some(s);
        }
        if !x.is_object() {
            return None;
        }
        let f = self.code_for_eval.clone()?;
        let v = f(self, x)?;
        let s = v.as_str()?;
        self.keep(v);
        Some(s)
    }
    /// Lineas `    at nombre (fuente:linea:columna)` de la pila JS actual, como las de `stack` en
    /// los errores: para los errores del anfitrion (`DOMException`).
    pub fn stack_trace(&mut self) -> String {
        self.trace()
    }
    /// Fuente y linea del marco JS mas interno (quien llamo a la funcion del anfitrion en curso),
    /// como las que muestra la consola de Chrome junto a cada mensaje. `None` sin JS en marcha.
    pub fn caller_location(&self) -> Option<(String, u32)> {
        self.caller_position().map(|(name, line, _)| (name, line))
    }
    /// Como [`Runtime::caller_location`], con la columna (desde 1).
    pub fn caller_position(&self) -> Option<(String, u32, u32)> {
        let f = self.frames.last()?;
        let code = &self.heap.func(f.func)?.code;
        let pos = crate::bytecode::find_pos(&code.pos, f.pc.saturating_sub(1));
        let (l, c) = code.consts.source.line_col(pos.max(code.src.0));
        Some((code.consts.source.shown().to_string(), l, c))
    }
    /// Marca un objeto para que emule `undefined` como `document.all` ([[IsHTMLDDA]]): `typeof`
    /// da `"undefined"`, es falso y `== null`, pero `=== undefined` no.
    pub fn set_emulates_undefined(&mut self, v: Value) {
        if let Some(o) = v.as_obj() {
            self.heap.obj_mut(o).flags |= crate::heap::oflags::HTMLDDA;
        }
    }
    /// Realm en el que se creo un objeto. `None` si no es un objeto.
    pub fn realm_of(&self, v: Value) -> Option<RealmId> {
        Some(self.realm_id(self.heap.obj(v.as_obj()?).realm))
    }
    /// Objeto global de `realm`, este o no activo.
    pub fn realm_global(&self, realm: RealmId) -> Option<Value> {
        if !self.realm_current_gen(realm) {
            return None;
        }
        match self.realms.get(realm.0 as usize)? {
            crate::runtime::RealmSlot::Active => Some(Value::obj(self.global)),
            crate::runtime::RealmSlot::Parked(st) => Some(Value::obj(st.global)),
            crate::runtime::RealmSlot::Gone => None,
        }
    }
    pub(crate) fn realm_id(&self, r: u16) -> RealmId {
        RealmId(r, self.realm_gens.get(r as usize).copied().unwrap_or(0))
    }
    /// El identificador es del realm que ocupa ahora su hueco.
    fn realm_current_gen(&self, realm: RealmId) -> bool {
        self.realm_gens.get(realm.0 as usize).copied().unwrap_or(0) == realm.1
    }
    /// Cadena JS a partir de UTF-8. Error de memoria (`RangeError`) si no cabe en el limite del
    /// heap ni recolectando.
    pub fn string(&mut self, s: &str) -> Result<Value, JsError> {
        self.api_room(s.len() * 2 + 64)?;
        // Las cortas (nombres de etiqueta, atributos, tipos) se repiten mucho: se internan y no
        // se crea una cadena nueva en cada llamada.
        let v = if s.len() <= API_INTERN {
            let id = self.heap.intern_str(s);
            self.keep(Value::str(id))
        } else {
            self.str(s)
        };
        Ok(self.api_alloc(v))
    }
    /// Cadena JS a partir de unidades UTF-16 (admite surrogates sueltos). Error de memoria como
    /// [`Runtime::string`].
    pub fn string_utf16(&mut self, s: &[u16]) -> Result<Value, JsError> {
        self.api_room(s.len() * 2 + 64)?;
        let v = self.new_string(crate::strings::Str::from_u16(s));
        Ok(self.api_alloc(v))
    }
    /// Clave nueva de un almacen oculto del anfitrion en los objetos: un nombre privado, como el
    /// de un campo `#x`, invisible para el script y que no se puede falsificar. Hay que
    /// enraizarla mientras se use.
    pub fn new_host_slot_key(&mut self) -> Value {
        self.new_symbol(None, true)
    }
    /// Valor del almacen oculto `key` de `o` (`undefined` si no lo tiene), sin ejecutar codigo.
    pub fn host_slot(&mut self, o: Value, key: Value) -> Value {
        let (Some(ob), V::Sym(k)) = (o.as_obj(), key.v()) else { return Value::UNDEFINED };
        match self.heap.lookup(self.heap.obj(ob).shape, PropKey::Sym(k)) {
            Some((slot, _)) => {
                let v = self.heap.obj(ob).slots.get(slot as usize).copied().unwrap_or(Value::UNDEFINED);
                // Como lo que devuelve `get_property`: vale hasta la siguiente llamada con codigo.
                self.keep(v)
            }
            None => Value::UNDEFINED,
        }
    }
    /// Pone el almacen oculto `key` de `o` si aun no lo tenia, como al iniciar un campo privado;
    /// false si ya lo tenia o `o` no es un objeto.
    pub fn set_host_slot(&mut self, o: Value, key: Value, v: Value) -> bool {
        let (Some(ob), V::Sym(k)) = (o.as_obj(), key.v()) else { return false };
        let k = PropKey::Sym(k);
        if self.heap.lookup(self.heap.obj(ob).shape, k).is_some() {
            return false;
        }
        self.heap.add_prop(ob, k, A_W, v);
        true
    }
    /// Pone o cambia el almacen oculto `key` de `o`, sin ejecutar codigo; false si `o` no es un
    /// objeto. Lo guardado vive mientras viva `o`, como una propiedad.
    pub fn put_host_slot(&mut self, o: Value, key: Value, v: Value) -> bool {
        let (Some(ob), V::Sym(k)) = (o.as_obj(), key.v()) else { return false };
        let k = PropKey::Sym(k);
        match self.heap.lookup(self.heap.obj(ob).shape, k) {
            Some((slot, _)) => {
                // Por `obj_mut`: es la barrera de escritura del recolector.
                let Some(x) = self.heap.obj_mut(ob).slots.get_mut(slot as usize) else { return false };
                *x = v;
            }
            None => self.heap.add_prop(ob, k, A_W, v),
        }
        true
    }
    /// Objeto vacio `{}`.
    pub fn object(&mut self) -> Value {
        let v = Value::obj(self.new_object());
        self.api_alloc(v)
    }
    /// Objeto vacio sin prototipo, como `Object.create(null)` ejecutado en `realm`, pero sin
    /// ejecutar codigo. Si `realm` ya no existe, es del activo.
    pub fn null_object(&mut self, realm: RealmId) -> Value {
        let active = self.heap.realm;
        if self.realm_global(realm).is_some() {
            self.heap.realm = realm.0;
        }
        let o = self.new_obj_proto(Value::NULL, Kind::Plain);
        self.heap.realm = active;
        self.api_alloc(Value::obj(o))
    }
    /// Array con los elementos dados. Error de memoria como [`Runtime::string`] (vacio nunca
    /// falla).
    pub fn array(&mut self, items: &[Value]) -> Result<Value, JsError> {
        if !items.is_empty() {
            // Pueden venir de estructuras del anfitrion: sujetos si hay que recoger.
            self.with_pinned(items.iter().copied(), |rt| rt.api_room(items.len() * 8 + 64))?;
        }
        let v = Value::obj(self.new_array(items.to_vec()));
        Ok(self.api_alloc(v))
    }
    /// Error integrado listo para devolverse como `Err` desde una funcion del anfitrion.
    pub fn new_error(&mut self, kind: ErrorType, message: &str) -> Value {
        let k = match kind {
            ErrorType::Error => ErrKind::Error,
            ErrorType::RangeError => ErrKind::Range,
            ErrorType::ReferenceError => ErrKind::Reference,
            ErrorType::SyntaxError => ErrKind::Syntax,
            ErrorType::TypeError => ErrKind::Type,
        };
        self.err(k, message)
    }
    /// Resultado de `typeof`.
    pub fn type_of(&self, v: Value) -> ValueType {
        match v.v() {
            V::Undef | V::Empty | V::Cell(_) => ValueType::Undefined,
            V::Null => ValueType::Null,
            V::Bool(_) => ValueType::Boolean,
            V::Num(_) => ValueType::Number,
            V::Str(_) => ValueType::String,
            V::Sym(_) => ValueType::Symbol,
            V::Big(_) => ValueType::BigInt,
            V::Obj(_) if self.is_callable(v) => ValueType::Function,
            V::Obj(_) => ValueType::Object,
        }
    }
    /// ToBoolean.
    pub fn to_boolean(&self, v: Value) -> bool {
        self.truthy(v)
    }
    /// ToNumber (puede ejecutar `valueOf` del script).
    pub fn value_to_number(&mut self, v: Value) -> Result<f64, JsError> {
        self.enter();
        let r = self.to_number(v);
        self.leave(r)
    }
    /// ToString en UTF-8 (los surrogates sueltos se sustituyen por U+FFFD).
    pub fn value_to_string(&mut self, v: Value) -> Result<String, JsError> {
        self.enter();
        let r = self.to_rust_string(v);
        self.leave(r)
    }
    /// El texto de una cadena primitiva ASCII que quepa en `buf`, sin reservar memoria; None
    /// para cualquier otro valor (usar [`Runtime::value_to_string`]).
    pub fn short_ascii<'a>(&mut self, v: Value, buf: &'a mut [u8]) -> Option<&'a str> {
        let s = self.heap.str(v.as_str()?);
        let crate::strings::View::L1(b) = s.view() else { return None };
        let out = buf.get_mut(..b.len())?;
        out.copy_from_slice(b);
        std::str::from_utf8(out).ok().filter(|s| s.is_ascii())
    }
    /// ToString en unidades UTF-16, sin perdida.
    pub fn value_to_utf16(&mut self, v: Value) -> Result<Vec<u16>, JsError> {
        self.enter();
        let r = self.to_str(v).map(|s| s.to_units());
        self.leave(r)
    }
    /// Comparacion `===`.
    pub fn strict_equals(&mut self, a: Value, b: Value) -> bool {
        self.strict_eq(a, b)
    }
    /// Indica si el valor es un array.
    pub fn is_array_value(&self, v: Value) -> bool {
        v.as_obj().is_some_and(|o| matches!(self.heap.obj(o).kind, Kind::Array(_)))
    }

    /// Clase interna de un objeto, la que decide como se clona: sin mirar `Symbol.toStringTag` y sin
    /// ejecutar codigo (un `Proxy` es "Proxy", no lo que envuelve). "Platform" es una instancia de
    /// una interfaz del navegador hecha con un objeto corriente: alguno de sus prototipos es el de un
    /// constructor (o un iterador) del anfitrion o de un guion del propio navegador. `None` si `v` no
    /// es un objeto.
    pub fn builtin_class(&mut self, v: Value) -> Option<&'static str> {
        let o = v.as_obj()?;
        if o == self.global {
            return Some("Global");
        }
        let ob = self.heap.obj(o);
        Some(match &ob.kind {
            Kind::Plain => {
                if self.has_platform_prototype(o) {
                    "Platform"
                } else {
                    "Object"
                }
            }
            Kind::Array(_) => "Array",
            Kind::Error => "Error",
            Kind::Date(_) => "Date",
            Kind::RegExp(_) => "RegExp",
            Kind::Map(_) => "Map",
            Kind::Set(_) => "Set",
            Kind::Prim(p) => match p.v() {
                V::Bool(_) => "Boolean",
                V::Num(_) => "Number",
                V::Str(_) => "String",
                V::Big(_) => "BigInt",
                _ => "Symbol",
            },
            Kind::Buffer(b) if b.shared.is_some() => "SharedArrayBuffer",
            Kind::Buffer(_) => "ArrayBuffer",
            Kind::Typed(_) => "TypedArray",
            Kind::DataView(_) => "DataView",
            Kind::Arguments(_) => "Arguments",
            Kind::Proxy(..) => "Proxy",
            Kind::Host(..) => "Host",
            Kind::RawJson => "RawJSON",
            _ => "Other",
        })
    }

    /// Alguno de los prototipos de `o` es de una interfaz del navegador.
    fn has_platform_prototype(&mut self, o: ObjId) -> bool {
        let mut next = self.heap.obj(o).proto.as_obj();
        while let Some(p) = next {
            if matches!(self.heap.obj(p).kind, Kind::Proxy(..)) {
                return false;
            }
            for name in [atom::CONSTRUCTOR, atom::NEXT] {
                let Some((slot, attrs)) = self.heap.lookup(self.heap.obj(p).shape, name) else { continue };
                if attrs & A_ACC != 0 {
                    continue;
                }
                let Some(f) = self.heap.obj(p).slots.get(slot as usize).and_then(|f| f.as_obj()) else { continue };
                let internal = match &self.heap.obj(f).kind {
                    Kind::HostFn(_) => true,
                    Kind::Func(d) => d.code.consts.source.is_builtin(),
                    _ => false,
                };
                if internal {
                    return true;
                }
            }
            next = self.heap.obj(p).proto.as_obj();
        }
        false
    }

    pub(crate) fn api_key(&mut self, name: &str) -> PropKey {
        self.key(name)
    }
    /// Lee `obj[name]`.
    pub fn get_property(&mut self, obj: Value, name: &str) -> Result<Value, JsError> {
        self.enter();
        self.keep(obj);
        let k = self.api_key(name);
        let r = self.get_v(obj, k);
        self.leave(r)
    }
    /// Asigna `obj[name] = value` (con semantica estricta: falla si no se puede).
    pub fn set_property(&mut self, obj: Value, name: &str, value: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(value);
        let k = self.api_key(name);
        let r = self.set_v(obj, k, value, true);
        self.leave(r)
    }
    /// Lo que usaria `obj[name]` sin llamar a nada, propio o heredado: el valor de un dato o el
    /// `get` de un accesor, y su `set`. Para que el anfitrion tome las funciones de fabrica.
    pub fn lookup_functions(&mut self, obj: Value, name: &str) -> Result<(Value, Value), JsError> {
        self.enter();
        self.keep(obj);
        let k = self.api_key(name);
        let r = (|| {
            let mut next = obj;
            for _ in 0..64 {
                let Some(o) = next.as_obj() else { break };
                if let Some(d) = self.get_own(o, k)? {
                    return Ok(if d.is_accessor() { (d.get, d.set) } else { (d.value, Value::UNDEFINED) });
                }
                next = self.get_proto(o)?;
            }
            Ok((Value::UNDEFINED, Value::UNDEFINED))
        })();
        self.leave(r)
    }
    /// Define una propiedad de datos propia. `enumerable` controla si aparece en `for-in`.
    pub fn define_property(&mut self, obj: Value, name: &str, value: Value, enumerable: bool) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(value);
        let k = self.api_key(name);
        let r = match obj.as_obj() {
            Some(o) => {
                // El anfitrion si pone los indices de sus objetos.
                let d = Desc::data(value, if enumerable { A_WEC } else { A_WC });
                match self.define_ordinary(o, k, d) {
                    Ok(true) => Ok(()),
                    Ok(false) => Err(self.type_err("Cannot redefine property")),
                    Err(e) => Err(e),
                }
            }
            None => Err(self.type_err("define_property called on non-object")),
        };
        self.leave(r)
    }
    /// Lee `obj[index]`.
    pub fn get_index(&mut self, obj: Value, index: u32) -> Result<Value, JsError> {
        self.enter();
        self.keep(obj);
        let k = self.index_key(index as usize);
        let r = self.get_v(obj, k);
        self.leave(r)
    }
    /// Asigna `obj[index] = value`.
    pub fn set_index(&mut self, obj: Value, index: u32, value: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(obj);
        self.keep(value);
        let k = self.index_key(index as usize);
        let r = self.set_v(obj, k, value, true);
        self.leave(r)
    }
    /// `name in obj`.
    pub fn has_property(&mut self, obj: Value, name: &str) -> Result<bool, JsError> {
        self.enter();
        self.keep(obj);
        let k = self.api_key(name);
        let r = match obj.as_obj() {
            Some(o) => self.has(o, k),
            None => Ok(false),
        };
        self.leave(r)
    }
    /// `delete obj[name]`.
    pub fn delete_property(&mut self, obj: Value, name: &str) -> Result<bool, JsError> {
        self.enter();
        self.keep(obj);
        let k = self.api_key(name);
        let r = match obj.as_obj() {
            // Y los quita.
            Some(o) if matches!(k, PropKey::Index(_)) && !matches!(self.own(o, k), Own::None) => self.delete_ordinary(o, k),
            Some(o) => self.delete(o, k),
            None => Ok(true),
        };
        self.leave(r)
    }
    /// Nombres de las propiedades propias enumerables.
    pub fn own_property_names(&mut self, obj: Value) -> Result<Vec<String>, JsError> {
        self.enter();
        self.keep(obj);
        let r = (|| {
            let Some(o) = obj.as_obj() else { return Ok(Vec::new()) };
            let keys = self.enum_keys(o)?;
            let mut out = Vec::with_capacity(keys.len());
            for k in keys {
                let v = self.key_value(k);
                out.push(self.to_rust_string(v)?);
            }
            Ok(out)
        })();
        self.leave(r)
    }

    // ---- datos binarios ----
    /// ArrayBuffer con una copia de `bytes`.
    pub fn array_buffer(&mut self, bytes: &[u8]) -> Result<Value, JsError> {
        self.enter();
        let proto = Value::obj(self.proto(P::ArrayBuffer));
        let r = self.new_buffer(bytes.len(), proto).map(|b| {
            if let Kind::Buffer(d) = &mut self.heap.obj_mut(b).kind {
                d.data.copy_from_slice(bytes);
            }
            Value::obj(b)
        });
        self.leave(r)
    }
    /// ArrayBuffer que se queda con `bytes` sin copiarlos (como [`Runtime::array_buffer`], con
    /// el mismo limite de memoria y el mismo error si no cabe).
    pub fn array_buffer_from_vec(&mut self, bytes: Vec<u8>) -> Result<Value, JsError> {
        self.enter();
        let proto = Value::obj(self.proto(P::ArrayBuffer));
        let r = self.buffer_owning(bytes, proto).map(Value::obj);
        self.leave(r)
    }
    /// El buffer de `v` (un ArrayBuffer, SharedArrayBuffer o una vista) y la ventana de la vista.
    fn source_of(&self, v: Value) -> Option<(ObjId, Option<std::ops::Range<usize>>)> {
        let o = v.as_obj()?;
        match &self.heap.obj(o).kind {
            Kind::Buffer(_) => Some((o, None)),
            Kind::Typed(t) | Kind::DataView(t) => {
                // Una vista fuera de su buffer (encogido) no abarca ningun byte.
                let range = self.view_len(t).map_or(0..0, |n| t.offset..t.offset + n * t.kind.size());
                Some((t.buffer, Some(range)))
            }
            _ => None,
        }
    }
    /// Un `BufferSource` sin `[AllowShared]`: un ArrayBuffer o una vista, aunque este separado.
    pub fn is_buffer_source(&self, v: Value) -> bool {
        self.source_of(v).is_some() && !self.is_shared_source(v)
    }
    /// Bytes de un ArrayBuffer, o de la ventana de un typed array o DataView. Un `BufferSource` sin
    /// `[AllowShared]`: de un SharedArrayBuffer (o una vista sobre uno) no da nada.
    pub fn buffer_bytes(&self, v: Value) -> Option<&[u8]> {
        let (buf, range) = self.source_of(v)?;
        // Un `SharedArrayBuffer` no se presta: sus bytes cambian desde otros hilos.
        match &self.heap.obj(buf).kind {
            Kind::Buffer(d) if !d.detached && d.shared.is_none() => match range {
                Some(r) => d.data.get(r),
                None => Some(&d.data),
            },
            _ => None,
        }
    }
    /// Clase de una vista: `"Float32Array"`, `"DataView"`... `None` si no es una vista.
    pub fn typed_array_type(&self, v: Value) -> Option<&'static str> {
        use crate::heap::TKind;
        match &self.heap.obj(v.as_obj()?).kind {
            Kind::DataView(_) => Some("DataView"),
            Kind::Typed(t) => Some(match t.kind {
                TKind::I8 => "Int8Array",
                TKind::U8 => "Uint8Array",
                TKind::U8C => "Uint8ClampedArray",
                TKind::I16 => "Int16Array",
                TKind::U16 => "Uint16Array",
                TKind::I32 => "Int32Array",
                TKind::U32 => "Uint32Array",
                TKind::F32 => "Float32Array",
                TKind::F64 => "Float64Array",
                TKind::I64 => "BigInt64Array",
                TKind::U64 => "BigUint64Array",
                TKind::F16 => "Float16Array",
            }),
            _ => None,
        }
    }
    /// Si la vista `v` sigue la longitud de su buffer redimensionable (se creo sin longitud);
    /// `None` si no es una vista o esta separada o fuera de su buffer.
    pub fn view_tracking(&self, v: Value) -> Option<bool> {
        match &self.heap.obj(v.as_obj()?).kind {
            Kind::Typed(t) | Kind::DataView(t) => self.view_len(t).map(|_| t.tracking()),
            _ => None,
        }
    }
    /// Como [`Runtime::buffer_bytes`], para escribir.
    pub fn buffer_bytes_mut(&mut self, v: Value) -> Option<&mut [u8]> {
        let (buf, range) = self.source_of(v)?;
        match &mut self.heap.obj_mut(buf).kind {
            Kind::Buffer(d) if !d.detached && d.shared.is_none() => match range {
                Some(r) => d.data.get_mut(r),
                None => Some(&mut d.data),
            },
            _ => None,
        }
    }
    /// Separa un ArrayBuffer (transferencia): queda vacio y devuelve sus bytes. La memoria de
    /// WebAssembly no se separa asi (`None`): solo al crecer, con [`Runtime::wasm_buffer_detach`].
    pub fn detach_array_buffer(&mut self, v: Value) -> Option<Vec<u8>> {
        match &mut self.heap.obj_mut(v.as_obj()?).kind {
            Kind::Buffer(d) if !d.detached && !d.wasm && d.shared.is_none() => {
                d.detached = true;
                Some(std::mem::take(&mut d.data))
            }
            _ => None,
        }
    }

    // ---- SharedArrayBuffer ----

    /// Si `v` es un SharedArrayBuffer o una vista sobre uno: lo que un `BufferSource` sin
    /// `[AllowShared]` rechaza con `TypeError`.
    pub fn is_shared_source(&self, v: Value) -> bool {
        self.source_of(v).is_some_and(|(b, _)| self.shared_of(b).is_some())
    }
    /// Bytes de un `BufferSource` con `[AllowShared]`: los de un ArrayBuffer sin copiar; los de un
    /// SharedArrayBuffer, copiados (otros hilos los cambian mientras se usan).
    pub fn allow_shared_bytes(&self, v: Value) -> Option<std::borrow::Cow<'_, [u8]>> {
        let (buf, range) = self.source_of(v)?;
        let Kind::Buffer(d) = &self.heap.obj(buf).kind else { return None };
        if d.shared.is_none() {
            return self.buffer_bytes(v).map(Into::into);
        }
        let r = range.unwrap_or(0..d.len());
        let mut out = vec![0; r.len()];
        d.read(r.start, &mut out).then(|| out.into())
    }
    /// Como [`Runtime::allow_shared_bytes`], pero solo los bytes `at..at + len` de la vista,
    /// recortados a su largo (vacio si `at` queda fuera). Con la memoria de WebAssembly la vista
    /// suele ser el monton entero y se usa un trozo: copiarlo todo cuesta cientos de megas. `None`
    /// si el buffer esta separado o la vista se sale de el.
    pub fn allow_shared_range(&self, v: Value, at: usize, len: usize) -> Option<std::borrow::Cow<'_, [u8]>> {
        let (buf, range) = self.source_of(v)?;
        let Kind::Buffer(d) = &self.heap.obj(buf).kind else { return None };
        let r = range.unwrap_or(0..d.len());
        if d.detached || r.end > d.len() {
            return None;
        }
        let from = r.start + at.min(r.len());
        let to = from + len.min(r.end - from);
        if d.shared.is_none() {
            return d.data.get(from..to).map(Into::into);
        }
        let mut out = vec![0; to - from];
        d.read(from, &mut out).then(|| out.into())
    }
    /// Bytes que abarca un `BufferSource` con `[AllowShared]`, sin leerlos.
    pub fn allow_shared_len(&self, v: Value) -> Option<usize> {
        let (buf, range) = self.source_of(v)?;
        match &self.heap.obj(buf).kind {
            Kind::Buffer(d) if !d.detached => Some(range.map_or(d.len(), |r| r.len())),
            _ => None,
        }
    }
    /// Escribe `src` desde `at` dentro de un `BufferSource` con `[AllowShared]`; `false` (sin escribir
    /// nada) si no cabe o no lo es.
    pub fn allow_shared_write(&mut self, v: Value, at: usize, src: &[u8]) -> bool {
        let Some(len) = self.allow_shared_len(v) else { return false };
        if at.checked_add(src.len()).is_none_or(|e| e > len) {
            return false;
        }
        let Some((buf, range)) = self.source_of(v) else { return false };
        match &mut self.heap.obj_mut(buf).kind {
            Kind::Buffer(d) => d.write(range.map_or(0, |r| r.start) + at, src),
            _ => false,
        }
    }

    /// Publica el global `SharedArrayBuffer` (solo en contextos aislados de origen cruzado, como
    /// Chrome; sin el, el constructor existe igual para los buffers de memorias compartidas).
    pub fn expose_shared_array_buffer(&mut self) {
        let c = Value::obj(self.proto(P::SharedArrayBufferCtor));
        let k = self.key("SharedArrayBuffer");
        let g = self.global;
        self.def(g, k, c, A_WC);
    }
    /// Si este hilo puede bloquearse en `Atomics.wait` (no el principal de una pagina).
    pub fn set_can_block(&mut self, can: bool) {
        self.can_block = can;
    }
    /// Si este hilo puede bloquearse (lo que fijo [`Runtime::set_can_block`]; por defecto, si).
    pub fn can_block(&self) -> bool {
        self.can_block
    }
    /// Presupuesto (de todo el proceso) al que se cobran los `SharedArrayBuffer` que crea JS.
    pub fn set_shared_budget(&mut self, b: std::sync::Arc<dyn rsm_shmem::Budget>) {
        self.shared_budget = Some(b);
    }
    /// SharedArrayBuffer sobre `m` (la misma memoria, no una copia): de otro hilo o de una memoria
    /// compartida de WebAssembly (`wasm`).
    pub fn shared_array_buffer(&mut self, m: std::sync::Arc<rsm_shmem::SharedMemory>, wasm: bool) -> Value {
        // El que llega en un mensaje mantiene viva su memoria hasta que se recoja: tambien cuenta.
        if !wasm {
            self.press_gc(m.len());
        }
        let proto = Value::obj(self.proto(P::SharedArrayBuffer));
        Value::obj(self.new_shared_obj(m, wasm, proto))
    }
    /// La memoria de un SharedArrayBuffer.
    pub fn shared_memory_of(&self, v: Value) -> Option<std::sync::Arc<rsm_shmem::SharedMemory>> {
        self.shared_of(v.as_obj()?).cloned()
    }

    // ---- memoria de WebAssembly ----
    //
    // Los bytes de una memoria lineal viven en un ArrayBuffer marcado (`wasm`): sin copia y sin contar en
    // el montón de JS. Mientras corre WebAssembly se le prestan moviendo el `Vec` (nada se copia) y el
    // buffer se ve separado, con longitud 0, por todos los caminos que ya miran `detached`: ningun JS
    // puede leerlos ni separarlos mientras tanto. El integrador debe tener el buffer como raiz.

    /// ArrayBuffer de memoria de WebAssembly que se queda con `data` (sin copiarlo).
    pub fn wasm_memory_buffer(&mut self, data: Vec<u8>) -> Result<Value, JsError> {
        self.enter();
        let proto = Value::obj(self.proto(P::ArrayBuffer));
        let o = self.new_obj_proto(proto, Kind::Buffer(Box::new(crate::heap::BufData::plain(data, true))));
        self.leave(Ok(Value::obj(o)))
    }

    /// Si `v` es un ArrayBuffer de memoria de WebAssembly.
    pub fn is_wasm_memory_buffer(&self, v: Value) -> bool {
        v.as_obj().is_some_and(|o| matches!(&self.heap.obj(o).kind, Kind::Buffer(d) if d.wasm))
    }

    /// Presta los bytes de un buffer de memoria de WebAssembly mientras corre `f` y los devuelve siempre
    /// al terminar, falle o no `f` (el prestamo no sale de aqui: `f` solo lo toma prestado). Mientras
    /// tanto el buffer se ve separado (longitud 0) y no se puede volver a prestar ni separar. `None` si no
    /// se puede prestar (no es de WebAssembly, ya esta prestado o separado). Al terminar los bytes vuelven
    /// al buffer actual del prestamo (puede haber cambiado, ver [`Runtime::show_wasm_loan`]); si cambio
    /// la longitud (la memoria crecio), ese buffer queda separado para siempre y los bytes vuelven en el
    /// `Err` para crear otro con [`Runtime::wasm_memory_buffer`].
    pub fn with_wasm_buffer_lent<R>(&mut self, v: Value, f: impl FnOnce(&mut Runtime, &mut WasmLoan) -> R) -> Option<(R, Result<(), Vec<u8>>)> {
        let (r, mut back) = self.with_wasm_buffers_lent(&[v], |rt, loans| f(rt, &mut loans[0]))?;
        Some((r, back.pop().unwrap_or(Err(Vec::new()))))
    }

    /// Como [`Runtime::with_wasm_buffer_lent`] para varios buffers (una instancia con varias memorias).
    /// `None` si alguno no se puede prestar (los ya prestados se devuelven antes). Al terminar, un
    /// resultado por buffer, en el mismo orden.
    pub fn with_wasm_buffers_lent<R>(&mut self, vs: &[Value], f: impl FnOnce(&mut Runtime, &mut [WasmLoan]) -> R) -> Option<(R, Vec<Returned>)> {
        let mut loans: Vec<WasmLoan> = Vec::with_capacity(vs.len());
        for &v in vs {
            match self.wasm_buffer_lend(v) {
                Some(bytes) => loans.push(WasmLoan { buffer: v, bytes, lent: true }),
                None => {
                    for l in loans {
                        let _ = self.wasm_buffer_return(l.buffer, l.bytes);
                    }
                    return None;
                }
            }
        }
        let r = f(self, &mut loans);
        let back = loans.into_iter().map(|l| if l.lent { self.wasm_buffer_return(l.buffer, l.bytes) } else { Err(l.bytes) }).collect();
        Some((r, back))
    }

    /// Prestamos que pueden crecer mientras corre `f`: [`Runtime::lend_more`] anade buffers (una memoria
    /// cuyo buffer aparecio dentro de una importacion de JS). Al terminar se devuelven todos, falle o no
    /// `f`, con un resultado por prestamo en el orden en que se anadieron.
    pub fn with_wasm_loans<R>(&mut self, f: impl FnOnce(&mut Runtime, &mut WasmLoans) -> R) -> (R, Vec<Returned>) {
        let mut loans = WasmLoans { loans: Vec::new() };
        let r = f(self, &mut loans);
        let back = loans.loans.into_iter().map(|l| if l.lent { self.wasm_buffer_return(l.buffer, l.bytes) } else { Err(l.bytes) }).collect();
        (r, back)
    }

    /// Anade un prestamo del buffer `v` a `loans`; su indice, o `None` si no se puede prestar.
    pub fn lend_more(&mut self, loans: &mut WasmLoans, v: Value) -> Option<usize> {
        let bytes = self.wasm_buffer_lend(v)?;
        loans.loans.push(WasmLoan { buffer: v, bytes, lent: true });
        Some(loans.loans.len() - 1)
    }

    /// Dentro de un prestamo, ensena la memoria a JS mientras corre `f` (una importacion de JS llamada
    /// desde WebAssembly): los bytes vuelven al buffer y despues se vuelven a prestar.
    ///
    /// Si la memoria crecio desde que se presto (otra longitud), el buffer viejo queda separado y los
    /// bytes van a uno nuevo, que `f` recibe para guardarlo como el actual de esa memoria. `f` devuelve el
    /// buffer actual de la memoria al terminar (si JS la hizo crecer, el nuevo) y de el se vuelve a
    /// prestar. Si no se puede (no es de WebAssembly o ya esta separado o prestado), el prestamo queda sin
    /// bytes: estan en ese buffer o en manos de quien lo separo, nunca se pierden.
    pub fn show_wasm_loan<R>(&mut self, loan: &mut WasmLoan, f: impl FnOnce(&mut Runtime, Option<Value>) -> (R, Value)) -> R {
        self.show_wasm_loans(std::slice::from_mut(loan), |rt, nuevos| {
            let (r, cur) = f(rt, nuevos[0]);
            (r, vec![cur])
        })
    }

    /// Como [`Runtime::show_wasm_loan`] para varios prestamos: `f` recibe el buffer nuevo de cada uno (si
    /// lo hubo) y devuelve el buffer actual de cada uno, en el mismo orden.
    pub fn show_wasm_loans<R>(&mut self, loans: &mut [WasmLoan], f: impl FnOnce(&mut Runtime, &[Option<Value>]) -> (R, Vec<Value>)) -> R {
        let mut replaced = Vec::with_capacity(loans.len());
        for loan in loans.iter_mut() {
            let bytes = std::mem::take(&mut loan.bytes);
            let mut nuevo = None;
            if loan.lent {
                loan.lent = false;
                if let Err(bytes) = self.wasm_buffer_return(loan.buffer, bytes) {
                    // Crecio mientras corria WebAssembly: buffer nuevo con los bytes; el viejo ya quedo separado.
                    let nb = self.new_wasm_buffer_object(bytes);
                    loan.buffer = nb;
                    nuevo = Some(nb);
                }
            } else if !bytes.is_empty() {
                let nb = self.new_wasm_buffer_object(bytes);
                loan.buffer = nb;
                nuevo = Some(nb);
            }
            replaced.push(nuevo);
        }
        let (r, current) = f(self, &replaced);
        for (loan, cur) in loans.iter_mut().zip(current) {
            loan.buffer = cur;
            if let Some(b) = self.wasm_buffer_lend(cur) {
                loan.bytes = b;
                loan.lent = true;
            }
        }
        r
    }

    fn new_wasm_buffer_object(&mut self, data: Vec<u8>) -> Value {
        let proto = Value::obj(self.proto(P::ArrayBuffer));
        let o = self.new_obj_proto(proto, Kind::Buffer(Box::new(crate::heap::BufData::plain(data, true))));
        Value::obj(o)
    }

    /// Presta los bytes a WebAssembly: el buffer se ve separado hasta [`Runtime::wasm_buffer_return`].
    fn wasm_buffer_lend(&mut self, v: Value) -> Option<Vec<u8>> {
        match &mut self.heap.obj_mut(v.as_obj()?).kind {
            Kind::Buffer(d) if d.wasm && !d.lent && !d.detached => {
                d.lent = true;
                d.detached = true;
                d.lent_len = d.data.len();
                Some(std::mem::take(&mut d.data))
            }
            _ => None,
        }
    }

    /// Devuelve los bytes prestados. Si la longitud cambio (la memoria crecio), el buffer queda separado
    /// para siempre y se devuelven los bytes (`Err`) para crear otro con [`Runtime::wasm_memory_buffer`].
    fn wasm_buffer_return(&mut self, v: Value, data: Vec<u8>) -> Result<(), Vec<u8>> {
        let Some(o) = v.as_obj() else { return Err(data) };
        match &mut self.heap.obj_mut(o).kind {
            Kind::Buffer(d) if d.wasm && d.lent => {
                d.lent = false;
                if data.len() == d.lent_len {
                    d.detached = false;
                    d.data = data;
                    Ok(())
                } else {
                    Err(data)
                }
            }
            _ => Err(data),
        }
    }

    /// Separa un buffer de memoria de WebAssembly que no esta prestado (al crecer la memoria desde JS) y
    /// devuelve sus bytes.
    pub fn wasm_buffer_detach(&mut self, v: Value) -> Option<Vec<u8>> {
        match &mut self.heap.obj_mut(v.as_obj()?).kind {
            Kind::Buffer(d) if d.wasm && !d.lent && !d.detached => {
                d.detached = true;
                Some(std::mem::take(&mut d.data))
            }
            _ => None,
        }
    }

    /// Consulta la interrupcion y el presupuesto de tiempo sin ejecutar JS (para el codigo del anfitrion
    /// que corre mucho, como WebAssembly). `Err` es el valor que debe devolver la funcion del anfitrion
    /// para terminar el script como lo haria una interrupcion.
    pub fn poll_interrupt(&mut self) -> Result<(), Value> {
        self.check_interrupt()
    }

    // ---- llamadas ----
    /// Llama a una funcion JS desde Rust.
    pub fn call_function(&mut self, f: Value, this: Value, args: &[Value]) -> Result<Value, JsError> {
        self.enter();
        let r = self.call(f, this, args);
        self.leave(r)
    }
    /// `new f(...args)`.
    pub fn construct_object(&mut self, f: Value, args: &[Value]) -> Result<Value, JsError> {
        self.enter();
        let r = self.construct(f, args, f);
        self.leave(r)
    }
    /// Variante para funciones del anfitrion: el error es el valor JS lanzado.
    pub fn call_raw(&mut self, f: Value, this: Value, args: &[Value]) -> HostResult {
        self.call(f, this, args)
    }

    // ---- limites ----
    /// Cambia el limite del monton (como [`Limits::heap_bytes`]): un agente lo sube segun cuantos
    /// documentos comparten su runtime. Si se baja por debajo de lo usado, la siguiente reserva
    /// recolecta y, si no basta, falla con `RangeError`.
    pub fn set_heap_limit(&mut self, bytes: usize) {
        self.limits.heap_bytes = bytes;
        self.heap.base_limit = bytes;
        self.heap.limit = self.heap.entry_limit(bytes);
        self.pressure_floor = 0;
    }

    /// Memoria que el anfitrion ha tomado fuera del heap para el script y no cuenta en el (pixeles,
    /// bytes de un `Blob`): cuando se acumula, adelanta una recoleccion completa, para que lo que ya
    /// nadie alcanza la devuelva pronto.
    pub fn external_pressure(&mut self, bytes: usize) {
        self.heap.external = self.heap.external.saturating_add(bytes);
        if self.heap.external > EXTERNAL_STEP.max(self.heap.bytes / 2) {
            self.heap.external = 0;
            self.heap.want_full = true;
            self.heap.gc_pending = true;
        }
    }

    /// Hace que este monton tome su memoria de un fondo comun con otros (los de los workers de una
    /// pagina), en trozos y segun la usa, sin pasar de su limite; la devuelve al soltarse. `false`
    /// si no cabe ni lo que ya usa.
    pub fn set_heap_pool(&mut self, pool: std::sync::Arc<dyn rsm_shmem::Budget>) -> bool {
        self.heap.lease = Some(Box::new(Lease::new(pool)));
        self.heap.limit = 0;
        self.heap.fits(0)
    }

    // ---- raices ----
    /// Protege `v` frente al GC hasta que se suelte la raiz devuelta.
    pub fn root(&mut self, v: Value) -> Rooted {
        self.drain_roots();
        let root = crate::runtime::Root { value: v, owner: self.heap.realm, used: true };
        let idx = match self.spare_roots.pop() {
            Some(i) => {
                self.roots[i as usize] = root;
                i
            }
            None => {
                self.roots.push(root);
                self.roots.len() as u32 - 1
            }
        };
        Rooted { idx, free: self.free_roots.clone() }
    }

    // ---- funciones y clases del anfitrion ----
    pub(crate) fn host_fn_object(&mut self, name: &str, arity: u32, f: HostFn, ctor: bool) -> ObjId {
        let i = match self.free_host_fns.pop() {
            Some(i) => {
                self.host_fns[i as usize] = Some(f);
                i
            }
            None => {
                self.host_fns.push(Some(f));
                self.host_fns.len() as u32 - 1
            }
        };
        let proto = Value::obj(self.proto(P::Function));
        let mut fl = oflags::EXTENSIBLE | oflags::CALLABLE;
        if ctor {
            fl |= oflags::CTOR;
        }
        let o = self.alloc(Object { proto: proto.into(), kind: Kind::HostFn(i), flags: fl, ..Object::default() });
        let n = self.str(name);
        self.heap.add_prop(o, atom::LENGTH, A_C, Value::number(arity as f64));
        self.heap.add_prop(o, atom::NAME, A_C, n);
        o
    }
    /// Crea una funcion JS implementada por el anfitrion. El cierre puede
    /// capturar el estado que necesite.
    pub fn new_function(&mut self, name: &str, arity: u32, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Value {
        let origin = std::any::type_name_of_val(&f);
        let o = self.host_fn_object(name, arity, Rc::new(f), false);
        if let Some(p) = self.prof.as_mut()
            && p.host_origin.len() < crate::perfil::MAX_FUNCS
        {
            p.host_origin.insert(o.0, origin);
        }
        Value::obj(o)
    }
    /// Crea la funcion y la publica como propiedad del objeto global.
    pub fn register_function(&mut self, name: &str, arity: u32, f: impl Fn(&mut Runtime, &CallInfo) -> HostResult + 'static) -> Value {
        let func = self.host_fn_object(name, arity, Rc::new(f), false);
        let (g, k) = (self.global, self.key(name));
        self.def(g, k, Value::obj(func), A_WC);
        Value::obj(func)
    }

    pub(crate) fn call_host(&mut self, i: u32, callee: ObjId, this: Value, args: usize, argc: usize, new_target: Value) -> Res<Value> {
        let Some(f) = self.host_fns.get(i as usize).cloned().flatten() else { return Err(self.type_err("host function is gone")) };
        self.run_host(f, callee, this, args, argc, new_target)
    }

    pub(crate) fn run_host(&mut self, f: HostFn, callee: ObjId, this: Value, args: usize, argc: usize, new_target: Value) -> Res<Value> {
        let info = CallInfo {
            this,
            args: HostArgs::new(&self.stack[args..args + argc]),
            new_target: if new_target.is_empty() { None } else { Some(new_target) },
            callee: Value::obj(callee),
        };
        if self.prof.is_some() {
            self.prof_host_enter(callee, &f);
        }
        let r = f(self, &info);
        if self.prof.is_some() {
            self.prof_host_exit();
        }
        let v = self.keep(r?);
        if self.signal.get() {
            self.run_signal_hooks();
        }
        Ok(v)
    }

    /// Registra una clase y publica su constructor en el objeto global. Sus objetos (prototipo,
    /// constructor y miembros) no se crean hasta que se piden: la propiedad del global esta desde
    /// ahora, en su sitio, y para un script es la de datos de siempre.
    pub fn register_class(&mut self, b: ClassBuilder) -> ClassId {
        // Un hueco de una clase cuyo realm se solto, con otra generacion.
        // Un hueco que agoto sus generaciones no se libera (ver `Runtime::gc`): nunca vuelve un
        // identificador viejo.
        let (idx, generation) = match self.free_classes.pop() {
            Some(i) => (i, self.classes[i as usize].generation + 1),
            None => (self.classes.len() as u32, 0),
        };
        let id = generation << CLASS_INDEX_BITS | idx;
        let pending = PendingClass {
            name: b.name.into(),
            parent: b.parent,
            ctor: b.ctor,
            ctor_length: b.ctor_length,
            methods: b.methods.into_iter().map(|(n, arity, f, is_static)| (self.heap.name_key(&n), arity, f, is_static)).collect(),
            accessors: b.accessors.into_iter().map(|(n, get, set)| (self.heap.name_key(&n), get, set)).collect(),
            then: Vec::new(),
        };
        let (g, k) = (self.global, self.key(&pending.name));
        let entry = HostClass {
            built: None,
            pending: Some(Box::new(pending)),
            named_get: b.named_get,
            named_set: b.named_set,
            named_delete: b.named_delete,
            named_enum: b.named_enum,
            index_get: b.index_get,
            index_set: b.index_set,
            index_len: b.index_len,
            lazy: Vec::new(),
            finalizer: b.finalizer,
            realm: self.heap.realm,
            movable: b.movable,
            named_first: b.named_first,
            own_indices: b.own_indices,
            named_as_data: b.named_as_data,
            caller: b.caller,
            names: Default::default(),
            error_data: b.error_data,
            generation,
        };
        // Cada descriptor va aparte: la tabla guarda punteros y una clase de mas cuesta lo que
        // ocupa, no otra vez la tabla.
        match self.classes.get_mut(idx as usize) {
            Some(slot) => **slot = entry,
            None => self.classes.push(Box::new(entry)),
        }
        self.publish_class(g, k, id);
        ClassId(id)
    }

    /// Prototipo y constructor de la clase, que se construye ahora si aun no lo esta. No ejecuta
    /// nada de la pagina ni lee nada suyo: solo define propiedades propias, con los intrinsecos y
    /// en el realm de la clase. `None`: el identificador no vale o su realm se solto.
    #[inline]
    pub(crate) fn built_class(&mut self, class: u32) -> Option<(ObjId, ObjId)> {
        match self.class_ref(class)?.built {
            Some(b) => Some(b),
            None => self.build_class(class),
        }
    }

    #[inline(never)]
    fn build_class(&mut self, class: u32) -> Option<(ObjId, ObjId)> {
        // El padre primero, y por identificador: lo que el global diga con su nombre no cuenta.
        let parent = self.class_ref(class)?.pending.as_ref()?.parent;
        let parent = parent.and_then(|p| self.built_class(p.0));
        let p = *self.class_mut(class)?.pending.take()?;
        let back = self.enter_class_realm(class);
        let proto = self.new_object();
        let name = p.name;
        let ctor_fn: HostFn = match p.ctor {
            Some(f) => f,
            None => {
                let refused = format!("Failed to construct '{name}': Illegal constructor");
                Rc::new(move |rt: &mut Runtime, call: &CallInfo| Err(rt.type_err(if call.new_target.is_some() { &refused } else { "Illegal constructor" })))
            }
        };
        let ctor = self.host_fn_object(&name, p.ctor_length, ctor_fn, true);
        self.heap.add_prop(ctor, atom::PROTOTYPE, 0, Value::obj(proto));
        self.def(proto, atom::CONSTRUCTOR, Value::obj(ctor), A_WC);
        self.tag(proto, &name);
        if let Some((pp, pc)) = parent {
            self.heap.obj_mut(proto).proto = (Value::obj(pp)).into();
            self.heap.obj_mut(ctor).proto = (Value::obj(pc)).into();
        }
        // Guardados antes de nada mas: desde ahora los sujeta la clase.
        self.class_mut(class)?.built = Some((proto, ctor));
        // Metodos y accesores quedan pendientes en la clase.
        for (key, arity, f, is_static) in p.methods {
            let name = self.member_name(key);
            self.class_method(class, if is_static { ctor } else { proto }, &name, arity, f);
        }
        for (key, get, set) in p.accessors {
            let name = self.member_name(key);
            self.class_accessor(class, proto, &name, get, set);
        }
        for f in p.then {
            f(self, Value::obj(ctor), Value::obj(proto));
        }
        if let Some(r) = back {
            let _ = self.switch_realm(r);
        }
        Some((proto, ctor))
    }
    fn member_name(&mut self, key: PropKey) -> String {
        match key {
            PropKey::Str(s) => self.heap.str(s).to_string(),
            PropKey::Index(i) => i.to_string(),
            PropKey::Sym(_) => String::new(),
        }
    }
    /// Los ganchos de una clase (propiedades con nombre e indices) corren en el realm de la
    /// clase, como sus metodos: lo que creen es de ese realm y no del de quien pregunta.
    pub(crate) fn enter_class_realm(&mut self, class: u32) -> Option<u16> {
        let r = self.class_ref(class)?.realm;
        if r == crate::runtime::DEAD_REALM || r == self.heap.realm || !matches!(self.realms.get(r as usize), Some(crate::runtime::RealmSlot::Parked(_))) {
            return None;
        }
        self.switch_realm(r).ok()
    }
    /// Huecos de la tabla de clases del anfitrion (en uso o libres), para medir.
    pub fn host_class_slots(&self) -> usize {
        self.classes.len()
    }
    /// Clase de un identificador, si sigue siendo la de su hueco.
    pub(crate) fn class_ref(&self, c: u32) -> Option<&HostClass> {
        self.classes.get((c & CLASS_INDEX_MASK) as usize).map(|e| &**e).filter(|e| e.generation == c >> CLASS_INDEX_BITS)
    }
    pub(crate) fn class_mut(&mut self, c: u32) -> Option<&mut HostClass> {
        self.classes.get_mut((c & CLASS_INDEX_MASK) as usize).map(|e| &mut **e).filter(|e| e.generation == c >> CLASS_INDEX_BITS)
    }
    /// Constructor JS de una clase registrada, que se construye si hace falta.
    pub fn class_constructor(&mut self, class: ClassId) -> Value {
        self.built_class(class.0).map_or(Value::UNDEFINED, |c| Value::obj(c.1))
    }
    /// Prototipo JS de una clase registrada, que se construye si hace falta.
    pub fn class_prototype(&mut self, class: ClassId) -> Value {
        self.built_class(class.0).map_or(Value::UNDEFINED, |c| Value::obj(c.0))
    }
    /// Lo que le falta a la clase ademas de sus metodos y accesores (constantes, iteradores...):
    /// `f` recibe su constructor y su prototipo al construirse, o ahora mismo si ya lo esta.
    /// Corre una sola vez, en el realm de la clase y en cualquier momento posterior: no puede
    /// ejecutar codigo de la pagina ni leer nada que ella pueda haber cambiado.
    pub fn when_built(&mut self, class: ClassId, f: impl FnOnce(&mut Runtime, Value, Value) + 'static) {
        let Some(c) = self.class_mut(class.0) else { return };
        if let Some(p) = c.pending.as_mut() {
            p.then.push(Box::new(f));
        } else if let Some((proto, ctor)) = c.built {
            let back = self.enter_class_realm(class.0);
            f(self, Value::obj(ctor), Value::obj(proto));
            if let Some(r) = back {
                let _ = self.switch_realm(r);
            }
        }
    }
    /// Cuantas clases del anfitrion se han construido, para medir.
    pub fn built_classes(&self) -> usize {
        self.classes.iter().filter(|c| c.built.is_some()).count()
    }
    /// Crea un objeto de la clase con un dato opaco de 64 bits.
    pub fn new_host_object(&mut self, class: ClassId, data: u64) -> Value {
        let proto = self.built_class(class.0).map_or(Value::NULL, |c| Value::obj(c.0));
        let o = self.new_obj_proto(proto, Kind::Host(class.0, data, 0));
        if self.class_ref(class.0).is_some_and(|c| c.caller.is_some()) {
            self.heap.obj_mut(o).flags |= oflags::CALLABLE;
        }
        if self.host_hooks(class.0) {
            self.heap.obj_mut(o).shape = if self.named_first(class.0) { NAMED_FIRST_SHAPE } else { EXOTIC_SHAPE };
        }
        // El objeto es del realm de su clase, este activo o no: asi su ventana lo reconoce y
        // el realm de la clase vive mientras viva el objeto.
        if let Some(r) = self.class_ref(class.0).map(|c| c.realm).filter(|&r| r != crate::runtime::DEAD_REALM) {
            self.heap.obj_mut(o).realm = r;
        }
        Value::obj(o)
    }
    /// La clase intercepta lecturas o escrituras de propiedades.
    pub(crate) fn host_hooks(&self, class: u32) -> bool {
        self.class_ref(class).is_some_and(|c| c.named_get.is_some() || c.index_get.is_some() || c.named_set.is_some() || c.index_set.is_some())
    }
    /// El getter con nombre de la clase se consulta antes que el prototipo.
    pub(crate) fn named_first(&self, class: u32) -> bool {
        self.class_ref(class).is_some_and(|c| c.named_first)
    }
    /// Como [`Runtime::new_host_object`], tomando el prototipo de `new.target`
    /// para admitir subclases declaradas en el script.
    pub fn new_host_object_for(&mut self, info: &CallInfo, class: ClassId, data: u64) -> HostResult {
        let v = self.new_host_object(class, data);
        if let (Some(nt), Some(o)) = (info.new_target, v.as_obj())
            && let Some(nto) = nt.as_obj()
        {
            let p = self.get_o(nto, atom::PROTOTYPE)?;
            if p.is_object() {
                self.heap.obj_mut(o).proto = (p).into();
            }
        }
        Ok(v)
    }
    /// Como [`Runtime::host_data`] para una referencia debil, cuyo objeto puede haberse recogido (y
    /// su sitio, ocupado por otro). **Solo** vale para tablas que guardan el objeto junto a un
    /// numero unico, puesto como su dato, y lo comparan con el que se devuelve: sin esa
    /// comparacion se puede estar usando otro objeto. En los demas sitios, un objeto que ya no
    /// existe es un fallo de raices, y [`Runtime::host_data`] deja que el modo estres lo diga.
    pub fn weak_host_data(&self, v: Value) -> Option<(ClassId, u64)> {
        if !self.heap.objs.is_live(v.as_obj()?.0) {
            return None;
        }
        self.host_data(v)
    }
    /// Clase y dato opaco de un objeto del anfitrion.
    pub fn host_data(&self, v: Value) -> Option<(ClassId, u64)> {
        match self.heap.obj(v.as_obj()?).kind {
            Kind::Host(c, d, ..) if self.class_ref(c).is_some() => Some((ClassId(c), d)),
            _ => None,
        }
    }
    /// Quita de `obj` los campos privados cuyo valor es `held` (el almacen privado que le puso el
    /// anfitrion de una ventana, que se lleva otra). Los demas campos privados se quedan.
    /// Devuelve cuantos quito.
    pub fn drop_private_holding(&mut self, obj: Value, held: Value) -> usize {
        let Some(o) = obj.as_obj() else { return 0 };
        let keys: Vec<PropKey> = self
            .heap
            .own_shape_keys(o)
            .into_iter()
            .filter(|(k, _)| matches!(k, PropKey::Sym(s) if self.heap.syms.items[s.0 as usize].private))
            .map(|(k, _)| k)
            .collect();
        let mut n = 0;
        for k in keys {
            let same = match self.get_own(o, k).ok().flatten() {
                Some(d) if d.get.is_undefined() && d.set.is_undefined() => self.strict_equals(d.value, held),
                _ => false,
            };
            if same {
                self.heap.remove_prop(o, k);
                n += 1;
            }
        }
        n
    }
    /// Pasa un objeto del anfitrion a otra clase, dato y realm, conservando su prototipo y sus
    /// propiedades (un nodo que adopta otra ventana del mismo runtime). Solo entre clases que
    /// interceptan las mismas propiedades; `false` si no se puede.
    pub fn rehome_host_object(&mut self, v: Value, class: ClassId, data: u64, realm: RealmId) -> bool {
        let Some(o) = v.as_obj() else { return false };
        let Kind::Host(old, _, extra) = self.heap.obj(o).kind else { return false };
        let movable = |c: u32| self.class_ref(c).is_some_and(|c| c.movable && c.realm != crate::runtime::DEAD_REALM);
        let to_realm = self.class_ref(class.0).is_some_and(|c| c.realm == realm.0);
        let same_hooks = self.host_hooks(old) == self.host_hooks(class.0) && self.named_first(old) == self.named_first(class.0);
        if !self.realm_is_alive(realm) || !to_realm || !movable(old) || !movable(class.0) || !same_hooks {
            return false;
        }
        let ob = self.heap.obj_mut(o);
        ob.kind = Kind::Host(class.0, data, extra);
        // El enlace no pasa: retendria el realm de origen.
        ob.len = 0;
        ob.realm = realm.0;
        true
    }
    /// Sustituye el dato opaco de un objeto del anfitrion.
    pub fn set_host_data(&mut self, v: Value, data: u64) -> bool {
        let Some(o) = v.as_obj() else { return false };
        match &mut self.heap.obj_mut(o).kind {
            Kind::Host(_, d, ..) => {
                *d = data;
                true
            }
            _ => false,
        }
    }

    /// Declara los bytes que el anfitrion guarda fuera del heap por un objeto suyo (un bitmap, una
    /// lista de registros...). Cuentan como del heap: disparan la recoleccion, entran en el limite
    /// y se descuentan al recogerlo. Sustituye la cifra anterior. Devuelve `false` si `v` no es
    /// un objeto del anfitrion o si la cuenta ya pasa del limite: en ese caso la cifra se guarda
    /// igual (la memoria existe) y la siguiente reserva del script falla con "Out of memory".
    pub fn set_host_extra_bytes(&mut self, v: Value, bytes: u32) -> bool {
        let Some(o) = v.as_obj() else { return false };
        let Kind::Host(_, _, extra) = &mut self.heap.obj_mut(o).kind else { return false };
        let old = std::mem::replace(extra, bytes) as usize;
        let new = bytes as usize;
        if new >= old {
            self.heap.charge(new - old)
        } else {
            self.heap.bytes = self.heap.bytes.saturating_sub(old - new);
            self.heap.fits(0)
        }
    }

    pub(crate) fn host_get(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<Option<Value>> {
        let prev = self.enter_class_realm(class);
        let r = self.host_get_in(class, data, o, key);
        if let Some(p) = prev {
            let _ = self.switch_realm(p);
        }
        r
    }
    // ---- objetos de plataforma de WebIDL ----
    // Los indices y nombres que da la interfaz el script no los puede crear, cambiar ni borrar,
    // salvo por el interceptor de escritura de la clase. Vale para todas sin declarar nada.

    /// La clase tiene propiedades indexadas: las claves de indice son indices y no nombres.
    pub(crate) fn host_indexed(&self, class: u32) -> bool {
        self.class_ref(class).is_some_and(|c| c.index_get.is_some() || c.own_indices)
    }
    /// Indices que no tienen quien los escriba.
    pub(crate) fn host_locked_indices(&self, class: u32) -> bool {
        self.host_indexed(class) && self.class_ref(class).is_some_and(|c| c.index_set.is_none())
    }
    /// `[[PreventExtensions]]` de estos objetos siempre falla: no se pueden sellar ni congelar.
    pub(crate) fn host_unsealable(&self, class: u32) -> bool {
        // `document` si se puede, como en Chrome.
        self.host_indexed(class) || self.host_hooks(class) && self.class_ref(class).is_some_and(|c| !c.named_as_data)
    }
    /// El nombre con el que el interceptor con nombre ve `key`: los indices tambien lo son en las
    /// clases sin propiedades indexadas (`localStorage[0]`, `dataset[0]`).
    fn host_name(&mut self, class: u32, key: PropKey) -> Option<HostName> {
        match key {
            PropKey::Str(s) => Some(HostName::Str(self.s(s))),
            PropKey::Index(i) if !self.host_indexed(class) => Some(HostName::Index(i.to_string())),
            _ => None,
        }
    }
    /// El objeto tiene esa propiedad por su interfaz.
    pub(crate) fn host_supports(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<bool> {
        let indices = matches!(key, PropKey::Index(_)) && self.host_indexed(class);
        Ok(indices && !matches!(self.own(o, key), Own::None) || self.host_get(class, data, o, key)?.is_some())
    }
    /// Atributos de una propiedad de la interfaz. Los indices se enumeran; los nombres, solo si se
    /// pueden escribir; escribibles son los que tienen interceptor de escritura.
    pub(crate) fn host_attrs(&self, class: u32, key: PropKey) -> u8 {
        let Some(c) = self.class_ref(class) else { return A_WEC };
        match key {
            PropKey::Index(_) if self.host_indexed(class) => A_E | A_C | if c.index_set.is_some() { A_W } else { 0 },
            _ if c.named_set.is_some() || c.named_as_data => A_WEC,
            _ => A_C,
        }
    }
    /// `[[DefineOwnProperty]]` de lo que es de la interfaz; `None` si `key` es una propiedad
    /// corriente.
    pub(crate) fn host_define(&mut self, class: u32, data: u64, o: ObjId, key: PropKey, d: &Desc) -> Res<Option<bool>> {
        let indices = matches!(key, PropKey::Index(_)) && self.host_indexed(class);
        let Some(c) = self.class_ref(class) else { return Ok(None) };
        let (index_set, named_get, named_set) = (c.index_set.is_some(), c.named_get.is_some(), c.named_set.is_some());
        if c.named_as_data && !matches!(key, PropKey::Sym(_)) && self.host_supports(class, data, o, key)? {
            return Ok(Some(true));
        }
        let value = d.has & H_VALUE != 0;
        if indices {
            return Ok(Some(index_set && value && self.host_set(class, data, o, key, d.value)?));
        }
        if !(named_get || named_set) || matches!(key, PropKey::Sym(_)) || !matches!(self.own(o, key), Own::None) {
            return Ok(None);
        }
        if value && named_set && self.host_set(class, data, o, key, d.value)? {
            return Ok(Some(true));
        }
        Ok((!named_set && self.host_supports(class, data, o, key)?).then_some(false))
    }
    /// Crear `key` como propiedad corriente de `o` chocaria con su interfaz.
    pub(crate) fn host_rejects_new(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<bool> {
        if matches!(key, PropKey::Index(_)) && self.host_indexed(class) {
            return Ok(self.host_locked_indices(class));
        }
        let read_only_names = self.class_ref(class).is_some_and(|c| c.named_get.is_some() && c.named_set.is_none());
        Ok(read_only_names && !matches!(key, PropKey::Sym(_)) && self.host_supports(class, data, o, key)?)
    }
    fn host_get_in(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<Option<Value>> {
        let Some(c) = self.class_ref(class) else { return Ok(None) };
        if c.named_get.is_none() && c.index_get.is_none() {
            return Ok(None);
        }
        // Los nombres de `document` van antes que todo; lo que no es uno, ni se pregunta.
        let data_names = c.named_as_data;
        if data_names && !self.added_name(class, key) || !data_names && !matches!(self.own(o, key), Own::None) {
            return Ok(None);
        }
        // Los indices, lo mas leido, van directos.
        if let PropKey::Index(i) = key
            && let Some(f) = self.class_ref(class).and_then(|c| c.index_get.clone())
        {
            let r = f(self, data, i)?;
            return Ok(r.map(|v| self.keep(v)));
        }
        let Some(f) = self.class_ref(class).and_then(|c| c.named_get.clone()) else { return Ok(None) };
        // Algoritmo de visibilidad de nombres de WebIDL: sin [LegacyOverrideBuiltIns], lo que
        // tenga la cadena de prototipos tapa a la propiedad con nombre, que ni se consulta.
        if !data_names && !self.named_first(class) && !matches!(key, PropKey::Sym(_)) && self.inherits_key(o, key) {
            return Ok(None);
        }
        let Some(name) = self.host_name(class, key) else { return Ok(None) };
        let r = f(self, data, &name.text())?;
        Ok(r.map(|v| self.keep(v)))
    }
    /// Algun prototipo de `o` tiene `key` como propiedad propia (un proxy corta la busqueda,
    /// para no ejecutar sus trampas).
    fn inherits_key(&mut self, o: ObjId, key: PropKey) -> bool {
        let mut cur = self.heap.obj(o).proto.as_obj();
        while let Some(p) = cur {
            if matches!(self.heap.obj(p).kind, Kind::Proxy(..)) {
                return false;
            }
            if !matches!(self.own(p, key), Own::None) {
                return true;
            }
            cur = self.heap.obj(p).proto.as_obj();
        }
        false
    }
    pub(crate) fn host_set(&mut self, class: u32, data: u64, o: ObjId, key: PropKey, v: Value) -> Res<bool> {
        let prev = self.enter_class_realm(class);
        let r = self.host_set_in(class, data, o, key, v);
        if let Some(p) = prev {
            let _ = self.switch_realm(p);
        }
        r
    }
    fn host_set_in(&mut self, class: u32, data: u64, o: ObjId, key: PropKey, v: Value) -> Res<bool> {
        let Some(c) = self.class_ref(class) else { return Ok(false) };
        // Escribir en un nombre que hay no hace nada.
        if c.named_as_data {
            return Ok(!matches!(key, PropKey::Sym(_)) && self.host_supports(class, data, o, key)?);
        }
        if c.named_set.is_none() && c.index_set.is_none() {
            return Ok(false);
        }
        if !matches!(self.own(o, key), Own::None) {
            return Ok(false);
        }
        if let PropKey::Index(i) = key
            && self.host_indexed(class)
        {
            return match self.class_ref(class).and_then(|c| c.index_set.clone()) {
                Some(f) => f(self, data, i, v),
                None => Ok(false),
            };
        }
        match (self.class_ref(class).and_then(|c| c.named_set.clone()), self.host_name(class, key)) {
            (Some(f), Some(name)) => f(self, data, &name.text(), v),
            _ => Ok(false),
        }
    }
    pub(crate) fn host_delete(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<bool> {
        let prev = self.enter_class_realm(class);
        let r = self.host_delete_in(class, data, o, key);
        if let Some(p) = prev {
            let _ = self.switch_realm(p);
        }
        r
    }
    fn host_delete_in(&mut self, class: u32, data: u64, o: ObjId, key: PropKey) -> Res<bool> {
        let Some(c) = self.class_ref(class) else { return Ok(true) };
        // Sin borrador, un nombre de la interfaz no se borra. Los de `[LegacyOverrideBuiltIns]`
        // (`form.campo`) dicen que si y siguen ahi, como en Chrome.
        let fixed = c.named_get.is_some() && c.named_set.is_none() && !c.named_first && !c.named_as_data;
        match (c.named_delete.clone(), self.host_name(class, key)) {
            (Some(f), Some(name)) => f(self, data, &name.text()),
            (None, Some(_)) if fixed => Ok(!self.host_supports(class, data, o, key)?),
            _ => Ok(true),
        }
    }
    pub(crate) fn host_keys(&mut self, class: u32, data: u64) -> Res<Vec<PropKey>> {
        let prev = self.enter_class_realm(class);
        let r = self.host_keys_in(class, data);
        if let Some(p) = prev {
            let _ = self.switch_realm(p);
        }
        r
    }
    fn host_keys_in(&mut self, class: u32, data: u64) -> Res<Vec<PropKey>> {
        let Some(c) = self.class_ref(class) else { return Ok(Vec::new()) };
        let (len, names) = (c.index_len.clone(), c.named_enum.clone());
        let mut out = Vec::new();
        if let Some(f) = len {
            let n = f(self, data);
            out.extend((0..n.min(1 << 20)).map(PropKey::Index));
        }
        if let Some(f) = names {
            for n in f(self, data) {
                let k = self.key(&n);
                if !out.contains(&k) {
                    out.push(k);
                }
            }
        }
        Ok(out)
    }

    // ---- promesas y microtareas ----
    /// Crea una promesa pendiente que el anfitrion resolvera mas tarde.
    pub fn create_promise(&mut self) -> Value {
        Value::obj(self.new_promise())
    }
    /// Cumple una promesa creada con [`Runtime::create_promise`].
    pub fn fulfill_promise(&mut self, promise: Value, value: Value) -> Result<(), JsError> {
        self.enter();
        self.keep(promise);
        self.keep(value);
        let r = match self.is_promise(promise) {
            Some(p) => self.resolve_promise(p, value),
            None => Err(self.type_err("not a promise")),
        };
        self.leave(r)
    }
    /// Rechaza una promesa creada con [`Runtime::create_promise`].
    pub fn reject_promise_with(&mut self, promise: Value, reason: Value) -> Result<(), JsError> {
        self.enter();
        let r = match self.is_promise(promise) {
            Some(p) => {
                self.reject_promise(p, reason);
                Ok(())
            }
            None => Err(self.type_err("not a promise")),
        };
        self.leave(r)
    }
    /// Si `v` es una promesa (IsPromise), sin atenderla ni tocarla.
    pub fn is_promise_value(&self, v: Value) -> bool {
        self.is_promise(v).is_some()
    }
    /// Estado de una promesa: `None` si esta pendiente; si no, su valor o motivo.
    pub fn promise_state(&self, promise: Value) -> Option<Result<Value, Value>> {
        let o = promise.as_obj()?;
        match &self.heap.obj(o).kind {
            Kind::Promise(p) if p.state == 1 => Some(Ok(p.value)),
            Kind::Promise(p) if p.state == 2 => Some(Err(p.value)),
            _ => None,
        }
    }
    /// Encola una funcion como microtarea (base de `queueMicrotask`).
    pub fn enqueue_microtask(&mut self, f: Value) {
        self.jobs.push_back(Job::Call(f));
    }
    /// Ejecuta microtareas hasta vaciar la cola.
    pub fn run_microtasks(&mut self) -> Result<(), JsError> {
        self.enter();
        let r = self.run_jobs();
        self.leave(r)
    }
    /// Indica si hay microtareas pendientes.
    pub fn has_pending_microtasks(&self) -> bool {
        !self.jobs.is_empty()
    }
    /// Promesas rechazadas que nadie ha atendido desde la ultima consulta (como
    /// mucho, las 1024 mas recientes).
    pub fn take_unhandled_rejections(&mut self) -> Vec<Value> {
        let v: Vec<Value> = std::mem::take(&mut self.unhandled).into_iter().map(Value::obj).collect();
        self.tmp.extend(v.iter().copied());
        v
    }

    // ---- limites e interrupcion ----
    /// Presupuesto de tiempo para cada entrada desde el anfitrion (eval, llamada
    /// o vaciado de microtareas). `None` lo desactiva.
    pub fn set_time_budget(&mut self, budget: Option<Duration>) {
        self.budget = budget;
    }
    /// Mide el presupuesto de tiempo con `clock` (p. ej. el tiempo de CPU del hilo, que el
    /// anfitrion sabe leer) en vez del reloj de pared: lo que el hilo pasa esperando (sin turno
    /// en un equipo cargado, o a una respuesta sincrona del anfitrion) no cuenta. Siempre se
    /// llama desde el hilo del runtime. Si `clock` no da lectura, se usa el reloj de pared.
    pub fn set_budget_clock(&mut self, clock: BudgetClock) {
        self.budget_clock = Some(clock);
    }

    /// El reloj de [`Self::set_budget_clock`] (para dar el mismo a los runtimes que crea este, como
    /// los de sus workers).
    pub fn budget_clock(&self) -> Option<BudgetClock> {
        self.budget_clock
    }
    /// Fija la zona horaria local de `Date` como desplazamiento en minutos al
    /// este de UTC (sin horario de verano). Por defecto, UTC.
    pub fn set_timezone_offset(&mut self, minutes_east: i32) {
        self.tz_offset_min = minutes_east.clamp(-24 * 60, 24 * 60);
        self.tz_labels.clear();
    }
    /// Fija la zona horaria local de `Date` como una tabla de cambios de desplazamiento:
    /// desde cada instante UTC (ms desde 1970) rigen esos minutos al este de UTC, hasta el
    /// siguiente. Antes del primero vale el primero. Con la tabla vacia vuelve a regir
    /// [`Runtime::set_timezone_offset`]. Se admiten como mucho 4096 cambios.
    pub fn set_timezone(&mut self, changes: &[(i64, i32)]) {
        let mut t: Vec<(i64, i32)> = changes.iter().take(4096).map(|c| (c.0, c.1.clamp(-24 * 60, 24 * 60))).collect();
        t.sort_by_key(|c| c.0);
        self.tz_table = t;
        self.tz_labels.clear();
    }
    /// Fija el idioma por defecto de `Intl` y de los metodos `toLocale*` (una etiqueta BCP 47,
    /// la que el anfitrion anuncie a las paginas). Si no es valida o no hay datos para ella rige
    /// el idioma incluido mas cercano y, en ultimo termino, `en-US`.
    pub fn set_default_locale(&mut self, tag: &str) {
        self.default_locale = tag.chars().take(64).collect();
        self.tz_labels.clear();
    }
    /// Manejador para interrumpir la ejecucion desde otro hilo.
    pub fn interrupt_handle(&self) -> InterruptHandle {
        InterruptHandle(self.interrupt.clone())
    }
    /// Pila del script en el momento en que se agoto su presupuesto de tiempo (vacia si no
    /// se ha agotado desde la ultima llamada). Lineas `    at ...`, como en `Error.prototype.stack`.
    pub fn take_timeout_trace(&mut self) -> String {
        std::mem::take(&mut self.stop_trace)
    }
    /// Bytes estimados en uso por el heap gestionado.
    pub fn memory_usage(&self) -> usize {
        self.heap.bytes
    }
    /// Reparto del heap por tipos con las cuentas del recolector. Incluye lo inalcanzable que
    /// aun no se ha recogido; tras [`Self::collect_garbage`], solo lo vivo.
    pub fn heap_stats(&self) -> HeapStats {
        self.heap.stats()
    }
    /// Fuerza una recoleccion completa. Los valores no enraizados que el
    /// anfitrion conserve dejan de ser validos.
    pub fn collect_garbage(&mut self) {
        if self.may_drop_values() {
            self.tmp.clear();
        }
        self.drain_roots();
        self.drop_precompiled();
        self.heap.want_full = true;
        self.gc();
        // Devolver memoria cuesta y el JS en curso la volveria a pedir: solo en reposo.
        if self.frames.is_empty() && self.native_depth == 0 {
            self.heap.trim();
        }
    }
    /// Numero de recolecciones realizadas.
    pub fn gc_count(&self) -> u64 {
        self.heap.gc_count
    }
    /// Modo de estres: recolecta en cada punto seguro (para pruebas).
    pub fn set_gc_stress(&mut self, on: bool) {
        self.heap.set_stress(on);
        self.heap.gc_pending = on;
    }
}

/// Resultado de devolver los bytes de un prestamo: `Err` con los bytes si el buffer no los admitio.
type Returned = Result<(), Vec<u8>>;

/// Prestamo de la memoria de un buffer de WebAssembly ([`Runtime::with_wasm_buffer_lent`]): el buffer
/// actual y sus bytes, que el integrador usa como memoria lineal mientras corre WebAssembly.
pub struct WasmLoan {
    buffer: Value,
    /// Bytes de la memoria (vacios si estan ahora en un buffer de JS).
    pub bytes: Vec<u8>,
    lent: bool,
}

impl WasmLoan {
    /// Buffer actual de la memoria.
    pub fn buffer(&self) -> Value {
        self.buffer
    }
}

/// Coleccion de prestamos de [`Runtime::with_wasm_loans`].
pub struct WasmLoans {
    loans: Vec<WasmLoan>,
}

impl WasmLoans {
    /// Los prestamos, en el orden en que se anadieron (para [`Runtime::show_wasm_loans`]).
    pub fn loans(&mut self) -> &mut [WasmLoan] {
        &mut self.loans
    }

    pub fn len(&self) -> usize {
        self.loans.len()
    }

    pub fn is_empty(&self) -> bool {
        self.loans.is_empty()
    }
}
