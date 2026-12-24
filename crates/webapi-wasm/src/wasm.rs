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
use rsm_js::{CallInfo, HostResult, Rooted, Runtime, Value, ValueType, WasmLoans};
use rsm_wasm::module::{ExternKind, ImportDesc};
use rsm_wasm::types::{FuncType, HeapType, Hierarchy, RefType, ValType};
use rsm_wasm::{CompiledModule, Extern, Host, InstantiateError, MemoryBudget, RefKind, Store, Trap, TrapKind, Val};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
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

/// Estado de WebAssembly de un realm.
struct St {
    /// El almacen; fuera mientras corre WebAssembly (vuelve en cada importacion de JS).
    store: Option<Box<Store>>,
    modules: Vec<Arc<CompiledModule>>,
    /// Funcion de JS de cada importacion creada (el `id` de su funcion del anfitrion) y su tipo.
    imports: Vec<(Rooted, FuncType)>,
    /// Valores de JS guardados por WebAssembly: asa -> valor; y bits -> asa para no repetir.
    externs: Vec<Rooted>,
    extern_ids: HashMap<u64, u32>,
    /// Envoltorios de funciones exportadas y su inversa.
    func_wrappers: HashMap<u32, Rooted>,
    func_by_bits: HashMap<u64, u32>,
    /// Envoltorios de objetos de GC y su inversa (los objetos quedan como raiz del almacen).
    gc_wrappers: HashMap<u64, Rooted>,
    gc_by_bits: HashMap<u64, u64>,
    /// Objetos `WebAssembly.Exception` y su inversa.
    exn_wrappers: HashMap<u32, Rooted>,
    exn_by_bits: HashMap<u64, u32>,
    /// `ArrayBuffer` actual de cada memoria que JS puede ver.
    bufs: BTreeMap<u32, Rooted>,
    /// `SharedArrayBuffer` actual de cada memoria compartida (no se prestan: sus bytes ya estan en
    /// la memoria compartida) y su longitud.
    sbufs: BTreeMap<u32, (Rooted, usize)>,
    /// Aislamiento de origen cruzado: solo entonces hay hilos (memorias compartidas y atomicas).
    threads: bool,
    /// Memorias compartidas llegadas en mensajes (por su direccion): la misma siempre tiene la misma asa.
    adopted: HashMap<usize, u32>,
    /// `wasm.js`: asa de un `Module` o `Memory` (`[tipo, asa]`) y objeto de un asa.
    share: Option<[Rooted; 2]>,
    /// Ayudantes de `wasm.js`: llamar a una importacion y envolver funciones, objetos de GC y excepciones.
    helpers: Option<[Rooted; 4]>,
    /// Interrupcion de JS pendiente de propagar al salir de WebAssembly.
    term: Option<Value>,
    js_tag: u32,
    /// Tablas, memorias, globales y etiquetas que JS ha recibido (tipo, asa): las unicas que las nativas
    /// aceptan, sin fiarse de lo que diga `wasm.js` sobre su tipo.
    exposed: HashSet<(Ext, u32)>,
    /// Bytes de los modulos compilados, cobrados al presupuesto del proceso.
    module_bytes: u64,
}

/// Tipo de objeto del almacen expuesto a JS.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Ext {
    Table,
    Memory,
    Global,
    Tag,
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
            imports: Vec::new(),
            externs: Vec::new(),
            extern_ids: HashMap::new(),
            func_wrappers: HashMap::new(),
            func_by_bits: HashMap::new(),
            gc_wrappers: HashMap::new(),
            gc_by_bits: HashMap::new(),
            exn_wrappers: HashMap::new(),
            exn_by_bits: HashMap::new(),
            bufs: BTreeMap::new(),
            sbufs: BTreeMap::new(),
            threads: false,
            adopted: HashMap::new(),
            share: None,
            helpers: None,
            term: None,
            exposed: HashSet::from([(Ext::Tag, js_tag)]),
            js_tag,
            module_bytes: 0,
        }
    }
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
                    Hierarchy::Func => match st.borrow().func_by_bits.get(&v.bits()) {
                        Some(f) => Val::FuncRef(Some(*f)),
                        None => return Err("type incompatibility when transforming from/to JS".into()),
                    },
                    _ => {
                        let gc = st.borrow().gc_by_bits.get(&v.bits()).copied();
                        match gc {
                            Some(raw) => Val::AnyRef(raw),
                            None => match v.as_number() {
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
    if let Some(h) = st.borrow().extern_ids.get(&v.bits()) {
        return Ok(*h);
    }
    let mut s = st.borrow_mut();
    if s.externs.len() >= MAX_EXTERNS {
        return Err("too many JavaScript values held by WebAssembly".into());
    }
    let h = s.externs.len() as u32;
    s.externs.push(rt.root(v));
    s.extern_ids.insert(v.bits(), h);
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
            let x = st.borrow().externs.get(*h as usize).map(|r| r.get(rt)).unwrap_or(Value::UNDEFINED);
            out.push(x);
        }
        Val::AnyRef(raw) => match store.ref_kind(*raw) {
            RefKind::Null => out.push(Value::NULL),
            RefKind::I31(n) => out.push(Value::number(n as f64)),
            RefKind::Host(h) => {
                let x = st.borrow().externs.get(h as usize).map(|r| r.get(rt)).unwrap_or(Value::UNDEFINED);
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

fn helper(st: &S, rt: &Runtime, i: usize) -> Value {
    st.borrow().helpers.as_ref().map(|h| h[i].get(rt)).unwrap_or(Value::UNDEFINED)
}

/// Envoltorio JS (Exported Function) de una funcion del almacen, siempre el mismo. Una funcion de JS
/// importada y reexportada tambien se envuelve, como pide la API JS (su `name` es el indice de la funcion
/// del anfitrion).
fn func_wrapper(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, f: u32) -> Res<Value> {
    if let Some(w) = st.borrow().func_wrappers.get(&f) {
        return Ok(w.get(rt));
    }
    let (name, ft) = match store.func_origin(f) {
        Some(Err(id)) => (id, store.func_type(f).cloned().unwrap_or_default()),
        Some(Ok(idx)) => (idx, store.func_type(f).cloned().unwrap_or_default()),
        None => return Ok(Value::NULL),
    };
    let wrap = helper(st, rt, 1);
    let n = rt.string(&name.to_string()).map_err(|e| cx.jerr(e))?;
    let p = rt.string(&codes(&ft.params)).map_err(|e| cx.jerr(e))?;
    let r = rt.string(&codes(&ft.results)).map_err(|e| cx.jerr(e))?;
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[Value::number(f as f64), n, p, r])?;
    let mut s = st.borrow_mut();
    s.func_by_bits.insert(w.bits(), f);
    s.func_wrappers.insert(f, rt.root(w));
    Ok(w)
}

/// Envoltorio JS opaco de un objeto de GC (siempre el mismo); el objeto queda como raiz del almacen.
fn gc_wrapper(cx: &Cx, st: &S, store: &mut Store, rt: &mut Runtime, raw: u64) -> Res<Value> {
    let _ = cx;
    if let Some(w) = st.borrow().gc_wrappers.get(&raw) {
        return Ok(w.get(rt));
    }
    let wrap = helper(st, rt, 2);
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[])?;
    store.gc_root(raw);
    let mut s = st.borrow_mut();
    s.gc_by_bits.insert(w.bits(), raw);
    s.gc_wrappers.insert(raw, rt.root(w));
    Ok(w)
}

/// `WebAssembly.Exception` de una excepcion del almacen (siempre el mismo objeto).
fn exn_wrapper(st: &S, rt: &mut Runtime, e: u32) -> Res<Value> {
    if let Some(w) = st.borrow().exn_wrappers.get(&e) {
        return Ok(w.get(rt));
    }
    let wrap = helper(st, rt, 3);
    let w = rt.call_raw(wrap, Value::UNDEFINED, &[Value::number(e as f64)])?;
    let mut s = st.borrow_mut();
    s.exn_by_bits.insert(w.bits(), e);
    s.exn_wrappers.insert(e, rt.root(w));
    Ok(w)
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
    let pending: Vec<(u32, Value)> = st.borrow().bufs.iter().filter(|(m, _)| !mems.contains(m)).map(|(m, b)| (*m, b.get(rt))).collect();
    for (m, b) in pending {
        let Some(k) = rt.lend_more(loans, b) else { return false };
        mems.push(m);
        if let Some(d) = store.memory_data_mut(m) {
            *d = std::mem::take(&mut loans.loans()[k].bytes);
        }
    }
    true
}

impl Host for WasmHost<'_> {
    fn call(&mut self, store: &mut Store, id: u32, args: &[Val]) -> Result<Vec<Val>, Trap> {
        let (cx, st) = (self.cx, self.st);
        let rt = &mut *self.rt;
        let Some((func, ft)) = st.borrow().imports.get(id as usize).map(|(r, t)| (r.get(rt), t.clone())) else {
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
        let call_import = helper(st, rt, 0);
        let res = rt.show_wasm_loans(self.loans.loans(), |rt, nuevos| {
            for (k, n) in nuevos.iter().enumerate() {
                if let Some(nb) = n {
                    let r = rt.root(*nb);
                    st.borrow_mut().bufs.insert(mems[k], r);
                }
            }
            let r = (|| -> Res<Vec<Value>> {
                let fa = flat_array(cx, rt, &flat)?;
                let p = rt.string(&codes(&ft.params)).map_err(|e| cx.jerr(e))?;
                let q = rt.string(&codes(&ft.results)).map_err(|e| cx.jerr(e))?;
                let out = rt.call_raw(call_import, Value::UNDEFINED, &[func, p, q, fa])?;
                read_flat(cx, rt, out)
            })();
            let current = mems.iter().map(|m| st.borrow().bufs.get(m).map(|b| b.get(rt)).unwrap_or(Value::UNDEFINED)).collect();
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

    /// `memory.atomic.wait` solo en un worker, como `Atomics.wait`.
    fn can_block(&self) -> bool {
        self.rt.can_block()
    }

    fn check_interrupt(&mut self) -> Result<(), Trap> {
        match self.rt.poll_interrupt() {
            Ok(()) => Ok(()),
            Err(v) => {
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
        st.borrow_mut().term = Some(e);
        return Trap::new(TrapKind::Interrupted);
    }
    if let Some(id) = st.borrow().exn_by_bits.get(&e.bits()) {
        return Trap::new(TrapKind::Exception(*id));
    }
    let tag = st.borrow().js_tag;
    match extern_handle(st, rt, e) {
        Ok(h) => Trap::new(TrapKind::Exception(store.alloc_exception(tag, &[Val::ExternRef(Some(h))]))),
        Err(m) => Trap::new(TrapKind::Host(m)),
    }
}

/// Corre `f` sobre el almacen con las memorias prestadas desde sus `ArrayBuffer`.
fn run<R>(cx: &Cx, st: &S, rt: &mut Runtime, f: impl FnOnce(&mut Store, &mut WasmHost) -> R) -> Res<R> {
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
                Ok(nb) => {
                    let root = rt.root(nb);
                    st.borrow_mut().bufs.insert(mems[k], root);
                }
                Err(_) => {
                    st.borrow_mut().bufs.remove(&mems[k]);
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
            Some(v) => Err(v),
            None => err(rt, "R:interrupted"),
        },
        TrapKind::Exception(e) => {
            let tag = st.borrow().js_tag;
            let info = with_store(st, |s| (s.exception_tag(e), s.exception(e)));
            match info {
                Some((Some(t), Some((_, vals)))) if t == tag => {
                    let v = match vals.first() {
                        Some(Val::ExternRef(Some(h))) => st.borrow().externs.get(*h as usize).map(|r| r.get(rt)).unwrap_or(Value::UNDEFINED),
                        _ => Value::UNDEFINED,
                    };
                    Err(v)
                }
                _ => Err(exn_wrapper(st, rt, e)?),
            }
        }
        TrapKind::StackExhausted => err(rt, "G:Maximum call stack size exceeded"),
        TrapKind::OutOfMemory => err(rt, "G:Out of memory"),
        TrapKind::Host(m) => err(rt, &format!("R:{m}")),
        _ => {
            let _ = cx;
            err(rt, &format!("R:{t}"))
        }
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

/// Asa del argumento `i`; una que no lo es da `u32::MAX`, que no existe.
fn handle(call: &CallInfo, i: usize) -> u32 {
    strict(call.arg(i)).unwrap_or(u32::MAX)
}

/// Asa de `v` si es un objeto del tipo `k` que JS ha recibido.
fn exposed(st: &S, v: Value, k: Ext) -> Option<u32> {
    strict(v).filter(|h| st.borrow().exposed.contains(&(k, *h)))
}

fn expose(st: &S, k: Ext, h: u32) {
    st.borrow_mut().exposed.insert((k, h));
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
    if st.borrow().modules.len() >= MAX_MODULES {
        return err(rt, "G:WebAssembly.Module(): too many modules");
    }
    // El modulo compilado vive lo que el realm y se cobra al presupuesto del proceso: antes de compilar,
    // una estimacion por el tamano de la entrada; despues, lo que ocupa de verdad.
    let guess = estimate_before_compiling(bytes.len());
    if !budget().try_charge(guess) {
        return err(rt, "G:WebAssembly.Module(): Out of memory");
    }
    match rsm_wasm::compile(&bytes) {
        Ok(m) => {
            let cost = m.memory_estimate() as u64;
            if cost > guess && !budget().try_charge(cost - guess) {
                budget().release(guess);
                return err(rt, "G:WebAssembly.Module(): Out of memory");
            }
            if cost < guess {
                budget().release(guess - cost);
            }
            let mut s = st.borrow_mut();
            s.module_bytes += cost;
            s.modules.push(m);
            Ok(Value::number((s.modules.len() - 1) as f64))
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
    st.borrow().modules.get(handle(call, i) as usize).cloned()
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
/// con `[nombre, tipo, asa]` (para las funciones, el envoltorio).
fn instantiate(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(m) = module(st, call, 0) else { return err(rt, "T:invalid module") };
    if !crate::scripts::wasm_allowed(cx) {
        return err(
            rt,
            "C:WebAssembly.Instance(): Refused to compile or instantiate WebAssembly module because 'wasm-unsafe-eval' is not an allowed source of script in the following Content Security Policy directive",
        );
    }
    if with_store(st, |s| s.instance_count()).unwrap_or(0) >= MAX_INSTANCES {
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
    for (imp, &v) in m.module.imports.iter().zip(&items) {
        let e = match &imp.desc {
            ImportDesc::Func(t) => {
                let known = st.borrow().func_by_bits.get(&v.bits()).copied();
                match known {
                    Some(f) => Extern::Func(f),
                    None => {
                        if rt.type_of(v) != ValueType::Function {
                            return err(rt, "L:WebAssembly.Instance(): function import requires a callable");
                        }
                        let id = st.borrow().imports.len() as u32;
                        let r = with_store(st, |s| {
                            let f = s.alloc_host_func_canonical(tmap[*t as usize], id);
                            (f, s.func_type(f).cloned().unwrap_or_default())
                        });
                        let Some((f, ft)) = r else { return Err(no_store(cx, rt)) };
                        let root = rt.root(v);
                        st.borrow_mut().imports.push((root, ft));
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
                    None => return err(rt, "L:WebAssembly.Instance(): import is not a WebAssembly object of the right kind"),
                }
            }
        };
        externs.push(e);
    }
    let r = run(cx, st, rt, |store, host| store.instantiate(&m, &externs, host))?;
    let inst = match r {
        Ok(i) => i,
        Err(InstantiateError::Link(msg)) => return err(rt, &format!("L:WebAssembly.Instance(): {msg}")),
        Err(InstantiateError::Resource(msg)) => return err(rt, &format!("G:WebAssembly.Instance(): {msg}")),
        Err(InstantiateError::Trap(t)) => return trap_to_js(cx, st, rt, t),
    };
    let exports = with_store(st, |s| s.exports(inst).to_vec()).unwrap_or_default();
    let mut out = Vec::with_capacity(exports.len());
    for (name, e) in exports {
        let (kind, h) = match e {
            Extern::Func(f) => {
                let Some(mut store) = st.borrow_mut().store.take() else { return Err(no_store(cx, rt)) };
                let w = func_wrapper(cx, st, &mut store, rt, f);
                st.borrow_mut().store = Some(store);
                ("function", w?)
            }
            Extern::Table(t) => {
                expose(st, Ext::Table, t);
                ("table", Value::number(t as f64))
            }
            Extern::Memory(mm) => {
                expose(st, Ext::Memory, mm);
                ensure_buffer(cx, st, rt, mm)?;
                ("memory", Value::number(mm as f64))
            }
            Extern::Global(g) => {
                expose(st, Ext::Global, g);
                ("global", Value::number(g as f64))
            }
            Extern::Tag(t) => {
                expose(st, Ext::Tag, t);
                ("tag", Value::number(t as f64))
            }
        };
        let items = [rt.string(&name).map_err(|e| cx.jerr(e))?, rt.string(kind).map_err(|e| cx.jerr(e))?, h];
        out.push(rt.array(&items).map_err(|e| cx.jerr(e))?);
    }
    let ex = rt.array(&out).map_err(|e| cx.jerr(e))?;
    rt.array(&[Value::number(inst as f64), ex]).map_err(|e| cx.jerr(e))
}

/// Llama a la funcion del almacen `arg0` con los argumentos planos `arg1`; resultados planos.
fn call_func(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let f = handle(call, 0);
    if !st.borrow().func_wrappers.contains_key(&f) {
        return err(rt, "T:invalid function");
    }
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
    let r = run(cx, st, rt, |store, host| store.call(f, &args, host))?;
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
        if let Some((b, l)) = st.borrow().sbufs.get(&m)
            && *l == len
        {
            return Ok(b.get(rt));
        }
        let b = rt.shared_array_buffer(sm, true);
        let root = rt.root(b);
        st.borrow_mut().sbufs.insert(m, (root, len));
        return Ok(b);
    }
    if let Some(b) = st.borrow().bufs.get(&m) {
        return Ok(b.get(rt));
    }
    let Some(data) = with_store(st, |s| s.memory_data_mut(m).map(std::mem::take)) else { return Err(no_store(cx, rt)) };
    let Some(data) = data else { return Err(cx.type_error(rt, "invalid memory")) };
    let b = rt.wasm_memory_buffer(data).map_err(|e| cx.jerr(e))?;
    let root = rt.root(b);
    st.borrow_mut().bufs.insert(m, root);
    Ok(b)
}

fn mem_new(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let initial = arg_num(call, 0) as u64;
    let max = if call.arg(1).is_undefined() { None } else { Some(arg_num(call, 1) as u64) };
    let shared = call.arg(2) == Value::TRUE && max.is_some();
    let r = with_store(st, |s| s.alloc_memory(initial, max, false, shared));
    match r {
        Some(Ok(m)) => {
            expose(st, Ext::Memory, m);
            ensure_buffer(cx, st, rt, m)?;
            Ok(Value::number(m as f64))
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
    if with_store(st, |s| s.memory_can_grow(m, delta)) != Some(true) {
        return err(rt, "G:WebAssembly.Memory.grow(): Maximum memory size exceeded");
    }
    let old_buf = st.borrow().bufs.get(&m).map(|b| b.get(rt));
    if let Some(b) = old_buf {
        let Some(data) = rt.wasm_buffer_detach(b) else { return Err(cx.type_error(rt, "WebAssembly memory is not available")) };
        st.borrow_mut().bufs.remove(&m);
        if with_store(st, |s| s.memory_data_mut(m).map(|d| *d = data)).is_none() {
            return Err(no_store(cx, rt));
        }
    }
    let r = with_store(st, |s| s.memory_grow(m, delta)).flatten();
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

/// `Table(elemento, inicial, maximo, [valor plano])`.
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
    match with_store(st, |s| s.alloc_table(rt_, initial, max, false, init)) {
        Some(Ok(t)) => {
            expose(st, Ext::Table, t);
            Ok(Value::number(t as f64))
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
    match with_store(st, |s| s.table_grow(t, arg_num(call, 1) as u64, v)).flatten() {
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

/// `Global(tipo, mutable, [valor plano])`; o, con `arg3` = `[modulo, importacion]`, con el tipo exacto
/// de una importacion de ese modulo.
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
        let mid = pair.first().and_then(|v| strict(*v)).unwrap_or(u32::MAX) as usize;
        let idx = pair.get(1).and_then(|v| strict(*v)).unwrap_or(u32::MAX) as usize;
        let Some(m) = st.borrow().modules.get(mid).cloned() else { return err(rt, "T:invalid module") };
        let Some(ImportDesc::Global(g)) = m.module.imports.get(idx).map(|i| i.desc.clone()) else { return err(rt, "T:invalid import") };
        let Some(map) = with_store(st, |s| s.module_types(&m.module)) else { return Err(no_store(cx, rt)) };
        Store::canonical_val(&map, g.val)
    };
    let flat = read_flat(cx, rt, call.arg(2))?;
    let v = match conv_one(cx, st, rt, t, &flat)? {
        Ok(v) => v,
        Err(m) => return Err(cx.type_error(rt, &m)),
    };
    match with_store(st, |s| s.alloc_global(t, mutable, v)) {
        Some(g) => {
            expose(st, Ext::Global, g);
            Ok(Value::number(g as f64))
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
    match with_store(st, |s| s.alloc_tag(&FuncType { params, results: vec![] })) {
        Some(t) => {
            expose(st, Ext::Tag, t);
            Ok(Value::number(t as f64))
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
    st.borrow_mut().store = Some(store);
    if let Some(m) = bad {
        return Err(cx.type_error(rt, &m));
    }
    let obj = call.arg(2);
    let root = rt.root(obj);
    let mut s = st.borrow_mut();
    s.exn_by_bits.insert(obj.bits(), e);
    s.exn_wrappers.insert(e, root);
    Ok(Value::number(e as f64))
}

/// `[etiqueta, carga plana]` de una excepcion.
fn exn_info(cx: &Cx, st: &S, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let e = handle(call, 0);
    if !st.borrow().exn_wrappers.contains_key(&e) {
        return err(rt, "T:invalid exception");
    }
    let Some(Some((tag, vals))) = with_store(st, |s| s.exception(e)) else { return err(rt, "T:invalid exception") };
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
    rt.array(&[Value::number(tag as f64), a]).map_err(|e| cx.jerr(e))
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
fn share_info(st: &S, rt: &mut Runtime, v: Value) -> Res<Option<(String, u32)>> {
    let Some(f) = st.borrow().share.as_ref().map(|s| s[0].get(rt)) else { return Ok(None) };
    let r = rt.call_raw(f, Value::UNDEFINED, &[v])?;
    if !r.is_object() {
        return Ok(None);
    }
    let k = rt.get_index(r, 0).ok().and_then(|k| rt.value_to_string(k).ok()).unwrap_or_default();
    let h = rt.get_index(r, 1).ok().and_then(|h| h.as_number()).unwrap_or(-1.0);
    Ok((h >= 0.0).then_some((k, h as u32)))
}

/// Saca un `WebAssembly.Module` (siempre) o una `Memory` compartida; otra memoria, `DataCloneError`.
fn share_export(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<rsm_webapi_core::worker::WasmShared>> {
    let Some(st) = realm_state(cx) else { return Ok(None) };
    let Some((k, h)) = share_info(&st, rt, v)? else { return Ok(None) };
    let shared = match k.as_str() {
        "M" => match st.borrow().modules.get(h as usize).cloned() {
            Some(m) => match InFlight::new(m) {
                Some(m) => Some(Shared::Module(m)),
                None => return Err(rsm_webapi_core::exc::dom_err(cx, rt, "DataCloneError", "WebAssembly.Module could not be cloned: out of memory.")),
            },
            None => None,
        },
        _ => match with_store(&st, |s| s.shared_memory(h).cloned().zip(s.memory_info(h).map(|i| i.2))).flatten() {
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
    let (kind, h) = match w.object.downcast_ref::<Shared>() {
        Some(Shared::Module(InFlight { module: m, .. })) => {
            // Un modulo viaja por el grupo de agentes este o no aislado.
            let cost = m.memory_estimate() as u64;
            if st.borrow().modules.len() >= MAX_MODULES || !budget().try_charge(cost) {
                return Err(cx.range_error(rt, "WebAssembly.Module(): Out of memory"));
            }
            let mut s = st.borrow_mut();
            s.module_bytes += cost;
            s.modules.push(m.clone());
            ("M", s.modules.len() as u32 - 1)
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
                    expose(&st, Ext::Memory, h);
                    h
                }
            };
            ("Mem", h)
        }
        None => return Err(bad(cx, rt)),
    };
    // Recibido antes de que la pagina nombre `WebAssembly`: el guion corre ahora.
    if st.borrow().share.is_none() {
        let build = cx.misc(rt, "wasmBuild");
        rsm_webapi_core::bind::call(cx, rt, build, Value::UNDEFINED, &[])?;
    }
    let Some(f) = st.borrow().share.as_ref().map(|s| s[1].get(rt)) else { return Err(bad(cx, rt)) };
    let k = rt.string(kind).map_err(|e| cx.jerr(e))?;
    rt.call_raw(f, Value::UNDEFINED, &[k, Value::number(h as f64)])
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
    for (name, f) in list {
        let (c, s) = (cx.clone(), st.clone());
        let nf = rt.new_function(name, 0, move |rt, call| f(&c, &s, rt, call));
        rt.define_property(natives, name, nf, false).map_err(|e| cx.jerr(e))?;
    }
    let extra: [(&str, Native); 1] = [("exnInfo", exn_info)];
    for (name, f) in extra {
        let (c, s) = (cx.clone(), st.clone());
        let nf = rt.new_function(name, 0, move |rt, call| f(&c, &s, rt, call));
        rt.define_property(natives, name, nf, false).map_err(|e| cx.jerr(e))?;
    }
    // `validate` no sigue la CSP ni guarda nada.
    let validate =
        rt.new_function("validate", 1, move |rt, call| Ok(Value::boolean(module_bytes(rt, call.arg(0)).is_some_and(|b| rsm_wasm::compile(&b).is_ok()))));
    rt.define_property(natives, "validate", validate, false).map_err(|e| cx.jerr(e))?;
    let copy = rt.new_function("copyBytes", 1, |rt, call| {
        let b = module_bytes(rt, call.arg(0)).map(|b| b.into_owned()).unwrap_or_default();
        rt.array_buffer(&b).map_err(|e| rt.new_error(rsm_js::ErrorType::RangeError, &e.message))
    });
    rt.define_property(natives, "copyBytes", copy, false).map_err(|e| cx.jerr(e))?;
    let is_buffer = rt.new_function("isBuffer", 1, |rt, call| Ok(Value::boolean(module_bytes(rt, call.arg(0)).is_some())));
    rt.define_property(natives, "isBuffer", is_buffer, false).map_err(|e| cx.jerr(e))?;
    let js_tag = st.borrow().js_tag;
    rt.define_property(natives, "jsTag", Value::number(js_tag as f64), false).map_err(|e| cx.jerr(e))?;
    let s2 = st.clone();
    let set_helpers = rt.new_function("setHelpers", 4, move |rt, call| {
        let h = [rt.root(call.arg(0)), rt.root(call.arg(1)), rt.root(call.arg(2)), rt.root(call.arg(3))];
        s2.borrow_mut().helpers = Some(h);
        Ok(Value::UNDEFINED)
    });
    rt.define_property(natives, "setHelpers", set_helpers, false).map_err(|e| cx.jerr(e))?;
    let s3 = st.clone();
    let set_share = rt.new_function("setShare", 2, move |rt, call| {
        s3.borrow_mut().share = Some([rt.root(call.arg(0)), rt.root(call.arg(1))]);
        Ok(Value::UNDEFINED)
    });
    rt.define_property(natives, "setShare", set_share, false).map_err(|e| cx.jerr(e))?;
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
