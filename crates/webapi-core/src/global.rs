//! Instalacion de una ventana en un realm: opciones, ayudantes en JavaScript, clases, global y
//! estado. La usan la ventana, los workers y los marcos en blanco.

use crate::cx::{Cx, DocSlot, Helpers, Res, TAG_KEEPER, pack};
use crate::host::Host;
use crate::page::PageState;
use rsm_js::{Limits, Runtime, Value};
use rsm_url::Url;
use std::cell::RefCell;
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
    /// Reloj con el que se mide `task_time_limit` (el anfitrion da el tiempo de CPU del hilo:
    /// lo que el hilo pasa sin turno o esperando una respuesta no cuenta). Sin el, reloj de pared.
    pub budget_clock: Option<rsm_js::BudgetClock>,
    /// Cabeceras `Content-Security-Policy` del documento. (Las de solo aviso, con
    /// `Window::add_csp_report_only`.)
    pub csp: Vec<String>,
    /// El navegador permite `document.cookie` a este documento.
    pub cookies_allowed: bool,
    /// El usuario bloqueo las cookies y datos del sitio: IndexedDB y Cache fallan como en Chrome
    /// (tambien en sus workers).
    pub data_blocked: bool,
    /// Milisegundos desde la epoca Unix al inicio de la navegacion.
    pub time_origin: f64,
    /// Tiempos de la peticion del documento, contados desde `time_origin`.
    pub navigation: crate::host::NavigationTiming,
    /// `crossOriginIsolated`, como lo decidio el navegador; tambien da la resolucion de los
    /// relojes ([`crate::limits::ISOLATED_TIMER_RESOLUTION_MS`]).
    pub cross_origin_isolated: bool,
    /// Profundidad en el arbol de marcos: 0 en la ventana de nivel superior.
    pub frame_depth: u8,
    /// `location.ancestorOrigins`: los origenes de quienes contienen al documento, del mas cercano
    /// al de la pestana (`null` los opacos).
    pub ancestor_origins: Vec<String>,
    /// `window.name` inicial (el atributo `name` del marco).
    pub frame_name: String,
    /// Origen serializado que el navegador fijo para el documento, si no es el de su URL
    /// (`about:srcdoc`, `about:blank`, marcos aislados); `null` es un origen opaco.
    pub origin: Option<String>,
    /// El origen es opaco por el `sandbox` del documento (su atributo, su CSP o lo heredado).
    pub sandboxed_origin: bool,
    /// Con el documento aislado por `sandbox`, si puede navegar la ventana de arriba: siempre y
    /// solo con un gesto del usuario. `None`, sin aislar.
    pub sandbox_navigation: Option<(bool, bool)>,
    /// El `sandbox` del documento no le deja enviar formularios (falta `allow-forms`).
    pub sandboxed_forms: bool,
    /// URL base de un documento `about:` (la del documento que lo contiene).
    pub base_url: Option<String>,
    /// Presupuesto de workers y lienzos, compartido con los demas documentos de la pagina.
    pub budget: crate::PageBudget,
    /// Perturbar los pixeles que leen los scripts de los lienzos (contra la huella digital).
    pub canvas_noise: bool,
    /// El navegador abre los PDF (`navigator.pdfViewerEnabled`, `navigator.plugins`).
    pub pdf_viewer: bool,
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
            budget_clock: None,
            csp: Vec::new(),
            cookies_allowed: true,
            data_blocked: false,
            time_origin: 0.0,
            navigation: Default::default(),
            cross_origin_isolated: false,
            sandboxed_origin: false,
            sandbox_navigation: None,
            sandboxed_forms: false,
            frame_depth: 0,
            ancestor_origins: Vec::new(),
            frame_name: String::new(),
            origin: None,
            base_url: None,
            budget: crate::PageBudget::default(),
            canvas_noise: true,
            pdf_viewer: false,
        }
    }
}

/// Funciones JS internas. Se capturan las primitivas antes de que corra
/// ningun script de la pagina, para que esta no pueda interceptarlas.
const HELPERS: &str = r#"(function (FunctionC, evalC) {
'use strict';
const O = Object, create = O.create, setProto = O.setPrototypeOf, freeze = O.freeze, gopd = O.getOwnPropertyDescriptor, defProp = O.defineProperty;
const apply = Reflect.apply, ownKeys = Reflect.ownKeys, hasOwn = Object.prototype.hasOwnProperty;
const isProto = O.prototype.isPrototypeOf;
const ArrayC = Array, from = Array.from, isArray = Array.isArray;
const WeakRefC = WeakRef, deref = WeakRef.prototype.deref;
const MapC = Map, mapGet = Map.prototype.get, mapSet = Map.prototype.set, mapHas = Map.prototype.has, mapForEach = Map.prototype.forEach;
const SetC = Set, setAdd = Set.prototype.add, setForEach = Set.prototype.forEach;
const DateC = Date, dateValue = Date.prototype.valueOf, RegExpC = RegExp, reTest = RegExp.prototype.test, reSource = gopd(RegExp.prototype, 'source').get;
// Las banderas, de una en una: `flags` consulta las demas en el prototipo, que es de la pagina.
const reFlag = ['hasIndices', 'global', 'ignoreCase', 'multiline', 'dotAll', 'unicode', 'unicodeSets', 'sticky'].map(n => gopd(RegExp.prototype, n).get), LETTERS = 'dgimsuvy';
const flagsOf = x => { let f = ''; for (let i = 0; i < 8; i++) if (apply(reFlag[i], x, [])) f += LETTERS[i]; return f; };
const ErrorC = Error, StringC = String, NumberC = Number, BooleanC = Boolean, BigIntC = BigInt, SymbolC = Symbol;
const ABC = ArrayBuffer, abSlice = ArrayBuffer.prototype.slice, abLen = gopd(ArrayBuffer.prototype, 'byteLength').get;
const TA = O.getPrototypeOf(Uint8Array), taBuf = gopd(TA.prototype, 'buffer').get, taOff = gopd(TA.prototype, 'byteOffset').get, taLen = gopd(TA.prototype, 'byteLength').get, taLength = gopd(TA.prototype, 'length').get, taTag = gopd(TA.prototype, Symbol.toStringTag).get, taSet = TA.prototype.set;
const abResizable = gopd(ArrayBuffer.prototype, 'resizable').get, abMax = gopd(ArrayBuffer.prototype, 'maxByteLength').get;
const U8 = Uint8Array, DV = DataView, dvBuf = gopd(DataView.prototype, 'buffer').get, dvOff = gopd(DataView.prototype, 'byteOffset').get, dvLen = gopd(DataView.prototype, 'byteLength').get;
const ctors = { Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, Float16Array };
const errors = { Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
const toStr = O.prototype.toString, strSlice = String.prototype.slice, jsonStr = JSON.stringify;
const empty = freeze(create(null));
const tag = v => apply(toStr, v, []);
class B { constructor(o) { return o; } }
class S extends B { #s; constructor(o, s) { super(o); this.#s = s; } static g(o) { return #s in o ? o.#s : undefined; } }
function push(a, v) { defProp(a, a.length, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); }
let cloneError = null, DomError = null, QuotaError = null, excRecord = null;
function dce(msg) { return cloneError ? cloneError(msg) : new TypeError(msg); }
function clone(v, transfer, storage) {
  const memo = new MapC();
  let count = 0;
  const transferred = [];
  if (transfer !== undefined && transfer !== null) {
    const tl = apply(from, ArrayC, [transfer]);
    for (let i = 0; i < tl.length; i++) { const t = tl[i];
      if (t === null || typeof t !== 'object' || classOf(t) !== 'ArrayBuffer') throw dce('Value at index of transfer list is not a transferable.');
      if (apply(mapHas, memo, [t])) throw dce('ArrayBuffer is duplicated in the transfer list.');
      if (noDetach && noDetach(t)) throw dce('ArrayBuffer at index ' + i + ' is not detachable and could not be transferred.');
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
    // La marca y la clase internas, nunca la etiqueta, que la pone la pagina: de un `DOMException` se
    // copian sus datos, y lo que solo dice ser otra cosa es un objeto como otro cualquiera.
    const exc = excRecord(x);
    let out;
    if (exc !== undefined) {
      out = exc[0] === null ? new QuotaError(exc[1], { __proto__: null, quota: exc[2] === null ? undefined : exc[2], requested: exc[3] === null ? undefined : exc[3] }) : new DomError(exc[1], exc[0]);
      apply(mapSet, memo, [x, out]);
      return out;
    }
    const k = classOf(x);
    switch (k) {
      case 'Boolean': out = new BooleanC(apply(BooleanC.prototype.valueOf, x, [])); break;
      case 'Number': out = new NumberC(apply(NumberC.prototype.valueOf, x, [])); break;
      case 'String': out = new StringC(apply(StringC.prototype.valueOf, x, [])); break;
      case 'BigInt': out = O(apply(BigIntC.prototype.valueOf, x, [])); break;
      case 'Date': out = new DateC(apply(dateValue, x, [])); break;
      case 'RegExp': out = new RegExpC(apply(reSource, x, []), flagsOf(x)); break;
      case 'ArrayBuffer':
        if (apply(abResizable, x, [])) {
          out = new ABC(apply(abLen, x, []), { __proto__: null, maxByteLength: apply(abMax, x, []) });
          apply(taSet, new U8(out), [new U8(x)]);
        } else out = apply(abSlice, x, [0]);
        break;
      case 'DataView': {
        const tr = tracking(x);
        if (tr === undefined) throw dce('An ArrayBufferView is out of bounds and could not be cloned.');
        const b = go(apply(dvBuf, x, []), depth + 1);
        out = tr ? new DV(b, apply(dvOff, x, [])) : new DV(b, apply(dvOff, x, []), apply(dvLen, x, [])); break;
      }
      case 'Map': out = new MapC(); apply(mapSet, memo, [x, out]); apply(mapForEach, x, [(val, key) => apply(mapSet, out, [go(key, depth + 1), go(val, depth + 1)])]); return out;
      case 'Set': out = new SetC(); apply(mapSet, memo, [x, out]); apply(setForEach, x, [val => apply(setAdd, out, [go(val, depth + 1)])]); return out;
      case 'Error': {
        const name = StringC(x.name);
        const C = errors[name] || ErrorC;
        const md = gopd(x, 'message');
        out = md && 'value' in md ? new C(StringC(md.value)) : new C();
        const sd = gopd(x, 'stack'); if (sd && 'value' in sd) defProp(out, 'stack', { __proto__: null, value: StringC(sd.value), writable: true, configurable: true });
        const cd = gopd(x, 'cause');
        if (cd !== undefined && 'value' in cd) { apply(mapSet, memo, [x, out]); defProp(out, 'cause', { __proto__: null, value: go(cd.value, depth + 1), writable: true, configurable: true }); }
        break;
      }
      case 'Array': {
        out = new ArrayC(); apply(mapSet, memo, [x, out]);
        const keys = ownKeys(x);
        for (let i = 0; i < keys.length; i++) { const key = keys[i]; if (typeof key !== 'string') continue; const d = gopd(x, key); if (!d || !d.enumerable) continue; defProp(out, key, { __proto__: null, value: go(x[key], depth + 1), writable: true, enumerable: true, configurable: true }); }
        defProp(out, 'length', { __proto__: null, value: x.length });
        return out;
      }
      case 'Object': {
        if (isHost(x)) throw dce('The object could not be cloned.');
        out = {}; apply(mapSet, memo, [x, out]);
        const keys = ownKeys(x);
        for (let i = 0; i < keys.length; i++) { const key = keys[i]; if (typeof key !== 'string') continue; const d = gopd(x, key); if (!d || !d.enumerable) continue; defProp(out, key, { __proto__: null, value: go(x[key], depth + 1), writable: true, enumerable: true, configurable: true }); }
        return out;
      }
      default:
        if (cloneHost && k !== 'Proxy') { const h = cloneHost(x, !!storage); if (h !== undefined) { out = h; break; } }
        if (k === 'TypedArray') {
          const tr = tracking(x);
          if (tr === undefined) throw dce('An ArrayBufferView is out of bounds and could not be cloned.');
          const b = go(apply(taBuf, x, []), depth + 1), C = ctors[apply(taTag, x, [])];
          out = tr ? new C(b, apply(taOff, x, [])) : new C(b, apply(taOff, x, []), apply(taLength, x, []));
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
let isHost = () => false, detach = null, cloneHost = null, noDetach = null, tracking = null, classOf = null;
// Presupuesto de entradas por mensaje: como la vista previa de Chrome, un objeto grande se resume
// y registrar no cuesta mas por ser grande (hay scripts que miden lo que tarda `console.log`).
let inspectLeft = 0;
function inspect(v, depth) {
  depth = depth || 0;
  if (!depth) inspectLeft = 100;
  const t = typeof v;
  if (t === 'string') return depth ? apply(jsonStr, undefined, [v]) : v;
  if (t === 'function') return '[Function' + (v.name ? ': ' + StringC(v.name) : '') + ']';
  if (t === 'symbol') return apply(SymbolC.prototype.toString, v, []);
  if (t === 'bigint') return StringC(v) + 'n';
  if (v === null || t !== 'object') return StringC(v);
  try {
    const k = tag(v);
    if (k === '[object Error]' || k === '[object DOMException]' || k === '[object QuotaExceededError]') { const d = gopd(v, 'stack'); return d && 'value' in d ? StringC(d.value) : StringC(v); }
    if (depth > 2 || inspectLeft <= 0) return k === '[object Array]' ? '[Array]' : '[Object]';
    if (k === '[object Array]') {
      const parts = []; const n = v.length > 100 ? 100 : v.length;
      let i = 0;
      for (; i < n && inspectLeft > 0; i++) { inspectLeft--; const d = gopd(v, StringC(i)); push(parts, d && 'value' in d ? inspect(d.value, depth + 1) : ''); }
      if (v.length > i) push(parts, '...');
      return '[' + parts.join(', ') + ']';
    }
    if (k !== '[object Object]') return k;
    // Dentro de otro valor, solo las primeras propiedades (con `for-in` no hace falta pedirlas todas).
    const parts = [], max = depth ? 5 : 100;
    let more = false;
    for (const key in v) {
      if (!apply(hasOwn, v, [key])) continue;
      if (parts.length >= max || inspectLeft <= 0) { more = true; break; }
      inspectLeft--;
      const d = gopd(v, key); push(parts, key + ': ' + (d && 'value' in d ? inspect(d.value, depth + 1) : '[Getter]'));
    }
    if (more) push(parts, '...');
    return '{' + parts.join(', ') + '}';
  } catch (e) { return '[object]'; }
}
return {
  stamp: o => { const s = create(null); new S(o, s); return s; },
  slots: o => S.g(o),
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
  setCloneHooks: (err, host, det, copy, nodet, track, exc, cls) => { classOf = cls; excRecord = exc; cloneError = err; isHost = host; detach = det; cloneHost = copy; noDetach = nodet; tracking = track; DomError = DOMException; QuotaError = QuotaExceededError; },
  bufferLen: b => apply(abLen, b, []),
};
})"#;

const HELPER_NAMES: &[&str] = &[
    "setProto",
    "isProtoOf",
    "arrayCopy",
    "toArray",
    "weakRef",
    "weakDeref",
    "freeze",
    "compileHandler",
    "evalTimer",
    "patternTest",
    "makeDate",
    "dateValue",
    "intArrayKind",
    "copyBytes",
    "inspect",
    "clone",
    "setCloneHooks",
    "bufferLen",
];

/// Que sitio ocupa en su runtime la ventana que se instala. Las que no son la primera traen el
/// valor de terminacion, que es del runtime y lo calcula aquella.
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-webapi
pub enum Install {
    First,
    /// Otro documento del agente, en su propio realm.
    Member(Value),
    /// El documento inicial en blanco de un marco.
    Blank(Value),
}

/// Instala una ventana (clases, global y estado) en el realm activo de `rt`.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(rt: &mut Runtime, host: Box<dyn Host>, o: &WindowOptions, doc: DocSlot, worker: bool, join: Install) -> Result<Rc<Cx>, String> {
    // La instalacion guarda valores en Rust entre guiones internos (ayudas, `natives`...), y
    // fuera de una tarea cada guion soltaria los anteriores.
    rt.hold_values(|rt| install_held(rt, host, o, doc, worker, join))
}

fn install_held(rt: &mut Runtime, host: Box<dyn Host>, o: &WindowOptions, doc: DocSlot, worker: bool, join: Install) -> Result<Rc<Cx>, String> {
    let blank = matches!(join, Install::Blank(_));
    let url = Url::parse(&o.url).or_else(|_| Url::parse("about:blank")).map_err(|e| e.to_string())?;
    let mut page = PageState::new(url);
    page.referrer = o.referrer.clone();
    page.content_type = o.content_type.clone();
    page.charset = o.charset.clone();
    page.languages = o.languages.clone();
    page.pdf_viewer = o.pdf_viewer;
    page.time_origin = o.time_origin;
    page.navigation = o.navigation.clone();
    page.cross_origin_isolated = o.cross_origin_isolated;
    page.sandboxed_origin = o.sandboxed_origin;
    page.sandbox_navigation = o.sandbox_navigation;
    page.sandboxed_forms = o.sandboxed_forms;
    page.cookies_allowed = o.cookies_allowed;
    page.data_blocked = o.data_blocked;
    page.frame.depth = o.frame_depth;
    page.frame.ancestor_origins = o.ancestor_origins.clone();
    page.window_name = o.frame_name.clone();
    page.frame.base = o.base_url.as_deref().and_then(|b| Url::parse(b).ok());
    page.frame.origin = o.origin.as_deref().map(|s| Url::parse(s).map_or_else(|_| rsm_url::Origin::new_opaque(), |u| u.origin()));
    page.scripts.policies = o.csp.iter().flat_map(|h| crate::csp::Policy::parse_list(h)).collect();
    let cx = Rc::new(Cx::new(doc, host, page));
    cx.cv.no_noise.set(!o.canvas_noise);
    *cx.me.borrow_mut() = Rc::downgrade(&cx);
    cx.cv.set_budget(o.budget.canvas.clone());
    *cx.wk.budget.borrow_mut() = o.budget.clone();
    let err = |e: rsm_js::JsError| e.to_string();

    // Valor de terminacion (no capturable por el script). Es del runtime: una ventana en otro
    // realm del mismo runtime reutiliza el de la primera.
    let terminate = match join {
        Install::Member(t) | Install::Blank(t) => t,
        Install::First => {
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
            let looper = rt.eval_internal("(function () { for (;;) {} })", "rsm:probe").map_err(err)?;
            let p = probe.get(rt);
            rt.call_function(p, Value::UNDEFINED, &[looper]).map_err(err)?;
            term.get()
        }
    };
    let helpers = rt.eval_internal(HELPERS, "rsm:helpers").map_err(err)?;
    // Sus `Function` y `eval` no miran la CSP de la pagina: compilan manejadores en linea y
    // temporizadores que ya pasaron su propia comprobacion.
    let (function, eval) = rt.unguarded_compilers().map_err(err)?;
    let helpers = rt.call_function(helpers, Value::UNDEFINED, &[function, eval]).map_err(err)?;
    let helpers = rt.root(helpers);
    let get = |rt: &mut Runtime, name: &str| -> Result<Value, String> {
        let h = helpers.get(rt);
        rt.get_property(h, name).map_err(err)
    };
    let slots = rt.new_host_slot_key();
    let slots = rt.root(slots);
    let target = rt.new_host_slot_key();
    let target = rt.root(target);
    let current_target = rt.new_host_slot_key();
    let current_target = rt.root(current_target);
    let c2 = cx.clone();
    let tramp = rt.new_function("", 0, move |rt, _| {
        let job = c2.job.borrow_mut().take();
        if let Some(j) = job {
            j(rt);
        }
        Ok(Value::UNDEFINED)
    });
    let tramp = rt.root(tramp);
    cx.h.set(Helpers { slots, target, current_target, terminate, trampoline: tramp, misc: RefCell::new(Default::default()) })
        .map_err(|_| "helpers".to_string())?;
    for name in HELPER_NAMES {
        let v = get(rt, name)?;
        cx.set_misc(rt, name, v);
    }
    let classes = crate::classes::register_all(&cx, rt).map_err(|v| format!("registro de clases: {}", rt.to_js_error(v)))?;
    cx.classes.set(classes).map_err(|_| "classes".to_string())?;
    // Guardian del documento principal (siempre vivo).
    let keeper = rt.new_host_object(cx.c().keeper, pack(TAG_KEEPER, 0, 0));
    cx.set_misc(rt, "docKeeper", keeper);
    crate::mutation::install(&cx, rt);
    if !worker {
        crate::named::watch(&cx, rt);
    }
    crate::eventloop::install(&cx, rt);
    crate::collections::install(rt).map_err(err)?;
    crate::attrs::install(rt).map_err(err)?;
    (crate::areas::areas().cssom_install)(rt).map_err(err)?;
    crate::data::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    (crate::areas::areas().net_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::custom::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::shadow::install(&cx, rt);
    crate::shadow::install_members(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    crate::extras::install(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    // Los documentos en blanco de los marcos no descargan nada: sin ganchos propios, sus
    // `import()` los atienden los de la pagina, que es la primera que los puso en el runtime.
    if !blank {
        crate::modules::install(&cx, rt);
    }
    // `SharedArrayBuffer` solo con `crossOriginIsolated`, como Chrome; `Atomics.wait` solo en workers.
    if o.cross_origin_isolated {
        rt.expose_shared_array_buffer();
        // El `notify` de un worker despierta el bucle de la ventana para sus `Atomics.waitAsync`
        // (los workers ponen el suyo).
        if !worker
            && matches!(join, Install::First)
            && let Some(s) = cx.host().thread_services()
        {
            rt.set_async_waker(std::sync::Arc::new(move || s.wake()));
        }
    }
    if !worker {
        rt.set_can_block(false);
    }
    crate::worker::install(&cx, rt, worker).map_err(|v| rt.to_js_error(v).to_string())?;
    (crate::areas::areas().canvas_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    setup_global(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    (crate::areas::areas().lazy_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    // En los workers, en `worker::setup_scope` (con el prototipo del global ya cambiado).
    if !worker {
        (crate::areas::areas().cache_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
        (crate::areas::areas().audio_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
        (crate::areas::areas().service_install)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    }
    (crate::areas::areas().compat_install)(&cx, rt, worker).map_err(|v| rt.to_js_error(v).to_string())?;
    if !worker {
        own_window_members(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
        // Ya con su prototipo definitivo.
        rt.pin_window(rt.global_object());
    }
    if !worker {
        (crate::areas::areas().animation_bind_globals)(&cx, rt).map_err(|v| rt.to_js_error(v).to_string())?;
    }
    cx.realm.set(Some(rt.current_realm()));
    Ok(cx)
}

/// Los miembros de `Window` van en el propio global, no en `Window.prototype` (WebIDL,
/// [Global]): las paginas leen sus descriptores de `window` (un gestor de consentimiento lee
/// el de `closed` y sin el aborta). A los [Replaceable] sin `set`, asignarles los sustituye.
const WINDOW_MEMBERS: &str = r#"(function (g, P) {
  'use strict';
  const dp = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor;
  const replaceable = new Set(('locationbar menubar personalbar scrollbars statusbar toolbar origin external screen innerWidth innerHeight ' +
    'scrollX pageXOffset scrollY pageYOffset visualViewport screenX screenY screenLeft screenTop outerWidth outerHeight devicePixelRatio ' +
    'event clientInformation scheduler performance navigation').split(' '));
  for (const k of Object.getOwnPropertyNames(P)) {
    const d = gopd(P, k);
    if (k === 'constructor' || !d.configurable) continue;
    delete P[k];
    if (gopd(g, k) !== undefined) continue;
    if (d.get && !d.set && replaceable.has(k)) {
      d.set = { set(v) { dp(this, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); } }.set;
      dp(d.set, 'name', { value: 'set ' + k });
    }
    dp(g, k, d);
  }
  // Atributos y enumerabilidad como los de Chrome.
  const flags = (k, f) => { const d = gopd(g, k); if (d !== undefined) { f(d); dp(g, k, d); } };
  for (const k of ['window', 'document', 'location', 'top']) flags(k, d => { d.configurable = false; });
  for (const k of ('cancelAnimationFrame cancelIdleCallback clearInterval clearTimeout createImageBitmap fetch postMessage ' +
      'queueMicrotask requestAnimationFrame requestIdleCallback setInterval setTimeout structuredClone').split(' '))
    flags(k, d => { d.enumerable = true; });
  const con = gopd(g, 'console');
  if (con !== undefined && con.get !== undefined) dp(g, 'console', { value: con.get.call(g), writable: true, enumerable: false, configurable: true });
  const ce = gopd(g, 'customElements');
  if (ce !== undefined && ce.get === undefined) {
    const v = ce.value;
    dp(g, 'customElements', { get: gopd({ get customElements() { return v; } }, 'customElements').get, enumerable: true, configurable: true });
  }
})"#;

fn own_window_members(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    let g = rt.global_object();
    let wp = rt.class_prototype(cx.c().get("Window"));
    let f = rt.eval_internal(WINDOW_MEMBERS, "rsm:window-members").map_err(|e| cx.jerr(e))?;
    rt.call_raw(f, Value::UNDEFINED, &[g, wp])?;
    Ok(())
}

const OWN_ATTRIBUTES: &str = r#"(function (g, P) {
  const dp = Object.defineProperty;
  for (const k of ['self', 'frames', 'parent', 'length']) {
    const d = Object.getOwnPropertyDescriptor(P, k);
    if (!d || !d.get) continue;
    delete P[k];
    const set = { set(v) { dp(this, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); } }.set;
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
    let own = rt.eval_internal(OWN_ATTRIBUTES, "rsm:window-own").map_err(|e| cx.jerr(e))?;
    rt.call_raw(own, Value::UNDEFINED, &[g, wp])?;
    // Ganchos del clonado estructurado.
    let c1 = cx.clone();
    let dce = rt.new_function("", 1, move |rt, call| {
        let m = rt.value_to_string(call.arg(0)).unwrap_or_default();
        Ok(crate::exc::dom_err(&c1, rt, "DataCloneError", &m))
    });
    let c2 = cx.clone();
    let is_host = rt.new_function("", 1, move |rt, call| {
        let v = call.arg(0);
        Ok(Value::boolean(c2.obj_data(rt, v).is_some() || c2.node_of(rt, v).is_some() || (crate::areas::areas().is_window_proxy)(&c2, rt, v)))
    });
    let det = rt.new_function("", 1, move |rt, call| {
        rt.detach_array_buffer(call.arg(0));
        Ok(Value::UNDEFINED)
    });
    // Objetos del anfitrion serializables (los mismos que en un mensaje: `worker::copy_host`) y, salvo
    // para guardar, como en `history.pushState`, `SharedArrayBuffer` y los objetos de WebAssembly.
    let c3 = cx.clone();
    let copy = rt.new_function("", 2, move |rt, call| {
        let (v, storage) = (call.arg(0), call.arg(1) == Value::TRUE);
        if let Some(copy) = crate::worker::copy_host(&c3, rt, v)? {
            return Ok(copy);
        }
        if let Some(m) = rt.shared_memory_of(v) {
            if storage {
                return Err(crate::exc::dom_err(&c3, rt, "DataCloneError", "#<SharedArrayBuffer> could not be cloned."));
            }
            if !c3.page.borrow().cross_origin_isolated {
                return Err(crate::worker::not_isolated(&c3, rt));
            }
            return crate::worker::shared_buffer_import(&c3, rt, m);
        }
        match crate::worker::wasm_export(&c3, rt, v)? {
            Some(_) if storage => Err(crate::exc::dom_err(&c3, rt, "DataCloneError", "A WebAssembly object could not be cloned.")),
            Some(w) => crate::worker::wasm_import(&c3, rt, w),
            None => Ok(Value::UNDEFINED),
        }
    });
    // La memoria de WebAssembly no es separable: no se puede transferir.
    let nodet = rt.new_function("", 1, move |rt, call| Ok(Value::boolean(rt.is_wasm_memory_buffer(call.arg(0)))));
    let track = crate::worker::view_tracking_hook(rt);
    let c4 = cx.clone();
    let exc = rt.new_function("", 1, move |rt, call| crate::exc::clone_record(&c4, rt, call.arg(0)));
    let class = crate::worker::class_hook(rt);
    let hooks = cx.misc(rt, "setCloneHooks");
    rt.call_raw(hooks, Value::UNDEFINED, &[dce, is_host, det, copy, nodet, track, exc, class])?;
    // Constructores con nombre propio.
    crate::forms::install_named_constructors(cx, rt)?;
    (crate::areas::areas().svg_install)(cx, rt)?;
    Ok(())
}
