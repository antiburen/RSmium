//! [`Window`]: el contexto de una pagina. Une un `Runtime` de `rsm-js` con el
//! `Document` (propio o prestado al parser) y el [`Host`] del integrador.

use crate::cx::{Cx, DocSlot, Helpers, Res, TAG_KEEPER, pack};
use crate::host::Host;
use crate::page::PageState;
use rsm_dom::{Document, NodeId};
use rsm_html::Parser;
use rsm_js::{Limits, Runtime, Value};
use rsm_url::Url;
use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;
use std::time::Duration;

/// Parametros de creacion de una ventana.
#[derive(Clone)]
pub struct WindowOptions {
    /// URL del documento.
    pub url: String,
    pub referrer: String,
    /// `text/html` salvo documentos XML.
    pub content_type: String,
    pub charset: String,
    /// Idiomas preferidos (solo los que el usuario eligio exponer).
    pub languages: Vec<String>,
    /// Limites del motor JS (heap, pila...).
    pub limits: Limits,
    /// Tiempo maximo de cada tarea (script, temporizador, evento...): un script
    /// colgado se corta al superarlo.
    pub task_time_limit: Duration,
    /// Cabeceras `Content-Security-Policy` del documento.
    pub csp: Vec<String>,
    /// El navegador permite `document.cookie` a este documento.
    pub cookies_allowed: bool,
    /// Milisegundos desde la epoca Unix al inicio de la navegacion.
    pub time_origin: f64,
    /// Profundidad en el arbol de marcos: 0 en la ventana de nivel superior.
    pub frame_depth: u8,
    /// `window.name` inicial (el atributo `name` del marco).
    pub frame_name: String,
    /// Origen serializado que el navegador fijo para el documento, si no es el de su URL
    /// (`about:srcdoc`, `about:blank`, marcos aislados); `null` es un origen opaco.
    pub origin: Option<String>,
    /// URL base de un documento `about:` (la del documento que lo contiene).
    pub base_url: Option<String>,
    /// Presupuesto de workers y lienzos, compartido con los demas documentos de la pagina.
    pub budget: crate::PageBudget,
    /// Perturbar los pixeles que leen los scripts de los lienzos (contra la huella digital).
    pub canvas_noise: bool,
}
impl Default for WindowOptions {
    fn default() -> Self {
        WindowOptions {
            url: "about:blank".into(),
            referrer: String::new(),
            content_type: "text/html".into(),
            charset: "UTF-8".into(),
            languages: vec!["en-US".into(), "en".into()],
            limits: Limits { heap_bytes: 256 << 20, ..Limits::default() },
            task_time_limit: Duration::from_secs(10),
            csp: Vec::new(),
            cookies_allowed: true,
            time_origin: 0.0,
            frame_depth: 0,
            frame_name: String::new(),
            origin: None,
            base_url: None,
            budget: crate::PageBudget::default(),
            canvas_noise: true,
        }
    }
}

/// Funciones JS internas. Se capturan las primitivas antes de que corra
/// ningun script de la pagina, para que esta no pueda interceptarlas.
const HELPERS: &str = r#"(function () {
'use strict';
const O = Object, create = O.create, setProto = O.setPrototypeOf, freeze = O.freeze, gopd = O.getOwnPropertyDescriptor, defProp = O.defineProperty;
const apply = Reflect.apply, ownKeys = Reflect.ownKeys;
const isProto = O.prototype.isPrototypeOf;
const ArrayC = Array, from = Array.from, isArray = Array.isArray;
const WeakRefC = WeakRef, deref = WeakRef.prototype.deref;
const MapC = Map, mapGet = Map.prototype.get, mapSet = Map.prototype.set, mapHas = Map.prototype.has, mapForEach = Map.prototype.forEach;
const SetC = Set, setAdd = Set.prototype.add, setForEach = Set.prototype.forEach;
const DateC = Date, dateValue = Date.prototype.valueOf, RegExpC = RegExp, reTest = RegExp.prototype.test, reSource = gopd(RegExp.prototype, 'source').get, reFlags = gopd(RegExp.prototype, 'flags').get;
const ErrorC = Error, FunctionC = Function, evalC = eval, StringC = String, NumberC = Number, BooleanC = Boolean, BigIntC = BigInt, SymbolC = Symbol;
const ABC = ArrayBuffer, abSlice = ArrayBuffer.prototype.slice, abLen = gopd(ArrayBuffer.prototype, 'byteLength').get;
const TA = O.getPrototypeOf(Uint8Array), taBuf = gopd(TA.prototype, 'buffer').get, taOff = gopd(TA.prototype, 'byteOffset').get, taLen = gopd(TA.prototype, 'byteLength').get, taLength = gopd(TA.prototype, 'length').get, taTag = gopd(TA.prototype, Symbol.toStringTag).get, taSet = TA.prototype.set;
const U8 = Uint8Array, DV = DataView, dvBuf = gopd(DataView.prototype, 'buffer').get, dvOff = gopd(DataView.prototype, 'byteOffset').get, dvLen = gopd(DataView.prototype, 'byteLength').get;
const ctors = { Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array };
const errors = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
const toStr = O.prototype.toString, strSlice = String.prototype.slice, jsonStr = JSON.stringify;
const empty = freeze(create(null));
const tag = v => apply(toStr, v, []);
class B { constructor(o) { return o; } }
class S extends B { #s; constructor(o, s) { super(o); this.#s = s; } static g(o) { return #s in o ? o.#s : undefined; } }
function push(a, v) { defProp(a, a.length, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); }
let cloneError = null;
function dce(msg) { return cloneError ? cloneError(msg) : new TypeError(msg); }
function clone(v, transfer) {
  const memo = new MapC();
  let count = 0;
  const transferred = [];
  if (transfer !== undefined && transfer !== null) {
    const tl = apply(from, ArrayC, [transfer]);
    for (let i = 0; i < tl.length; i++) { const t = tl[i];
      if (tag(t) !== '[object ArrayBuffer]') throw dce('Value at index of transfer list is not a transferable.');
      if (apply(mapHas, memo, [t])) throw dce('ArrayBuffer is duplicated in the transfer list.');
      apply(mapSet, memo, [t, null]);
      push(transferred, t);
    }
  }
  const go = (x, depth) => {
    if (++count > 1048576 || depth > 2048) throw dce('Value too large or too deep to clone.');
    const t = typeof x;
    if (x === null || t === 'undefined' || t === 'boolean' || t === 'number' || t === 'string' || t === 'bigint') return x;
    if (t === 'symbol') throw dce('Symbol values cannot be cloned.');
    if (t === 'function') throw dce('Functions cannot be cloned.');
    if (apply(mapHas, memo, [x])) { const m = apply(mapGet, memo, [x]); if (m !== null) return m; }
    const k = tag(x);
    let out;
    switch (k) {
      case '[object Boolean]': out = new BooleanC(apply(BooleanC.prototype.valueOf, x, [])); break;
      case '[object Number]': out = new NumberC(apply(NumberC.prototype.valueOf, x, [])); break;
      case '[object String]': out = new StringC(apply(StringC.prototype.valueOf, x, [])); break;
      case '[object BigInt]': out = O(apply(BigIntC.prototype.valueOf, x, [])); break;
      case '[object Date]': out = new DateC(apply(dateValue, x, [])); break;
      case '[object RegExp]': out = new RegExpC(apply(reSource, x, []), apply(reFlags, x, [])); break;
      case '[object ArrayBuffer]': out = apply(abSlice, x, [0]); break;
      case '[object DataView]': { const b = go(apply(dvBuf, x, []), depth + 1); out = new DV(b, apply(dvOff, x, []), apply(dvLen, x, [])); break; }
      case '[object Map]': out = new MapC(); apply(mapSet, memo, [x, out]); apply(mapForEach, x, [(val, key) => apply(mapSet, out, [go(key, depth + 1), go(val, depth + 1)])]); return out;
      case '[object Set]': out = new SetC(); apply(mapSet, memo, [x, out]); apply(setForEach, x, [val => apply(setAdd, out, [go(val, depth + 1)])]); return out;
      case '[object Error]': {
        const name = StringC(x.name);
        const C = errors[name] || ErrorC;
        const md = gopd(x, 'message');
        out = md && 'value' in md ? new C(StringC(md.value)) : new C();
        const sd = gopd(x, 'stack'); if (sd && 'value' in sd) defProp(out, 'stack', { __proto__: null, value: StringC(sd.value), writable: true, configurable: true });
        break;
      }
      case '[object Array]': {
        out = new ArrayC(); apply(mapSet, memo, [x, out]);
        const keys = ownKeys(x);
        for (let i = 0; i < keys.length; i++) { const key = keys[i]; if (typeof key !== 'string') continue; const d = gopd(x, key); if (!d || !d.enumerable) continue; defProp(out, key, { __proto__: null, value: go(x[key], depth + 1), writable: true, enumerable: true, configurable: true }); }
        defProp(out, 'length', { __proto__: null, value: x.length });
        return out;
      }
      case '[object Object]': {
        if (isHost(x)) throw dce('The object could not be cloned.');
        out = {}; apply(mapSet, memo, [x, out]);
        const keys = ownKeys(x);
        for (let i = 0; i < keys.length; i++) { const key = keys[i]; if (typeof key !== 'string') continue; const d = gopd(x, key); if (!d || !d.enumerable) continue; defProp(out, key, { __proto__: null, value: go(x[key], depth + 1), writable: true, enumerable: true, configurable: true }); }
        return out;
      }
      default:
        if (cloneHost) { const h = cloneHost(x); if (h !== undefined) { out = h; break; } }
        if (k in typedTags) {
          const b = go(apply(taBuf, x, []), depth + 1);
          out = new ctors[apply(taTag, x, [])](b, apply(taOff, x, []), apply(taLength, x, []));
          break;
        }
        throw dce('The object could not be cloned.');
    }
    apply(mapSet, memo, [x, out]);
    return out;
  };
  const r = go(v, 0);
  for (let i = 0; i < transferred.length; i++) { if (detach) detach(transferred[i]); }
  return r;
}
const typedTags = create(null);
for (const n in ctors) typedTags['[object ' + n + ']'] = true;
let isHost = () => false, detach = null, cloneHost = null;
function inspect(v, depth) {
  depth = depth || 0;
  const t = typeof v;
  if (t === 'string') return depth ? apply(jsonStr, undefined, [v]) : v;
  if (t === 'function') return '[Function' + (v.name ? ': ' + StringC(v.name) : '') + ']';
  if (t === 'symbol') return apply(SymbolC.prototype.toString, v, []);
  if (t === 'bigint') return StringC(v) + 'n';
  if (v === null || t !== 'object') return StringC(v);
  try {
    const k = tag(v);
    if (k === '[object Error]') { const d = gopd(v, 'stack'); return d && 'value' in d ? StringC(d.value) : StringC(v); }
    if (depth > 2) return k === '[object Array]' ? '[Array]' : '[Object]';
    if (k === '[object Array]') {
      const parts = []; const n = v.length > 100 ? 100 : v.length;
      for (let i = 0; i < n; i++) { const d = gopd(v, StringC(i)); push(parts, d && 'value' in d ? inspect(d.value, depth + 1) : ''); }
      if (v.length > 100) push(parts, '...');
      return '[' + parts.join(', ') + ']';
    }
    if (k !== '[object Object]') return k;
    const keys = ownKeys(v), parts = [];
    for (let i = 0; i < keys.length && i < 100; i++) {
      const key = keys[i]; if (typeof key !== 'string') continue;
      const d = gopd(v, key); push(parts, key + ': ' + (d && 'value' in d ? inspect(d.value, depth + 1) : '[Getter]'));
    }
    return '{' + parts.join(', ') + '}';
  } catch (e) { return '[object]'; }
}
return {
  stamp: o => { const s = create(null); new S(o, s); return s; },
  slots: o => S.g(o),
  nobj: () => create(null),
  setProto: (o, p) => { setProto(o, p); return o; },
  isProtoOf: function (v) { return v !== null && (typeof v === 'object' || typeof v === 'function') && apply(isProto, this, [v]); },
  arrayCopy: a => { const out = []; for (let i = 0; i < a.length; i++) push(out, a[i]); return out; },
  toArray: v => apply(from, ArrayC, [v]),
  weakRef: v => new WeakRefC(v),
  weakDeref: r => apply(deref, r, []),
  freeze: a => freeze(a),
  compileHandler: (args, body, doc, form, el) => {
    FunctionC(args, body);
    const mk = FunctionC('document', 'form', 'element', 'with (document || this) with (form || this) with (element || this) return function (' + args + ') {\n' + body + '\n};');
    return apply(mk, empty, [doc, form, el]);
  },
  evalTimer: src => function () { (0, evalC)(src); },
  patternTest: (p, v, multi) => {
    let re; try { re = new RegExpC('^(?:' + p + ')$', 'v'); } catch (e) { return true; }
    if (!multi) return apply(reTest, re, [v]);
    const parts = v.split(',');
    for (let i = 0; i < parts.length; i++) if (!apply(reTest, re, [parts[i]])) return false;
    return true;
  },
  makeDate: ms => new DateC(ms),
  dateValue: d => tag(d) === '[object Date]' ? apply(dateValue, d, []) : undefined,
  intArrayKind: v => { const k = tag(v); return k === '[object Int8Array]' || k === '[object Uint8Array]' || k === '[object Uint8ClampedArray]' || k === '[object Int16Array]' || k === '[object Uint16Array]' || k === '[object Int32Array]' || k === '[object Uint32Array]' || k === '[object BigInt64Array]' || k === '[object BigUint64Array]'; },
  copyBytes: (dst, src) => { apply(taSet, new U8(apply(taBuf, dst, []), apply(taOff, dst, []), apply(taLen, dst, [])), [new U8(src)]); },
  inspect: v => inspect(v, 0),
  clone,
  setCloneHooks: (err, host, det, copy) => { cloneError = err; isHost = host; detach = det; cloneHost = copy; },
  bufferLen: b => apply(abLen, b, []),
};
})()"#;

const HELPER_NAMES: &[&str] = &[
    "setProto", "isProtoOf", "arrayCopy", "toArray", "weakRef", "weakDeref", "freeze", "compileHandler", "evalTimer", "patternTest", "makeDate", "dateValue", "intArrayKind",
    "copyBytes", "inspect", "clone", "setCloneHooks", "bufferLen",
];

/// Estado de un control de formulario.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ControlState {
    pub value: String,
    pub checked: bool,
    /// `<option>` elegidas de un `<select>`, en orden de documento.
    pub selected: Vec<NodeId>,
}

/// Contexto de una pagina: `Runtime`, documento y objetos del DOM.
pub struct Window {
    rt: Runtime,
    cx: Rc<Cx>,
}

impl Window {
    /// Ventana con un documento vacio (sin parser).
    pub fn new(host: Box<dyn Host>, options: WindowOptions) -> Result<Window, String> {
        Self::build(host, options, DocSlot::Owned(Box::new(Document::new())), None)
    }
    /// Contexto de un worker dedicado: mismas clases, global `DedicatedWorkerGlobalScope`.
    pub(crate) fn new_worker(host: Box<dyn Host>, options: WindowOptions, link: Rc<crate::worker::Child>, policies: Vec<crate::csp::Policy>) -> Result<Window, String> {
        let w = Self::build(host, options, DocSlot::Owned(Box::new(Document::new())), Some(link))?;
        w.cx.page.borrow_mut().scripts.policies = policies;
        Ok(w)
    }
    /// Ventana cuyo documento lo construye `parser`: el parser y los scripts
    /// comparten el mismo arbol. Al terminar, [`Window::finish_parsing`].
    pub fn with_parser(host: Box<dyn Host>, options: WindowOptions, parser: Parser) -> Result<Window, String> {
        let w = Self::build(host, options, DocSlot::Parsing(Box::new(parser)), None)?;
        w.cx.page.borrow_mut().scripts.parsing = true;
        Ok(w)
    }

    fn build(host: Box<dyn Host>, o: WindowOptions, doc: DocSlot, worker: Option<Rc<crate::worker::Child>>) -> Result<Window, String> {
        crate::areas::install(AREAS);
        let mut rt = Runtime::new(o.limits.clone());
        rt.set_time_budget(Some(o.task_time_limit));
        // Nombres del lenguaje en el global, para quitar despues lo que no existe en un worker.
        let before = match worker {
            Some(_) => crate::worker::global_names(&mut rt).map_err(|e| e.to_string())?,
            None => Vec::new(),
        };
        // El mismo idioma que anuncia `navigator.language`, no el del sistema.
        rt.set_default_locale(o.languages.first().map_or("en-US", |s| s.as_str()));
        let cx = install(&mut rt, host, &o, doc, worker.is_some(), None)?;
        let mut w = Window { rt, cx };
        if let Some(link) = worker {
            crate::worker::setup_scope(&w.cx, &mut w.rt, &before, link).map_err(|v| w.rt.to_js_error(v).to_string())?;
        }
        crate::canvas::hide_if_unsupported(&w.cx, &mut w.rt).map_err(|v| w.rt.to_js_error(v).to_string())?;
        crate::webgl::hide_if_unsupported(&w.cx, &mut w.rt).map_err(|v| w.rt.to_js_error(v).to_string())?;
        crate::subtle::hide_if_insecure(&w.cx, &mut w.rt).map_err(|v| w.rt.to_js_error(v).to_string())?;
        Ok(w)
    }

    /// Ejecuta `f` como una entrada al motor (una tarea): los valores creados
    /// dentro siguen vivos hasta el final y el presupuesto de tiempo se aplica
    /// al conjunto. Despues se vacian las microtareas y se recolectan los arboles
    /// que nadie alcanza.
    pub(crate) fn run<R: 'static>(&mut self, f: impl FnOnce(&Cx, &mut Runtime) -> R + 'static) -> Option<R> {
        let out: Rc<RefCell<Option<R>>> = Rc::new(RefCell::new(None));
        let o2 = out.clone();
        let cx2 = self.cx.clone();
        *self.cx.job.borrow_mut() = Some(Box::new(move |rt: &mut Runtime| {
            crate::custom::catch_up(&cx2, rt);
            let r = f(&cx2, rt);
            *o2.borrow_mut() = Some(r);
            // Punto de control de microtareas dentro del mismo presupuesto.
            if let Err(e) = rt.run_microtasks() {
                let v = cx2.jerr(e);
                if !cx2.is_term(v) {
                    let _ = crate::events::report_exception(&cx2, rt, v);
                }
            }
            crate::idb::after_task(&cx2, rt);
        }));
        let t = self.cx.hp().trampoline.get(&self.rt);
        let r = self.rt.call_function(t, Value::UNDEFINED, &[]);
        if r.as_ref().is_err_and(|e| e.kind != rsm_js::ErrorKind::Thrown) {
            self.cx.terminated.set(true);
        }
        if self.cx.terminated.replace(false) && !crate::worker::closing(&self.cx) {
            self.rt.interrupt_handle().clear();
            let trace = self.rt.take_timeout_trace();
            let msg = "A script exceeded its time budget and was stopped.";
            self.cx.console(crate::host::ConsoleLevel::Error, &if trace.is_empty() { msg.to_string() } else { format!("{msg}\n{}", trace.trim_end()) });
        }
        self.after_task();
        out.borrow_mut().take()
    }

    fn after_task(&mut self) {
        let rejected = self.rt.take_unhandled_rejections();
        if !rejected.is_empty() {
            let roots: Vec<rsm_js::Rooted> = rejected.into_iter().map(|v| self.rt.root(v)).collect();
            let cx = self.cx.clone();
            *self.cx.job.borrow_mut() = Some(Box::new(move |rt: &mut Runtime| {
                for r in roots {
                    let p = r.get(rt);
                    let _ = crate::events::unhandled_rejection(&cx, rt, p);
                }
            }));
            let t = self.cx.hp().trampoline.get(&self.rt);
            let _ = self.rt.call_function(t, Value::UNDEFINED, &[]);
            self.cx.terminated.set(false);
        }
        crate::worker::retain(&self.cx, &mut self.rt);
        crate::blank::prune(&self.cx, &mut self.rt);
        self.cx.collect(&mut self.rt);
        for c in crate::blank::descendants(&self.cx) {
            c.cx.collect(&mut self.rt);
        }
        crate::canvas::flush(&self.cx);
        crate::webgl::flush(&self.cx, &mut self.rt);
    }

    // ---- documento ----

    /// Documento principal (mientras se analiza, el del parser).
    pub fn document(&self) -> Ref<'_, Document> {
        self.cx.doc()
    }
    /// Acceso mutable al documento. El integrador no debe mover ni liberar
    /// nodos por aqui: para eso estan las API del DOM.
    pub fn document_mut(&self) -> RefMut<'_, Document> {
        self.cx.doc_mut()
    }
    /// El parser, mientras el documento se esta analizando.
    pub fn parser(&self) -> Option<RefMut<'_, Parser>> {
        RefMut::filter_map(self.cx.doc.borrow_mut(), |d| match d {
            DocSlot::Parsing(p) => Some(&mut **p),
            DocSlot::Owned(_) => None,
        })
        .ok()
    }
    /// Intercambia el arbol de la ventana por `tree`. Sirve para que el integrador sea quien
    /// guarde el documento y la ventana lo reciba solo mientras corre su codigo: se llama
    /// antes y despues de cada llamada a la ventana, con el mismo `tree`. Mientras la ventana
    /// tiene el arbol de repuesto no debe ejecutarse nada que lea el documento.
    pub fn swap_tree(&mut self, tree: &mut crate::Tree) {
        std::mem::swap(&mut *self.cx.doc.borrow_mut(), tree);
    }
    /// El `Runtime` de la pagina.
    pub fn runtime(&mut self) -> &mut Runtime {
        &mut self.rt
    }
    /// Estado de interaccion de un elemento para el estilo (foco, formularios,
    /// dialogos modales), ya combinado con [`Host::interaction_state`].
    pub fn element_state(&self, node: NodeId) -> rsm_css::StateFlags {
        crate::state::element_state(&self.cx, node)
    }

    // ---- scripts ----

    /// Ejecuta codigo como un script clasico de la pagina (una tarea). Devuelve
    /// el resultado convertido a cadena, o el mensaje de la excepcion.
    pub fn eval(&mut self, source: &str, name: &str) -> Result<String, String> {
        let src = source.to_string();
        let name = name.to_string();
        let r = self.run(move |cx, rt| match rt.eval(&src, &name) {
            Ok(v) => match rt.value_to_string(v) {
                Ok(s) => Ok(s),
                Err(e) => Err(e.to_string()),
            },
            Err(e) => {
                if e.kind != rsm_js::ErrorKind::Thrown {
                    cx.terminated.set(true);
                }
                Err(if e.kind == rsm_js::ErrorKind::Thrown { crate::events::describe(cx, rt, e.value).0 } else { e.message })
            }
        });
        r.unwrap_or_else(|| Err("script interrupted".into()))
    }

    // ---- ciclo de vida del analisis ----

    /// El parser cerro un `<script>` ([`rsm_html::ParseEvent::Script`]). Si
    /// devuelve [`ScriptOutcome::Blocking`], el integrador sigue atendiendo la
    /// red y llama a [`Window::run_blocking_script`] cuando
    /// [`Window::blocking_script_ready`]; despues, `script_finished` del parser.
    pub fn parser_script(&mut self, node: NodeId) -> crate::ScriptOutcome {
        crate::scripts::mark_parser_inserted(&self.cx, node);
        self.run(move |cx, rt| crate::scripts::prepare(cx, rt, node, true).unwrap_or(crate::ScriptOutcome::Continue)).unwrap_or(crate::ScriptOutcome::Continue)
    }
    /// El script bloqueante ya tiene su codigo (o fallo).
    pub fn blocking_script_ready(&self) -> bool {
        crate::scripts::blocking_ready(&self.cx)
    }
    /// Hay un script bloqueante pendiente.
    pub fn has_blocking_script(&self) -> bool {
        crate::scripts::has_blocking(&self.cx)
    }
    /// Ejecuta el script bloqueante si esta listo.
    pub fn run_blocking_script(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::scripts::run_blocking(cx, rt);
        });
    }
    /// Fin del analisis: el documento pasa a la ventana, `readyState` a
    /// `interactive`, se ejecutan los scripts diferidos y `DOMContentLoaded`
    /// (cuando esten todos cargados).
    pub fn finish_parsing(&mut self) {
        {
            let mut slot = self.cx.doc.borrow_mut();
            if let DocSlot::Parsing(_) = &*slot {
                let old = std::mem::replace(&mut *slot, DocSlot::Owned(Box::new(Document::new())));
                if let DocSlot::Parsing(p) = old {
                    *slot = DocSlot::Owned(Box::new(p.into_document()));
                }
            }
        }
        self.cx.page.borrow_mut().scripts.parsing = false;
        self.set_ready_state("interactive");
        self.run(|cx, rt| {
            let _ = crate::scripts::try_finish_defer(cx, rt);
        });
    }
    fn set_ready_state(&mut self, s: &'static str) {
        self.cx.page.borrow_mut().ready_state = s;
        if s == "interactive" {
            crate::extras::on_interactive(&self.cx);
        }
        self.run(|cx, rt| {
            let root = cx.doc().root();
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "readystatechange", false, false, true);
        });
    }
    /// Ya se disparo `DOMContentLoaded`.
    pub fn dom_content_loaded(&self) -> bool {
        self.cx.page.borrow().scripts.dcl_fired
    }
    /// Todos los recursos cargaron: `readyState` `complete`, `load` y `pageshow`. Solo la
    /// primera vez: lo que un script cargue despues no repite los avisos.
    pub fn fire_load(&mut self) {
        if self.cx.page.borrow().ready_state == "complete" {
            return;
        }
        self.set_ready_state("complete");
        self.run(|cx, rt| {
            let g = rt.global_object();
            let doc = cx.doc().root();
            let dv = cx.wrap(rt, doc)?;
            // `load` se despacha en la ventana con el documento como objetivo.
            let (ev, d) = crate::events::new_event(cx, rt, "Event", "load", false, false)?;
            crate::events::with_event(cx, d, |e| e.trusted = true);
            cx.slot_set(rt, ev, "target", dv)?;
            crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)?;
            crate::extras::on_load(cx, rt)?;
            let (ev, d) = crate::events::new_event(cx, rt, "PageTransitionEvent", "pageshow", false, false)?;
            crate::events::with_event(cx, d, |e| e.trusted = true);
            crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)?;
            Ok::<(), Value>(())
        });
        // Las funciones compiladas por adelantado que la carga no uso ya no compensan su memoria.
        self.rt.drop_precompiled();
    }
    /// Scripts (bloqueantes, diferidos, asincronos o en orden) aun sin ejecutar.
    pub fn pending_scripts(&self) -> usize {
        self.cx.page.borrow().scripts.pending_count()
    }
    /// Elementos `<script type=module>` preparados hasta ahora, ejecutados o no.
    pub fn module_scripts(&self) -> Vec<NodeId> {
        self.cx.page.borrow().scripts.module_nodes.clone()
    }
    /// Atiende un `<link rel=modulepreload>` (o uno cuyos atributos cambiaron).
    pub fn preload_module(&mut self, link: NodeId) {
        self.run(move |cx, rt| {
            let _ = crate::modules::preload(cx, rt, link);
        });
    }
    /// Anade una politica CSP (por ejemplo, de un `<meta http-equiv>`).
    pub fn add_csp(&mut self, header: &str) {
        self.cx.page.borrow_mut().scripts.policies.push(crate::csp::Policy::parse(header));
    }

    // ---- red ----

    /// Cabecera de una respuesta pedida con [`Host::fetch`].
    pub fn fetch_response(&mut self, id: crate::RequestId, head: &crate::ResponseHead) {
        if crate::worker::route_head(&self.cx, id, head) {
            return;
        }
        let ct = head.headers.iter().find(|h| h.0.eq_ignore_ascii_case("content-type")).map(|h| h.1.clone());
        if crate::scripts::fetch_head(&self.cx, id, head.status, ct.as_deref()) || crate::modules::fetch_head(&self.cx, id, head) {
            return;
        }
        let head = head.clone();
        self.run(move |cx, rt| {
            let _ = crate::net::on_response(cx, rt, id, &head);
        });
    }
    /// Datos del cuerpo de una respuesta.
    pub fn fetch_data(&mut self, id: crate::RequestId, data: &[u8]) {
        if crate::worker::route_data(&self.cx, id, data) {
            return;
        }
        if crate::scripts::fetch_data(&self.cx, id, data) || crate::modules::fetch_data(&self.cx, id, data) {
            return;
        }
        let data = data.to_vec();
        self.run(move |cx, rt| {
            let _ = crate::net::on_data(cx, rt, id, &data);
        });
    }
    /// Fin de una respuesta (`ok` falso: error de red, abortada o bloqueada).
    pub fn fetch_finished(&mut self, id: crate::RequestId, ok: bool) {
        if crate::worker::route_done(&self.cx, id, ok) {
            return;
        }
        self.run(move |cx, rt| {
            if !crate::scripts::fetch_done(cx, rt, id, ok).unwrap_or(true) && !crate::modules::fetch_done(cx, rt, id, ok).unwrap_or(true) {
                let _ = crate::net::on_finished(cx, rt, id, ok);
            }
        });
    }
    /// Novedad de una conexion abierta con [`Host::ws_open`].
    pub fn ws_notice(&mut self, id: crate::WsId, notice: crate::WsNotice) {
        if crate::worker::route_ws(&self.cx, id, &notice) {
            return;
        }
        self.run(move |cx, rt| {
            let _ = crate::websocket::on_notice(cx, rt, id, notice);
        });
    }
    /// Da por fallidas todas las peticiones de scripts pendientes (sin red).
    pub fn fail_pending_fetches(&mut self) {
        let mut ids: Vec<crate::RequestId> = self.cx.page.borrow().scripts.fetches.keys().copied().collect();
        ids.extend(crate::modules::requests(&self.cx));
        for id in ids {
            self.fetch_finished(id, false);
        }
    }

    // ---- bucle de eventos ----

    /// Proximo instante (reloj de [`Host::now`]) en el que hay trabajo: 0 si hay
    /// tareas ya listas, `None` si no hay nada pendiente.
    pub fn next_wakeup(&self) -> Option<f64> {
        if crate::worker::has_pending(&self.cx) || crate::canvas::has_fresh_frames(&self.cx) || crate::scripts::has_compiled(&self.cx) {
            return Some(0.0);
        }
        // Tambien lo de los documentos en blanco de sus marcos.
        let kids = crate::blank::descendants(&self.cx).into_iter().filter_map(|c| crate::eventloop::next_wakeup(&c.cx));
        crate::eventloop::next_wakeup(&self.cx).into_iter().chain(kids).reduce(f64::min)
    }
    /// Ejecuta como mucho `max` tareas listas (cada una con su presupuesto de
    /// tiempo y su punto de control de microtareas). Devuelve cuantas corrio.
    pub fn run_tasks(&mut self, max: usize) -> usize {
        // Lo que mandaron los workers (red, mensajes, errores) entra como tareas.
        let pumped = crate::worker::pump(&self.cx) | crate::canvas::has_fresh_frames(&self.cx) | crate::scripts::pump_compiled(&self.cx);
        crate::canvas::poll_placeholders(&self.cx);
        let mut n = 0;
        while n < max {
            let now = self.cx.now();
            let Some(task) = crate::eventloop::take_task(&self.cx, now) else { break };
            self.run(move |cx, rt| {
                let _ = task(cx, rt);
            });
            n += 1;
        }
        for c in crate::blank::descendants(&self.cx) {
            while n < max {
                let now = self.cx.now();
                let Some(task) = crate::eventloop::take_task(&c.cx, now) else { break };
                let (ccx, realm) = (c.cx.clone(), c.realm);
                self.run(move |_, rt| {
                    crate::blank::in_realm(rt, realm, |rt| {
                        let _ = task(&ccx, rt);
                    });
                });
                n += 1;
            }
        }
        if n == 0 && pumped { 1 } else { n }
    }
    /// Reloj del `Host`, en milisegundos.
    pub(crate) fn now_ms(&self) -> f64 {
        self.cx.now()
    }
    /// Cambios de hora de la zona del usuario (como [`Runtime::set_timezone`]), tambien para
    /// los workers que cree la pagina.
    pub fn set_timezone(&mut self, changes: &[(i64, i32)]) {
        self.rt.set_timezone(changes);
        *self.cx.wk.time_zone.borrow_mut() = changes.to_vec();
    }
    /// Hay callbacks de `requestAnimationFrame` pendientes.
    pub fn wants_animation_frame(&self) -> bool {
        !self.cx.page.borrow().ev.frames.is_empty()
    }
    /// Paso "update the rendering": callbacks de `requestAnimationFrame` con la
    /// marca de tiempo del fotograma.
    pub fn run_animation_frame(&mut self, now: f64) {
        self.run(move |cx, rt| {
            let _ = crate::eventloop::run_frames(cx, rt, now);
        });
    }
    /// Hay callbacks de `requestIdleCallback` pendientes.
    pub fn wants_idle(&self) -> bool {
        !self.cx.page.borrow().ev.idle.is_empty()
    }
    /// Nodos cuyos oyentes de la rueda pueden cancelar el desplazamiento.
    pub fn wheel_blockers(&self) -> Vec<NodeId> {
        let s = self.cx.s.borrow();
        let blocks = |l: &crate::cx::Listener| !l.passive && matches!(&*l.ty, "wheel" | "mousewheel");
        let keys = s.listeners.iter().filter(|(_, v)| v.iter().any(blocks)).map(|(k, _)| *k);
        let mut nodes: Vec<NodeId> = keys.filter_map(|k| s.wraps.get(crate::cx::unpack(k).2 as usize).filter(|w| w.data == k)?.node).collect();
        nodes.sort_unstable();
        nodes
    }
    /// Hay algun oyente de uno de esos eventos.
    pub fn listens_to(&self, types: &[&str]) -> bool {
        self.cx.s.borrow().listeners.values().flatten().any(|l| types.contains(&&*l.ty))
    }
    /// Hay objetivos nuevos de observadores de tamano o interseccion sin su primer aviso.
    pub fn has_new_observations(&self) -> bool {
        self.cx.page.borrow().ev.observing
    }
    /// Callbacks de `requestIdleCallback` hasta `deadline` (reloj del `Host`).
    pub fn run_idle_callbacks(&mut self, deadline: f64) {
        self.run(move |cx, rt| {
            let _ = crate::eventloop::run_idle(cx, rt, deadline);
        });
    }
    /// Cambio de visibilidad: `visibilitychange` y estrangulado de temporizadores.
    pub fn set_hidden(&mut self, hidden: bool) {
        if self.cx.page.borrow().hidden == hidden {
            return;
        }
        self.cx.page.borrow_mut().hidden = hidden;
        self.run(|cx, rt| {
            let root = cx.doc().root();
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(root), "visibilitychange", true, false, true);
        });
    }
    /// `beforeunload`: devuelve verdadero si la pagina pide confirmar la salida.
    pub fn before_unload(&mut self) -> bool {
        self.run(|cx, rt| {
            let g = rt.global_object();
            let (ev, d) = crate::events::new_event(cx, rt, "BeforeUnloadEvent", "beforeunload", false, true).ok()?;
            crate::events::with_event(cx, d, |e| e.trusted = true);
            let ok = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d).ok()?;
            let rv = crate::events::with_event(cx, d, |e| e.str("returnValue")).flatten();
            Some(!ok || rv.is_some_and(|s| !s.is_empty()))
        })
        .flatten()
        .unwrap_or(false)
    }
    /// `pagehide` (al guardarla en la cache de ida y vuelta, con `persisted`) o `pageshow` (al
    /// sacarla de ella).
    pub fn page_transition(&mut self, show: bool, persisted: bool) {
        self.run(move |cx, rt| {
            let g = rt.global_object();
            let ty = if show { "pageshow" } else { "pagehide" };
            if let Ok((ev, d)) = crate::events::new_event(cx, rt, "PageTransitionEvent", ty, false, false) {
                crate::events::with_event(cx, d, |e| {
                    e.trusted = true;
                    e.set_num("persisted", if persisted { 1.0 } else { 0.0 });
                });
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
        });
    }
    /// La pagina no puede entrar en la cache de ida y vuelta: escucha `unload` (como Chrome) o
    /// tiene workers vivos.
    pub fn blocks_back_forward_cache(&self) -> bool {
        let unload = self.cx.s.borrow().listeners.get(&0).is_some_and(|v| v.iter().any(|l| &*l.ty == "unload"));
        unload || self.worker_threads() > 0 || self.cx.idb.busy.get()
    }
    /// `pagehide` y `unload` antes de descartar la pagina.
    pub fn unload(&mut self) {
        self.run(|cx, rt| {
            let g = rt.global_object();
            if let Ok((ev, d)) = crate::events::new_event(cx, rt, "PageTransitionEvent", "pagehide", false, false) {
                crate::events::with_event(cx, d, |e| e.trusted = true);
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Window, "unload", false, false, true);
        });
    }
    /// El usuario recorrio el historial a una entrada del mismo documento.
    /// El historial volvio a la entrada `index` de este documento (0, la que lo cargo), con `url`.
    pub fn history_traversed(&mut self, url: &str, index: u32) {
        let old = self.cx.page.borrow().url.clone();
        let new = Url::parse(url).ok();
        if let Some(u) = &new {
            self.cx.page.borrow_mut().url = u.clone();
        }
        {
            let mut p = self.cx.page.borrow_mut();
            p.history_pos = index.min(p.history_len.saturating_sub(1));
        }
        // Cambio solo el fragmento: tambien `hashchange`, tras `popstate`.
        let hash = new.filter(|u| u.fragment() != old.fragment() && u.without_fragment().as_str() == old.without_fragment().as_str()).map(|u| (old.as_str().to_string(), u.as_str().to_string()));
        self.run(move |cx, rt| {
            let g = rt.global_object();
            let pos = cx.page.borrow().history_pos;
            let state = cx.slot_get(rt, g, &format!("historyState#{pos}")).unwrap_or(Value::NULL);
            let state = if state.is_undefined() { Value::NULL } else { state };
            let _ = cx.slot_set(rt, g, "historyState", state);
            if let Ok((ev, d)) = crate::events::new_event(cx, rt, "PopStateEvent", "popstate", false, false) {
                crate::events::with_event(cx, d, |e| e.trusted = true);
                let _ = cx.slot_set(rt, ev, "state", if state.is_undefined() { Value::NULL } else { state });
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
            if let Some((o, n)) = &hash
                && let Ok((ev, d)) = crate::events::new_event(cx, rt, "HashChangeEvent", "hashchange", false, false)
            {
                crate::events::with_event(cx, d, |e| {
                    e.trusted = true;
                    e.set_str("oldURL", Some(o.as_str().into()));
                    e.set_str("newURL", Some(n.as_str().into()));
                });
                let _ = crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d);
            }
        });
    }
    /// Un enlace del documento lleva a un fragmento suyo: navega como `location.href = url`.
    pub fn fragment_navigated(&mut self, url: &str) {
        let Ok(u) = Url::parse(url) else { return };
        self.run(move |cx, rt| {
            let _ = crate::window_api::navigate_to(cx, rt, u, false, "");
        });
    }
    /// Cambio el viewport o las preferencias: reevalua `matchMedia`.
    pub fn media_changed(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::window_api::evaluate_media(cx, rt);
        });
    }
    /// Despacha `resize` en la ventana.
    pub fn resized(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Window, "resize", false, false, true);
            let _ = crate::extras::on_resize(cx, rt);
            let _ = crate::window_api::evaluate_media(cx, rt);
        });
    }
    /// Un elemento termino de cargar su recurso (`img`, `link`, `style`, `iframe`...):
    /// dispara `load` o `error` y resuelve `img.decode()`.
    pub fn element_loaded(&mut self, node: NodeId, ok: bool) {
        self.run(move |cx, rt| {
            crate::eventloop::settle_decodes(cx, rt, node, ok);
            let _ = crate::events::fire(cx, rt, crate::events::Tgt::Node(node), if ok { "load" } else { "error" }, false, false, true);
            // Un oyente pudo poner otra imagen, que aun esta en camino.
            if cx.with_host(|h, d| h.image_state(d, node)).complete {
                cx.page.borrow_mut().ev.held_images.remove(&node);
            }
        });
    }
    /// Mensaje de otra ventana (`postMessage`). `origin` es el del remitente segun el
    /// navegador y `data`, lo que serializo [`Host::post_message`] en su ventana.
    /// `ports`, los puertos que lleva, con los identificadores que valen aqui.
    pub fn message_from(&mut self, source: crate::WindowRef, origin: &str, data: &[u8], ports: &[(u64, u64)]) {
        let (origin, items) = (origin.to_string(), crate::worker::import(&self.cx, data, ports));
        self.run(move |cx, rt| {
            let _ = crate::frames::receive(cx, rt, source, &origin, items);
        });
    }
    /// Respuestas de IndexedDB del navegador (ver [`Host::idb_send`]): `ctx` 0 es esta ventana;
    /// otro, el worker con ese numero.
    pub fn idb_message(&mut self, ctx: u32, data: &[u8]) {
        if ctx == 0 {
            crate::idb::receive(&self.cx, data);
        } else {
            crate::worker::idb_to_worker(&self.cx, ctx, data);
        }
    }
    /// Mensaje de otra ventana para un puerto que esta aqui (ver [`Host::port_message`]).
    pub fn port_message(&mut self, port: u64, data: &[u8], ports: &[(u64, u64)]) {
        crate::worker::port_from_window(&self.cx, port, data, ports);
    }
    /// Un `<img>` no tiene nada que cargar por ahora: ya no hace falta mantenerlo vivo.
    pub fn image_idle(&mut self, node: NodeId) {
        self.cx.page.borrow_mut().ev.held_images.remove(&node);
    }

    /// Evento o resultado de `play()` de un elemento multimedia: se encola como tarea.
    /// Adjunta a `node` el `MediaSource` de la URL `blob:` que eligio. `false` si no es la
    /// de ningun `MediaSource` disponible (entonces se trata como cualquier otra URL).
    pub fn media_source_attach(&mut self, url: &str, node: NodeId) -> bool {
        let url = url.to_string();
        self.run(move |cx, rt| crate::mse::attach(cx, rt, &url, node)).unwrap_or(false)
    }

    /// `node` deja de usar su `MediaSource`, si tenia.
    pub fn media_source_detach(&mut self, node: NodeId) {
        self.run(move |cx, rt| crate::mse::detach(cx, rt, node));
    }

    /// El navegador respondio a `document.requestStorageAccess()` (la peticion `id` que paso
    /// por [`crate::Host::request_storage_access`]).
    pub fn storage_access_reply(&mut self, id: u32, granted: bool) {
        self.run(move |cx, _| crate::document::storage_access_reply(cx, id, granted));
    }

    pub fn media_notice(&mut self, node: NodeId, notice: crate::MediaNotice) {
        self.run(move |cx, rt| {
            let _ = crate::media::notice(cx, rt, node, notice);
        });
    }

    // ---- entrada del usuario ----

    /// Despacha un evento de confianza en `target` (la ventana con `None`).
    /// Devuelve falso si el script cancelo la accion por defecto. Un `click`
    /// ejecuta ademas la activacion (enlaces, envios, casillas, etiquetas...).
    pub fn dispatch_event(&mut self, target: Option<NodeId>, event: crate::TrustedEvent) -> bool {
        self.run(move |cx, rt| crate::input::dispatch_trusted(cx, rt, target, &event).unwrap_or(true)).unwrap_or(true)
    }
    /// Mueve el foco por una accion del usuario (con sus eventos).
    pub fn set_focus(&mut self, node: Option<NodeId>) {
        self.run(move |cx, rt| {
            let _ = crate::focus::set_focus(cx, rt, node, true);
        });
    }
    /// Valor escrito por el usuario en un control. El integrador despacha
    /// despues `input` (y `change` al confirmar) con [`Window::dispatch_event`].
    pub fn set_control_value(&mut self, node: NodeId, value: &str) {
        let v = value.to_string();
        self.run(move |cx, rt| {
            let _ = crate::forms::set_value_from_user(cx, rt, node, &v);
        });
    }
    /// Valor, marca y opciones elegidas de un control (`input`, `textarea`, `select`) segun los
    /// scripts. Los cambios se avisan con [`Host::attribute_changed`] de nombre vacio.
    pub fn control_state(&self, node: NodeId) -> Option<ControlState> {
        crate::forms::control_state(&self.cx, node)
    }
    /// Elemento con el foco.
    pub fn focused(&self) -> Option<NodeId> {
        self.cx.page.borrow().focused
    }
    /// Seleccion actual: (anclaje, foco) como puntos frontera.
    pub fn selection(&mut self) -> Option<((NodeId, u32), (NodeId, u32))> {
        crate::range::selection_points(&self.cx)
    }
    /// Fija la seleccion por una accion del usuario.
    pub fn set_selection(&mut self, anchor: (NodeId, u32), focus: (NodeId, u32)) {
        self.run(move |cx, rt| {
            let _ = crate::range::set_selection_points(cx, rt, anchor, focus);
        });
    }

    // ---- observadores ----

    /// Paso de `ResizeObserver` en "update the rendering" (tras el layout).
    pub fn run_resize_observers(&mut self) {
        self.run(|cx, rt| {
            let _ = crate::observers::run_resize(cx, rt);
        });
    }
    /// Paso de `IntersectionObserver` en "update the rendering".
    pub fn run_intersection_observers(&mut self) {
        self.cx.page.borrow_mut().ev.observing = false;
        self.run(|cx, rt| {
            let _ = crate::observers::run_intersection(cx, rt);
        });
    }
    /// URL de datos creada con `URL.createObjectURL`: tipo y bytes.
    pub fn resolve_blob_url(&self, url: &str) -> Option<(String, std::rc::Rc<[u8]>)> {
        crate::data::resolve_blob_url(&self.cx, url)
    }
    // ---- memoria ----

    /// Recolecciones del heap JS hechas hasta ahora.
    pub fn gc_count(&self) -> u64 {
        self.rt.gc_count()
    }
    /// Recoleccion completa del heap JS y liberacion de los nodos que ya no
    /// alcanza nadie.
    pub fn collect_garbage(&mut self) {
        self.rt.collect_garbage();
        self.cx.collect(&mut self.rt);
    }
    /// Nodos vivos en la arena (incluidos los separados).
    pub fn node_count(&self) -> usize {
        self.cx.doc().len()
    }
    /// Envoltorios JS de nodos vivos.
    pub fn wrapper_count(&self) -> usize {
        self.cx.s.borrow().wraps.iter().filter(|w| w.node.is_some()).count()
    }
    /// Objetos del anfitrion con estado vivo (eventos, colecciones...).
    pub fn host_object_count(&self) -> usize {
        self.cx.s.borrow().objs.len()
    }
    /// Hilos de workers de esta pagina que aun no han terminado.
    pub fn worker_threads(&self) -> usize {
        crate::worker::live_threads(&self.cx)
    }
    /// Bytes estimados del heap JS.
    pub fn js_heap_bytes(&self) -> usize {
        self.rt.memory_usage()
    }
}

/// Instala una ventana (clases, global y estado) en el realm activo de `rt`. `terminate` es el
/// valor de terminacion del runtime si ya se conoce (lo calcula la primera ventana).
pub(crate) fn install(rt: &mut Runtime, host: Box<dyn Host>, o: &WindowOptions, doc: DocSlot, worker: bool, terminate: Option<Value>) -> Result<Rc<Cx>, String> {
    let blank = terminate.is_some();
    let url = Url::parse(&o.url).or_else(|_| Url::parse("about:blank")).map_err(|e| e.to_string())?;
    let mut page = PageState::new(url);
    page.referrer = o.referrer.clone();
    page.content_type = o.content_type.clone();
    page.charset = o.charset.clone();
    page.languages = o.languages.clone();
    page.time_origin = o.time_origin;
    page.cookies_allowed = o.cookies_allowed;
    page.frame.depth = o.frame_depth;
    page.window_name = o.frame_name.clone();
    page.frame.base = o.base_url.as_deref().and_then(|b| Url::parse(b).ok());
    page.frame.origin = o.origin.as_deref().map(|s| Url::parse(s).map_or_else(|_| rsm_url::Origin::new_opaque(), |u| u.origin()));
    page.scripts.policies = o.csp.iter().map(|h| crate::csp::Policy::parse(h)).collect();
    let cx = Rc::new(Cx::new(doc, host, page));
    cx.cv.no_noise.set(!o.canvas_noise);
    *cx.me.borrow_mut() = Rc::downgrade(&cx);
    cx.cv.set_budget(o.budget.canvas.clone());
    *cx.wk.budget.borrow_mut() = o.budget.clone();
    let err = |e: rsm_js::JsError| e.to_string();

    // Valor de terminacion (no capturable por el script). Es del runtime: una ventana en otro
    // realm del mismo runtime reutiliza el de la primera.
    let terminate = match terminate {
        Some(t) => t,
        None => {
            let term = Rc::new(std::cell::Cell::new(Value::UNDEFINED));
            let t2 = term.clone();
            let ih = rt.interrupt_handle();
            let probe = rt.new_function("", 1, move |rt, call| {
                ih.interrupt();
                let r = rt.call_raw(call.arg(0), Value::UNDEFINED, &[]);
                ih.clear();
                if let Err(v) = r {
                    t2.set(v);
                }
                Ok(Value::UNDEFINED)
            });
            let probe = rt.root(probe);
            let looper = rt.eval("(function () { for (;;) {} })", "rsm:probe").map_err(err)?;
            let p = probe.get(rt);
            rt.call_function(p, Value::UNDEFINED, &[looper]).map_err(err)?;
            term.get()
        }
    };
    let helpers = rt.eval(HELPERS, "rsm:helpers").map_err(err)?;
    let helpers = rt.root(helpers);
    let get = |rt: &mut Runtime, name: &str| -> Result<Value, String> {
        let h = helpers.get(rt);
        rt.get_property(h, name).map_err(err)
    };
    let slots = rt.new_host_slot_key();
    let slots = rt.root(slots);
    let nobj = get(rt, "nobj")?;
    let nobj = rt.root(nobj);
    let c2 = cx.clone();
    let tramp = rt.new_function("", 0, move |rt, _| {
        let job = c2.job.borrow_mut().take();
        if let Some(j) = job {
            j(rt);
        }
        Ok(Value::UNDEFINED)
    });
    let tramp = rt.root(tramp);
    cx.h.set(Helpers {
        slots,
        nobj,
        terminate,
        trampoline: tramp,
        misc: RefCell::new(Default::default()),
    })
    .map_err(|_| "helpers".to_string())?;
    for name in HELPER_NAMES {
        let v = get(rt, name)?;
        cx.set_misc(rt, name, v);
    }
    let classes = crate::classes::register_all(&cx, rt).map_err(|v| format!("registro de clases: {}", rt.to_js_error(v)))?;
    cx.classes.set(classes).map_err(|_| "classes".to_string())?;
    // Guardian del documento principal (siempre vivo).
    let keeper = rt.new_host_object(cx.c().keeper, pack(TAG_KEEPER, 0, 0));
    let s = cx.stamp(rt, keeper).map_err(|v| rt.to_js_error(v).to_string())?;
    let _ = s;
    cx.set_misc(rt, "docKeeper", keeper);
    crate::mutation::install(&cx, rt);
    crate::eventloop::install(&cx, rt);
    crate::collections::install(rt).map_err(err)?;
    crate::attrs::install(rt).map_err(err)?;
    crate::cssom::install(rt).map_err(err)?;
    crate::data::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::net::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::custom::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::shadow::install(&cx, rt);
    crate::shadow::install_members(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::extras::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    // Los ganchos de modulos son de todo el runtime: los documentos en blanco de los marcos, que
    // comparten el de quien los contiene y no descargan nada, no los sustituyen.
    if !blank {
        crate::modules::install(&cx, rt);
    }
    crate::worker::install(&cx, rt, worker).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::canvas::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    setup_global(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::idb::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    cx.realm.set(Some(rt.current_realm()));
    Ok(cx)
}

const OWN_ATTRIBUTES: &str = r#"(function (g, P) {
  for (const k of ['self', 'frames', 'parent', 'length']) {
    const d = Object.getOwnPropertyDescriptor(P, k);
    if (!d || !d.get) continue;
    delete P[k];
    const set = { set(v) { Object.defineProperty(this, k, { value: v, writable: true, enumerable: true, configurable: true }); } }.set;
    Object.defineProperty(set, 'name', { value: 'set ' + k });
    Object.defineProperty(g, k, { get: d.get, set, enumerable: true, configurable: true });
  }
})"#;

fn setup_global(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let wp = rt.class_prototype(cx.c().get("Window"));
    let f = cx.misc(rt, "setProto");
    rt.call_raw(f, Value::UNDEFINED, &[g, wp])?;
    cx.stamp(rt, g)?;
    // Los atributos de `Window` van en el propio global (WebIDL, [Global]); de momento solo estos,
    // que son [Replaceable]: asignarles los sustituye por una propiedad de datos.
    let own = rt.eval(OWN_ATTRIBUTES, "rsm:window-own").map_err(|e| cx.jerr(e))?;
    rt.call_raw(own, Value::UNDEFINED, &[g, wp])?;
    // Ganchos del clonado estructurado.
    let c1 = cx.clone();
    let dce = rt.new_function("", 1, move |rt, call| {
        let m = rt.value_to_string(call.arg(0)).unwrap_or_default();
        Ok(crate::exc::dom_err(&c1, rt, "DataCloneError", &m))
    });
    let c2 = cx.clone();
    let is_host = rt.new_function("", 1, move |rt, call| Ok(Value::boolean(c2.obj_data(rt, call.arg(0)).is_some() || c2.node_of(rt, call.arg(0)).is_some())));
    let det = rt.new_function("", 1, move |rt, call| {
        rt.detach_array_buffer(call.arg(0));
        Ok(Value::UNDEFINED)
    });
    // Objetos del anfitrion que se pueden clonar dentro del mismo realm (`CryptoKey`).
    let c3 = cx.clone();
    let copy = rt.new_function("", 1, move |rt, call| match crate::subtle::key_of(&c3, rt, call.arg(0)) {
        Some(k) => crate::subtle::wrap_key_object(&c3, rt, k),
        None => Ok(Value::UNDEFINED),
    });
    let hooks = cx.misc(rt, "setCloneHooks");
    rt.call_raw(hooks, Value::UNDEFINED, &[dce, is_host, det, copy])?;
    // Constructores con nombre propio.
    crate::forms::install_named_constructors(cx, rt)?;
    crate::matrix::install(cx, rt)?;
    Ok(())
}

/// Las areas que el nucleo llama por enganche (ver `areas`).
const AREAS: crate::areas::Areas = crate::areas::Areas {
    media_register: crate::media::register,
    mse_register: crate::mse::register,
    webgl_register: crate::webgl::register,
    crypto_register: crate::subtle::register,
    webgl_context: crate::webgl::get_context,
    webgl_snapshot: crate::webgl::canvas_snapshot,
    webgl_is_global: crate::webgl::is_global,
    idb_is_global: crate::idb::is_global,
    idb_install: crate::idb::install,
    media_element: crate::media::element,
    media_video: crate::media::video,
    media_track_element: crate::media::track_element,
    media_audio_ctor: crate::media::audio_ctor,
    is_media_source: crate::mse::is_media_source,
    cites_node: crate::media::cites_node,
    crypto_key_of: crate::subtle::key_of,
    crypto_wrap_key: crate::subtle::wrap_key_object,
};
