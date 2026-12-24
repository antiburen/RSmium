//! Ayudas para declarar clases y convertir valores segun WebIDL.

use crate::cx::{Cx, Res};
use rsm_js::{CallInfo, ClassBuilder, ClassId, HostResult, Runtime, Value, ValueType};
use std::collections::HashMap;
use std::rc::Rc;

/// Constructor de clases con el contexto ya capturado.
#[doc(hidden)] // interno de rsm-webapi
pub struct Cls {
    pub b: ClassBuilder,
    cx: Rc<Cx>,
    name: String,
}

#[doc(hidden)] // interno de rsm-webapi
pub trait Hf: Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult + 'static {}
impl<T: Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult + 'static> Hf for T {}

/// El cuerpo de un enlace, ya sin su tipo. Los metodos `add_*` de [`Cls`] y sus envoltorios se
/// compilan asi una sola vez, en vez de una copia por enlace (con mas de mil, cerca de 1 MB del
/// ejecutable), al precio de una llamada indirecta.
type Native = Box<dyn Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult>;

impl Cls {
    pub fn new(cx: &Rc<Cx>, name: &str) -> Cls {
        Cls { b: ClassBuilder::new(name), cx: cx.clone(), name: name.to_string() }
    }
    pub fn parent(mut self, p: ClassId) -> Self {
        self.b = self.b.parent(p);
        self
    }
    pub fn ctor(mut self, f: impl Hf) -> Self {
        self.add_ctor(Box::new(f));
        self
    }
    pub fn legacy_caller(mut self, f: impl Hf) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.legacy_caller(move |rt, call| f(&cx, rt, call));
        self
    }
    pub fn method(mut self, name: &str, arity: u32, f: impl Hf) -> Self {
        self.add_method(name, arity, Box::new(f));
        self
    }
    pub fn static_method(mut self, name: &str, arity: u32, f: impl Hf) -> Self {
        self.add_static_method(name, arity, Box::new(f));
        self
    }
    pub fn getter(mut self, name: &str, f: impl Hf) -> Self {
        self.add_getter(name, Box::new(f));
        self
    }
    pub fn accessor(mut self, name: &str, g: impl Hf, s: impl Hf) -> Self {
        self.add_accessor(name, Box::new(g), Box::new(s));
        self
    }
    fn add_ctor(&mut self, f: Native) {
        let cx = self.cx.clone();
        let name = self.name.clone();
        self.b = std::mem::take(&mut self.b).constructor(move |rt, call| {
            // Como en WebIDL: llamar a la interfaz sin `new` es un error, sea cual sea.
            if call.new_target.is_none() {
                let m = format!("Failed to construct '{name}': Please use the 'new' operator, this DOM object constructor cannot be called as a function.");
                return Err(cx.type_error(rt, &m));
            }
            f(&cx, rt, call)
        });
    }
    fn add_method(&mut self, name: &str, arity: u32, f: Native) {
        let cx = self.cx.clone();
        self.b = std::mem::take(&mut self.b)
            .method(name, arity, move |rt, call| crate::blank::as_owner(&cx, rt, call.this, |cx, rt| crate::custom::scoped(cx, rt, |rt| f(cx, rt, call))));
    }
    fn add_static_method(&mut self, name: &str, arity: u32, f: Native) {
        let cx = self.cx.clone();
        self.b = std::mem::take(&mut self.b).static_method(name, arity, move |rt, call| f(&cx, rt, call));
    }
    fn add_getter(&mut self, name: &str, f: Native) {
        let cx = self.cx.clone();
        self.b = std::mem::take(&mut self.b).getter(name, move |rt, call| crate::blank::as_owner(&cx, rt, call.this, |cx, rt| f(cx, rt, call)));
    }
    fn add_accessor(&mut self, name: &str, g: Native, s: Native) {
        let (c1, c2) = (self.cx.clone(), self.cx.clone());
        self.b = std::mem::take(&mut self.b).accessor(
            name,
            move |rt, call| crate::blank::as_owner(&c1, rt, call.this, |cx, rt| g(cx, rt, call)),
            move |rt, call| crate::blank::as_owner(&c2, rt, call.this, |cx, rt| crate::custom::scoped(cx, rt, |rt| s(cx, rt, call))),
        );
    }
    /// Lee y escribe un atributo de contenido.
    /// El getter con nombre se consulta antes que el prototipo (`[LegacyOverrideBuiltIns]`).
    pub fn named_properties_first(mut self) -> Self {
        self.b = self.b.named_properties_first();
        self
    }
    pub fn named_getter(mut self, f: impl Fn(&Cx, &mut Runtime, u64, &str) -> Result<Option<Value>, Value> + 'static) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.named_getter(move |rt, d, n| f(&cx, rt, d, n));
        self
    }
    pub fn named_setter(mut self, f: impl Fn(&Cx, &mut Runtime, u64, &str, Value) -> Result<bool, Value> + 'static) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.named_setter(move |rt, d, n, v| {
            if !cx.ce.on.get() {
                return f(&cx, rt, d, n, v);
            }
            let mut out = Ok(false);
            crate::custom::scoped(&cx, rt, |rt| {
                out = f(&cx, rt, d, n, v);
                Ok(Value::UNDEFINED)
            })?;
            out
        });
        self
    }
    pub fn named_deleter(mut self, f: impl Fn(&Cx, &mut Runtime, u64, &str) -> Result<bool, Value> + 'static) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.named_deleter(move |rt, d, n| {
            if !cx.ce.on.get() {
                return f(&cx, rt, d, n);
            }
            let mut out = Ok(false);
            crate::custom::scoped(&cx, rt, |rt| {
                out = f(&cx, rt, d, n);
                Ok(Value::UNDEFINED)
            })?;
            out
        });
        self
    }
    /// Ver [`ClassBuilder::named_as_data`].
    pub fn named_as_data(mut self) -> Self {
        self.b = self.b.named_as_data();
        self
    }
    pub fn named_enum(mut self, f: impl Fn(&Cx, &mut Runtime, u64) -> Vec<String> + 'static) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.named_enumerator(move |rt, d| f(&cx, rt, d));
        self
    }
    pub fn indexed(
        mut self,
        get: impl Fn(&Cx, &mut Runtime, u64, u32) -> Result<Option<Value>, Value> + 'static,
        len: impl Fn(&Cx, &mut Runtime, u64) -> u32 + 'static,
    ) -> Self {
        let (c1, c2) = (self.cx.clone(), self.cx.clone());
        self.b = self.b.indexed_getter(move |rt, d, i| get(&c1, rt, d, i)).indexed_length(move |rt, d| len(&c2, rt, d));
        self
    }
    /// Los indices son propiedades propias que se le ponen: de solo lectura para el script.
    pub fn own_indices(mut self) -> Self {
        self.b = self.b.own_indices();
        self
    }
    pub fn indexed_setter(mut self, f: impl Fn(&Cx, &mut Runtime, u64, u32, Value) -> Result<bool, Value> + 'static) -> Self {
        let cx = self.cx.clone();
        self.b = self.b.indexed_setter(move |rt, d, i, v| f(&cx, rt, d, i, v));
        self
    }
    pub fn finalizer(mut self, f: impl FnMut(u64) + 'static) -> Self {
        self.b = self.b.finalizer(f);
        self
    }
    /// Sus objetos van con su elemento cuando este pasa a otra ventana (ver `transplant.rs`).
    #[doc(hidden)] // interno de rsm-webapi
    pub fn movable(mut self) -> Self {
        self.b = self.b.movable();
        self
    }
    /// Registra la clase como clase de objetos con estado en la tabla.
    pub fn obj(self, rt: &mut Runtime, reg: &mut Reg) -> ClassId {
        let fin = self.cx.fin.clone();
        let name = self.name.clone();
        let c = self.finalizer(crate::cx::obj_finalizer(fin));
        reg.add(rt, &name, c.b)
    }
    /// Registra una clase de nodos (finalizador de envoltorios).
    pub fn node(self, rt: &mut Runtime, reg: &mut Reg) -> ClassId {
        let fin = self.cx.fin.clone();
        let name = self.name.clone();
        let c = self.finalizer(crate::cx::wrap_finalizer(fin));
        // Sus objetos son nodos: pueden pasar a otra ventana (ver `transplant.rs`).
        reg.add(rt, &name, c.b.movable())
    }
    /// Registra la clase sin finalizador propio.
    pub fn plain(self, rt: &mut Runtime, reg: &mut Reg) -> ClassId {
        let name = self.name.clone();
        reg.add(rt, &name, self.b)
    }
}

/// Registro de clases por nombre.
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Reg {
    pub by_name: HashMap<String, ClassId>,
}
impl Reg {
    fn add(&mut self, rt: &mut Runtime, name: &str, b: ClassBuilder) -> ClassId {
        let id = rt.register_class(b);
        self.by_name.insert(name.to_string(), id);
        id
    }
    pub fn get(&self, name: &str) -> ClassId {
        match self.by_name.get(name) {
            Some(c) => *c,
            None => panic!("clase {name} no registrada"),
        }
    }
}
// ---- conversiones ----

#[doc(hidden)] // interno de rsm-webapi
pub fn sv(rt: &mut Runtime, v: &str) -> HostResult {
    Ok(rt.string(v)?)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn num(n: f64) -> HostResult {
    Ok(Value::number(n))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn boolean(b: bool) -> HostResult {
    Ok(Value::boolean(b))
}

/// ToString de WebIDL (DOMString).
#[doc(hidden)] // interno de rsm-webapi
pub fn to_str(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<String> {
    if v.is_symbol() {
        return Err(cx.type_error(rt, "Cannot convert a Symbol value to a string"));
    }
    rt.value_to_string(v).map_err(|e| cx.jerr(e))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn arg_str(cx: &Cx, rt: &mut Runtime, call: &CallInfo, i: usize) -> Res<String> {
    to_str(cx, rt, call.arg(i))
}
/// Argumento obligatorio: TypeError si falta.
#[doc(hidden)] // interno de rsm-webapi
pub fn need(cx: &Cx, rt: &mut Runtime, call: &CallInfo, n: usize, what: &str) -> Res<()> {
    if call.args.len() < n {
        return Err(cx.type_error(rt, &format!("Failed to execute '{what}': {n} argument(s) required, but only {} present.", call.args.len())));
    }
    Ok(())
}
/// `DOMString?`: null y undefined pasan a `None` solo si `null` (undefined se convierte).
pub(crate) fn to_str_nullable(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<String>> {
    if v.is_null() { Ok(None) } else { to_str(cx, rt, v).map(Some) }
}
/// Argumento opcional: undefined es `None`.
#[doc(hidden)] // interno de rsm-webapi
pub fn opt_str(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<String>> {
    if v.is_undefined() { Ok(None) } else { to_str(cx, rt, v).map(Some) }
}
#[doc(hidden)] // interno de rsm-webapi
pub fn to_num(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<f64> {
    if let Some(n) = v.as_number() {
        return Ok(n);
    }
    rt.value_to_number(v).map_err(|e| cx.jerr(e))
}
fn modulo_int(n: f64, bits: u32, signed: bool) -> f64 {
    if !n.is_finite() {
        return 0.0;
    }
    let t = n.trunc();
    let m = 2f64.powi(bits as i32);
    let mut r = t.rem_euclid(m);
    if signed && r >= m / 2.0 {
        r -= m;
    }
    r
}
#[doc(hidden)] // interno de rsm-webapi
pub fn to_i32(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<i32> {
    Ok(modulo_int(to_num(cx, rt, v)?, 32, true) as i32)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn to_u32(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u32> {
    Ok(modulo_int(to_num(cx, rt, v)?, 32, false) as u32)
}
pub fn to_u16(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u16> {
    Ok(modulo_int(to_num(cx, rt, v)?, 16, false) as u16)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn to_i64(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<i64> {
    let n = to_num(cx, rt, v)?;
    if !n.is_finite() {
        return Ok(0);
    }
    Ok(n.trunc().clamp(-9007199254740991.0, 9007199254740991.0) as i64)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn to_bool(rt: &Runtime, v: Value) -> bool {
    rt.to_boolean(v)
}
pub fn is_callable(rt: &Runtime, v: Value) -> bool {
    rt.type_of(v) == ValueType::Function
}
/// Lee un miembro de un diccionario (puede ejecutar getters del script).
#[doc(hidden)] // interno de rsm-webapi
pub fn dict_get(cx: &Cx, rt: &mut Runtime, dict: Value, name: &str) -> Res<Value> {
    if !dict.is_object() {
        return Ok(Value::UNDEFINED);
    }
    rt.get_property(dict, name).map_err(|e| cx.jerr(e))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn dict_bool(cx: &Cx, rt: &mut Runtime, dict: Value, name: &str, default: bool) -> Res<bool> {
    let v = dict_get(cx, rt, dict, name)?;
    Ok(if v.is_undefined() { default } else { rt.to_boolean(v) })
}
pub fn dict_str(cx: &Cx, rt: &mut Runtime, dict: Value, name: &str) -> Res<Option<String>> {
    let v = dict_get(cx, rt, dict, name)?;
    opt_str(cx, rt, v)
}
pub fn dict_num(cx: &Cx, rt: &mut Runtime, dict: Value, name: &str) -> Res<Option<f64>> {
    let v = dict_get(cx, rt, dict, name)?;
    if v.is_undefined() { Ok(None) } else { to_num(cx, rt, v).map(Some) }
}
#[doc(hidden)] // interno de rsm-webapi
pub fn get(cx: &Cx, rt: &mut Runtime, o: Value, name: &str) -> Res<Value> {
    rt.get_property(o, name).map_err(|e| cx.jerr(e))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn define(cx: &Cx, rt: &mut Runtime, o: Value, name: &str, v: Value) -> Res<()> {
    rt.define_property(o, name, v, true).map_err(|e| cx.jerr(e))
}
/// Pone el nativo `name` en `natives`, el objeto que recibe un guion interno. Todos pasan por aqui: otro
/// con el mismo nombre taparia al primero sin que nada lo dijera, y con `debug_assertions` es un fallo.
#[doc(hidden)] // interno de rsm-webapi
pub fn define_native(cx: &Cx, rt: &mut Runtime, natives: Value, name: &str, f: Value, enumerable: bool) -> Res<()> {
    debug_assert!(rt.own_data_property(natives, name).is_none(), "nativo repetido: `{name}`");
    rt.define_property(natives, name, f, enumerable).map_err(|e| cx.jerr(e))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn call(cx: &Cx, rt: &mut Runtime, f: Value, this: Value, args: &[Value]) -> Res<Value> {
    let r = rt.call_raw(f, this, args);
    if let Err(e) = r
        && cx.is_term(e)
    {
        cx.terminated.set(true);
    }
    r
}
/// Array JS a partir de valores.
#[doc(hidden)] // interno de rsm-webapi
pub fn array(rt: &mut Runtime, items: &[Value]) -> Res<Value> {
    Ok(rt.array(items)?)
}
/// Como [`list_from`] para un array que hizo el navegador: por indice, sin el iterador, que la
/// pagina puede cambiar (y con el se llevaria el array y lo que tiene dentro).
#[doc(hidden)] // interno de rsm-webapi
pub fn own_list(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Vec<Value>> {
    let len = get(cx, rt, v, "length")?;
    (0..to_num(cx, rt, len)? as u32).map(|i| rt.get_index(v, i).map_err(|e| cx.jerr(e))).collect()
}

/// Recorre un iterable o array-like sencillo (arrays y objetos con `length`).
#[doc(hidden)] // interno de rsm-webapi
pub fn list_from(cx: &Cx, rt: &mut Runtime, v: Value, max: usize) -> Res<Vec<Value>> {
    if !v.is_object() {
        return Err(cx.type_error(rt, "Value is not a sequence"));
    }
    let f = cx.misc(rt, "toArray");
    let arr = call(cx, rt, f, Value::UNDEFINED, &[v])?;
    let len = get(cx, rt, arr, "length")?;
    let n = to_num(cx, rt, len)? as usize;
    if n > max {
        return Err(cx.range_error(rt, "Sequence too long"));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(rt.get_index(arr, i as u32).map_err(|e| cx.jerr(e))?);
    }
    Ok(out)
}
