//! Estado de WebAssembly de un realm, funciones nativas para `wasm.js` y conversiones de valores.
//!
//! Las nativas solo las recibe `wasm.js` (en un objeto que no queda al alcance de la pagina). Devuelven
//! los errores de la API como cadenas con prefijo (`C:` CompileError, `L:` LinkError, `R:` RuntimeError,
//! `G:` RangeError, `T:` TypeError) para que `wasm.js` lance la clase que toca; las excepciones de JS y
//! las interrupciones se propagan tal cual.
//!
//! Memorias: los bytes de cada memoria que JS puede ver viven en su `ArrayBuffer` (de WebAssembly) y se
//! prestan al almacen mientras corre WebAssembly; en cada importacion de JS se ensenan y se vuelven a
//! prestar. El almacen vuelve al estado (`St::store`) siempre que corre JS, para que las nativas lo usen.

use crate::bind::*;
use crate::cx::{Cx, Res};
use rsm_js::{CallInfo, Embedder, EmbedderId, HostResult, Rooted, Runtime, Slot, Value, ValueType, WasmLoans};
use rsm_wasm::module::{ExternKind, ImportDesc};
use rsm_wasm::types::{FuncType, HeapType, Hierarchy, RefType, ValType};
use rsm_wasm::{CompiledModule, Extern, Host, InstantiateError, Marks, MemoryBudget, Node, RefKind, Store, Trap, TrapKind, Val};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Presupuesto por omision de memoria de WebAssembly del proceso (memorias, tablas, monton de GC y
/// modulos compilados) hasta que el integrador fije el suyo.
const DEFAULT_CAP: u64 = 1 << 30;
/// Tope de bytes de un modulo (API JS de WebAssembly).
const MAX_MODULE_BYTES: usize = rsm_wasm::limits::MAX_MODULE_BYTES;
/// Modulos por realm.
const MAX_MODULES: usize = 10_000;
/// Instancias por realm.
const MAX_INSTANCES: usize = 10_000;
/// Valores de JS que WebAssembly puede guardar a la vez (`externref`) en un realm.
const MAX_EXTERNS: usize = 4_000_000;
/// Tras un «no» del presupuesto solo se fuerza otra recoleccion si desde la ultima se ha reservado al
/// menos esto: un bucle de reservas rechazadas no recoge en cada vuelta.
const COLLECT_STEP: u64 = 1 << 20;

static BUDGET: OnceLock<Arc<MemoryBudget>> = OnceLock::new();

fn budget() -> Arc<MemoryBudget> {
    BUDGET.get_or_init(|| Arc::new(MemoryBudget::new(DEFAULT_CAP))).clone()
}

/// Fija el tope de memoria de WebAssembly de todo el proceso (el renderer: min(4 GiB, 1/4 de la RAM fisica)).
pub fn set_memory_cap(bytes: u64) {
    budget().set_cap(bytes.min(4 << 30));
}

/// Memoria de WebAssembly comprometida ahora en el proceso.
pub fn memory_in_use() -> u64 {
    budget().used()
}

/// Estado de WebAssembly de un realm. No retiene ningun valor de JS: todos estan en casillas
/// ([`rsm_js::Slot`]) y en cada recoleccion completa [`Tracer`] dice cuales siguen alcanzados, desde el
/// script o desde el almacen. Lo que no alcanza nadie se suelta y devuelve su presupuesto.
struct St {
    /// El almacen; fuera mientras corre WebAssembly (vuelve en cada importacion de JS).
    store: Option<Box<Store>>,
    /// Modulos compilados (generacion del hueco y modulo).
    modules: Vec<(u32, Option<ModuleSlot>)>,
    free_modules: Vec<u32>,
    /// Firma de cada importacion creada, por el `id` de su funcion del anfitrion.
    imports: Vec<Option<FuncType>>,
    free_imports: Vec<u32>,
    /// `externref` guardados: los bits del valor de cada asa y su inversa, para no repetir.
    externs: Vec<Option<u64>>,
    free_externs: Vec<u32>,
    extern_ids: HashMap<u64, Node>,
    /// Casilla del valor de JS de cada cosa: envoltorio (funcion exportada, `Memory`, `Table`, `Global`,
    /// `Tag`, `Exception`, objeto de GC), funcion importada o `externref`.
    values: HashMap<Node, Slot>,
    /// Inversas de los envoltorios que entran a WebAssembly como valores.
    by_bits: HashMap<u64, Node>,
    /// `ArrayBuffer` actual de cada memoria que JS puede ver.
    bufs: PerMemory,
    /// `SharedArrayBuffer` actual de cada memoria compartida (no se prestan: sus bytes ya estan en
    /// la memoria compartida) y su longitud.
    sbufs: PerMemory,
    /// Aislamiento de origen cruzado: solo entonces hay hilos (memorias compartidas y atomicas).
    threads: bool,
    /// Memorias compartidas llegadas en mensajes (por su direccion): la misma siempre tiene la misma asa.
    adopted: HashMap<usize, u32>,
    /// Interrupcion de JS pendiente de propagar al salir de WebAssembly.
    term: Option<Rooted>,
    js_tag: u32,
    /// Bytes de los modulos compilados, cobrados al presupuesto del proceso.
    module_bytes: u64,
    /// Registro en el recolector, desde el primer valor que se guarda.
    embedder: Option<EmbedderId>,
    /// Marcado del almacen en la recoleccion en curso.
    marks: Option<Marks>,
    /// Reservado desde la ultima recoleccion forzada (ver [`COLLECT_STEP`]).
    since_forced: u64,
}

/// Una casilla por memoria (los indices del almacen son densos) y, en las compartidas, la longitud de su
/// `SharedArrayBuffer`.
#[derive(Default)]
struct PerMemory(Vec<Option<(Slot, usize)>>);

impl PerMemory {
    fn get(&self, m: u32) -> Option<(Slot, usize)> {
        self.0.get(m as usize).copied().flatten()
    }

    /// Pone o quita, y devuelve la casilla que habia.
    fn set(&mut self, m: u32, x: Option<(Slot, usize)>) -> Option<Slot> {
        let i = m as usize;
        while self.0.len() <= i {
            self.0.push(None);
        }
        std::mem::replace(&mut self.0[i], x).map(|(s, _)| s)
    }

    /// Las memorias con casilla, en orden.
    fn iter(&self) -> impl Iterator<Item = (u32, Slot)> + '_ {
        self.0.iter().enumerate().filter_map(|(m, x)| x.map(|(s, _)| (m as u32, s)))
    }
}

struct ModuleSlot {
    module: Arc<CompiledModule>,
    cost: u64,
    /// Su `WebAssembly.Module`; `None` hasta que lo tiene.
    wrapper: Option<Slot>,
}

/// Tipo de objeto del almacen que `wasm.js` nombra por asa.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ext {
    Table,
    Memory,
    Global,
    Tag,
}

impl Ext {
    fn node(self, i: u32) -> Node {
        match self {
            Ext::Table => Node::Table(i),
            Ext::Memory => Node::Memory(i),
            Ext::Global => Node::Global(i),
            Ext::Tag => Node::Tag(i),
        }
    }
}

impl Drop for St {
    fn drop(&mut self) {
        budget().release(self.module_bytes);
    }
}

type S = Rc<RefCell<St>>;

impl St {
    fn new() -> St {
        let mut store = Store::new();
        store.set_memory_budget(budget());
        let js_tag = store.alloc_tag(&FuncType { params: vec![ValType::EXTERNREF], results: vec![] });
        St {
            store: Some(Box::new(store)),
            modules: Vec::new(),
            free_modules: Vec::new(),
            imports: Vec::new(),
            free_imports: Vec::new(),
            externs: Vec::new(),
            free_externs: Vec::new(),
            extern_ids: HashMap::new(),
            values: HashMap::new(),
            by_bits: HashMap::new(),
            bufs: PerMemory::default(),
            sbufs: PerMemory::default(),
            threads: false,
            adopted: HashMap::new(),
            term: None,
            js_tag,
            module_bytes: 0,
            embedder: None,
            marks: None,
            since_forced: COLLECT_STEP,
        }
    }

    fn module(&self, handle: u64) -> Option<&ModuleSlot> {
        let (i, generation) = (handle as u32, (handle >> 32) as u32);
        self.modules.get(i as usize).filter(|(g, _)| *g == generation).and_then(|(_, m)| m.as_ref())
    }

    /// Guarda un modulo (ya cobrado) y devuelve su asa.
    fn add_module(&mut self, module: Arc<CompiledModule>, cost: u64, wrapper: Option<Slot>) -> u64 {
        let i = self.free_modules.pop().unwrap_or_else(|| {
            self.modules.push((0, None));
            self.modules.len() as u32 - 1
        });
        self.module_bytes += cost;
        let (generation, slot) = &mut self.modules[i as usize];
        *slot = Some(ModuleSlot { module, cost, wrapper });
        u64::from(*generation) << 32 | u64::from(i)
    }

    fn live_modules(&self) -> usize {
        self.modules.len() - self.free_modules.len()
    }

    /// Olvida lo que el marcado no alcanzo (el almacen ya lo ha barrido) y anade sus casillas a `free`.
    fn forget(&mut self, marks: &Marks, marked: &dyn Fn(Slot) -> bool, free: &mut Vec<Slot>) {
        self.values.retain(|&n, slot| {
            if marks.reached(n) {
                return true;
            }
            free.push(*slot);
            match n {
                Node::Extern(h) => {
                    if let Some(bits) = self.externs.get_mut(h as usize).and_then(Option::take) {
                        self.extern_ids.remove(&bits);
                        self.free_externs.push(h);
                    }
                }
                Node::Import(id) => {
                    let taken = self.imports.get_mut(id as usize).and_then(Option::take);
                    self.free_imports.extend(taken.map(|_| id));
                }
                _ => {}
            }
            false
        });
        self.by_bits.retain(|_, n| marks.reached(*n));
        self.adopted.retain(|_, m| marks.reached(Node::Memory(*m)));
        for map in [&mut self.bufs, &mut self.sbufs] {
            for (m, x) in map.0.iter_mut().enumerate() {
                if !marks.reached(Node::Memory(m as u32))
                    && let Some((slot, _)) = x.take()
                {
                    free.push(slot);
                }
            }
        }
        // Un modulo se suelta sin `Module` alcanzable y sin instancias ni mensajes que lo usen.
        for (i, (generation, slot)) in self.modules.iter_mut().enumerate() {
            let dead = slot.as_ref().is_some_and(|m| m.wrapper.is_some_and(|w| !marked(w)) && Arc::strong_count(&m.module) == 1);
            if dead && let Some(m) = slot.take() {
                budget().release(m.cost);
                self.module_bytes -= m.cost;
                *generation = (*generation + 1) & GENERATION_MASK;
                self.free_modules.push(i as u32);
            }
        }
    }
}

/// Las generaciones de las asas caben, con el indice, en un numero de JS exacto.
const GENERATION_MASK: u32 = 0x1f_ffff;

/// El lado de WebAssembly de la recoleccion de un realm (ver [`rsm_js::Embedder`]).
struct Tracer(std::rc::Weak<RefCell<St>>);

impl Embedder for Tracer {
    fn begin(&mut self) -> bool {
        let Some(st) = self.0.upgrade() else { return false };
        let Ok(mut st) = st.try_borrow_mut() else { return false };
        let st = &mut *st;
        let Some(store) = &st.store else { return false };
        let mut marks = store.mark_start();
        store.mark(&mut marks, Node::Tag(st.js_tag));
        st.marks = Some(marks);
        true
    }

    fn trace(&mut self, marked: &dyn Fn(Slot) -> bool, keep: &mut Vec<Slot>) {
        let Some(st) = self.0.upgrade() else { return };
        let mut st = st.borrow_mut();
        let st = &mut *st;
        let (Some(store), Some(marks)) = (&st.store, &mut st.marks) else { return };
        // Lo que el script alcanza de WebAssembly. Alcanzar la funcion importada o el valor de un
        // `externref` no alcanza nada del almacen.
        for (&n, &slot) in &st.values {
            if !matches!(n, Node::Extern(_) | Node::Import(_)) && !marks.reached(n) && marked(slot) {
                store.mark(marks, n);
            }
        }
        for (m, slot) in st.bufs.iter().chain(st.sbufs.iter()) {
            if !marks.reached(Node::Memory(m)) && marked(slot) {
                store.mark(marks, Node::Memory(m));
            }
        }
        store.mark_run(marks);
        // Lo que el almacen alcanza retiene su valor de JS.
        for n in marks.take_fresh() {
            keep.extend(st.values.get(&n).copied());
            if let Node::Memory(m) = n {
                keep.extend(st.bufs.get(m).map(|(s, _)| s));
                keep.extend(st.sbufs.get(m).map(|(s, _)| s));
            }
        }
    }

    fn sweep(&mut self, marked: &dyn Fn(Slot) -> bool, free: &mut Vec<Slot>) {
        let Some(st) = self.0.upgrade() else { return };
        let mut st = st.borrow_mut();
        let st = &mut *st;
        let (Some(store), Some(marks)) = (&mut st.store, st.marks.take()) else { return };
        store.sweep(&marks);
        st.forget(&marks, marked, free);
    }

    fn gone(&self) -> bool {
        self.0.strong_count() == 0
    }
}

/// Casilla nueva para `v`, registrando el realm en el recolector con la primera.
fn embed(st: &S, rt: &mut Runtime, v: Value) -> Slot {
    let known = st.borrow().embedder;
    let id = known.unwrap_or_else(|| {
        let id = rt.add_embedder(Box::new(Tracer(Rc::downgrade(st))));
        st.borrow_mut().embedder = Some(id);
        id
    });
    rt.embed(id, v)
}

/// Guarda `v` como el valor de JS de `n` y lo devuelve protegido, como [`value_of`].
fn set_value(st: &S, rt: &mut Runtime, n: Node, v: Value) -> Value {
    let slot = embed(st, rt, v);
    if let Some(old) = st.borrow_mut().values.insert(n, slot) {
        rt.unembed(old);
    }
    rt.embedded(slot).unwrap_or(v)
}

/// El valor de JS de `n`, protegido mientras lo tenga la nativa.
fn value_of(st: &S, rt: &mut Runtime, n: Node) -> Option<Value> {
    let slot = st.borrow().values.get(&n).copied()?;
    rt.embedded(slot)
}

fn buffer_of(st: &S, rt: &mut Runtime, m: u32) -> Option<Value> {
    let (slot, _) = st.borrow().bufs.get(m)?;
    rt.embedded(slot)
}

fn set_buffer(st: &S, rt: &mut Runtime, m: u32, b: Value) {
    let slot = embed(st, rt, b);
    if let Some(old) = st.borrow_mut().bufs.set(m, Some((slot, 0))) {
        rt.unembed(old);
    }
}

/// Asa que ve `wasm.js`: el indice y, encima, cuantas veces se ha soltado su hueco, para que una vieja
/// no nombre nunca lo que ahora lo ocupa.
fn handle_value(store: &Store, n: Node) -> Value {
    let i = match n {
        Node::Func(i) | Node::Memory(i) | Node::Table(i) | Node::Global(i) | Node::Tag(i) | Node::Exn(i) => i,
        _ => u32::MAX,
    };
    Value::number((u64::from(store.generation(n) & GENERATION_MASK) << 32 | u64::from(i)) as f64)
}

/// El indice de un asa de `wasm.js` si su hueco sigue siendo el mismo.
fn current(st: &S, v: Value, node: fn(u32) -> Node) -> Option<u32> {
    let h = wide_handle(v)?;
    let i = h as u32;
    let generation = st.borrow().store.as_ref()?.generation(node(i)) & GENERATION_MASK;
    (u64::from(generation) == h >> 32).then_some(i)
}

/// Asa exacta (entero de 0 a 2^53-1) o `None`.
fn wide_handle(v: Value) -> Option<u64> {
    let n = v.as_number()?;
    (n.fract() == 0.0 && (0.0..9_007_199_254_740_992.0).contains(&n)).then_some(n as u64)
}

/// Apunta lo reservado desde que el presupuesto iba por `before` (ver [`note_reserved`]).
fn note_since(st: &S, rt: &mut Runtime, before: u64) {
    note_reserved(st, rt, budget().used().saturating_sub(before));
}

/// Lo reservado es presion para el recolector, que no ve esta memoria.
fn note_reserved(st: &S, rt: &mut Runtime, n: u64) {
    if n > 0 {
        rt.external_pressure(usize::try_from(n).unwrap_or(usize::MAX));
        let mut s = st.borrow_mut();
        s.since_forced = s.since_forced.saturating_add(n);
    }
}

/// Tras un «no» del presupuesto: recoge, si desde la ultima vez se ha reservado algo, y dice si vale la
/// pena reintentar.
fn collected(st: &S, rt: &mut Runtime) -> bool {
    if st.borrow().since_forced < COLLECT_STEP {
        return false;
    }
    rt.collect_garbage();
    st.borrow_mut().since_forced = 0;
    true
}

/// `try_charge` con la recoleccion y el reintento de [`collected`].
fn charge(st: &S, rt: &mut Runtime, n: u64) -> bool {
    let ok = budget().try_charge(n) || collected(st, rt) && budget().try_charge(n);
    if ok {
        note_reserved(st, rt, n);
    }
    ok
}

fn err(rt: &mut Runtime, msg: &str) -> HostResult {
    rt.string(msg).map_err(|_| Value::UNDEFINED)
}

/// Saca el almacen del estado, lo usa y lo devuelve. `None` si no esta (no deberia pasar: siempre vuelve
/// antes de que corra JS).
fn with_store<R>(st: &S, f: impl FnOnce(&mut Store) -> R) -> Option<R> {
    let mut store = st.borrow_mut().store.take()?;
    let r = f(&mut store);
    st.borrow_mut().store = Some(store);
    Some(r)
}

fn no_store(cx: &Cx, rt: &mut Runtime) -> Value {
    cx.type_error(rt, "WebAssembly is busy")
}

// ---------- codigos de tipos para wasm.js ----------

/// Codigo de conversion de un tipo: `i` i32, `I` i64, `f` f32, `F` f64, `v` v128, `x` referencia.
fn code(t: ValType) -> char {
    match t {
        ValType::I32 => 'i',
        ValType::I64 => 'I',
        ValType::F32 => 'f',
        ValType::F64 => 'F',
        ValType::V128 => 'v',
        ValType::Ref(_) => 'x',
    }
}

fn codes(ts: &[ValType]) -> String {
    ts.iter().map(|t| code(*t)).collect()
}

/// Tipo de valor de la API JS (`'i32'`, `'externref'`...).
fn parse_type(s: &str) -> Option<ValType> {
    Some(match s {
        "i32" => ValType::I32,
        "i64" => ValType::I64,
        "f32" => ValType::F32,
        "f64" => ValType::F64,
        "v128" => ValType::V128,
        "externref" => ValType::EXTERNREF,
        "anyfunc" | "funcref" => ValType::FUNCREF,
        "anyref" => ValType::Ref(RefType { nullable: true, heap: HeapType::Any }),
        "eqref" => ValType::Ref(RefType { nullable: true, heap: HeapType::Eq }),
        "i31ref" => ValType::Ref(RefType { nullable: true, heap: HeapType::I31 }),
        "structref" => ValType::Ref(RefType { nullable: true, heap: HeapType::Struct }),
        "arrayref" => ValType::Ref(RefType { nullable: true, heap: HeapType::Array }),
        "exnref" => ValType::Ref(RefType::EXNREF),
        _ => return None,
    })
}

fn type_name(t: ValType) -> &'static str {
    match t {
        ValType::I32 => "i32",
        ValType::I64 => "i64",
        ValType::F32 => "f32",
        ValType::F64 => "f64",
        ValType::V128 => "v128",
        ValType::Ref(r) => match r.heap {
            HeapType::Func | HeapType::NoFunc | HeapType::Concrete(_) => "funcref",
            HeapType::Extern | HeapType::NoExtern => "externref",
            HeapType::Exn | HeapType::NoExn => "exnref",
            _ => "anyref",
        },
    }
}

// ---------- conversiones ----------

/// JS -> WebAssembly para el tipo `t` (canonico) desde `flat[*k..]`. `Err` con el mensaje del TypeError.
fn to_val(st: &S, store: &mut Store, rt: &mut Runtime, t: ValType, flat: &[Value], k: &mut usize) -> Result<Val, String> {
    let mut next = || {
        let v = flat.get(*k).copied().unwrap_or(Value::UNDEFINED);
        *k += 1;
        v
    };
    let num = |v: Value| v.as_number().unwrap_or(0.0);
    Ok(match t {
        ValType::I32 => Val::I32(num(next()) as i64 as i32),
        ValType::I64 => {
            let lo = num(next()) as u64 & 0xffff_ffff;
            let hi = num(next()) as u64 & 0xffff_ffff;
            Val::I64(((hi << 32) | lo) as i64)
        }
        ValType::F32 => Val::F32((num(next()) as f32).to_bits()),
        ValType::F64 => Val::F64(num(next()).to_bits()),
        ValType::V128 => return Err("type incompatibility when transforming from/to JS".into()),
        ValType::Ref(rt_) => {
            let v = next();
            let h = store.heap_hierarchy(rt_.heap);
            let val = if v.is_null() {
                match h {
                    Hierarchy::Func => Val::FuncRef(None),
                    Hierarchy::Exn => Val::ExnRef(None),
                    _ => Val::ExternRef(None),
                }
            } else {
                match h {
                    Hierarchy::Exn => return Err("type incompatibility when transforming from/to JS".into()),
                    Hierarchy::Func => match st.borrow().by_bits.get(&v.bits()) {
                        Some(Node::Func(f)) => Val::FuncRef(Some(*f)),
                        _ => return Err("type incompatibility when transforming from/to JS".into()),
                    },
                    _ => {
                        let gc = st.borrow().by_bits.get(&v.bits()).copied();
                        match gc {
                            Some(Node::Object(raw)) => Val::AnyRef(raw),
                            _ => match v.as_number() {
                                Some(n) if n.fract() == 0.0 && (-1_073_741_824.0..1_073_741_824.0).contains(&n) => rsm_wasm::i31_ref(n as i32),
                                _ => Val::ExternRef(Some(extern_handle(st, rt, v)?)),
                            },
                        }
                    }
                }
            };
            if !store.val_matches(&val, t) {
                return Err("type incompatibility when transforming from/to JS".into());
            }
            val
        }
    })
}

fn extern_handle(st: &S, rt: &mut Runtime, v: Value) -> Result<u32, String> {
    if let Some(Node::Extern(h)) = st.borrow().extern_ids.get(&v.bits()) {
        return Ok(*h);
    }
    let h = {
        let mut s = st.borrow_mut();
        if s.externs.len() - s.free_externs.len() >= MAX_EXTERNS {
            return Err("too many JavaScript values held by WebAssembly".into());
        }
        let h = s.free_externs.pop().unwrap_or_else(|| {
            s.externs.push(None);
            s.externs.len() as u32 - 1
        });
        s.externs[h as usize] = Some(v.bits());
        s.extern_ids.insert(v.bits(), Node::Extern(h));
        h
    };
    set_value(st, rt, Node::Extern(h), v);
    Ok(h)
}

/// WebAssembly -> JS: anade a `out` la codificacion de `v` (dos numeros para un i64).
fn to_js(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, v: &Val, out: &mut Vec<Value>) -> Res<()> {
    match v {
        Val::I32(x) => out.push(Value::number(*x as f64)),
        Val::I64(x) => {
            out.push(Value::number((*x as u64 & 0xffff_ffff) as f64));
            out.push(Value::number((*x as u64 >> 32) as f64));
        }
        Val::F32(b) => out.push(Value::number(f32::from_bits(*b) as f64)),
        Val::F64(b) => out.push(Value::number(f64::from_bits(*b))),
        Val::V128(_) => return Err(cx.type_error(rt, "type incompatibility when transforming from/to JS")),
        Val::FuncRef(None) | Val::ExternRef(None) | Val::ExnRef(None) | Val::AnyRef(0) => out.push(Value::NULL),
        Val::FuncRef(Some(f)) => {
            let w = func_wrapper(cx, st, store, rt, *f)?;
            out.push(w);
        }
        Val::ExternRef(Some(h)) => {
            let x = value_of(st, rt, Node::Extern(*h)).unwrap_or(Value::UNDEFINED);
            out.push(x);
        }
        Val::AnyRef(raw) => match store.ref_kind(*raw) {
            RefKind::Null => out.push(Value::NULL),
            RefKind::I31(n) => out.push(Value::number(n as f64)),
            RefKind::Host(h) => {
                let x = value_of(st, rt, Node::Extern(h)).unwrap_or(Value::UNDEFINED);
                out.push(x);
            }
            RefKind::Struct | RefKind::Array => {
                let w = gc_wrapper(cx, st, store, rt, *raw)?;
                out.push(w);
            }
        },
        Val::ExnRef(Some(_)) => return Err(cx.type_error(rt, "type incompatibility when transforming from/to JS")),
    }
    Ok(())
}

/// Los ayudantes de `wasm.js` (con el guion ya corrido; si no, `undefined`).
fn helper(cx: &Cx, rt: &mut Runtime, i: u32) -> Value {
    let all = cx.misc(rt, "wasmHelpers");
    if !all.is_object() {
        return Value::UNDEFINED;
    }
    rt.get_index(all, i).unwrap_or(Value::UNDEFINED)
}

const CALL_IMPORT: u32 = 0;
const WRAP_FUNC: u32 = 1;
const WRAP_GC: u32 = 2;
const WRAP_EXN: u32 = 3;
const WRAP_OBJECT: u32 = 4;
const SHARE_INFO: u32 = 5;

/// Envoltorio JS (Exported Function) de una funcion del almacen, siempre el mismo. Una funcion de JS
/// importada y reexportada tambien se envuelve, como pide la API JS (su `name` es el indice de la funcion
/// del anfitrion).
fn func_wrapper(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, f: u32) -> Res<Value> {
    if let Some(w) = value_of(st, rt, Node::Func(f)) {
        return Ok(w);
    }
    let (name, ft) = match store.func_origin(f) {
        Some(Err(id)) => (id, store.func_type(f).cloned().unwrap_or_default()),
        Some(Ok(idx)) => (idx, store.func_type(f).cloned().unwrap_or_default()),
        None => return Ok(Value::NULL),
    };
    let wrap = helper(cx, rt, WRAP_FUNC);
    let n = rt.string(&name.to_string()).map_err(|e| cx.jerr(e))?;
    let p = rt.string(&codes(&ft.params)).map_err(|e| cx.jerr(e))?;
    let r = rt.string(&codes(&ft.results)).map_err(|e| cx.jerr(e))?;
    let h = handle_value(store, Node::Func(f));
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[h, n, p, r])?;
    st.borrow_mut().by_bits.insert(w.bits(), Node::Func(f));
    Ok(set_value(st, rt, Node::Func(f), w))
}

/// Envoltorio JS opaco de un objeto de GC (siempre el mismo).
fn gc_wrapper(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, raw: u64) -> Res<Value> {
    if let Some(w) = value_of(st, rt, Node::Object(raw)) {
        return Ok(w);
    }
    let wrap = helper(cx, rt, WRAP_GC);
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[])?;
    store.gc_hold(raw);
    st.borrow_mut().by_bits.insert(w.bits(), Node::Object(raw));
    Ok(set_value(st, rt, Node::Object(raw), w))
}

/// `WebAssembly.Exception` de una excepcion del almacen (siempre el mismo objeto).
fn exn_wrapper(cx: &Cx, st: &S, rt: &mut Runtime, e: u32) -> Res<Value> {
    if let Some(w) = value_of(st, rt, Node::Exn(e)) {
        return Ok(w);
    }
    let wrap = helper(cx, rt, WRAP_EXN);
    // Sin envoltorio aun, nada mas la retiene mientras se crea.
    let Some((pinned, h)) = with_store(st, |s| (s.pin(Node::Exn(e)), handle_value(s, Node::Exn(e)))) else { return Err(no_store(cx, rt)) };
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[h]).map(|w| {
        st.borrow_mut().by_bits.insert(w.bits(), Node::Exn(e));
        set_value(st, rt, Node::Exn(e), w)
    });
    with_store(st, |s| s.unpin(pinned));
    w
}

/// El `Memory`, `Table`, `Global` o `Tag` de `i` (siempre el mismo), creado si hace falta.
fn object_wrapper(cx: &Cx, st: &S, rt: &mut Runtime, k: Ext, i: u32) -> Res<Value> {
    let n = k.node(i);
    if let Some(w) = value_of(st, rt, n) {
        return Ok(w);
    }
    let wrap = helper(cx, rt, WRAP_OBJECT);
    let kind = match k {
        Ext::Memory => "Memory",
        Ext::Table => "Table",
        Ext::Global => "Global",
        Ext::Tag => "Tag",
    };
    // Fijado antes de reservar nada: sin envoltorio aun, puede que nada lo retenga.
    let Some((pinned, h)) = with_store(st, |s| (s.pin(n), handle_value(s, n))) else { return Err(no_store(cx, rt)) };
    let w = rt.string(kind).map_err(|e| cx.jerr(e)).and_then(|kind| rt.call_raw(wrap, Value::UNDEFINED, &[kind, h])).map(|w| set_value(st, rt, n, w));
    with_store(st, |s| s.unpin(pinned));
    w
}

fn flat_array(cx: &Cx, rt: &mut Runtime, v: &[Value]) -> Res<Value> {
    rt.array(v).map_err(|e| cx.jerr(e))
}

fn read_flat(cx: &Cx, rt: &mut Runtime, a: Value) -> Res<Vec<Value>> {
    if !rt.is_array_value(a) {
        return Ok(Vec::new());
    }
    let n = get(cx, rt, a, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut out = Vec::with_capacity((n as usize).min(1 << 16));
    for i in 0..n.min(1 << 20) {
        out.push(rt.get_index(a, i).map_err(|e| cx.jerr(e))?);
    }
    Ok(out)
}

// ---------- ejecucion: prestamo de memorias y anfitrion ----------

/// Anfitrion del almacen mientras corre WebAssembly llamado desde JS.
struct WasmHost<'a> {
    cx: &'a Cx,
    st: &'a S,
    rt: &'a mut Runtime,
    /// Memorias prestadas, en el orden de sus prestamos en `loans`.
    mems: &'a mut Vec<u32>,
    loans: &'a mut WasmLoans,
}

/// Presta al almacen las memorias con `ArrayBuffer` que aun no lo estan (todas al entrar; despues, las
/// que aparezcan en una importacion de JS, como la de otra instancia creada alli). `false` si alguna no
/// se puede prestar.
fn lend_new(st: &S, rt: &mut Runtime, store: &mut Store, mems: &mut Vec<u32>, loans: &mut WasmLoans) -> bool {
    let pending: Vec<u32> = st.borrow().bufs.iter().map(|(m, _)| m).filter(|m| !mems.contains(m)).collect();
    for m in pending {
        let Some(b) = buffer_of(st, rt, m) else { continue };
        let Some(k) = rt.lend_more(loans, b) else { return false };
        mems.push(m);
        if let Some(d) = store.memory_data_mut(m) {
            *d = std::mem::take(&mut loans.loans()[k].bytes);
        }
    }
    true
}

impl WasmHost<'_> {
    fn call_import(&mut self, store: &mut Store, id: u32, args: &[Val]) -> Result<Vec<Val>, Trap> {
        let (cx, st) = (self.cx, self.st);
        let rt = &mut *self.rt;
        let ft = st.borrow().imports.get(id as usize).cloned().flatten();
        let (Some(func), Some(ft)) = (value_of(st, rt, Node::Import(id)), ft) else {
            return Err(Trap::new(TrapKind::Host("unknown import".into())));
        };
        // Argumentos a JS antes de soltar el almacen (las referencias lo necesitan).
        let mut flat = Vec::new();
        for a in args {
            if let Err(e) = to_js(cx, st, store, rt, a, &mut flat) {
                return Err(js_exception(cx, st, store, rt, e));
            }
        }
        // La memoria vuelve a JS y el almacen al estado mientras corre la importacion.
        for (k, m) in self.mems.iter().enumerate() {
            if let Some(d) = store.memory_data_mut(*m) {
                self.loans.loans()[k].bytes = std::mem::take(d);
            }
        }
        let real = std::mem::replace(store, Store::new());
        st.borrow_mut().store = Some(Box::new(real));
        let mems = &self.mems[..];
        let call_import = helper(cx, rt, CALL_IMPORT);
        let res = rt.show_wasm_loans(self.loans.loans(), |rt, nuevos| {
            for (k, n) in nuevos.iter().enumerate() {
                if let Some(nb) = n {
                    set_buffer(st, rt, mems[k], *nb);
                }
            }
            let r = (|| -> Res<Vec<Value>> {
                let fa = flat_array(cx, rt, &flat)?;
                let p = rt.string(&codes(&ft.params)).map_err(|e| cx.jerr(e))?;
                let q = rt.string(&codes(&ft.results)).map_err(|e| cx.jerr(e))?;
                let out = rt.call_raw(call_import, Value::UNDEFINED, &[func, p, q, fa])?;
                read_flat(cx, rt, out)
            })();
            let current = mems.iter().map(|&m| buffer_of(st, rt, m).unwrap_or(Value::UNDEFINED)).collect();
            (r, current)
        });
        // De vuelta: el almacen y la memoria (si JS la hizo crecer, la nueva).
        match st.borrow_mut().store.take() {
            Some(s) => *store = *s,
            None => return Err(Trap::new(TrapKind::Host("WebAssembly store lost".into()))),
        }
        for (k, m) in self.mems.iter().enumerate() {
            let loan = &mut self.loans.loans()[k];
            if !loan.bytes.is_empty()
                && let Some(d) = store.memory_data_mut(*m)
            {
                *d = std::mem::take(&mut loan.bytes);
            }
        }
        // Memorias que JS ha hecho visibles durante la importacion: tambien se prestan.
        if !lend_new(st, rt, store, self.mems, self.loans) {
            return Err(Trap::new(TrapKind::Host("WebAssembly memory is not available".into())));
        }
        let out = match res {
            Ok(v) => v,
            Err(e) => return Err(js_exception(cx, st, store, rt, e)),
        };
        let mut vals = Vec::with_capacity(ft.results.len());
        let mut k = 0;
        for &t in &ft.results {
            match to_val(st, store, rt, t, &out, &mut k) {
                Ok(v) => vals.push(v),
                Err(m) => {
                    let e = cx.type_error(rt, &m);
                    return Err(js_exception(cx, st, store, rt, e));
                }
            }
        }
        Ok(vals)
    }
}

impl Host for WasmHost<'_> {
    fn call(&mut self, store: &mut Store, id: u32, args: &[Val]) -> Result<Vec<Val>, Trap> {
        // Un bucle de WebAssembly que llama mucho no puede ir reteniendo lo de cada llamada.
        let mark = self.rt.temporaries();
        let r = self.call_import(store, id, args);
        self.rt.release_temporaries(mark);
        r
    }

    /// `memory.atomic.wait` solo en un worker, como `Atomics.wait`.
    fn can_block(&self) -> bool {
        self.rt.can_block()
    }

    fn check_interrupt(&mut self) -> Result<(), Trap> {
        match self.rt.poll_interrupt() {
            Ok(()) => Ok(()),
            Err(v) => {
                let v = self.rt.root(v);
                self.st.borrow_mut().term = Some(v);
                Err(Trap::new(TrapKind::Interrupted))
            }
        }
    }
}

/// Un valor lanzado por JS dentro de WebAssembly: interrupcion (se propaga al salir), un
/// `WebAssembly.Exception` (su excepcion) o cualquier otro valor (excepcion con la etiqueta de JS).
fn js_exception(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, e: Value) -> Trap {
    if cx.is_term(e) {
        let e = rt.root(e);
        st.borrow_mut().term = Some(e);
        return Trap::new(TrapKind::Interrupted);
    }
    if let Some(Node::Exn(id)) = st.borrow().by_bits.get(&e.bits()) {
        return Trap::new(TrapKind::Exception(*id));
    }
    let tag = st.borrow().js_tag;
    match extern_handle(st, rt, e) {
        Ok(h) => Trap::new(TrapKind::Exception(store.alloc_exception(tag, &[Val::ExternRef(Some(h))]))),
        Err(m) => Trap::new(TrapKind::Host(m)),
    }
}

/// Corre `f` sobre el almacen con las memorias prestadas desde sus `ArrayBuffer`. Lo que se tome de JS
/// para ello deja de estar protegido al volver: una recoleccion forzada despues (ver [`collected`]) no lo
/// retiene.
fn run<R>(cx: &Cx, st: &S, rt: &mut Runtime, f: impl FnOnce(&mut Store, &mut WasmHost) -> R) -> Res<R> {
    let mut out = None;
    let done = rt.releasing(|rt| {
        out = Some(run_lent(cx, st, rt, f)?);
        Ok(Value::UNDEFINED)
    });
    match (done, out) {
        (Ok(_), Some(r)) => Ok(r),
        (Err(e), _) => Err(e),
        (Ok(_), None) => Err(no_store(cx, rt)),
    }
}

fn run_lent<R>(cx: &Cx, st: &S, rt: &mut Runtime, f: impl FnOnce(&mut Store, &mut WasmHost) -> R) -> Res<R> {
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let ((r, mems), backs) = rt.with_wasm_loans(|rt, loans| {
        let mut mems = Vec::new();
        if !lend_new(st, rt, &mut store, &mut mems, loans) {
            for (k, m) in mems.iter().enumerate() {
                if let Some(d) = store.memory_data_mut(*m) {
                    loans.loans()[k].bytes = std::mem::take(d);
                }
            }
            return (None, mems);
        }
        let mut host = WasmHost { cx, st, rt, mems: &mut mems, loans };
        let r = f(&mut store, &mut host);
        for (k, m) in mems.iter().enumerate() {
            if let Some(d) = store.memory_data_mut(*m) {
                loans.loans()[k].bytes = std::mem::take(d);
            }
        }
        (Some(r), mems)
    });
    for (k, b) in backs.into_iter().enumerate() {
        if let Err(data) = b
            && !data.is_empty()
        {
            // Crecio mientras corria WebAssembly: el buffer viejo ya esta separado; otro con los bytes.
            match rt.wasm_memory_buffer(data) {
                Ok(nb) => set_buffer(st, rt, mems[k], nb),
                Err(_) => {
                    let old = st.borrow_mut().bufs.set(mems[k], None);
                    if let Some(old) = old {
                        rt.unembed(old);
                    }
                }
            }
        }
    }
    st.borrow_mut().store = Some(store);
    r.ok_or_else(|| cx.type_error(rt, "WebAssembly memory is not available"))
}

/// Trampa a la API JS: interrupcion pendiente, excepcion (de JS o de WebAssembly) o error.
fn trap_to_js(cx: &Cx, st: &S, rt: &mut Runtime, t: Trap) -> HostResult {
    match t.kind {
        TrapKind::Interrupted => match st.borrow_mut().term.take() {
            Some(v) => Err(v.get(rt)),
            None => err(rt, "R:interrupted"),
        },
        TrapKind::Exception(e) => {
            let tag = st.borrow().js_tag;
            let info = with_store(st, |s| (s.exception_tag(e), s.exception(e)));
            match info {
                Some((Some(t), Some((_, vals)))) if t == tag => {
                    let v = match vals.first() {
                        Some(Val::ExternRef(Some(h))) => value_of(st, rt, Node::Extern(*h)).unwrap_or(Value::UNDEFINED),
                        _ => Value::UNDEFINED,
                    };
                    Err(v)
                }
                _ => Err(exn_wrapper(cx, st, rt, e)?),
            }
        }
        TrapKind::StackExhausted => err(rt, "G:Maximum call stack size exceeded"),
        TrapKind::OutOfMemory => err(rt, "G:Out of memory"),
        TrapKind::Host(m) => err(rt, &format!("R:{m}")),
        _ => err(rt, &format!("R:{t}")),
    }
}

// ---------- nativas ----------

fn arg_num(call: &CallInfo, i: usize) -> f64 {
    call.arg(i).as_number().unwrap_or(f64::NAN)
}

/// Asa exacta (entero de 0 a 2^32-1) o `None`.
fn strict(v: Value) -> Option<u32> {
    let n = v.as_number()?;
    (n.fract() == 0.0 && (0.0..=u32::MAX as f64).contains(&n)).then_some(n as u32)
}

/// Indice de `v` si es el asa vigente de un objeto del tipo `k` que JS tiene.
fn exposed(st: &S, v: Value, k: Ext) -> Option<u32> {
    let node = match k {
        Ext::Table => Node::Table,
        Ext::Memory => Node::Memory,
        Ext::Global => Node::Global,
        Ext::Tag => Node::Tag,
    };
    current(st, v, node).filter(|&i| st.borrow().values.contains_key(&node(i)))
}

/// Los bytes de un modulo: un `ArrayBuffer` o una vista. Sobre memoria compartida, como Chrome, solo
/// valen las vistas tipadas (se copian): ni el `SharedArrayBuffer` a secas ni un `DataView`.
fn module_bytes(rt: &Runtime, v: Value) -> Option<std::borrow::Cow<'_, [u8]>> {
    if rt.is_shared_source(v) && matches!(rt.typed_array_type(v), None | Some("DataView")) {
        return None;
    }
    rt.allow_shared_bytes(v)
}

fn compile(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(bytes) = module_bytes(rt, call.arg(0)).map(|b| b.into_owned()) else {
        return err(rt, "T:WebAssembly.Module(): Argument 0 must be a buffer source");
    };
    if !crate::scripts::wasm_allowed(cx) {
        return err(
            rt,
            "C:WebAssembly.Module(): Refused to compile or instantiate WebAssembly module because 'wasm-unsafe-eval' is not an allowed source of script in the following Content Security Policy directive",
        );
    }
    if bytes.len() > MAX_MODULE_BYTES {
        return err(rt, "G:WebAssembly.Module(): Module too large");
    }
    if st.borrow().live_modules() >= MAX_MODULES && !(collected(st, rt) && st.borrow().live_modules() < MAX_MODULES) {
        return err(rt, "G:WebAssembly.Module(): too many modules");
    }
    // El modulo compilado vive mientras se alcance y se cobra al presupuesto del proceso: antes de
    // compilar, una estimacion por el tamano de la entrada; despues, lo que ocupa de verdad.
    let guess = estimate_before_compiling(bytes.len());
    if !charge(st, rt, guess) {
        return err(rt, "G:WebAssembly.Module(): Out of memory");
    }
    match rsm_wasm::compile(&bytes) {
        Ok(m) => {
            let cost = m.memory_estimate() as u64;
            if cost > guess && !charge(st, rt, cost - guess) {
                budget().release(guess);
                return err(rt, "G:WebAssembly.Module(): Out of memory");
            }
            if cost < guess {
                budget().release(guess - cost);
            }
            // Con su `Module` desde ya: sin el, el hueco no se soltaria nunca.
            let wrapper = embed(st, rt, call.arg(1));
            let h = st.borrow_mut().add_module(m, cost, Some(wrapper));
            Ok(Value::number(h as f64))
        }
        Err(e) => {
            budget().release(guess);
            err(rt, &format!("C:WebAssembly.Module(): {e}"))
        }
    }
}

/// Lo que se cobra antes de compilar `n` bytes: el binario guardado mas el codigo traducido, que suele
/// ocupar algo mas que el original.
fn estimate_before_compiling(n: usize) -> u64 {
    (n as u64).saturating_mul(2).saturating_add(4096)
}

fn module(st: &S, call: &CallInfo, i: usize) -> Option<Arc<CompiledModule>> {
    let h = wide_handle(call.arg(i))?;
    st.borrow().module(h).map(|m| m.module.clone())
}

fn kind_name(k: ExternKind) -> &'static str {
    match k {
        ExternKind::Func => "function",
        ExternKind::Table => "table",
        ExternKind::Memory => "memory",
        ExternKind::Global => "global",
        ExternKind::Tag => "tag",
    }
}

/// `[[module, name, kind, type, mutable]...]` de las importaciones y `[[name, kind]...]` de las exportaciones.
fn module_info(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = module(st, call, 0) else { return err(rt, "T:invalid module") };
    let mut imps = Vec::new();
    for i in &m.module.imports {
        let (ty, mutable) = match &i.desc {
            ImportDesc::Global(g) => (type_name(g.val), g.mutable),
            _ => ("", false),
        };
        let a = [rt.string(&i.module), rt.string(&i.name), rt.string(kind_name(i.desc.kind())), rt.string(ty)];
        let mut items = Vec::new();
        for x in a {
            items.push(x.map_err(|e| cx.jerr(e))?);
        }
        items.push(Value::boolean(mutable));
        imps.push(rt.array(&items).map_err(|e| cx.jerr(e))?);
    }
    let mut exps = Vec::new();
    for e in &m.module.exports {
        let items = [rt.string(&e.name).map_err(|e| cx.jerr(e))?, rt.string(kind_name(e.kind)).map_err(|e| cx.jerr(e))?];
        exps.push(rt.array(&items).map_err(|e| cx.jerr(e))?);
    }
    let a = rt.array(&imps).map_err(|e| cx.jerr(e))?;
    let b = rt.array(&exps).map_err(|e| cx.jerr(e))?;
    rt.array(&[a, b]).map_err(|e| cx.jerr(e))
}

fn custom_sections(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = module(st, call, 0) else { return err(rt, "T:invalid module") };
    let name = rt.value_to_string(call.arg(1)).map_err(|e| cx.jerr(e))?;
    let mut out = Vec::new();
    for c in m.module.customs.iter().filter(|c| c.name == name) {
        out.push(rt.array_buffer(m.module.custom_bytes(c)).map_err(|e| cx.jerr(e))?);
    }
    rt.array(&out).map_err(|e| cx.jerr(e))
}

/// Instancia el modulo `arg0` con `arg1`: por importacion, la funcion de JS (o envoltorio) o el asa de la
/// tabla, memoria, global o etiqueta (ya comprobadas por `wasm.js`). Devuelve `[instancia, exportaciones]`
/// con `[nombre, tipo, objeto]`.
fn instantiate(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = module(st, call, 0) else { return err(rt, "T:invalid module") };
    if !crate::scripts::wasm_allowed(cx) {
        return err(
            rt,
            "C:WebAssembly.Instance(): Refused to compile or instantiate WebAssembly module because 'wasm-unsafe-eval' is not an allowed source of script in the following Content Security Policy directive",
        );
    }
    let count = |st: &S| with_store(st, |s| s.instance_count()).unwrap_or(0);
    if count(st) >= MAX_INSTANCES && !(collected(st, rt) && count(st) < MAX_INSTANCES) {
        return err(rt, "G:WebAssembly.Instance(): too many instances");
    }
    let items = read_flat(cx, rt, call.arg(1))?;
    if items.len() != m.module.imports.len() {
        return err(rt, "L:WebAssembly.Instance(): wrong number of imports");
    }
    let mut externs = Vec::with_capacity(items.len());
    let tmap = match with_store(st, |s| s.module_types(&m.module)) {
        Some(t) => t,
        None => return Err(no_store(cx, rt)),
    };
    // Las funciones del anfitrion nuevas quedan fijadas hasta que la instancia las retiene.
    let Some(pins) = with_store(st, |s| s.pin_mark()) else { return Err(no_store(cx, rt)) };
    for (imp, &v) in m.module.imports.iter().zip(&items) {
        let e = match &imp.desc {
            ImportDesc::Func(t) => {
                let known = st.borrow().by_bits.get(&v.bits()).copied();
                match known {
                    Some(Node::Func(f)) => Extern::Func(f),
                    _ => {
                        if rt.type_of(v) != ValueType::Function {
                            with_store(st, |s| s.unpin(pins));
                            return err(rt, "L:WebAssembly.Instance(): function import requires a callable");
                        }
                        let id = {
                            let mut s = st.borrow_mut();
                            s.free_imports.pop().unwrap_or_else(|| {
                                s.imports.push(None);
                                s.imports.len() as u32 - 1
                            })
                        };
                        let r = with_store(st, |s| {
                            let f = s.alloc_host_func_canonical(tmap[*t as usize], id);
                            s.pin(Node::Func(f));
                            (f, s.func_type(f).cloned().unwrap_or_default())
                        });
                        let Some((f, ft)) = r else { return Err(no_store(cx, rt)) };
                        st.borrow_mut().imports[id as usize] = Some(ft);
                        set_value(st, rt, Node::Import(id), v);
                        Extern::Func(f)
                    }
                }
            }
            // El tipo sale del modulo, no de `wasm.js`; el asa tiene que ser de ese tipo y conocida por JS.
            desc => {
                let (k, mk): (Ext, fn(u32) -> Extern) = match desc {
                    ImportDesc::Table(_) => (Ext::Table, Extern::Table),
                    ImportDesc::Memory(_) => (Ext::Memory, Extern::Memory),
                    ImportDesc::Global(_) => (Ext::Global, Extern::Global),
                    _ => (Ext::Tag, Extern::Tag),
                };
                match exposed(st, v, k) {
                    Some(h) => mk(h),
                    None => {
                        with_store(st, |s| s.unpin(pins));
                        return err(rt, "L:WebAssembly.Instance(): import is not a WebAssembly object of the right kind");
                    }
                }
            }
        };
        externs.push(e);
    }
    let mut before = budget().used();
    let mut r = run(cx, st, rt, |store, host| store.instantiate(&m, &externs, host));
    if matches!(r, Ok(Err(InstantiateError::Resource(_)))) && collected(st, rt) {
        before = budget().used();
        r = run(cx, st, rt, |store, host| store.instantiate(&m, &externs, host));
    }
    note_since(st, rt, before);
    let made = match r {
        Ok(Ok(i)) => Ok(i),
        Ok(Err(InstantiateError::Link(msg))) => Err(err(rt, &format!("L:WebAssembly.Instance(): {msg}"))),
        Ok(Err(InstantiateError::Resource(msg))) => Err(err(rt, &format!("G:WebAssembly.Instance(): {msg}"))),
        Ok(Err(InstantiateError::Trap(t))) => Err(trap_to_js(cx, st, rt, t)),
        Err(e) => Err(Err(e)),
    };
    let inst = match made {
        Ok(i) => i,
        Err(out) => {
            with_store(st, |s| s.unpin(pins));
            return out;
        }
    };
    // La instancia queda fijada hasta que sus exportaciones estan en manos de `wasm.js`.
    with_store(st, |s| s.pin(Node::Instance(inst)));
    let out = export_list(cx, st, rt, inst);
    with_store(st, |s| s.unpin(pins));
    out
}

fn export_list(cx: &Cx, st: &S, rt: &mut Runtime, inst: u32) -> HostResult {
    let exports = with_store(st, |s| s.exports(inst).to_vec()).unwrap_or_default();
    let mut out = Vec::with_capacity(exports.len());
    for (name, e) in exports {
        let (kind, v) = match e {
            Extern::Func(f) => {
                let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
                let w = func_wrapper(cx, st, &mut store, rt, f);
                st.borrow_mut().store = Some(store);
                ("function", w?)
            }
            Extern::Table(t) => ("table", object_wrapper(cx, st, rt, Ext::Table, t)?),
            Extern::Memory(mm) => {
                let w = object_wrapper(cx, st, rt, Ext::Memory, mm)?;
                ensure_buffer(cx, st, rt, mm)?;
                ("memory", w)
            }
            Extern::Global(g) => ("global", object_wrapper(cx, st, rt, Ext::Global, g)?),
            Extern::Tag(t) => ("tag", object_wrapper(cx, st, rt, Ext::Tag, t)?),
        };
        let items = [rt.string(&name).map_err(|e| cx.jerr(e))?, rt.string(kind).map_err(|e| cx.jerr(e))?, v];
        out.push(rt.array(&items).map_err(|e| cx.jerr(e))?);
    }
    let ex = rt.array(&out).map_err(|e| cx.jerr(e))?;
    rt.array(&[Value::number(inst as f64), ex]).map_err(|e| cx.jerr(e))
}

/// Llama a la funcion del almacen `arg0` con los argumentos planos `arg1`; resultados planos.
fn call_func(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(f) = current(st, call.arg(0), Node::Func).filter(|&f| st.borrow().values.contains_key(&Node::Func(f))) else {
        return err(rt, "T:invalid function");
    };
    let flat = read_flat(cx, rt, call.arg(1))?;
    let Some(ft) = with_store(st, |s| s.func_type(f).cloned()) else { return Err(no_store(cx, rt)) };
    let Some(ft) = ft else { return err(rt, "T:invalid function") };
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let mut args = Vec::with_capacity(ft.params.len());
    let mut k = 0;
    let mut bad = None;
    for &t in &ft.params {
        match to_val(st, &mut store, rt, t, &flat, &mut k) {
            Ok(v) => args.push(v),
            Err(m) => {
                bad = Some(m);
                break;
            }
        }
    }
    st.borrow_mut().store = Some(store);
    if let Some(m) = bad {
        return Err(cx.type_error(rt, &m));
    }
    let before = budget().used();
    let r = run(cx, st, rt, |store, host| store.call(f, &args, host));
    note_since(st, rt, before);
    let r = r?;
    match r {
        Ok(vals) => {
            let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
            let mut out = Vec::new();
            let mut res = Ok(());
            for v in &vals {
                res = to_js(cx, st, &mut store, rt, v, &mut out);
                if res.is_err() {
                    break;
                }
            }
            st.borrow_mut().store = Some(store);
            res?;
            flat_array(cx, rt, &out)
        }
        Err(t) => trap_to_js(cx, st, rt, t),
    }
}

/// Crea el `ArrayBuffer` de una memoria si aun no lo tiene (los bytes pasan a el). De una compartida,
/// un `SharedArrayBuffer` sobre la misma memoria, otro si ha crecido (el viejo conserva su longitud).
fn ensure_buffer(cx: &Cx, st: &S, rt: &mut Runtime, m: u32) -> Res<Value> {
    let shared = with_store(st, |s| s.shared_memory(m).cloned()).flatten();
    if let Some(sm) = shared {
        let len = sm.len();
        let old = st.borrow().sbufs.get(m);
        if let Some((slot, l)) = old
            && l == len
            && let Some(b) = rt.embedded(slot)
        {
            return Ok(b);
        }
        let b = rt.shared_array_buffer(sm, true);
        let slot = embed(st, rt, b);
        st.borrow_mut().sbufs.set(m, Some((slot, len)));
        if let Some((old, _)) = old {
            rt.unembed(old);
        }
        return Ok(b);
    }
    if let Some(b) = buffer_of(st, rt, m) {
        return Ok(b);
    }
    let Some(data) = with_store(st, |s| s.memory_data_mut(m).map(std::mem::take)) else { return Err(no_store(cx, rt)) };
    let Some(data) = data else { return Err(cx.type_error(rt, "invalid memory")) };
    let b = rt.wasm_memory_buffer(data).map_err(|e| cx.jerr(e))?;
    set_buffer(st, rt, m, b);
    Ok(b)
}

/// `Memory(inicial, maximo, compartida, objeto)`.
fn mem_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let initial = arg_num(call, 0) as u64;
    let max = if call.arg(1).is_undefined() { None } else { Some(arg_num(call, 1) as u64) };
    let shared = call.arg(2) == Value::TRUE && max.is_some();
    let alloc = |rt: &mut Runtime| {
        let before = budget().used();
        let r = with_store(st, |s| s.alloc_memory(initial, max, false, shared));
        note_since(st, rt, before);
        r
    };
    let mut r = alloc(rt);
    if matches!(r, Some(Err(_))) && collected(st, rt) {
        r = alloc(rt);
    }
    match r {
        Some(Ok(m)) => {
            let h = with_store(st, |s| handle_value(s, Node::Memory(m))).unwrap_or(Value::UNDEFINED);
            set_value(st, rt, Node::Memory(m), call.arg(3));
            ensure_buffer(cx, st, rt, m)?;
            Ok(h)
        }
        Some(Err(_)) => err(rt, "G:WebAssembly.Memory(): could not allocate memory"),
        None => Err(no_store(cx, rt)),
    }
}

fn mem_buffer(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = exposed(st, call.arg(0), Ext::Memory) else { return err(rt, "T:invalid memory") };
    ensure_buffer(cx, st, rt, m)
}

/// `Memory.prototype.grow`: si cabe (maximo y presupuesto), separa el buffer actual, crece y crea otro;
/// si no, RangeError sin tocar el buffer.
fn mem_grow(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = exposed(st, call.arg(0), Ext::Memory) else { return err(rt, "T:invalid memory") };
    let delta = arg_num(call, 1) as u64;
    let can = |st: &S| with_store(st, |s| s.memory_can_grow(m, delta)) == Some(true);
    if !can(st) {
        // Si no es el maximo de la memoria, puede ser el presupuesto: se recoge y se mira otra vez.
        let within = with_store(st, |s| s.memory_info(m)).flatten().is_some_and(|(pages, max, m64)| {
            let cap = if m64 { rsm_wasm::limits::MAX_MEMORY64_PAGES } else { rsm_wasm::limits::MAX_MEMORY32_PAGES };
            pages.checked_add(delta).is_some_and(|n| n <= max.unwrap_or(cap).min(cap))
        });
        if !(within && collected(st, rt) && can(st)) {
            return err(rt, "G:WebAssembly.Memory.grow(): Maximum memory size exceeded");
        }
    }
    if let Some(b) = buffer_of(st, rt, m) {
        let Some(data) = rt.wasm_buffer_detach(b) else { return Err(cx.type_error(rt, "WebAssembly memory is not available")) };
        let old = st.borrow_mut().bufs.set(m, None);
        if let Some(old) = old {
            rt.unembed(old);
        }
        if with_store(st, |s| s.memory_data_mut(m).map(|d| *d = data)).is_none() {
            return Err(no_store(cx, rt));
        }
    }
    let before = budget().used();
    let r = with_store(st, |s| s.memory_grow(m, delta)).flatten();
    note_since(st, rt, before);
    ensure_buffer(cx, st, rt, m)?;
    match r {
        Some(old) => Ok(Value::number(old as f64)),
        None => err(rt, "G:WebAssembly.Memory.grow(): Maximum memory size exceeded"),
    }
}

fn mem_info(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = exposed(st, call.arg(0), Ext::Memory) else { return err(rt, "T:invalid memory") };
    let Some(Some((pages, max, m64))) = with_store(st, |s| s.memory_info(m)) else { return err(rt, "T:invalid memory") };
    let max = max.map_or(Value::UNDEFINED, |x| Value::number(x as f64));
    rt.array(&[Value::number(pages as f64), max, Value::boolean(m64)]).map_err(|e| cx.jerr(e))
}

fn conv_one(cx: &Cx, st: &S, rt: &mut Runtime, t: ValType, flat: &[Value]) -> Res<Result<Val, String>> {
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let mut k = 0;
    let r = to_val(st, &mut store, rt, t, flat, &mut k);
    st.borrow_mut().store = Some(store);
    Ok(r)
}

fn val_out(cx: &Cx, st: &S, rt: &mut Runtime, v: &Val) -> HostResult {
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let mut out = Vec::new();
    let r = to_js(cx, st, &mut store, rt, v, &mut out);
    st.borrow_mut().store = Some(store);
    r?;
    flat_array(cx, rt, &out)
}

/// `Table(elemento, inicial, maximo, [valor plano], objeto)`.
fn tab_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let ty = rt.value_to_string(call.arg(0)).map_err(|e| cx.jerr(e))?;
    let Some(ValType::Ref(rt_)) = parse_type(&ty) else {
        return err(rt, "T:WebAssembly.Table(): Descriptor property 'element' must be a WebAssembly reference type");
    };
    let initial = arg_num(call, 1) as u64;
    let max = if call.arg(2).is_undefined() { None } else { Some(arg_num(call, 2) as u64) };
    let flat = read_flat(cx, rt, call.arg(3))?;
    let init = match conv_one(cx, st, rt, ValType::Ref(rt_), &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    let pinned = match init {
        Val::ExternRef(Some(h)) => with_store(st, |s| s.pin(Node::Extern(h))),
        Val::FuncRef(Some(f)) => with_store(st, |s| s.pin(Node::Func(f))),
        _ => None,
    };
    let alloc = |rt: &mut Runtime| {
        let before = budget().used();
        let r = with_store(st, |s| s.alloc_table(rt_, initial, max, false, init));
        note_since(st, rt, before);
        r
    };
    let mut r = alloc(rt);
    if matches!(r, Some(Err(_))) && collected(st, rt) {
        r = alloc(rt);
    }
    if let Some(p) = pinned {
        with_store(st, |s| s.unpin(p));
    }
    match r {
        Some(Ok(t)) => {
            let h = with_store(st, |s| handle_value(s, Node::Table(t))).unwrap_or(Value::UNDEFINED);
            set_value(st, rt, Node::Table(t), call.arg(4));
            Ok(h)
        }
        Some(Err(_)) => err(rt, "G:WebAssembly.Table(): could not allocate table"),
        None => Err(no_store(cx, rt)),
    }
}

fn tab_get(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(t) = exposed(st, call.arg(0), Ext::Table) else { return err(rt, "T:invalid table") };
    let r = with_store(st, |s| s.table_get(t, arg_num(call, 1) as u64));
    match r.flatten() {
        Some(v) => val_out(cx, st, rt, &v),
        None => err(rt, "G:WebAssembly.Table.get(): invalid index"),
    }
}

fn tab_set(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(t) = exposed(st, call.arg(0), Ext::Table) else { return err(rt, "T:invalid table") };
    let Some(Some(et)) = with_store(st, |s| s.table_elem_type(t)) else { return err(rt, "T:invalid table") };
    let flat = read_flat(cx, rt, call.arg(2))?;
    let v = match conv_one(cx, st, rt, ValType::Ref(et), &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    if with_store(st, |s| s.table_set(t, arg_num(call, 1) as u64, v)) == Some(true) {
        Ok(Value::UNDEFINED)
    } else {
        err(rt, "G:WebAssembly.Table.set(): invalid index")
    }
}

fn tab_grow(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(t) = exposed(st, call.arg(0), Ext::Table) else { return err(rt, "T:invalid table") };
    let Some(Some(et)) = with_store(st, |s| s.table_elem_type(t)) else { return err(rt, "T:invalid table") };
    let flat = read_flat(cx, rt, call.arg(2))?;
    let v = match conv_one(cx, st, rt, ValType::Ref(et), &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    let delta = arg_num(call, 1) as u64;
    let grow = |rt: &mut Runtime| {
        let before = budget().used();
        let r = with_store(st, |s| s.table_grow(t, delta, v)).flatten();
        note_since(st, rt, before);
        r
    };
    let pinned = match v {
        Val::ExternRef(Some(h)) => with_store(st, |s| s.pin(Node::Extern(h))),
        Val::FuncRef(Some(f)) => with_store(st, |s| s.pin(Node::Func(f))),
        _ => None,
    };
    let mut r = grow(rt);
    if r.is_none() && collected(st, rt) {
        r = grow(rt);
    }
    if let Some(p) = pinned {
        with_store(st, |s| s.unpin(p));
    }
    match r {
        Some(old) => Ok(Value::number(old as f64)),
        None => err(rt, "G:WebAssembly.Table.grow(): failed to grow table"),
    }
}

fn tab_info(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(t) = exposed(st, call.arg(0), Ext::Table) else { return err(rt, "T:invalid table") };
    let Some((Some(n), Some(et))) = with_store(st, |s| (s.table_size(t), s.table_elem_type(t))) else { return err(rt, "T:invalid table") };
    let name = rt.string(type_name(ValType::Ref(et))).map_err(|e| cx.jerr(e))?;
    rt.array(&[Value::number(n as f64), name]).map_err(|e| cx.jerr(e))
}

/// `Global(tipo, mutable, [valor plano], [modulo, importacion], objeto)`; con `arg3`, el tipo exacto de
/// esa importacion del modulo.
fn glob_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let mutable = rt.to_boolean(call.arg(1));
    let t = if call.arg(3).is_undefined() {
        let ty = rt.value_to_string(call.arg(0)).map_err(|e| cx.jerr(e))?;
        match parse_type(&ty) {
            Some(t) => t,
            None => return err(rt, "T:WebAssembly.Global(): Descriptor property 'value' must be a WebAssembly type"),
        }
    } else {
        let pair = read_flat(cx, rt, call.arg(3))?;
        let mid = pair.first().and_then(|v| wide_handle(*v)).unwrap_or(u64::MAX);
        let idx = pair.get(1).and_then(|v| strict(*v)).unwrap_or(u32::MAX) as usize;
        let found = st.borrow().module(mid).map(|m| m.module.clone());
        let Some(m) = found else { return err(rt, "T:invalid module") };
        let Some(ImportDesc::Global(g)) = m.module.imports.get(idx).map(|i| i.desc.clone()) else { return err(rt, "T:invalid import") };
        let Some(map) = with_store(st, |s| s.module_types(&m.module)) else { return Err(no_store(cx, rt)) };
        Store::canonical_val(&map, g.val)
    };
    let flat = read_flat(cx, rt, call.arg(2))?;
    let v = match conv_one(cx, st, rt, t, &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    let made = with_store(st, |s| {
        let g = s.alloc_global(t, mutable, v);
        (g, handle_value(s, Node::Global(g)))
    });
    match made {
        Some((g, h)) => {
            set_value(st, rt, Node::Global(g), call.arg(4));
            Ok(h)
        }
        None => Err(no_store(cx, rt)),
    }
}

fn glob_get(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(g) = exposed(st, call.arg(0), Ext::Global) else { return err(rt, "T:invalid global") };
    match with_store(st, |s| s.global_get(g)).flatten() {
        Some(v) => val_out(cx, st, rt, &v),
        None => err(rt, "T:invalid global"),
    }
}

fn glob_set(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(g) = exposed(st, call.arg(0), Ext::Global) else { return err(rt, "T:invalid global") };
    let Some(Some(gt)) = with_store(st, |s| s.global_type(g)) else { return err(rt, "T:invalid global") };
    if !gt.mutable {
        return err(rt, "T:WebAssembly.Global.value: Can't set the value of an immutable global.");
    }
    let flat = read_flat(cx, rt, call.arg(1))?;
    let v = match conv_one(cx, st, rt, gt.val, &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    with_store(st, |s| s.global_set(g, v));
    Ok(Value::UNDEFINED)
}

/// `[codigo de conversion, mutable, nombre del tipo]` de una global.
fn glob_type(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(g) = exposed(st, call.arg(0), Ext::Global) else { return err(rt, "T:invalid global") };
    let Some(Some(gt)) = with_store(st, |s| s.global_type(g)) else { return err(rt, "T:invalid global") };
    let c = rt.string(&code(gt.val).to_string()).map_err(|e| cx.jerr(e))?;
    let n = rt.string(type_name(gt.val)).map_err(|e| cx.jerr(e))?;
    rt.array(&[c, Value::boolean(gt.mutable), n]).map_err(|e| cx.jerr(e))
}

/// `Tag(['i32', ...])`.
fn tag_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let names = read_flat(cx, rt, call.arg(0))?;
    let mut params = Vec::new();
    for n in names {
        let s = rt.value_to_string(n).map_err(|e| cx.jerr(e))?;
        match parse_type(&s) {
            Some(t) => params.push(t),
            None => return err(rt, "T:WebAssembly.Tag(): Argument 0 parameter type must be a WebAssembly type"),
        }
    }
    let made = with_store(st, |s| {
        let t = s.alloc_tag(&FuncType { params, results: vec![] });
        (t, handle_value(s, Node::Tag(t)))
    });
    match made {
        Some((t, h)) => {
            set_value(st, rt, Node::Tag(t), call.arg(1));
            Ok(h)
        }
        None => Err(no_store(cx, rt)),
    }
}

/// `[codigos de conversion]` de los parametros de una etiqueta.
fn tag_sig(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(t) = exposed(st, call.arg(0), Ext::Tag) else { return err(rt, "T:invalid tag") };
    let Some(Some(p)) = with_store(st, |s| s.tag_params(t)) else { return err(rt, "T:invalid tag") };
    // En un array: una cadena suelta es un error para `wasm.js` (y "" o "i" son firmas validas).
    let s = rt.string(&codes(&p)).map_err(|e| cx.jerr(e))?;
    rt.array(&[s]).map_err(|e| cx.jerr(e))
}

/// `Exception(etiqueta, carga plana, objeto)`: crea la excepcion y anota el objeto que la representa.
fn exn_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(tag) = exposed(st, call.arg(0), Ext::Tag) else { return err(rt, "T:invalid tag") };
    let Some(Some(params)) = with_store(st, |s| s.tag_params(tag)) else { return err(rt, "T:invalid tag") };
    let flat = read_flat(cx, rt, call.arg(1))?;
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let mut vals = Vec::new();
    let mut k = 0;
    let mut bad = None;
    for &t in &params {
        match to_val(st, &mut store, rt, t, &flat, &mut k) {
            Ok(v) => vals.push(v),
            Err(m) => {
                bad = Some(m);
                break;
            }
        }
    }
    let e = store.alloc_exception(tag, &vals);
    let h = handle_value(&store, Node::Exn(e));
    st.borrow_mut().store = Some(store);
    if let Some(m) = bad {
        return Err(cx.type_error(rt, &m));
    }
    let obj = call.arg(2);
    st.borrow_mut().by_bits.insert(obj.bits(), Node::Exn(e));
    set_value(st, rt, Node::Exn(e), obj);
    Ok(h)
}

/// `[etiqueta, carga plana]` de una excepcion.
fn exn_info(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(e) = current(st, call.arg(0), Node::Exn).filter(|&e| st.borrow().values.contains_key(&Node::Exn(e))) else {
        return err(rt, "T:invalid exception");
    };
    let Some(Some((tag, vals))) = with_store(st, |s| s.exception(e)) else { return err(rt, "T:invalid exception") };
    let Some(tag) = with_store(st, |s| handle_value(s, Node::Tag(tag))) else { return Err(no_store(cx, rt)) };
    let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
    let mut out = Vec::new();
    let mut r = Ok(());
    for v in &vals {
        r = to_js(cx, st, &mut store, rt, v, &mut out);
        if r.is_err() {
            break;
        }
    }
    st.borrow_mut().store = Some(store);
    r?;
    let a = flat_array(cx, rt, &out)?;
    rt.array(&[tag, a]).map_err(|e| cx.jerr(e))
}

/// Lo que viaja en un mensaje (dentro del grupo de agentes).
enum Shared {
    Module(InFlight),
    Memory(Arc<rsm_wasm::SharedMemory>, bool),
}

/// Un `Module` en un mensaje: su codigo se cobra mientras el mensaje exista, tambien si el realm que lo
/// envio (un worker) muere antes de que llegue.
struct InFlight {
    module: Arc<CompiledModule>,
    cost: u64,
}

impl InFlight {
    /// `None` si no cabe en el presupuesto.
    fn new(module: Arc<CompiledModule>) -> Option<InFlight> {
        let cost = module.memory_estimate() as u64;
        budget().try_charge(cost).then(|| InFlight { module, cost })
    }
}

impl Drop for InFlight {
    fn drop(&mut self) {
        budget().release(self.cost);
    }
}

/// Clave del estado de un realm: la direccion de su `Cx`, unica mientras viva el estado (sus nativas
/// guardan el `Cx`). Un `RealmId` no vale: se repite entre runtimes y un hilo tiene varias paginas.
fn realm_key(cx: &Cx) -> usize {
    std::ptr::from_ref(cx).addr()
}

/// Estado de WebAssembly del realm de `cx`.
fn realm_state(cx: &Cx) -> Option<S> {
    REALMS.with(|m| m.borrow().get(&realm_key(cx)).and_then(std::rc::Weak::upgrade))
}

/// `[tipo, asa]` de un `WebAssembly.Module` o `Memory` de este realm, por `wasm.js`.
fn share_info(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<(String, u64)>> {
    let f = helper(cx, rt, SHARE_INFO);
    if f.is_undefined() {
        return Ok(None);
    }
    let r = rt.call_raw(f, Value::UNDEFINED, &[v])?;
    if !r.is_object() {
        return Ok(None);
    }
    let k = rt.get_index(r, 0).ok().and_then(|k| rt.value_to_string(k).ok()).unwrap_or_default();
    Ok(rt.get_index(r, 1).ok().and_then(wide_handle).map(|h| (k, h)))
}

/// Saca un `WebAssembly.Module` (siempre) o una `Memory` compartida; otra memoria, `DataCloneError`.
fn share_export(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<rsm_webapi_core::worker::WasmShared>> {
    let Some(st) = realm_state(cx) else { return Ok(None) };
    let Some((k, h)) = share_info(cx, rt, v)? else { return Ok(None) };
    let module = st.borrow().module(h).map(|m| m.module.clone());
    let shared = match k.as_str() {
        "M" => match module {
            Some(m) => match InFlight::new(m) {
                Some(m) => Some(Shared::Module(m)),
                None => return Err(rsm_webapi_core::exc::dom_err(cx, rt, "DataCloneError", "WebAssembly.Module could not be cloned: out of memory.")),
            },
            None => None,
        },
        _ => match current(&st, Value::number(h as f64), Node::Memory)
            .and_then(|h| with_store(&st, |s| s.shared_memory(h).cloned().zip(s.memory_info(h).map(|i| i.2))).flatten())
        {
            // Como Chrome: sin aislamiento la memoria compartida no se envia ni se clona.
            Some(_) if !st.borrow().threads => {
                return Err(rsm_webapi_core::exc::dom_err(cx, rt, "DataCloneError", "SharedArrayBuffer transfer requires self.crossOriginIsolated."));
            }
            x => x.map(|(m, m64)| Shared::Memory(m, m64)),
        },
    };
    match shared {
        Some(x) => {
            // Un modulo no lleva memoria, aunque use una compartida: como Chrome, viaja sin aislamiento.
            let isolated_only = matches!(x, Shared::Memory(..));
            Ok(Some(rsm_webapi_core::worker::WasmShared { isolated_only, object: Arc::new(x) }))
        }
        None => Err(rsm_webapi_core::exc::dom_err(cx, rt, "DataCloneError", "#<Memory> could not be cloned.")),
    }
}

/// Reconstruye en este realm lo que saco [`share_export`]: el modulo (cobrado al presupuesto) o la
/// memoria compartida, siempre con la misma asa.
fn share_import(cx: &Cx, rt: &mut Runtime, w: rsm_webapi_core::worker::WasmShared) -> Res<Value> {
    let bad = |cx: &Cx, rt: &mut Runtime| rsm_webapi_core::exc::dom_err(cx, rt, "DataCloneError", "The WebAssembly object could not be deserialized.");
    let Some(st) = realm_state(cx) else { return Err(bad(cx, rt)) };
    // Recibido antes de que la pagina nombre `WebAssembly`: el guion corre ahora.
    if helper(cx, rt, WRAP_OBJECT).is_undefined() {
        let build = cx.misc(rt, "wasmBuild");
        rsm_webapi_core::bind::call(cx, rt, build, Value::UNDEFINED, &[])?;
    }
    match w.object.downcast_ref::<Shared>() {
        Some(Shared::Module(InFlight { module: m, .. })) => {
            // Un modulo viaja por el grupo de agentes este o no aislado.
            let cost = m.memory_estimate() as u64;
            if st.borrow().live_modules() >= MAX_MODULES || !charge(&st, rt, cost) {
                return Err(cx.range_error(rt, "WebAssembly.Module(): Out of memory"));
            }
            // Sin `Module` el hueco no se suelta, hasta que se le pone.
            let h = st.borrow_mut().add_module(m.clone(), cost, None);
            let wrap = helper(cx, rt, WRAP_OBJECT);
            let kind = rt.string("Module").map_err(|e| cx.jerr(e))?;
            let obj = rt.call_raw(wrap, Value::UNDEFINED, &[kind, Value::number(h as f64)])?;
            let slot = embed(&st, rt, obj);
            if let Some((_, Some(m))) = st.borrow_mut().modules.get_mut(h as u32 as usize) {
                m.wrapper = Some(slot);
            }
            Ok(obj)
        }
        Some(Shared::Memory(m, m64)) => {
            let (m, m64) = (m.clone(), *m64);
            if !st.borrow().threads {
                return Err(bad(cx, rt));
            }
            let key = Arc::as_ptr(&m) as usize;
            let known = st.borrow().adopted.get(&key).copied();
            let h = match known {
                Some(h) => h,
                None => {
                    let Some(h) = with_store(&st, |s| s.adopt_shared_memory(m, m64)) else { return Err(no_store(cx, rt)) };
                    st.borrow_mut().adopted.insert(key, h);
                    h
                }
            };
            object_wrapper(cx, &st, rt, Ext::Memory, h)
        }
        None => Err(bad(cx, rt)),
    }
}

thread_local! {
    /// Estado de WebAssembly de cada realm de este hilo (para el clonado estructurado).
    static REALMS: RefCell<HashMap<usize, std::rc::Weak<RefCell<St>>>> = RefCell::new(HashMap::new());
    /// Objetos de nativas guardados para las pruebas (solo si [`keep_natives_for_tests`] lo pidio).
    static TEST_NATIVES: RefCell<Option<Vec<Rooted>>> = const { RefCell::new(None) };
}

/// Pruebas: guarda el objeto de nativas de los realms que se creen despues en este hilo, para llamarlas
/// sin pasar por `wasm.js`. Nunca en el navegador.
#[doc(hidden)]
pub fn keep_natives_for_tests() {
    TEST_NATIVES.with(|n| *n.borrow_mut() = Some(Vec::new()));
}

/// Pruebas: el objeto de nativas del ultimo realm creado tras [`keep_natives_for_tests`].
#[doc(hidden)]
pub fn natives_for_tests(rt: &Runtime) -> Option<Value> {
    TEST_NATIVES.with(|n| n.borrow().as_ref().and_then(|v| v.last().map(|r| r.get(rt))))
}

/// Publica `JSTag` en el espacio de nombres `arg0`: el objeto se crea al leerlo, para que un documento
/// que no usa WebAssembly no registre nada en el recolector.
fn js_tag_object(cx: &Rc<Cx>, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let (cx, st) = (cx.clone(), st.clone());
    let r = rt.define_lazy_property(call.arg(0), "JSTag", true, move |rt, _| {
        let tag = st.borrow().js_tag;
        object_wrapper(&cx, &st, rt, Ext::Tag, tag)
    });
    r.map(|()| Value::UNDEFINED).map_err(Value::from)
}

/// Instala `WebAssembly` en el global del realm.
pub fn register(cx: &Rc<Cx>, rt: &mut Runtime, _reg: &mut crate::bind::Reg) -> Res<()> {
    let st: S = Rc::new(RefCell::new(St::new()));
    let threads = cx.page.borrow().cross_origin_isolated;
    st.borrow_mut().threads = threads;
    // Los `SharedArrayBuffer` de JS se cobran al mismo presupuesto que las memorias y, en un worker,
    // tambien a su fondo (son memoria de script, como sus `ArrayBuffer`; las memorias de WebAssembly no).
    rt.set_shared_budget(rsm_webapi_core::worker::also_in_pool(budget()));
    let natives = rt.object();
    TEST_NATIVES.with(|n| {
        if let Some(v) = n.borrow_mut().as_mut() {
            v.push(rt.root(natives));
        }
    });
    type Native = fn(&Cx, &S, &mut Runtime, &CallInfo) -> HostResult;
    let list: [(&str, Native); 21] = [
        ("compile", compile),
        ("moduleInfo", module_info),
        ("customSections", custom_sections),
        ("instantiate", instantiate),
        ("call", call_func),
        ("memNew", mem_new),
        ("memBuffer", mem_buffer),
        ("memGrow", mem_grow),
        ("memInfo", mem_info),
        ("tabNew", tab_new),
        ("tabGet", tab_get),
        ("tabSet", tab_set),
        ("tabGrow", tab_grow),
        ("tabInfo", tab_info),
        ("globNew", glob_new),
        ("globGet", glob_get),
        ("globSet", glob_set),
        ("globType", glob_type),
        ("tagNew", tag_new),
        ("tagSig", tag_sig),
        ("exnNew", exn_new),
    ];
    // Sus valores viven en los objetos y casillas, no en las nativas: nada queda protegido al volver.
    for (name, f) in list {
        let (c, s) = (cx.clone(), st.clone());
        let nf = rt.new_function(name, 0, move |rt, call| rt.releasing(|rt| f(&c, &s, rt, call)));
        rsm_webapi_core::bind::define_native(cx, rt, natives, name, nf, false)?;
    }
    let (c, s) = (cx.clone(), st.clone());
    let nf = rt.new_function("exnInfo", 0, move |rt, call| rt.releasing(|rt| exn_info(&c, &s, rt, call)));
    rsm_webapi_core::bind::define_native(cx, rt, natives, "exnInfo", nf, false)?;
    let (c, s) = (cx.clone(), st.clone());
    let nf = rt.new_function("jsTag", 1, move |rt, call| js_tag_object(&c, &s, rt, call));
    rsm_webapi_core::bind::define_native(cx, rt, natives, "jsTag", nf, false)?;
    // `validate` no sigue la CSP ni guarda nada.
    let validate =
        rt.new_function("validate", 1, move |rt, call| Ok(Value::boolean(module_bytes(rt, call.arg(0)).is_some_and(|b| rsm_wasm::compile(&b).is_ok()))));
    rsm_webapi_core::bind::define_native(cx, rt, natives, "validate", validate, false)?;
    let copy = rt.new_function("copyBytes", 1, |rt, call| {
        let b = module_bytes(rt, call.arg(0)).map(|b| b.into_owned()).unwrap_or_default();
        rt.array_buffer(&b).map_err(|e| rt.new_error(rsm_js::ErrorType::RangeError, &e.message))
    });
    rsm_webapi_core::bind::define_native(cx, rt, natives, "copyBytes", copy, false)?;
    let is_buffer = rt.new_function("isBuffer", 1, |rt, call| Ok(Value::boolean(module_bytes(rt, call.arg(0)).is_some())));
    rsm_webapi_core::bind::define_native(cx, rt, natives, "isBuffer", is_buffer, false)?;
    let c = cx.clone();
    let set_helpers = rt.new_function("setHelpers", 1, move |rt, call| {
        c.set_misc(rt, "wasmHelpers", call.arg(0));
        Ok(Value::UNDEFINED)
    });
    rsm_webapi_core::bind::define_native(cx, rt, natives, "setHelpers", set_helpers, false)?;
    REALMS.with(|m| {
        let mut m = m.borrow_mut();
        m.retain(|_, w| w.strong_count() > 0);
        m.insert(realm_key(cx), Rc::downgrade(&st));
    });
    rsm_webapi_core::worker::set_wasm_clone(rsm_webapi_core::worker::WasmClone { export: share_export, import: share_import });
    let setup = rt.eval_internal(include_str!("wasm.js"), "rsm:wasm").map_err(|e| cx.jerr(e))?;
    let [_, ran] = rsm_webapi_core::deferred::helpers(cx, rt);
    let build = rt.call_raw(setup, Value::UNDEFINED, &[natives, ran])?;
    cx.set_misc(rt, "wasmBuild", build);
    let g = rt.global_object();
    rt.define_lazy_function(g, "WebAssembly", false, build).map_err(|e| cx.jerr(e))
}
