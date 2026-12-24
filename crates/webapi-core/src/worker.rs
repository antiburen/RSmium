//! Workers dedicados: `Worker` en la ventana y `DedicatedWorkerGlobalScope` en el worker.
//!
//! Cada worker tiene su propio `Runtime` en su propio hilo, con su bucle de eventos, su heap
//! y su presupuesto de tiempo por tarea. Por dentro es una [`crate::Window`] en modo worker:
//! las mismas clases de este crate, con el global cambiado a `DedicatedWorkerGlobalScope` y
//! sin nada que dependa del documento (el documento interno existe, pero ningun script puede
//! alcanzarlo). Asi `fetch`, XHR, temporizadores, `Blob`, `URL`, `TextEncoder`, `crypto`,
//! `performance` y los eventos son exactamente los de la ventana.
//!
//! - Red: el `Host` del worker no tiene red propia. Cada peticion sube a la ventana que lo creo,
//!   que la hace con su `Host` como una mas de la pagina (el mismo intermediario, las mismas
//!   politicas) y le reenvia la respuesta. Al terminar el worker se abortan las suyas.
//! - Mensajes: se serializan a una lista de [`Item`]s que no depende del runtime y se
//!   reconstruyen en el otro hilo. Los `ArrayBuffer` transferidos se mueven sin copiarse.
//! - `terminate()` marca el cierre e interrumpe el runtime desde fuera: corta tambien un bucle
//!   infinito o una espera de `importScripts`.
//! - Sin tope de tiempo por tarea (como Chrome): un worker puede calcular minutos sin bloquear la
//!   pagina.
//! - Limites por pagina: [`MAX_WORKERS`] vivos, [`WORKER_HEAP_BYTES`] de heap cada uno y
//!   [`WORKERS_TOTAL_HEAP_BYTES`] entre todos, contados segun se usan (ver [`Pool`]); colas de
//!   mensajes acotadas en bytes.
//!
//! - `SharedWorker` ([`shared`]): los guarda el navegador; los de service workers, en [`service`].
//!
//! No soportado: workers anidados (`Worker` no existe dentro de un worker), `SharedWorker` desde
//! `blob:` y `data:`, `requestAnimationFrame` en workers y CSP propia del worker (hereda la de la
//! pagina).

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::{ConsoleLevel, Destination, FetchRequest, Host, Priority, RequestId, ResponseHead, ThreadServices};
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, InterruptHandle, Rooted, Runtime, Value, ValueType};
pub use rsm_shmem::pool::{Pool, also_in_pool, drop_held, hold_outside, set_thread_pool, sweep_held, thread_pool};
use rsm_sys::wait;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod service;
pub(crate) use service::note_uncaught;
pub use service::{SERVICE_WORKER_ID, expect_ports, shared_connect, start_service_worker, start_shared_worker, sw_export, sw_ports_arrive, sw_to_worker};
mod shared;
pub use shared::fire_connect;

/// Workers vivos por pagina como maximo.
pub const MAX_WORKERS: usize = 64;
/// Heap de JavaScript de cada worker. Los programas de Emscripten sin WebAssembly reservan de
/// entrada una memoria de 32 MiB (`INITIAL_MEMORY`) ademas de su codigo: con 32 MiB no arrancaban.
pub const WORKER_HEAP_BYTES: usize = 64 << 20;
/// Memoria de todos los workers de una pagina juntos, contada segun la usan: el monton de cada uno
/// (con sus `ArrayBuffer`) y lo que tienen fuera de el (`SharedArrayBuffer`, lienzos, `ImageBitmap`
/// y `Blob`). La memoria de WebAssembly no: tiene su tope, el del proceso.
pub const WORKERS_TOTAL_HEAP_BYTES: usize = 768 << 20;
/// Lo que tiene que quedar del total para arrancar otro.
const WORKER_START_BYTES: usize = 8 << 20;
/// Pila del hilo de cada worker.
pub const WORKER_STACK_BYTES: usize = 4 << 20;
/// Bytes maximos de un mensaje.
pub const MAX_MESSAGE_BYTES: usize = 128 << 20;
/// Bytes de mensajes de un worker sin leer por la ventana a partir de los que el worker espera.
pub const MAX_QUEUED_BYTES: usize = 64 << 20;
/// Y mensajes.
pub const MAX_QUEUED_MESSAGES: usize = 1 << 16;
/// Con tantos mensajes en cola hacia un worker ya no se le mandan mas instantes de un elemento.
const MAX_QUEUED_TIMES: usize = 1024;
/// Mensajes del worker que la ventana atiende por tarea.
const PUMP_BATCH: usize = 64;

// ---- clonado estructurado entre hilos ----

/// Pieza de un mensaje serializado: primitivos, bytes y objetos del anfitrion.
#[doc(hidden)] // interno de rsm-webapi
pub enum Item {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    Str(Vec<u16>),
    Bytes(Vec<u8>),
    Host(HostItem),
}

/// Objeto del anfitrion dentro de un mensaje.
#[doc(hidden)] // interno de rsm-webapi
pub enum HostItem {
    Blob {
        /// Los mismos bytes, sin copiarlos, mientras el mensaje no salga del proceso.
        bytes: rsm_webapi_host::files::BlobBytes,
        ty: String,
        file: Option<(String, f64)>,
    },
    /// `MessagePort` transferido: su identificador y el de su otro extremo.
    /// `pending`: mensajes que ya habian llegado al puerto y aun no se entregaron.
    Port {
        id: u64,
        peer: u64,
        pending: Vec<Vec<Item>>,
    },
    /// Un `FileList`: de cada archivo, sus bytes, tipo, nombre y fecha.
    FileList(Vec<(rsm_webapi_host::files::BlobBytes, String, Option<(String, f64)>)>),
    ImageData {
        width: u32,
        height: u32,
        rgba: Vec<u8>,
    },
    Bitmap {
        image: Option<crate::canvas_api::Bitmap>,
        clean: bool,
    },
    /// `OffscreenCanvas` transferido: su lienzo y, si dibuja un `<canvas>`, el enlace.
    Offscreen {
        backend: Option<Box<dyn crate::canvas_api::CanvasBackend>>,
        width: u32,
        height: u32,
        clean: bool,
        placeholder: Option<Arc<crate::canvas::Placeholder>>,
    },
    CryptoKey(Arc<rsm_crypto::Key>),
    /// `DOMRect`, `DOMPoint` o `DOMMatrix`, o sus versiones de solo lectura (ver
    /// [`crate::geometry::Kind`]), con sus numeros.
    Geometry {
        kind: crate::geometry::Kind,
        values: Vec<f64>,
    },
    /// `SharedArrayBuffer`: la misma memoria, que solo viaja dentro del grupo de agentes (la ventana
    /// y sus workers dedicados, en este proceso); fuera de el, `DataCloneError`.
    SharedBuffer(Arc<rsm_shmem::SharedMemory>),
    /// `WebAssembly.Module` o `WebAssembly.Memory` compartida (el area de WebAssembly lo entiende).
    Wasm(WasmShared),
    /// `MediaSourceHandle` transferido: su numero, con el worker de su `MediaSource` en la mitad
    /// alta. Solo vale entre ese worker y su ventana.
    MediaHandle(u64),
}

/// Objeto de WebAssembly que viaja en un mensaje dentro del grupo de agentes.
#[doc(hidden)] // interno de rsm-webapi
pub struct WasmShared {
    /// Solo puede llegar a un realm con `crossOriginIsolated`: una `Memory` compartida. Un `Module`
    /// (no lleva memoria) va a cualquier realm del grupo.
    pub isolated_only: bool,
    pub object: Arc<dyn std::any::Any + Send + Sync>,
}

/// Enganches del area de WebAssembly para el clonado estructurado: sacar un objeto suyo (`Ok(None)`
/// si `v` no lo es; error si no se puede clonar) y reconstruirlo en este realm. Los pone el area al
/// registrarse, una sola vez; despues no cambian.
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-webapi
pub struct WasmClone {
    pub export: fn(&Cx, &mut Runtime, Value) -> Res<Option<WasmShared>>,
    pub import: fn(&Cx, &mut Runtime, WasmShared) -> Res<Value>,
}

static WASM_CLONE: std::sync::OnceLock<WasmClone> = std::sync::OnceLock::new();

/// Pone los enganches de WebAssembly (la primera vez; las siguientes no cambian nada).
#[doc(hidden)] // interno de rsm-webapi
pub fn set_wasm_clone(h: WasmClone) {
    let _ = WASM_CLONE.set(h);
}

/// Saca un `WebAssembly.Module` o `Memory` compartida; `None` si `v` no es ninguno.
pub(crate) fn wasm_export(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<WasmShared>> {
    match WASM_CLONE.get() {
        Some(h) => (h.export)(cx, rt, v),
        None => Ok(None),
    }
}

/// Lo reconstruye en este realm; `DataCloneError` si necesita aislamiento y este realm no lo tiene.
pub(crate) fn wasm_import(cx: &Cx, rt: &mut Runtime, w: WasmShared) -> Res<Value> {
    let refused = w.isolated_only && !cx.page.borrow().cross_origin_isolated;
    match WASM_CLONE.get() {
        Some(h) if !refused => (h.import)(cx, rt, w),
        _ => Err(dom_err(cx, rt, "DataCloneError", "The WebAssembly object could not be deserialized here.")),
    }
}

/// Como Chrome: sin aislamiento un `SharedArrayBuffer` no sale del hilo ni se clona.
pub(crate) fn not_isolated(cx: &Cx, rt: &mut Runtime) -> Value {
    dom_err(cx, rt, "DataCloneError", "SharedArrayBuffer transfer requires self.crossOriginIsolated.")
}

/// `SharedArrayBuffer` sobre una memoria que llega en un mensaje: solo en un realm aislado (el grupo
/// de agentes de quien la envio).
pub(crate) fn shared_buffer_import(cx: &Cx, rt: &mut Runtime, m: Arc<rsm_shmem::SharedMemory>) -> Res<Value> {
    if !cx.page.borrow().cross_origin_isolated {
        return Err(dom_err(cx, rt, "DataCloneError", "#<SharedArrayBuffer> could not be deserialized here."));
    }
    Ok(rt.shared_array_buffer(m, false))
}

impl Item {
    fn size(&self) -> usize {
        16 + match self {
            Item::Str(s) => s.len() * 2,
            Item::Bytes(b) => b.len(),
            Item::Host(HostItem::FileList(files)) => files.iter().map(|(b, ty, file)| b.resident() + ty.len() + file.as_ref().map_or(0, |f| f.0.len())).sum(),
            Item::Host(HostItem::Blob { bytes, ty, file }) => bytes.resident() + ty.len() + file.as_ref().map_or(0, |f| f.0.len()),
            Item::Host(HostItem::ImageData { rgba, .. }) => rgba.len(),
            Item::Host(HostItem::Port { pending, .. }) => pending.iter().map(|m| message_size(m)).sum(),
            Item::Host(HostItem::MediaHandle(_)) => 8,
            Item::Host(HostItem::Geometry { values, .. }) => values.len() * 8,
            _ => 0,
        }
    }
}

fn message_size(items: &[Item]) -> usize {
    items.iter().map(Item::size).sum()
}

/// Serializador y deserializador en JS, con las primitivas capturadas antes que la pagina.
/// Formato: lista plana de etiquetas numericas seguidas de su contenido; los objetos se
/// numeran en orden de aparicion para las referencias repetidas y los ciclos.
const SER_JS: &str = r#"(function () {
'use strict';
const O = Object, gopd = O.getOwnPropertyDescriptor, defProp = O.defineProperty, ownKeys = Reflect.ownKeys, apply = Reflect.apply, from = Array.from, ArrayC = Array;
const toStr = O.prototype.toString, tag = v => apply(toStr, v, []);
const MapC = Map, mapGet = Map.prototype.get, mapSet = Map.prototype.set, mapHas = Map.prototype.has, mapForEach = Map.prototype.forEach;
const SetC = Set, setAdd = Set.prototype.add, setForEach = Set.prototype.forEach;
const DateC = Date, dateValue = Date.prototype.valueOf, RegExpC = RegExp, reSource = gopd(RegExp.prototype, 'source').get;
// Las banderas, de una en una: el `flags` de la pagina (y el normal, que lee las demas) se consulta.
const reFlag = ['hasIndices', 'global', 'ignoreCase', 'multiline', 'dotAll', 'unicode', 'unicodeSets', 'sticky'].map(n => gopd(RegExp.prototype, n).get), LETTERS = 'dgimsuvy';
const flagsOf = x => { let f = ''; for (let i = 0; i < 8; i++) if (apply(reFlag[i], x, [])) f += LETTERS[i]; return f; };
const BooleanC = Boolean, NumberC = Number, StringC = String, BigIntC = BigInt, ErrorC = Error;
const DomError = DOMException, QuotaError = QuotaExceededError, boolValue = Boolean.prototype.valueOf, numValue = Number.prototype.valueOf, strValue = String.prototype.valueOf, bigValue = BigInt.prototype.valueOf;
const TA = O.getPrototypeOf(Uint8Array), taBuf = gopd(TA.prototype, 'buffer').get, taOff = gopd(TA.prototype, 'byteOffset').get, taLength = gopd(TA.prototype, 'length').get, taTag = gopd(TA.prototype, Symbol.toStringTag).get;
const DV = DataView, dvBuf = gopd(DataView.prototype, 'buffer').get, dvOff = gopd(DataView.prototype, 'byteOffset').get, dvLen = gopd(DataView.prototype, 'byteLength').get;
const AB = ArrayBuffer, abLen = gopd(AB.prototype, 'byteLength').get, abResizable = gopd(AB.prototype, 'resizable').get, abMax = gopd(AB.prototype, 'maxByteLength').get, U8 = Uint8Array, taSet = TA.prototype.set;
const ctors = { __proto__: null, Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array, Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array, Float16Array };
const errors = { __proto__: null, Error, EvalError, RangeError, ReferenceError, SyntaxError, TypeError, URIError };
function push(a, v) { defProp(a, a.length, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); }
let kindOf = null, fail = null, tracking = null, excRecord = null, classOf = null, isGeometry = null;
// `streams`: lo que sabe transferir flujos (su area), o `undefined`.
function ser(v, transfer, streams) {
  const out = [], memo = new MapC(), tset = new MapC(), sset = new MapC(), tl = [];
  let n = 0, count = 0;
  if (transfer !== undefined && transfer !== null) {
    const list = apply(from, ArrayC, [transfer]);
    for (let i = 0; i < list.length; i++) {
      const t = list[i];
      const tt = t !== null && typeof t === 'object' ? classOf(t) : '';
      if (tt === 'SharedArrayBuffer') throw fail('SharedArrayBuffer at index ' + i + ' is not transferable.');
      const k = tt === '' ? -1 : tt === 'ArrayBuffer' ? 0 : kindOf(t);
      if (k !== 0 && k !== 2 && k !== 4 && k !== 5) throw fail('Value at index ' + i + ' does not have a transferable type.');
      if (apply(mapHas, tset, [t])) throw fail('Value at index ' + i + ' is a duplicate of an earlier value.');
      // De los objetos sin datos del anfitrion solo se transfieren los `ArrayBuffer` y los flujos.
      const s = k === 0 && tt !== 'ArrayBuffer' && streams !== undefined ? streams.kind(t) : 0;
      if (s < 0) throw fail('A locked stream cannot be transferred.');
      if (k === 0 && tt !== 'ArrayBuffer' && s === 0) throw fail('Value at index ' + i + ' does not have a transferable type.');
      if (s > 0) apply(mapSet, sset, [t, true]);
      apply(mapSet, tset, [t, true]);
      push(tl, t);
    }
  }
  const go = (x, depth) => {
    if (++count > 1048576 || depth > 2048) throw fail('Value too large or too deep to clone.');
    const t = typeof x;
    if (x === undefined) { push(out, 0); return; }
    if (x === null) { push(out, 1); return; }
    if (t === 'boolean') { push(out, x ? 2 : 3); return; }
    if (t === 'number') { push(out, 4); push(out, x); return; }
    if (t === 'string') { push(out, 5); push(out, x); return; }
    if (t === 'bigint') { push(out, 6); push(out, x); return; }
    if (t === 'symbol') throw fail('Symbol() could not be cloned.');
    if (t === 'function') throw fail('function could not be cloned.');
    if (apply(mapHas, memo, [x])) { push(out, 7); push(out, apply(mapGet, memo, [x])); return; }
    apply(mapSet, memo, [x, n++]);
    // Un flujo viaja como su forma y sus puertos (31: puerto que no sale en `event.ports`).
    if (apply(mapHas, sset, [x])) {
      const r = streams.export(x);
      push(out, 33); push(out, r[0]);
      for (let i = 1; i < r.length; i++) { push(out, 31); push(out, r[i]); }
      return;
    }
    const hk = kindOf(x);
    // Un `DOMException` viaja con los datos que guarda, no con lo que digan sus propiedades.
    if (hk === 6) {
      const e = excRecord(x);
      if (e[0] === null) { push(out, 34); push(out, e[1]); push(out, e[2]); push(out, e[3]); } else { push(out, 32); push(out, e[0]); push(out, e[1]); }
      return;
    }
    if (hk > 0) {
      const tr = apply(mapHas, tset, [x]);
      if ((hk === 2 || hk === 5) && !tr) throw fail('An object could not be cloned because it was not transferred.');
      push(out, tr ? 26 : 22); push(out, x); return;
    }
    if (hk < 0) throw fail('The object could not be cloned.');
    // La clase interna y no la etiqueta, que la pone la pagina.
    const k = classOf(x);
    switch (k) {
      case 'Boolean': push(out, 8); push(out, apply(boolValue, x, [])); return;
      case 'Number': push(out, 9); push(out, apply(numValue, x, [])); return;
      case 'String': push(out, 10); push(out, apply(strValue, x, [])); return;
      case 'BigInt': push(out, 11); push(out, apply(bigValue, x, [])); return;
      case 'Date': push(out, 12); push(out, apply(dateValue, x, [])); return;
      case 'RegExp': push(out, 13); push(out, apply(reSource, x, [])); push(out, flagsOf(x)); return;
      case 'ArrayBuffer': {
        // Los redimensionables viajan con su `maxByteLength`.
        const r = apply(abResizable, x, []);
        push(out, apply(mapHas, tset, [x]) ? (r ? 30 : 25) : (r ? 29 : 14)); push(out, x);
        if (r) push(out, apply(abMax, x, []));
        return;
      }
      // La misma memoria (dentro del grupo de agentes) y los objetos de WebAssembly que se pueden enviar.
      case 'SharedArrayBuffer': push(out, 27); push(out, x); return;
      // De una interfaz del navegador hecha en JS: `DOMPoint` y `DOMMatrix`, y, con su etiqueta, las
      // de WebAssembly.
      case 'Platform': {
        if (isGeometry(x)) { push(out, 22); push(out, x); return; }
        const t = tag(x);
        if (t !== '[object WebAssembly.Module]' && t !== '[object WebAssembly.Memory]') break;
        push(out, 28); push(out, x); return;
      }
      case 'DataView': {
        const tr = tracking(x);
        if (tr === undefined) throw fail('An ArrayBufferView is out of bounds and could not be cloned.');
        push(out, 16); go(apply(dvBuf, x, []), depth + 1); push(out, apply(dvOff, x, [])); push(out, tr ? undefined : apply(dvLen, x, [])); return;
      }
      case 'Map': {
        const e = []; apply(mapForEach, x, [(val, key) => { push(e, key); push(e, val); }]);
        push(out, 17); push(out, e.length / 2);
        for (let i = 0; i < e.length; i++) go(e[i], depth + 1);
        return;
      }
      case 'Set': {
        const e = []; apply(setForEach, x, [val => push(e, val)]);
        push(out, 18); push(out, e.length);
        for (let i = 0; i < e.length; i++) go(e[i], depth + 1);
        return;
      }
      case 'Error': {
        let name = StringC(x.name); if (!(name in errors)) name = 'Error';
        const md = gopd(x, 'message'), sd = gopd(x, 'stack'), cd = gopd(x, 'cause');
        const cause = cd !== undefined && 'value' in cd;
        // La etiqueta 19 es la de los errores sin causa, como se guardaron siempre.
        push(out, cause ? 35 : 19); push(out, name); push(out, md && 'value' in md ? StringC(md.value) : undefined); push(out, sd && 'value' in sd ? StringC(sd.value) : undefined);
        if (cause) go(cd.value, depth + 1);
        return;
      }
      case 'Array': case 'Object': {
        const keys = ownKeys(x), ks = [];
        for (let i = 0; i < keys.length; i++) { const key = keys[i]; if (typeof key !== 'string') continue; const d = gopd(x, key); if (!d || !d.enumerable) continue; push(ks, key); }
        if (k === 'Array') { push(out, 20); push(out, x.length); } else push(out, 21);
        push(out, ks.length);
        for (let i = 0; i < ks.length; i++) { push(out, ks[i]); go(x[ks[i]], depth + 1); }
        return;
      }
    }
    if (k === 'TypedArray') {
      // Sin longitud, la vista sigue a su buffer redimensionable tambien al otro lado.
      const tr = tracking(x);
      if (tr === undefined) throw fail('An ArrayBufferView is out of bounds and could not be cloned.');
      push(out, 15); push(out, apply(taTag, x, [])); go(apply(taBuf, x, []), depth + 1); push(out, apply(taOff, x, [])); push(out, tr ? undefined : apply(taLength, x, [])); return;
    }
    throw fail('The object could not be cloned.');
  };
  go(v, 0);
  // Los objetos transferidos que no estan en el valor viajan igual (`event.ports`).
  for (let i = 0; i < tl.length; i++) { const t = tl[i]; if (classOf(t) !== 'ArrayBuffer' && !apply(mapHas, memo, [t]) && !apply(mapHas, sset, [t])) { push(out, 26); push(out, t); } }
  return [out, tl];
}
function deser(a, streams) {
  let i = 0;
  const objs = [];
  const rd = () => a[i++];
  const reg = o => { push(objs, o); return o; };
  const go = depth => {
    if (depth > 4096) throw fail('Malformed message.');
    const t = rd();
    switch (t) {
      case 0: return undefined;
      case 1: return null;
      case 2: return true;
      case 3: return false;
      case 4: case 5: return rd();
      case 6: return BigIntC(rd());
      case 7: return objs[rd()];
      case 8: return reg(new BooleanC(rd()));
      case 9: return reg(new NumberC(rd()));
      case 10: return reg(new StringC(rd()));
      case 11: return reg(O(BigIntC(rd())));
      case 12: return reg(new DateC(rd()));
      case 13: { const s = rd(), f = rd(); return reg(new RegExpC(s, f)); }
      case 14: case 22: case 25: case 26: case 27: case 28: return reg(rd());
      case 29: case 30: {
        const bytes = rd(), max = rd(); const b = new AB(apply(abLen, bytes, []), { __proto__: null, maxByteLength: max });
        apply(taSet, new U8(b), [new U8(bytes)]);
        return reg(b);
      }
      case 32: { const name = rd(), msg = rd(); return reg(new DomError(msg, name)); }
      case 34: { const msg = rd(), q = rd(), r = rd(); return reg(new QuotaError(msg, { __proto__: null, quota: q === null ? undefined : q, requested: r === null ? undefined : r })); }
      case 33: {
        const slot = objs.length; push(objs, null); const kind = rd(), ports = [];
        for (let j = kind === 3 ? 2 : 1; j > 0; j--) { rd(); push(ports, rd()); }
        const o = streams().streamTransfer.import(kind, ports); objs[slot] = o; return o;
      }
      case 15: { const slot = objs.length; push(objs, null); const name = rd(); const b = go(depth + 1); const off = rd(), len = rd(); const C = ctors[name]; if (!C) throw fail('Malformed message.'); const o = len === undefined ? new C(b, off) : new C(b, off, len); objs[slot] = o; return o; }
      case 16: { const slot = objs.length; push(objs, null); const b = go(depth + 1); const off = rd(), len = rd(); const o = len === undefined ? new DV(b, off) : new DV(b, off, len); objs[slot] = o; return o; }
      case 17: { const m = reg(new MapC()); const c = rd(); for (let j = 0; j < c; j++) { const k = go(depth + 1); const v = go(depth + 1); apply(mapSet, m, [k, v]); } return m; }
      case 18: { const s = reg(new SetC()); const c = rd(); for (let j = 0; j < c; j++) apply(setAdd, s, [go(depth + 1)]); return s; }
      case 19: case 35: {
        const name = rd(), msg = rd(), stack = rd(); const C = errors[name] || ErrorC;
        const o = reg(msg === undefined ? new C() : new C(msg));
        if (stack !== undefined) defProp(o, 'stack', { __proto__: null, value: stack, writable: true, configurable: true });
        if (t === 35) defProp(o, 'cause', { __proto__: null, value: go(depth + 1), writable: true, configurable: true });
        return o;
      }
      case 20: case 21: {
        const o = reg(t === 20 ? new ArrayC(rd()) : {}); const c = rd();
        for (let j = 0; j < c; j++) { const key = rd(); defProp(o, key, { __proto__: null, value: go(depth + 1), writable: true, enumerable: true, configurable: true }); }
        return o;
      }
    }
    throw fail('Malformed message.');
  };
  return go(0);
}
return { ser, deser, hooks: (k, f, t, e, c, g) => { kindOf = k; fail = f; tracking = t; excRecord = e; classOf = c; isGeometry = g; } };
})()"#;

/// Para los clonados: si una vista sigue a su buffer; `undefined` si esta fuera de el.
pub(crate) fn view_tracking_hook(rt: &mut Runtime) -> Value {
    rt.new_function("", 1, |rt, call| Ok(rt.view_tracking(call.arg(0)).map_or(Value::UNDEFINED, Value::boolean)))
}

/// Para los clonados: la clase interna de un objeto (`Runtime::builtin_class`).
pub(crate) fn class_hook(rt: &mut Runtime) -> Value {
    rt.new_function("", 1, |rt, call| rt.builtin_class(call.arg(0)).map_or(Ok(Value::UNDEFINED), |c| rt.string(c).map_err(|e| e.value)))
}

/// La ventana duena de `v` si es un objeto del anfitrion de otra del mismo runtime: solo lo
/// entienden sus tablas.
fn other_owner(cx: &Cx, rt: &Runtime, v: Value) -> Option<std::rc::Rc<Cx>> {
    rt.host_data(v)?;
    crate::blank::owner_of(cx, rt, v).map(|o| o.0)
}

/// Clase de un objeto para el serializador: 0 si es un objeto JS normal, -1 si no se puede
/// clonar, 1 serializable, 2 solo transferible (`MessagePort`), 4 y 5 los que ademas se
/// transfieren (`ImageBitmap`; `OffscreenCanvas` y `MediaSourceHandle`). Un `DOMException` (6) se
/// mira antes, en el enlace.
fn kind_of(cx: &Cx, rt: &Runtime, v: Value) -> i32 {
    let other = other_owner(cx, rt, v);
    let cx = other.as_deref().unwrap_or(cx);
    if cx.node_of(rt, v).is_some() {
        return -1;
    }
    let Some(d) = cx.obj_data(rt, v) else {
        return if rt.host_data(v).is_some() { -1 } else { 0 };
    };
    if crate::geometry::is_rect(cx, rt, v) {
        return 1;
    }
    let kind = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Blob(_) | ObjData::FileList(_) | ObjData::ImageData(..)) => 1,
        Some(ObjData::Port(_)) => 2,
        Some(ObjData::Bitmap(_)) => 4,
        Some(ObjData::Offscreen(_)) => 5,
        _ => -1,
    };
    // `CryptoKey` (area de WebCrypto): serializable.
    if kind == -1 && (crate::areas::areas().crypto_key_of)(cx, rt, v).is_some() {
        return 1;
    }
    // `MediaSourceHandle` (area multimedia): solo se transfiere.
    if kind == -1 && (crate::areas::areas().media_handle_is)(cx, rt, v) {
        return 5;
    }
    kind
}

/// Serializa `v` con su lista de transferencia. Los `ArrayBuffer` transferidos quedan separados.
#[doc(hidden)] // interno de rsm-webapi
pub fn serialize(cx: &Cx, rt: &mut Runtime, v: Value, transfer: Value) -> Res<Vec<Item>> {
    let f = cx.misc(rt, "wSer");
    let streams = cx.misc(rt, "streamTransfer");
    let r = call(cx, rt, f, Value::UNDEFINED, &[v, transfer, streams])?;
    let keep = rt.root(r);
    let flat = rt.get_index(r, 0).map_err(|e| cx.jerr(e))?;
    let tl = rt.get_index(r, 1).map_err(|e| cx.jerr(e))?;
    let n = get(cx, rt, flat, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut items = Vec::with_capacity((n as usize).min(1 << 16));
    let mut moved = Vec::new();
    let mut total = 0usize;
    for i in 0..n {
        let x = rt.get_index(flat, i).map_err(|e| cx.jerr(e))?;
        let it = match rt.type_of(x) {
            ValueType::Undefined => Item::Undef,
            ValueType::Null => Item::Null,
            ValueType::Boolean => Item::Bool(x == Value::TRUE),
            ValueType::Number => Item::Num(x.as_number().unwrap_or(f64::NAN)),
            ValueType::String => Item::Str(rt.value_to_utf16(x).map_err(|e| cx.jerr(e))?),
            ValueType::BigInt => Item::Str(rt.value_to_utf16(x).map_err(|e| cx.jerr(e))?),
            _ => {
                let tag = match items.last() {
                    Some(Item::Num(t)) => *t as u32,
                    _ => 0,
                };
                match tag {
                    14 | 29 => match rt.buffer_bytes(x) {
                        Some(b) => Item::Bytes(b.to_vec()),
                        None => return Err(dom_err(cx, rt, "DataCloneError", "An ArrayBuffer is detached and could not be cloned.")),
                    },
                    25 | 30 => {
                        if rt.buffer_bytes(x).is_none() {
                            return Err(dom_err(cx, rt, "DataCloneError", "An ArrayBuffer is detached and could not be transferred."));
                        }
                        moved.push((items.len(), i));
                        Item::Bytes(Vec::new())
                    }
                    22 | 26 | 31 => Item::Host(host_item(cx, rt, x, tag != 22)?),
                    27 if !cx.page.borrow().cross_origin_isolated => return Err(not_isolated(cx, rt)),
                    27 => match rt.shared_memory_of(x) {
                        Some(m) => Item::Host(HostItem::SharedBuffer(m)),
                        None => return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned.")),
                    },
                    28 => match wasm_export(cx, rt, x)? {
                        Some(w) => Item::Host(HostItem::Wasm(w)),
                        None => return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned.")),
                    },
                    _ => return Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned.")),
                }
            }
        };
        total += it.size();
        if total > MAX_MESSAGE_BYTES {
            return Err(dom_err(cx, rt, "DataCloneError", "The message is too large."));
        }
        items.push(it);
    }
    // La memoria de WebAssembly no se puede transferir (no es separable): se comprueba toda la lista
    // antes de separar nada.
    let tn = get(cx, rt, tl, "length")?.as_number().unwrap_or(0.0) as u32;
    for i in 0..tn {
        let t = rt.get_index(tl, i).map_err(|e| cx.jerr(e))?;
        if rt.is_wasm_memory_buffer(t) {
            return Err(dom_err(cx, rt, "DataCloneError", "An ArrayBuffer is not detachable and could not be transferred."));
        }
    }
    // Todo ha ido bien: ahora se separan los transferidos (sin copiar sus bytes).
    for (k, i) in moved {
        let x = rt.get_index(flat, i).map_err(|e| cx.jerr(e))?;
        items[k] = Item::Bytes(rt.detach_array_buffer(x).unwrap_or_default());
    }
    let tn = get(cx, rt, tl, "length")?.as_number().unwrap_or(0.0) as u32;
    for i in 0..tn {
        let t = rt.get_index(tl, i).map_err(|e| cx.jerr(e))?;
        rt.detach_array_buffer(t);
    }
    drop(keep);
    Ok(items)
}

/// Copia de un objeto serializable del anfitrion, de esta ventana o de otra del runtime, en el
/// realm activo; `None` si `v` no es ninguno. Es lo que hace un mensaje con ellos, sin mensaje.
pub(crate) fn copy_host(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<Value>> {
    let other = other_owner(cx, rt, v);
    let from = other.as_deref().unwrap_or(cx);
    if !matches!(kind_of(from, rt, v), 1 | 4) && !crate::geometry::is_geometry(from, rt, v)? {
        return Ok(None);
    }
    let item = host_item(from, rt, v, false)?;
    build_host(cx, rt, item).map(Some)
}

/// Saca de `v` lo que viaja de el. `cx` es la ventana que llama; el objeto puede ser de otra.
fn host_item(cx: &Cx, rt: &mut Runtime, v: Value, transferred: bool) -> Res<HostItem> {
    let other = other_owner(cx, rt, v);
    let cx = other.as_deref().unwrap_or(cx);
    if let Some(b) = crate::data::blob_of(cx, rt, v) {
        return Ok(HostItem::Blob { bytes: b.bytes, ty: b.ty, file: b.file });
    }
    if let Some(files) = crate::files::list_of(cx, rt, v) {
        return Ok(HostItem::FileList(files.iter().map(|b| (b.bytes.clone(), b.ty.clone(), b.file.clone())).collect()));
    }
    if let Some((kind, values)) = crate::geometry::read(cx, rt, v)? {
        return Ok(HostItem::Geometry { kind, values });
    }
    if let Some((width, height, rgba)) = crate::canvas::image_data_of(cx, rt, v)? {
        return Ok(HostItem::ImageData { width, height, rgba });
    }
    if let Some(d) = cx.obj_data(rt, v) {
        let bm = match cx.s.borrow_mut().objs.get_mut(d) {
            Some(ObjData::Bitmap(b)) => Some((if transferred { b.image.take() } else { b.image.clone() }, b.clean)),
            _ => None,
        };
        if let Some((image, clean)) = bm {
            if image.is_none() {
                return Err(dom_err(cx, rt, "DataCloneError", "An ImageBitmap is detached and could not be cloned."));
            }
            return Ok(HostItem::Bitmap { image, clean });
        }
        if matches!(cx.s.borrow().objs.get(d), Some(ObjData::Offscreen(_))) {
            let (backend, width, height, clean, placeholder) = crate::canvas::take_offscreen(cx, rt, v)?;
            return Ok(HostItem::Offscreen { backend, width, height, clean, placeholder });
        }
    }
    if let Some(d) = port_data(cx, rt, v) {
        return transfer_port(cx, rt, v, d);
    }
    if let Some(k) = (crate::areas::areas().crypto_key_of)(cx, rt, v) {
        return Ok(HostItem::CryptoKey(k));
    }
    if (crate::areas::areas().media_handle_is)(cx, rt, v) {
        return (crate::areas::areas().media_handle_export)(cx, rt, v).map(HostItem::MediaHandle);
    }
    Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned."))
}

fn port_data(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Port(_))).then_some(d)
}

fn new_port_id(cx: &Cx) -> u64 {
    let ctx = child(cx).map_or(0, |c| c.id) as u64;
    // La cuenta es de la ventana de arriba: sus documentos en blanco no repiten identificadores.
    let top = crate::blank::family(cx).swap_remove(0);
    let n = top.wk.next_port.get() + 1;
    top.wk.next_port.set(n);
    (ctx << 32) | (n & 0xFFFF_FFFF)
}

/// Saca un puerto de este hilo: queda cerrado aqui y su otro extremo pasa a hablar con el
/// identificador nuevo, donde quiera que acabe.
fn transfer_port(cx: &Cx, rt: &mut Runtime, v: Value, d: u64) -> Res<HostItem> {
    let (closed, remote, id) = match cx.s.borrow().objs.get(d) {
        Some(ObjData::Port(p)) => (p.closed, p.remote, p.id),
        _ => (true, None, 0),
    };
    if closed {
        return Err(dom_err(cx, rt, "DataCloneError", "A MessagePort could not be cloned because it was closed or already transferred."));
    }
    let id = if id == 0 { new_port_id(cx) } else { id };
    let peer = match remote {
        Some(p) => p,
        None => {
            let pv = cx.slot_get(rt, v, "peer")?;
            let Some(pd) = port_data(cx, rt, pv) else { return Err(dom_err(cx, rt, "DataCloneError", "The MessagePort is not entangled.")) };
            let pid = match cx.s.borrow().objs.get(pd) {
                Some(ObjData::Port(p)) if p.id != 0 => p.id,
                _ => 0,
            };
            let pid = if pid == 0 { new_port_id(cx) } else { pid };
            if let Some(ObjData::Port(p)) = cx.s.borrow_mut().objs.get_mut(pd) {
                p.id = pid;
                p.remote = Some(id);
            }
            let r = rt.root(pv);
            cx.wk.ports.borrow_mut().insert(pid, r);
            pid
        }
    };
    let queued = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Port(p)) => {
            p.closed = true;
            p.id = id;
            std::mem::take(&mut p.queue)
        }
        _ => Vec::new(),
    };
    // Lo que ya habia llegado viaja con el puerto.
    let mut pending = Vec::with_capacity(queued.len());
    for (data, ports) in queued {
        let v = data.get(rt);
        // Los puertos que llevaba cada mensaje viajan transferidos con el.
        let held: Vec<Value> = ports.iter().map(|r| r.get(rt)).collect();
        let transfer = if held.is_empty() { Value::UNDEFINED } else { rt.array(&held)? };
        let keep = rt.root(transfer);
        let items = serialize(cx, rt, v, transfer);
        drop(keep);
        pending.push(items?);
    }
    let r = cx.wk.ports.borrow_mut().remove(&id);
    drop(r);
    cx.wk.transit.borrow_mut().insert(id, Vec::new());
    Ok(HostItem::Port { id, peer, pending })
}

/// Reconstruye un mensaje en este runtime; devuelve tambien los puertos que llegaron.
#[doc(hidden)] // interno de rsm-webapi
pub fn deserialize_ports(cx: &Cx, rt: &mut Runtime, items: Vec<Item>) -> Res<(Value, Vec<Value>)> {
    let (mut ports, mut err) = (Vec::new(), None);
    let arr = rt.array(&[])?;
    let keep = rt.root(arr);
    // El puerto que sigue a la etiqueta 31 es de un flujo transferido: no sale en `event.ports`.
    let mut internal = false;
    // Un fallo (sin memoria) no corta el bucle: los puertos transferidos se adoptan igual.
    for (i, it) in items.into_iter().enumerate() {
        let hidden = std::mem::replace(&mut internal, matches!(it, Item::Num(t) if t == 31.0));
        let v = (|| -> Res<Value> {
            Ok(match it {
                Item::Undef => Value::UNDEFINED,
                Item::Null => Value::NULL,
                Item::Bool(b) => Value::boolean(b),
                Item::Num(n) => Value::number(n),
                Item::Str(s) => rt.string_utf16(&s)?,
                Item::Bytes(b) => rt.array_buffer(&b).map_err(|e| cx.jerr(e))?,
                Item::Host(HostItem::Port { id, peer, pending }) => {
                    let mut queue = Vec::with_capacity(pending.len());
                    let held = take_held(cx, id);
                    for items in pending.into_iter().chain(held) {
                        let (v, held) = deserialize_ports(cx, rt, items)?;
                        queue.push((rt.root(v), held.iter().map(|p| rt.root(*p)).collect()));
                    }
                    let c = cx.c().get("MessagePort");
                    let pd = crate::eventloop::PortData { started: false, closed: false, queue, remote: Some(peer), id };
                    let o = cx.new_obj(rt, c, ObjData::Port(Box::new(pd)))?;
                    let r = rt.root(o);
                    cx.wk.ports.borrow_mut().insert(id, r);
                    if !hidden {
                        ports.push(o);
                    }
                    o
                }
                Item::Host(item) => build_host(cx, rt, item)?,
            })
        })()
        .unwrap_or_else(|e| *err.get_or_insert(e));
        rt.define_property(arr, &i.to_string(), v, true).map_err(|e| cx.jerr(e))?;
    }
    if let Some(e) = err {
        return Err(e);
    }
    let f = cx.misc(rt, "wDeser");
    // Un flujo que llega carga el area de este realm si aun no lo estaba.
    let streams = cx.misc(rt, "loadStreams");
    let r = call(cx, rt, f, Value::UNDEFINED, &[arr, streams]);
    drop(keep);
    Ok((r?, ports))
}

/// El objeto de un [`HostItem`] que no es un puerto, en el realm activo, que es el de `cx`.
fn build_host(cx: &Cx, rt: &mut Runtime, item: HostItem) -> Res<Value> {
    match item {
        HostItem::Blob { bytes, ty, file } => crate::data::new_blob(cx, rt, crate::data::BlobData { bytes, ty, file, path: None }),
        HostItem::FileList(files) => {
            let files = files.into_iter().map(|(bytes, ty, file)| crate::data::BlobData { bytes, ty, file, path: None }).collect();
            crate::files::new_list(cx, rt, files)
        }
        HostItem::ImageData { width, height, rgba } => crate::canvas::image_data_from(cx, rt, width, height, &rgba),
        HostItem::Bitmap { image, clean } => crate::canvas::bitmap_from(cx, rt, image, clean),
        HostItem::CryptoKey(k) => (crate::areas::areas().crypto_wrap_key)(cx, rt, k),
        HostItem::Geometry { kind, values } => crate::geometry::build(cx, rt, kind, &values),
        HostItem::SharedBuffer(m) => shared_buffer_import(cx, rt, m),
        HostItem::Wasm(w) => wasm_import(cx, rt, w),
        HostItem::MediaHandle(h) => (crate::areas::areas().media_handle_import)(cx, rt, h),
        HostItem::Offscreen { backend, width, height, clean, placeholder } => {
            crate::canvas::adopt_offscreen(cx, rt, backend, width, height, clean, placeholder)
        }
        // Un puerto lo adopta `deserialize_ports`, que lo entrega aparte.
        HostItem::Port { .. } => Err(dom_err(cx, rt, "DataCloneError", "The object could not be cloned.")),
    }
}

/// Puertos de un mensaje, tambien los que van en mensajes pendientes de otros puertos.
fn port_ids(items: &[Item]) -> Vec<(u64, u64)> {
    fn add(items: &[Item], out: &mut Vec<(u64, u64)>) {
        for i in items {
            if let Item::Host(HostItem::Port { id, peer, pending }) = i {
                out.push((*id, *peer));
                for m in pending {
                    add(m, out);
                }
            }
        }
    }
    let mut out = Vec::new();
    add(items, &mut out);
    out
}

/// `postMessage` de un puerto cuyo otro extremo esta en otro hilo.
pub(crate) fn port_send(cx: &Cx, rt: &mut Runtime, target: u64, data: Value, transfer: Value) -> HostResult {
    let items = serialize(cx, rt, data, transfer)?;
    let size = message_size(&items);
    match child(cx) {
        Some(c) => {
            wait_room(cx, &c, size)?;
            c.shared.up_bytes.fetch_add(size, Ordering::SeqCst);
            c.shared.up_count.fetch_add(1, Ordering::SeqCst);
            c.send(Up::Port(target, items, size));
        }
        None => route_port(cx, 0, target, items),
    }
    UNDEF
}

/// Lleva un mensaje de puerto a quien tenga ahora el puerto `target` (en la ventana).
fn route_port(cx: &Cx, from: u32, target: u64, items: Vec<Item>) {
    // Un puerto transferido entre una ventana y el documento en blanco de un marco suyo (en
    // cualquier sentido) esta en las tablas del otro.
    if !cx.wk.ports.borrow().contains_key(&target)
        && let Some(other) = crate::blank::family(cx).into_iter().find(|w| w.wk.ports.borrow().contains_key(&target))
    {
        return queue_port_incoming(&other, target, items);
    }
    if cx.wk.outside.borrow().contains(&target) {
        match export(cx, from, items, crate::limits::MAX_WINDOW_MESSAGE) {
            Ok((data, ports)) => cx.host().port_message(target, data, ports),
            Err(why) => cx.console(ConsoleLevel::Warn, &format!("A message to another window was dropped: {why}")),
        }
        return;
    }
    {
        let mut slot = cx.wk.parent.borrow_mut();
        let here = cx.wk.ports.borrow().contains_key(&target);
        match slot.as_mut() {
            // Sin workers, los puertos son todos de esta ventana.
            None if !here => return hold_in_transit(cx, target, items),
            None => {}
            Some(p) => {
                let Some(dest) = p.owners.get(&target).copied().or(here.then_some(0)) else { return hold_in_transit(cx, target, items) };
                for (id, peer) in port_ids(&items) {
                    p.owners.insert(id, dest);
                    p.owners.entry(peer).or_insert(from);
                }
                if dest != 0 {
                    if let Some(h) = p.workers.get(&dest).filter(|h| !h.shared.closing.load(Ordering::SeqCst)) {
                        let _ = h.down.send(Down::Port(target, items));
                    }
                    return;
                }
            }
        }
    }
    queue_port_incoming(cx, target, items);
}

/// Mensaje para un puerto que aun viaja dentro de otro (`postMessage` a la propia ventana): se
/// entregara con el. Si el puerto no viene hacia aqui, se descarta.
fn hold_in_transit(cx: &Cx, target: u64, items: Vec<Item>) {
    let holds = |w: &Cx| w.wk.transit.borrow().contains_key(&target);
    let other = (!holds(cx)).then(|| crate::blank::family(cx).into_iter().find(|w| holds(w))).flatten();
    let cx = other.as_deref().unwrap_or(cx);
    if let Some(held) = cx.wk.transit.borrow_mut().get_mut(&target).filter(|h| h.len() < MAX_HELD_MESSAGES) {
        held.push(items);
    }
}

/// Lo que se guardo para el puerto `id` mientras viajaba, en esta ventana o en la que lo mando.
fn take_held(cx: &Cx, id: u64) -> Vec<Vec<Item>> {
    let own = cx.wk.transit.borrow_mut().remove(&id);
    own.or_else(|| crate::blank::family(cx).into_iter().find_map(|w| w.wk.transit.borrow_mut().remove(&id))).unwrap_or_default()
}

const MAX_HELD_MESSAGES: usize = 4096;

/// Encola la entrega de un mensaje a un puerto de este hilo.
fn queue_port_incoming(cx: &Cx, target: u64, items: Vec<Item>) {
    let cell = RefCell::new(Some(items));
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let items = cell.borrow_mut().take().unwrap_or_default();
            port_incoming(cx, rt, target, items)
        }),
    );
}

/// Prepara un mensaje que sale hacia otra ventana (`from`: el worker que lo manda, o 0): los
/// puertos que lleva dejan de estar aqui.
#[doc(hidden)] // para rsm-webapi-frames
pub fn export(cx: &Cx, from: u32, mut items: Vec<Item>, max: usize) -> Result<crate::message::Encoded, &'static str> {
    crate::message::materialize(cx, &mut items)?;
    let (data, ports) = crate::message::encode(&items, max)?;
    moved_out(cx, from, &ports);
    Ok((data, ports))
}

/// Los puertos `ports`, que tenia `from`, se van de esta ventana.
fn moved_out(cx: &Cx, from: u32, ports: &[(u64, u64)]) {
    let mut outside = cx.wk.outside.borrow_mut();
    let mut slot = cx.wk.parent.borrow_mut();
    for &(id, peer) in ports {
        outside.insert(id);
        // Si el otro extremo tampoco esta aqui, esta ventana ya no pinta nada en el canal.
        let gone = outside.remove(&peer);
        if let Some(p) = slot.as_mut() {
            p.owners.remove(&id);
            if !gone {
                p.owners.entry(peer).or_insert(from);
            }
        }
    }
}

/// Lee un mensaje de otra ventana y anota que sus puertos llegan aqui.
#[doc(hidden)] // interno de rsm-webapi
pub fn import(cx: &Cx, data: &[u8], ports: &[(u64, u64)]) -> Option<Vec<Item>> {
    let items = crate::message::decode(data, ports)?;
    let mut outside = cx.wk.outside.borrow_mut();
    let mut slot = cx.wk.parent.borrow_mut();
    for &(id, peer) in ports {
        outside.insert(peer);
        if let Some(p) = slot.as_mut() {
            p.owners.insert(id, 0);
        }
    }
    Some(items)
}

/// Mensaje de otra ventana para el puerto `target`, que esta aqui o en un worker de esta.
#[doc(hidden)] // interno de rsm-webapi
pub fn port_from_window(cx: &Cx, target: u64, data: &[u8], ports: &[(u64, u64)]) {
    let Some(items) = import(cx, data, ports) else { return };
    route_port(cx, 0, target, items);
}

/// Se cerro un puerto de este hilo cuyo otro extremo es `peer`.
pub(crate) fn port_closed(cx: &Cx, peer: u64) {
    if cx.wk.outside.borrow_mut().remove(&peer) {
        cx.host().port_close(peer);
    }
}

/// Llega un mensaje para un puerto de este hilo.
#[doc(hidden)] // interno de rsm-webapi
pub fn port_incoming(cx: &Cx, rt: &mut Runtime, target: u64, items: Vec<Item>) -> Res<()> {
    let Some(port) = cx.wk.ports.borrow().get(&target).map(|r| r.get(rt)) else {
        // Aun puede venir dentro de un mensaje sin leer.
        hold_in_transit(cx, target, items);
        return Ok(());
    };
    let (v, ports) = match deserialize_ports(cx, rt, items) {
        Ok(x) => x,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(_) => {
            crate::events::fire_at(cx, rt, port, "messageerror", false, false)?;
            return Ok(());
        }
    };
    let Some(d) = port_data(cx, rt, port) else { return Ok(()) };
    let msg = rt.root(v);
    let held: Vec<Rooted> = ports.iter().map(|p| rt.root(*p)).collect();
    let started = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Port(p)) if !p.closed => {
            if !p.started {
                p.queue.push((msg, held));
                return Ok(());
            }
            true
        }
        _ => false,
    };
    if started {
        let v = msg.get(rt);
        crate::eventloop::deliver_message_ports(cx, rt, port, v, "", Value::NULL, &ports)?;
    }
    Ok(())
}

// ---- mensajes entre hilos ----

/// Peticion de red de un worker, sin nada atado a su runtime.
#[doc(hidden)] // interno de rsm-webapi
pub struct NetRequest {
    url: String,
    method: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
    mode: String,
    credentials: String,
    cache: String,
    redirect: String,
    referrer_policy: String,
    integrity: String,
    keepalive: bool,
    destination: Destination,
    csp_src: Vec<Vec<String>>,
    paced: bool,
    priority: Priority,
    progress: bool,
    files: Vec<rsm_webapi_host::host::FileSpan>,
}
impl From<FetchRequest> for NetRequest {
    fn from(r: FetchRequest) -> Self {
        NetRequest {
            url: r.url,
            method: r.method,
            headers: r.headers,
            body: r.body.map(|b| b.to_vec()),
            files: r.files,
            mode: r.mode,
            credentials: r.credentials,
            cache: r.cache,
            redirect: r.redirect,
            referrer_policy: r.referrer_policy,
            integrity: r.integrity,
            keepalive: r.keepalive,
            destination: r.destination,
            csp_src: r.csp_src,
            paced: r.paced,
            priority: r.priority,
            progress: r.progress,
        }
    }
}
impl From<NetRequest> for FetchRequest {
    fn from(r: NetRequest) -> Self {
        FetchRequest {
            url: r.url,
            method: r.method,
            headers: r.headers,
            body: r.body.map(Arc::from),
            files: r.files,
            mode: r.mode,
            credentials: r.credentials,
            cache: r.cache,
            redirect: r.redirect,
            referrer_policy: r.referrer_policy,
            integrity: r.integrity,
            keepalive: r.keepalive,
            destination: r.destination,
            csp_src: r.csp_src,
            paced: r.paced,
            priority: r.priority,
            progress: r.progress,
        }
    }
}

/// Del worker a la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub enum Up {
    /// Puertos que salen de este hilo dentro de un mensaje de service worker.
    Exported(Vec<(u64, u64)>),
    Fetch(u64, Box<NetRequest>),
    Abort(u64),
    /// Lo que el worker consumio del cuerpo de una de sus peticiones.
    NetRead(u64, usize),
    /// Conexiones WebSocket: la ventana las abre y reparte lo que llega.
    WsOpen(u64, crate::host::WsOpen),
    WsSend(u64, crate::host::WsData),
    WsClose(u64, Option<u16>, String),
    WsAbort(u64),
    Console(ConsoleLevel, String, String, u32),
    /// Ver [`Host::refused_import`].
    RefusedImport(String, bool),
    Message(Vec<Item>, usize),
    /// Mensaje para el puerto con ese identificador.
    Port(u64, Vec<Item>, usize),
    /// Excepcion sin capturar en el worker: (mensaje, fuente, linea, columna).
    Error(String, String, u32, u32),
    /// No se pudo obtener o ejecutar el script principal.
    LoadError(String),
    /// Mensajes de IndexedDB para el navegador.
    Idb(Vec<u8>),
    /// Llamadas de Cache Storage: la ventana las reenvia contandolas con las suyas.
    Cache(Vec<u8>),
    /// Mensajes de los service workers para el navegador.
    Sw(Vec<u8>),
    /// `BroadcastChannel` y Web Locks.
    Coord(crate::host::CoordOp),
    /// Del `MediaSource` del worker a su elemento, con los bytes que cuentan en la cola.
    Media(Box<MediaUp>, usize),
    Exited,
}

/// Lo que un `MediaSource` de un worker manda al elemento de la ventana (por su numero de
/// `MediaSourceHandle`).
#[doc(hidden)] // interno de rsm-webapi
pub enum MediaUp {
    Request(u64, crate::host::MseRequest),
    /// `setLiveSeekableRange` y `clearLiveSeekableRange`.
    Live(u64, Option<(f64, f64)>),
}

/// Lo que la ventana manda al `MediaSource` de un worker.
#[doc(hidden)] // interno de rsm-webapi
pub enum MediaDown {
    Attach(u64),
    Detach(u64),
    /// La ventana perdio el handle sin adjuntarlo.
    Drop(u64),
    /// Instante del elemento (para la expulsion por cuota).
    Time(u64, f64),
}

/// De la ventana al worker.
#[doc(hidden)] // interno de rsm-webapi
pub enum Down {
    Message(Vec<Item>),
    Port(u64, Vec<Item>),
    /// Puertos que llegan en un mensaje de service worker: lo que se les mande antes de que el
    /// mensaje se lea aqui se guarda.
    Expect(Vec<u64>),
    Head(u64, ResponseHead),
    /// Bytes enviados del cuerpo de una peticion con `progress`.
    Upload(u64, u64),
    /// Tiempos de Resource Timing de una respuesta y fin de su cuerpo.
    Timing(u64, crate::host::ResourceTiming),
    Body(u64, crate::host::BodyTiming),
    Data(u64, Vec<u8>),
    Done(u64, bool),
    /// Respuestas de IndexedDB.
    Idb(Vec<u8>),
    Cache(Vec<u8>),
    /// Corriente de los service workers.
    Sw(Vec<u8>),
    /// Otro documento se conecta a este `SharedWorker`: su puerto y el par.
    Connect(u64, u64),
    Coord(crate::host::CoordEvent),
    Ws(u64, crate::host::WsNotice),
    /// Una espera de `Atomics.waitAsync` del worker tiene respuesta.
    Wake,
    Media(MediaDown),
    Terminate,
}

/// Manda `m` a la ventana. Los bytes que lleva cuentan en la misma cola que sus mensajes: si la
/// ventana no lee, el worker espera. Un anadido mayor que toda la cola pasa cuando esta vacia.
#[doc(hidden)] // interno de rsm-webapi
pub fn media_up(cx: &Cx, m: MediaUp, bytes: usize) {
    let Some(c) = child(cx) else { return };
    let size = bytes.min(MAX_QUEUED_BYTES);
    if wait_room(cx, &c, size).is_err() {
        return;
    }
    c.shared.up_bytes.fetch_add(size, Ordering::SeqCst);
    c.shared.up_count.fetch_add(1, Ordering::SeqCst);
    c.send(Up::Media(Box::new(m), size));
}

/// Manda `m` al worker dueno del `MediaSourceHandle` `handle`. `false` si ya no esta.
#[doc(hidden)] // interno de rsm-webapi
pub fn media_down(cx: &Cx, handle: u64, m: MediaDown) -> bool {
    let worker = (handle >> 32) as u32;
    let parent = cx.wk.parent.borrow();
    let live = parent.as_ref().and_then(|p| p.workers.get(&worker)).filter(|h| !h.shared.closing.load(Ordering::SeqCst));
    live.is_some_and(|h| {
        // Un worker que no lee no acumula instantes: basta con los ultimos que ya tiene en cola.
        if matches!(m, MediaDown::Time(..)) && h.shared.media_times.fetch_add(1, Ordering::SeqCst) >= MAX_QUEUED_TIMES {
            h.shared.media_times.fetch_sub(1, Ordering::SeqCst);
            return true;
        }
        h.down.send(Down::Media(m)).is_ok()
    })
}

/// Numero de este worker (0 en la ventana).
#[doc(hidden)] // interno de rsm-webapi
pub fn own_worker_id(cx: &Cx) -> u32 {
    cx.wk.child.borrow().as_ref().map_or(0, |c| c.id)
}

/// Estado de un worker compartido entre su hilo y la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub struct Shared {
    pub(crate) closing: AtomicBool,
    pub interrupt: Mutex<Option<InterruptHandle>>,
    /// Bytes de mensajes en cola hacia la ventana.
    pub(crate) up_bytes: AtomicUsize,
    pub(crate) up_count: AtomicUsize,
    /// Instantes de medios en cola hacia el worker (ver [`media_down`]).
    pub media_times: AtomicUsize,
    /// El hilo esta arrancando, ejecutando o esperando un temporizador cercano.
    pub busy: AtomicBool,
}
impl Shared {
    fn terminate(&self) {
        self.closing.store(true, Ordering::SeqCst);
        if let Ok(g) = self.interrupt.lock()
            && let Some(h) = g.as_ref()
        {
            h.interrupt();
        }
    }
}

/// Presupuesto de workers y lienzos de una pagina. Los documentos de sus marcos que viven en
/// el mismo proceso lo comparten (el integrador da el mismo a todos); lo liberan los propios
/// hilos al acabar.
#[derive(Clone, Default)]
pub struct PageBudget {
    workers: Arc<Budget>,
    pub(crate) canvas: Arc<AtomicUsize>,
}

impl PageBudget {
    /// Lo que usan ahora sus workers, en bytes.
    pub fn worker_bytes(&self) -> usize {
        self.workers.pool.used()
    }
    /// Algun documento lo sigue usando ademas de quien pregunta.
    pub fn shared(&self) -> bool {
        Arc::strong_count(&self.workers) > 1
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub struct Budget {
    live: AtomicUsize,
    pub pool: Arc<Pool>,
}
impl Default for Budget {
    fn default() -> Budget {
        Budget { live: AtomicUsize::new(0), pool: Arc::new(Pool::new(WORKERS_TOTAL_HEAP_BYTES)) }
    }
}

/// En un worker, cuenta en su fondo `len` bytes de fuera del monton; antes de fallar recoge lo que sobra.
pub(crate) fn hold(cx: &Cx, rt: &mut Runtime, at: usize, len: usize, alive: impl Fn() -> bool + Clone + 'static) -> Res<()> {
    if thread_pool().is_some() {
        if !hold_outside(at, len, alive.clone()) {
            rt.collect_garbage();
            cx.collect(rt);
            if !hold_outside(at, len, alive) {
                return Err(cx.range_error(rt, "Out of memory"));
            }
        }
        rt.external_pressure(len);
    }
    Ok(())
}

/// Lo que la ventana sabe de un worker.
struct Handle {
    down: wait::Sender<Down>,
    shared: Arc<Shared>,
    /// El objeto `Worker`, enraizado desde que se crea y mientras escucha eventos. Sin oyentes
    /// ni referencias se recoge y el worker sigue en marcha, como en Chrome: solo lo terminan
    /// `terminate()`, `close()`, un fallo al cargarlo o irse su documento.
    obj: Option<Rooted>,
    /// El objeto sin enraizar y su dato, para comprobar que sigue siendo el mismo.
    val: Value,
    data: u64,
}

/// Lado de la ventana: los workers que creo.
struct Parent {
    tx: Sender<(u32, Up)>,
    rx: Receiver<(u32, Up)>,
    budget: Arc<Budget>,
    /// Mensajes de los workers sin atender.
    pending: Arc<AtomicUsize>,
    services: Arc<dyn ThreadServices>,
    workers: HashMap<u32, Handle>,
    next: u32,
    /// Peticion de la ventana -> (worker, peticion del worker, destino).
    routes: HashMap<RequestId, (u32, u64, Destination)>,
    /// Conexion WebSocket de la ventana -> (worker, conexion del worker).
    ws_routes: HashMap<crate::host::WsId, (u32, u64)>,
    /// Puerto -> donde esta ahora (0 es la ventana).
    owners: HashMap<u64, u32>,
    /// Workers que hablaron con IndexedDB (al terminar, el navegador cierra lo suyo).
    idb_users: HashSet<u32>,
    /// Workers que usaron `BroadcastChannel` o Web Locks (lo mismo).
    /// El hilo del service worker de esta pagina (si es la oculta de uno).
    service: Option<u32>,
    /// El del `SharedWorker`, lo mismo.
    shared_thread: Option<u32>,
}
impl Drop for Parent {
    fn drop(&mut self) {
        for h in self.workers.values() {
            h.shared.terminate();
            let _ = h.down.send(Down::Terminate);
        }
    }
}

/// Lado del worker: su enlace con la ventana.
#[doc(hidden)] // interno de rsm-webapi
pub struct Child {
    pub id: u32,
    /// Es el hilo de un service worker.
    pub service: bool,
    /// Es el de un `SharedWorker`.
    pub shared_worker: bool,
    pub up: Sender<(u32, Up)>,
    pub down: wait::Receiver<Down>,
    pub shared: Arc<Shared>,
    /// El del documento que lo creo (ver [`Workers::on_screen`]).
    pub on_screen: Arc<AtomicBool>,
    pub pending: Arc<AtomicUsize>,
    pub services: Arc<dyn ThreadServices>,
    pub next_req: Cell<u64>,
    /// Lo recibido mientras se esperaba otra cosa (`importScripts`).
    pub deferred: RefCell<VecDeque<Down>>,
    pub module: bool,
    pub name: String,
    /// `close()` ya se llamo.
    pub closing: Cell<bool>,
    /// Ya corrio el script principal: los mensajes pueden entregarse.
    pub started: Cell<bool>,
    /// El script principal de un service worker tiro una excepcion sin capturar.
    pub failed: Cell<bool>,
    /// Presupuesto de lienzos de la pagina.
    pub canvas_budget: Arc<AtomicUsize>,
    /// CSP de la respuesta del ultimo [`fetch_sync`] (la del script principal rige el worker).
    pub csp: RefCell<Vec<crate::csp::Policy>>,
}
impl Drop for Child {
    fn drop(&mut self) {
        // El hilo acaba: ya no le queda nada.
        self.shared.busy.store(false, Ordering::SeqCst);
    }
}

impl Child {
    #[doc(hidden)] // interno de rsm-webapi
    pub fn send(&self, m: Up) {
        self.pending.fetch_add(1, Ordering::SeqCst);
        if self.up.send((self.id, m)).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
            return;
        }
        self.services.wake();
    }
    fn next_id(&self) -> u64 {
        let id = self.next_req.get() + 1;
        self.next_req.set(id);
        id
    }
    #[doc(hidden)] // interno de rsm-webapi
    pub fn closing(&self) -> bool {
        self.closing.get() || self.shared.closing.load(Ordering::SeqCst)
    }
}

/// Estado de los workers en un contexto (ventana o worker).
#[derive(Default)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Workers {
    parent: RefCell<Option<Parent>>,
    pub child: RefCell<Option<Rc<Child>>>,
    /// Cambios de hora de la zona del usuario, para los runtimes de los workers.
    pub time_zone: RefCell<Vec<(i64, i32)>>,
    /// Puertos de este hilo cuyo otro extremo esta (o estuvo) en otro, por identificador.
    pub ports: RefCell<HashMap<u64, Rooted>>,
    next_port: Cell<u64>,
    /// Puertos que van dentro de un mensaje sin entregar, con lo que les llega mientras tanto.
    transit: RefCell<HashMap<u64, Vec<Vec<Item>>>>,
    /// Presupuesto que comparte con los demas documentos de su pagina.
    pub budget: RefCell<PageBudget>,
    /// El documento esta a la vista: solo entonces sus workers afinan las esperas.
    pub on_screen: Arc<AtomicBool>,
    /// Puertos que ahora estan en otra ventana: lo que se les mande sale por el integrador.
    outside: RefCell<HashSet<u64>>,
    /// Objetos `SharedWorker` de este documento, por su numero.
    clients: RefCell<HashMap<u32, Rooted>>,
    next_client: Cell<u32>,
}

fn child(cx: &Cx) -> Option<Rc<Child>> {
    cx.wk.child.borrow().clone()
}

/// Este contexto es un worker.
#[doc(hidden)] // interno de rsm-webapi
pub fn is_worker(cx: &Cx) -> bool {
    cx.wk.child.borrow().is_some()
}

/// Servicios del integrador si este contexto es un worker.
#[doc(hidden)] // interno de rsm-webapi
pub fn thread_services(cx: &Cx) -> Option<Arc<dyn ThreadServices>> {
    child(cx).map(|c| c.services.clone())
}

// ---- lado de la ventana ----

fn parse_options(cx: &Cx, rt: &mut Runtime, o: Value, iface: &str) -> Res<(bool, String, String)> {
    let ty = dict_str(cx, rt, o, "type")?.unwrap_or_else(|| "classic".into());
    let module = match ty.as_str() {
        "classic" => false,
        "module" => true,
        _ => return Err(cx.type_error(rt, &format!("Failed to construct '{iface}': Failed to read the 'type' property from 'WorkerOptions': The provided value '{ty}' is not a valid enum value of type WorkerType."))),
    };
    let name = dict_str(cx, rt, o, "name")?.unwrap_or_default();
    let cred = dict_str(cx, rt, o, "credentials")?.unwrap_or_else(|| "same-origin".into());
    if !matches!(cred.as_str(), "omit" | "same-origin" | "include") {
        return Err(
            cx.type_error(rt, &format!("Failed to construct '{iface}': The provided value '{cred}' is not a valid enum value of type RequestCredentials."))
        );
    }
    Ok((module, name, cred))
}

/// Lo que el hilo necesita para arrancar.
#[doc(hidden)] // interno de rsm-webapi
pub struct Init {
    pub id: u32,
    pub url: String,
    pub name: String,
    pub module: bool,
    pub credentials: String,
    pub languages: Vec<String>,
    pub time_origin: f64,
    /// El de quien lo crea (un worker dedicado esta en su mismo grupo).
    pub cross_origin_isolated: bool,
    /// El de quien lo crea: el sitio tiene bloqueados sus datos.
    pub data_blocked: bool,
    pub time_zone: Vec<(i64, i32)>,
    /// Origen de la pagina, si no es el de su URL (marcos aislados).
    pub origin: Option<String>,
    /// Politicas de la pagina, que el worker hereda.
    pub csp: Vec<crate::csp::Policy>,
    /// Fuente ya obtenido (`blob:` y `data:`).
    pub source: Option<Vec<u8>>,
    /// Es el hilo de un service worker, con su mensaje `START`.
    pub service: Option<Vec<u8>>,
    /// Es el de un `SharedWorker`.
    pub shared_worker: bool,
    pub up: Sender<(u32, Up)>,
    pub down: wait::Receiver<Down>,
    /// Para despertar al propio worker cuando otro hilo atiende su `Atomics.waitAsync`.
    pub wake: wait::Sender<Down>,
    pub shared: Arc<Shared>,
    pub budget: Arc<Budget>,
    pub on_screen: Arc<AtomicBool>,
    pub pending: Arc<AtomicUsize>,
    pub services: Arc<dyn ThreadServices>,
    pub canvas_budget: Arc<AtomicUsize>,
    pub canvas_noise: bool,
    /// El reloj del presupuesto de tiempo de quien lo crea (el de CPU del hilo, con el renderer).
    /// Un worker dedicado no tiene presupuesto por tarea; si algo se lo pone, mide con este reloj.
    pub budget_clock: Option<rsm_js::BudgetClock>,
}

fn new_parent(cx: &Cx, services: Arc<dyn ThreadServices>) -> Parent {
    let (tx, rx) = mpsc::channel();
    Parent {
        tx,
        rx,
        budget: cx.wk.budget.borrow().workers.clone(),
        pending: Arc::default(),
        services,
        workers: HashMap::new(),
        next: 0,
        routes: HashMap::new(),
        ws_routes: HashMap::new(),
        owners: HashMap::new(),
        idb_users: HashSet::new(),
        service: None,
        shared_thread: None,
    }
}

fn worker_ctor(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "Worker")?;
    let spec = crate::csp::trusted_text(cx, rt, call.arg(0), crate::csp::Trusted::ScriptUrl, "Worker constructor")?;
    let (module, name, credentials) = parse_options(cx, rt, call.arg(1), "Worker")?;
    let Some(url) = crate::page::resolve(cx, &spec) else {
        return Err(dom_err(cx, rt, "SyntaxError", &format!("Failed to construct 'Worker': The URL '{spec}' is invalid.")));
    };
    let doc = crate::page::policy_url(cx);
    let origin = cx.page.borrow().origin();
    let allowed = match url.scheme() {
        // Las `blob:` se buscan entre las de esta misma ventana.
        "data" | "blob" => true,
        _ => url.origin().same_origin(&origin),
    };
    if !allowed {
        return Err(dom_err(
            cx,
            rt,
            "SecurityError",
            &format!("Failed to construct 'Worker': Script at '{}' cannot be accessed from origin '{}'.", url.as_str(), origin.serialize()),
        ));
    }
    let mark = crate::csp::mark(cx);
    let allowed = crate::csp::check(cx, "worker-src", url.as_str(), |p| p.allows_worker(&url, &doc));
    crate::csp::locate(cx, rt, mark);
    if !allowed {
        return Err(dom_err(
            cx,
            rt,
            "SecurityError",
            &format!("Failed to construct 'Worker': Access to the script at '{}' is denied by the document's Content Security Policy.", url.as_str()),
        ));
    }
    let Some(services) = cx.host().thread_services() else {
        return Err(dom_err(cx, rt, "NotSupportedError", "Failed to construct 'Worker': Workers are not available in this context."));
    };
    let class = cx.c().get("Worker");
    let obj = cx.new_obj_for(rt, call, class, ObjData::Plain)?;
    // Fuente local: se lee aqui, con los `blob:` de la ventana.
    let source = if matches!(url.scheme(), "data" | "blob") {
        match crate::net::local_response(cx, rt, &url)? {
            Some((bytes, _)) => Some(bytes),
            None => {
                queue_error_event(cx, rt, obj)?;
                return Ok(obj);
            }
        }
    } else {
        None
    };
    let mut slot = cx.wk.parent.borrow_mut();
    let p = slot.get_or_insert_with(|| new_parent(cx, services.clone()));
    // Limites de la pagina.
    if p.budget.live.load(Ordering::SeqCst) >= MAX_WORKERS || !p.budget.pool.has_room(WORKER_START_BYTES) {
        drop(slot);
        cx.console(ConsoleLevel::Error, &format!("The worker '{}' was not started: the page has too many workers.", url.as_str()));
        queue_error_event(cx, rt, obj)?;
        return Ok(obj);
    }
    p.next = p.next.wrapping_add(1).max(1);
    let id = p.next;
    let (dtx, drx) = wait::channel();
    let shared = Arc::new(Shared {
        closing: AtomicBool::new(false),
        interrupt: Mutex::new(None),
        up_bytes: AtomicUsize::new(0),
        up_count: AtomicUsize::new(0),
        media_times: AtomicUsize::new(0),
        busy: AtomicBool::new(true),
    });
    let page = cx.page.borrow();
    let init = Init {
        id,
        url: url.as_str().to_string(),
        name,
        module,
        credentials,
        languages: page.languages.clone(),
        time_origin: page.time_origin,
        // Un worker `data:` (origen opaco) nunca esta aislado (HTML, "run a worker").
        cross_origin_isolated: page.cross_origin_isolated && url.scheme() != "data",
        data_blocked: page.data_blocked,
        time_zone: cx.wk.time_zone.borrow().clone(),
        origin: page.frame.origin.as_ref().map(|o| o.serialize()),
        csp: page.scripts.policies.clone(),
        source,
        service: None,
        shared_worker: false,
        up: p.tx.clone(),
        down: drx,
        wake: dtx.clone(),
        shared: shared.clone(),
        budget: p.budget.clone(),
        on_screen: cx.wk.child.borrow().as_ref().map_or_else(|| cx.wk.on_screen.clone(), |c| c.on_screen.clone()),
        pending: p.pending.clone(),
        services: p.services.clone(),
        canvas_budget: cx.cv.budget(),
        canvas_noise: !cx.cv.no_noise.get(),
        budget_clock: rt.budget_clock(),
    };
    drop(page);
    let now = cx.host().now();
    let init = Init { time_origin: init.time_origin + now, ..init };
    p.budget.live.fetch_add(1, Ordering::SeqCst);
    let budget = p.budget.clone();
    let spawned = std::thread::Builder::new().name("rsm-worker".into()).stack_size(WORKER_STACK_BYTES).spawn(move || (crate::areas::areas().worker_main)(init));
    if spawned.is_err() {
        budget.live.fetch_sub(1, Ordering::SeqCst);
        drop(slot);
        cx.console(ConsoleLevel::Error, "The worker could not be started.");
        queue_error_event(cx, rt, obj)?;
        return Ok(obj);
    }
    let root = rt.root(obj);
    let data = cx.obj_data(rt, obj).unwrap_or(0);
    p.workers.insert(id, Handle { down: dtx, shared, obj: Some(root), val: obj, data });
    drop(slot);
    cx.slot_set(rt, obj, "wid", Value::number(id as f64))?;
    Ok(obj)
}

fn queue_error_event(cx: &Cx, rt: &mut Runtime, obj: Value) -> Res<()> {
    let r = rt.root(obj);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let o = r.get(rt);
            crate::events::fire_at(cx, rt, o, "error", false, true)?;
            Ok(())
        }),
    );
    Ok(())
}

fn worker_id(cx: &Cx, rt: &mut Runtime, this: Value) -> Res<u32> {
    let class = cx.c().get("Worker");
    if !matches!(rt.host_data(this), Some((c, _)) if c == class) {
        return Err(cx.type_error(rt, "Illegal invocation"));
    }
    Ok(cx.slot_get(rt, this, "wid")?.as_number().unwrap_or(0.0) as u32)
}

/// Lee la lista de transferencia de `postMessage(msg, transfer)` o `postMessage(msg, { transfer })`.
fn transfer_arg(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Value> {
    if v.is_object() && !rt.is_array_value(v) {
        let has_iter = {
            let f = cx.misc(rt, "hasIterator");
            call(cx, rt, f, Value::UNDEFINED, &[v])? == Value::TRUE
        };
        if !has_iter {
            return dict_get(cx, rt, v, "transfer");
        }
    }
    Ok(v)
}

fn worker_post(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = worker_id(cx, rt, call.this)?;
    need(cx, rt, call, 1, "postMessage")?;
    let transfer = transfer_arg(cx, rt, call.arg(1))?;
    let items = serialize(cx, rt, call.arg(0), transfer)?;
    let p = cx.wk.parent.borrow();
    let Some(h) = p.as_ref().and_then(|p| p.workers.get(&id)) else { return UNDEF };
    if h.shared.closing.load(Ordering::SeqCst) {
        return UNDEF;
    }
    // Sin tope, como los navegadores: lo que espera al worker es memoria de este proceso, y el que
    // se pasa se cierra a la vista. Bloquear aqui podria no acabar (el worker puede estar
    // esperando a la ventana).
    let ids: Vec<(u64, u64)> = port_ids(&items);
    let _ = h.down.send(Down::Message(items));
    drop(p);
    if !ids.is_empty()
        && let Some(p) = cx.wk.parent.borrow_mut().as_mut()
    {
        for (pid, peer) in ids {
            p.owners.insert(pid, id);
            p.owners.entry(peer).or_insert(0);
        }
    }
    UNDEF
}

fn worker_terminate(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let id = worker_id(cx, rt, call.this)?;
    terminate(cx, id);
    UNDEF
}

/// Termina un worker: no vuelve a ejecutar nada ni a entregar eventos.
fn terminate(cx: &Cx, id: u32) {
    let (obj, aborts) = {
        let mut slot = cx.wk.parent.borrow_mut();
        let Some(p) = slot.as_mut() else { return };
        let Some(h) = p.workers.get_mut(&id) else { return };
        h.shared.terminate();
        let _ = h.down.send(Down::Terminate);
        let obj = h.obj.take();
        let aborts: Vec<RequestId> = p.routes.iter().filter(|(_, r)| r.0 == id).map(|(k, _)| *k).collect();
        for a in &aborts {
            p.routes.remove(a);
        }
        let socks: Vec<crate::host::WsId> = p.ws_routes.iter().filter(|(_, r)| r.0 == id).map(|(k, _)| *k).collect();
        for s in &socks {
            p.ws_routes.remove(s);
        }
        (obj, (aborts, socks))
    };
    for a in aborts.0 {
        cx.host().abort_fetch(a);
    }
    for s in aborts.1 {
        cx.host().ws_abort(s);
    }
    drop(obj);
    (crate::areas::areas().media_gone)(cx, id);
}

/// Termina todos los workers de un documento que se retira.
pub(crate) fn terminate_all(cx: &Cx) {
    let ids: Vec<u32> = cx.wk.parent.borrow().as_ref().map_or_else(Vec::new, |p| p.workers.keys().copied().collect());
    for id in ids {
        terminate(cx, id);
    }
}

/// Este contexto es un worker que se esta cerrando (no hay que avisar de la interrupcion).
#[doc(hidden)] // interno de rsm-webapi
pub fn closing(cx: &Cx) -> bool {
    child(cx).is_some_and(|c| c.closing())
}

/// Hilos de workers aun vivos.
#[doc(hidden)] // interno de rsm-webapi
pub fn live_threads(cx: &Cx) -> usize {
    cx.wk.parent.borrow().as_ref().map_or(0, |p| p.budget.live.load(Ordering::SeqCst))
}

/// Hay mensajes de algun worker sin atender.
#[doc(hidden)] // interno de rsm-webapi
pub fn has_pending(cx: &Cx) -> bool {
    cx.wk.parent.borrow().as_ref().is_some_and(|p| p.pending.load(Ordering::SeqCst) > 0)
}

/// Algun worker suyo aun tiene trabajo, o mandado algo sin atender.
#[doc(hidden)] // interno de rsm-webapi
pub fn busy(cx: &Cx) -> bool {
    has_pending(cx) || cx.wk.parent.borrow().as_ref().is_some_and(|p| p.workers.values().any(|h| h.shared.busy.load(Ordering::SeqCst)))
}

/// Atiende lo que mandaron los workers: peticiones de red al momento; mensajes, errores y
/// consola como tareas. Devuelve si habia algo.
#[doc(hidden)] // interno de rsm-webapi
pub fn pump(cx: &Cx) -> bool {
    let mut did = false;
    for _ in 0..PUMP_BATCH {
        let next = {
            let slot = cx.wk.parent.borrow();
            let Some(p) = slot.as_ref() else { return did };
            match p.rx.try_recv() {
                Ok(m) => {
                    p.pending.fetch_sub(1, Ordering::SeqCst);
                    m
                }
                Err(_) => return did,
            }
        };
        did = true;
        let (id, m) = next;
        match m {
            Up::Fetch(wid, req) => {
                let alive = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst));
                let dest = req.destination;
                let rid = if alive { cx.host().fetch_from_worker((*req).into(), id) } else { None };
                let mut slot = cx.wk.parent.borrow_mut();
                let Some(p) = slot.as_mut() else { continue };
                match rid {
                    Some(r) => {
                        p.routes.insert(r, (id, wid, dest));
                    }
                    None => {
                        if let Some(h) = p.workers.get(&id) {
                            let _ = h.down.send(Down::Done(wid, false));
                        }
                    }
                }
            }
            Up::NetRead(wid, bytes) => {
                let rid = cx.wk.parent.borrow().as_ref().and_then(|p| p.routes.iter().find(|(_, v)| (v.0, v.1) == (id, wid)).map(|(k, _)| *k));
                if let Some(r) = rid {
                    cx.host().net_read(r, bytes);
                }
            }
            Up::Abort(wid) => {
                let rid = {
                    let mut slot = cx.wk.parent.borrow_mut();
                    let Some(p) = slot.as_mut() else { continue };
                    let r = p.routes.iter().find(|(_, v)| (v.0, v.1) == (id, wid)).map(|(k, _)| *k);
                    if let Some(r) = r {
                        p.routes.remove(&r);
                    }
                    r
                };
                if let Some(r) = rid {
                    cx.host().abort_fetch(r);
                }
            }
            Up::WsOpen(wid, req) => {
                let alive = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst));
                let sid = if alive { cx.host().ws_open(crate::host::WsOpen { worker: id, ..req }) } else { None };
                let mut slot = cx.wk.parent.borrow_mut();
                let Some(p) = slot.as_mut() else { continue };
                match sid {
                    Some(s) => {
                        p.ws_routes.insert(s, (id, wid));
                    }
                    None => {
                        if let Some(h) = p.workers.get(&id) {
                            let _ = h.down.send(Down::Ws(wid, crate::host::WsNotice::Error));
                            let _ = h.down.send(Down::Ws(wid, crate::host::WsNotice::Closed { code: 1006, reason: String::new(), clean: false }));
                        }
                    }
                }
            }
            Up::WsSend(wid, data) => {
                let sid = cx.wk.parent.borrow().as_ref().and_then(|p| p.ws_routes.iter().find(|(_, v)| **v == (id, wid)).map(|(k, _)| *k));
                if let Some(s) = sid {
                    cx.host().ws_send(s, data);
                }
            }
            Up::WsClose(wid, code, reason) => {
                let sid = cx.wk.parent.borrow().as_ref().and_then(|p| p.ws_routes.iter().find(|(_, v)| **v == (id, wid)).map(|(k, _)| *k));
                if let Some(s) = sid {
                    cx.host().ws_close(s, code, &reason);
                }
            }
            Up::WsAbort(wid) => {
                let sid = {
                    let mut slot = cx.wk.parent.borrow_mut();
                    let Some(p) = slot.as_mut() else { continue };
                    let s = p.ws_routes.iter().find(|(_, v)| **v == (id, wid)).map(|(k, _)| *k);
                    if let Some(s) = s {
                        p.ws_routes.remove(&s);
                    }
                    s
                };
                if let Some(s) = sid {
                    cx.host().ws_abort(s);
                }
            }
            Up::Console(level, msg, src, line) => cx.host().console(level, &msg, &src, line),
            Up::RefusedImport(url, redirected) => {
                if let Ok(u) = rsm_url::Url::parse(&url) {
                    crate::csp::report_worker_import(cx, &u, redirected);
                }
            }
            Up::Idb(data) => {
                let alive = match cx.wk.parent.borrow_mut().as_mut() {
                    Some(p) if p.workers.get(&id).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst)) => {
                        p.idb_users.insert(id);
                        true
                    }
                    _ => false,
                };
                if alive {
                    cx.host().idb_send(id, data);
                }
            }
            Up::Exported(ports) => moved_out(cx, id, &ports),
            Up::Sw(data) => {
                let alive = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst));
                if alive {
                    cx.host().sw_send(id, data);
                }
            }
            Up::Cache(data) => {
                let alive = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst));
                if alive {
                    (crate::areas::areas().cache_relay)(cx, id, data);
                }
            }
            Up::Coord(op) => {
                let alive = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)).is_some_and(|h| !h.shared.closing.load(Ordering::SeqCst));
                if alive && op != crate::host::CoordOp::Gone {
                    cx.host().coord_send(id, op);
                }
            }
            Up::Port(target, items, size) => {
                if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
                    h.shared.up_bytes.fetch_sub(size, Ordering::SeqCst);
                    h.shared.up_count.fetch_sub(1, Ordering::SeqCst);
                }
                route_port(cx, id, target, items);
            }
            Up::Message(items, size) => {
                if let Some(p) = cx.wk.parent.borrow_mut().as_mut() {
                    if let Some(h) = p.workers.get(&id) {
                        h.shared.up_bytes.fetch_sub(size, Ordering::SeqCst);
                        h.shared.up_count.fetch_sub(1, Ordering::SeqCst);
                    }
                    for (pid, peer) in port_ids(&items) {
                        p.owners.insert(pid, 0);
                        p.owners.entry(peer).or_insert(id);
                    }
                }
                let cell = RefCell::new(Some(items));
                crate::eventloop::queue_task(
                    cx,
                    Box::new(move |cx, rt| {
                        let Some(obj) = live_object(cx, rt, id) else { return Ok(()) };
                        let items = cell.borrow_mut().take().unwrap_or_default();
                        match deserialize_ports(cx, rt, items) {
                            Ok((v, ports)) => crate::eventloop::deliver_message_ports(cx, rt, obj, v, "", Value::NULL, &ports),
                            Err(e) if cx.is_term(e) => Err(e),
                            Err(_) => {
                                crate::events::fire_at(cx, rt, obj, "messageerror", false, false)?;
                                Ok(())
                            }
                        }
                    }),
                );
            }
            Up::Error(msg, src, line, col) => crate::eventloop::queue_task(
                cx,
                Box::new(move |cx, rt| {
                    let Some(obj) = live_object(cx, rt, id) else { return Ok(()) };
                    let (ev, d) = crate::events::new_event(cx, rt, "ErrorEvent", "error", false, true)?;
                    crate::events::with_event(cx, d, |e| {
                        e.trusted = true;
                        e.set_str("message", Some(msg.as_str().into()));
                        e.set_str("filename", Some(src.as_str().into()));
                        e.set_num("lineno", line as f64);
                        e.set_num("colno", col as f64);
                    });
                    cx.slot_set(rt, ev, "error", Value::NULL)?;
                    let t = crate::events::target_of(cx, rt, obj)?;
                    if crate::events::dispatch(cx, rt, t, obj, ev, d)? {
                        cx.host().console(ConsoleLevel::Error, &msg, &src, line);
                    }
                    Ok(())
                }),
            ),
            Up::LoadError(msg) => {
                cx.console(ConsoleLevel::Error, &msg);
                if cx.wk.parent.borrow().as_ref().is_some_and(|p| p.shared_thread == Some(id)) {
                    cx.host().shared_worker_closed(true);
                }
                crate::eventloop::queue_task(
                    cx,
                    Box::new(move |cx, rt| {
                        let Some(obj) = live_object(cx, rt, id) else { return Ok(()) };
                        crate::events::fire_at(cx, rt, obj, "error", false, true)?;
                        Ok(())
                    }),
                );
            }
            Up::Media(m, size) => {
                if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
                    h.shared.up_bytes.fetch_sub(size, Ordering::SeqCst);
                    h.shared.up_count.fetch_sub(1, Ordering::SeqCst);
                }
                (crate::areas::areas().media_up)(cx, id, *m);
            }
            Up::Exited => {
                (crate::areas::areas().media_gone)(cx, id);
                let mut gone = None;
                let aborts = {
                    let mut slot = cx.wk.parent.borrow_mut();
                    let Some(p) = slot.as_mut() else { continue };
                    let aborts: Vec<RequestId> = p.routes.iter().filter(|(_, r)| r.0 == id).map(|(k, _)| *k).collect();
                    for a in &aborts {
                        p.routes.remove(a);
                    }
                    p.owners.retain(|_, o| *o != id);
                    let socks: Vec<crate::host::WsId> = p.ws_routes.iter().filter(|(_, r)| r.0 == id).map(|(k, _)| *k).collect();
                    for s in &socks {
                        p.ws_routes.remove(s);
                    }
                    if p.idb_users.remove(&id) {
                        let mut b = Vec::new();
                        rsm_idb::tlv::frame(&rsm_idb::Item::List(vec![rsm_idb::Item::Num(f64::from(rsm_idb::engine::op::GONE))]), &mut b);
                        gone = Some(b);
                    }
                    (aborts, socks)
                };
                if let Some(b) = gone.take() {
                    cx.host().idb_send(id, b);
                }
                (crate::areas::areas().cache_relay_gone)(cx, id);
                if cx.wk.parent.borrow().as_ref().is_some_and(|p| p.service == Some(id)) {
                    (crate::areas::areas().service_exited)(cx, id);
                }
                if cx.wk.parent.borrow().as_ref().is_some_and(|p| p.shared_thread == Some(id)) {
                    cx.host().shared_worker_closed(false);
                }
                // Siempre: el navegador lo tiene por cliente aunque no usara nada de esto.
                cx.host().coord_send(id, crate::host::CoordOp::Gone);
                for a in aborts.0 {
                    cx.host().abort_fetch(a);
                }
                for s in aborts.1 {
                    cx.host().ws_abort(s);
                }
                // El objeto se suelta en una tarea: los eventos ya encolados aun lo encuentran.
                crate::eventloop::queue_task(
                    cx,
                    Box::new(move |cx, _| {
                        let h = cx.wk.parent.borrow_mut().as_mut().and_then(|p| p.workers.remove(&id));
                        drop(h);
                        Ok(())
                    }),
                );
            }
        }
    }
    did
}

fn live_object(cx: &Cx, rt: &Runtime, id: u32) -> Option<Value> {
    let slot = cx.wk.parent.borrow();
    let h = slot.as_ref()?.workers.get(&id)?;
    if let Some(r) = &h.obj {
        return Some(r.get(rt));
    }
    // Sin raiz: vale si sigue siendo el mismo objeto.
    (!h.shared.closing.load(Ordering::SeqCst) && rt.weak_host_data(h.val).is_some_and(|x| x.1 == h.data)).then_some(h.val)
}

/// Tras cada tarea: el objeto `Worker` con oyentes se mantiene vivo; sin ellos, solo mientras
/// el script lo alcance (su worker sigue de todos modos).
#[doc(hidden)] // interno de rsm-webapi
pub fn retain(cx: &Cx, rt: &mut Runtime) {
    let mut slot = cx.wk.parent.borrow_mut();
    let Some(p) = slot.as_mut() else { return };
    let s = cx.s.borrow();
    for h in p.workers.values_mut() {
        if h.shared.closing.load(Ordering::SeqCst) {
            continue;
        }
        let listening = s.listeners.get(&h.data).is_some_and(|l| !l.is_empty());
        if listening && h.obj.is_none() {
            if rt.weak_host_data(h.val).is_some_and(|x| x.1 == h.data) {
                h.obj = Some(rt.root(h.val));
            }
        } else if !listening && h.obj.is_some() {
            h.obj = None;
        }
    }
}

/// El GC recogio objetos: de los `Worker` que hubiera entre ellos se olvida el objeto (su dato
/// puede pasar a otro), no el worker.
pub(crate) fn finalized(cx: &Cx, data: &[u64]) {
    let mut slot = cx.wk.parent.borrow_mut();
    let Some(p) = slot.as_mut() else { return };
    for h in p.workers.values_mut().filter(|h| h.obj.is_none() && data.contains(&h.data)) {
        h.val = Value::UNDEFINED;
    }
}

/// El navegador no pudo conectar el `SharedWorker` `id`, o su script fallo.
#[doc(hidden)] // interno de rsm-webapi
pub fn shared_worker_error(cx: &Cx, id: u32, message: &str) {
    shared::error(cx, id, &format!("SharedWorker: {message}"));
}

/// El documento tiene algun `SharedWorker`: no puede ir a la cache de ida y vuelta.
#[doc(hidden)] // interno de rsm-webapi
pub fn shared_connected(cx: &Cx) -> bool {
    !cx.wk.clients.borrow().is_empty()
}

/// Respuestas de IndexedDB para el worker `id`.
#[doc(hidden)] // interno de rsm-webapi
pub fn idb_to_worker(cx: &Cx, id: u32, data: &[u8]) {
    if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
        let _ = h.down.send(Down::Idb(data.to_vec()));
    }
}

/// Respuestas de Cache Storage para el worker `id`.
#[doc(hidden)] // interno de rsm-webapi
pub fn cache_to_worker(cx: &Cx, id: u32, data: &[u8]) {
    if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
        let _ = h.down.send(Down::Cache(data.to_vec()));
    }
}

/// Novedad de `BroadcastChannel` o Web Locks para el worker `id`.
#[doc(hidden)] // interno de rsm-webapi
pub fn coord_to_worker(cx: &Cx, id: u32, ev: crate::host::CoordEvent) {
    if let Some(h) = cx.wk.parent.borrow().as_ref().and_then(|p| p.workers.get(&id)) {
        let _ = h.down.send(Down::Coord(ev));
    }
}

/// Novedad de una conexion WebSocket abierta por un worker: devuelve si lo era.
#[doc(hidden)] // interno de rsm-webapi
pub fn route_ws(cx: &Cx, id: crate::host::WsId, n: &crate::host::WsNotice) -> bool {
    let mut slot = cx.wk.parent.borrow_mut();
    let Some(p) = slot.as_mut() else { return false };
    let Some(&(w, wid)) = p.ws_routes.get(&id) else { return false };
    if matches!(n, crate::host::WsNotice::Closed { .. }) {
        p.ws_routes.remove(&id);
    }
    if let Some(h) = p.workers.get(&w) {
        let _ = h.down.send(Down::Ws(wid, n.clone()));
    }
    true
}

/// Respuesta de red para una peticion de un worker: devuelve si lo era.
#[doc(hidden)] // interno de rsm-webapi
pub fn route_head(cx: &Cx, id: RequestId, head: &ResponseHead) -> bool {
    route(cx, id, false, |wid| Down::Head(wid, head.clone()))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn route_timing(cx: &Cx, id: RequestId, t: &crate::host::ResourceTiming) -> bool {
    route(cx, id, false, |wid| Down::Timing(wid, t.clone()))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn route_body(cx: &Cx, id: RequestId, b: &crate::host::BodyTiming) -> bool {
    route(cx, id, false, |wid| Down::Body(wid, b.clone()))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn route_upload(cx: &Cx, id: RequestId, sent: u64) -> bool {
    route(cx, id, false, |wid| Down::Upload(wid, sent))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn route_data(cx: &Cx, id: RequestId, data: &[u8]) -> bool {
    route(cx, id, false, |wid| Down::Data(wid, data.to_vec()))
}
#[doc(hidden)] // interno de rsm-webapi
pub fn route_done(cx: &Cx, id: RequestId, ok: bool) -> bool {
    route(cx, id, true, |wid| Down::Done(wid, ok))
}
/// Aviso, en el documento dueno, de una redireccion de un worker que corto el navegador.
#[doc(hidden)] // interno de rsm-webapi
pub fn report_blocked(cx: &Cx, id: RequestId, blocked: &str) {
    let dest = cx.wk.parent.borrow().as_ref().and_then(|p| p.routes.get(&id)).map(|r| r.2);
    if let Some((directive, names)) = dest.map(rsm_webapi_host::csp::destination_directive) {
        crate::csp::report_blocked_as(cx, blocked, directive, names);
    }
}
fn route(cx: &Cx, id: RequestId, last: bool, f: impl FnOnce(u64) -> Down) -> bool {
    let mut slot = cx.wk.parent.borrow_mut();
    let Some(p) = slot.as_mut() else { return false };
    let Some(&(w, wid, _)) = p.routes.get(&id) else { return false };
    if last {
        p.routes.remove(&id);
    }
    if let Some(h) = p.workers.get(&w) {
        let _ = h.down.send(f(wid));
    }
    true
}

// ---- lado del worker ----

/// `Host` del worker: reloj propio, red y consola a traves de la ventana, criptografia del
/// integrador. Lo demas (geometria, almacenamiento, navegacion) no existe en un worker.
#[doc(hidden)] // interno de rsm-webapi
pub struct WorkerHost {
    pub child: Rc<Child>,
    pub start: Instant,
}

impl Host for WorkerHost {
    fn can_play_type(&mut self, mime: &str) -> &'static str {
        self.child.services.can_play_type(mime)
    }
    fn mse_webm(&mut self, mime: &str) -> bool {
        self.child.services.mse_webm(mime)
    }
    fn now(&mut self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }
    fn console(&mut self, level: ConsoleLevel, message: &str, source: &str, line: u32) {
        self.child.send(Up::Console(level, message.to_string(), source.to_string(), line));
    }
    fn refused_import(&mut self, url: &str, redirected: bool) {
        self.child.send(Up::RefusedImport(url.to_string(), redirected));
    }
    fn fetch(&mut self, request: FetchRequest) -> Option<RequestId> {
        if self.child.closing() {
            return None;
        }
        let id = self.child.next_id();
        self.child.send(Up::Fetch(id, Box::new(request.into())));
        Some(id)
    }
    fn abort_fetch(&mut self, id: RequestId) {
        self.child.send(Up::Abort(id));
    }
    fn net_read(&mut self, id: RequestId, bytes: usize) {
        self.child.send(Up::NetRead(id, bytes));
    }
    fn idb_send(&mut self, _ctx: u32, data: Vec<u8>) {
        if !self.child.closing() {
            self.child.send(Up::Idb(data));
        }
    }
    fn cache_send(&mut self, _ctx: u32, data: Vec<u8>) {
        if !self.child.closing() {
            self.child.send(Up::Cache(data));
        }
    }
    fn sw_send(&mut self, _ctx: u32, data: Vec<u8>) {
        if !self.child.closing() {
            self.child.send(Up::Sw(data));
        }
    }
    fn coord_send(&mut self, ctx: u32, op: crate::host::CoordOp) {
        // Los de un worker anidado no llegan al navegador (no tienen numero propio alli).
        if ctx == 0 && !self.child.closing() {
            self.child.send(Up::Coord(op));
        }
    }
    fn ws_open(&mut self, request: crate::host::WsOpen) -> Option<crate::host::WsId> {
        if self.child.closing() {
            return None;
        }
        let id = self.child.next_id();
        self.child.send(Up::WsOpen(id, request));
        Some(id)
    }
    fn ws_send(&mut self, id: crate::host::WsId, data: crate::host::WsData) {
        self.child.send(Up::WsSend(id, data));
    }
    fn ws_close(&mut self, id: crate::host::WsId, code: Option<u16>, reason: &str) {
        self.child.send(Up::WsClose(id, code, reason.to_string()));
    }
    fn ws_abort(&mut self, id: crate::host::WsId) {
        self.child.send(Up::WsAbort(id));
    }
    fn random_bytes(&mut self, out: &mut [u8]) {
        self.child.services.random_bytes(out);
    }
    fn digest(&mut self, algorithm: crate::host::DigestAlgorithm, data: &[u8]) -> Option<Vec<u8>> {
        self.child.services.digest(algorithm, data)
    }
    fn webgl_backend(&mut self) -> Option<Box<dyn crate::WebGlBackend>> {
        self.child.services.webgl_backend()
    }
    fn webgl2_enabled(&mut self) -> bool {
        self.child.services.webgl2_enabled()
    }
    // Un worker lee esperando en su hilo (`file_read` sin definir).
    fn file_read_now(&mut self, file: u64, offset: u64, len: u32) -> Option<Vec<u8>> {
        self.child.services.file_read_now(file, offset, len)
    }
}

/// Libera el presupuesto y avisa a la ventana al salir el hilo, pase lo que pase.
#[doc(hidden)] // interno de rsm-webapi
pub struct ExitGuard {
    pub id: u32,
    pub budget: Arc<Budget>,
    pub pending: Arc<AtomicUsize>,
    pub up: Sender<(u32, Up)>,
    pub services: Arc<dyn ThreadServices>,
}
impl Drop for ExitGuard {
    fn drop(&mut self) {
        drop_held();
        self.budget.live.fetch_sub(1, Ordering::SeqCst);
        self.pending.fetch_add(1, Ordering::SeqCst);
        if self.up.send((self.id, Up::Exited)).is_err() {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        self.services.wake();
    }
}

/// Descarga sincrona a traves de la ventana (script principal e `importScripts`). `Err(None)`
/// si el worker se cierra mientras espera.
#[doc(hidden)] // interno de rsm-webapi
/// `csp_src`: las fuentes de la CSP que cada redireccion tiene que cumplir.
pub fn fetch_sync(
    child: &Child,
    url: &str,
    destination: Destination,
    (mode, credentials): (&str, &str),
    check_mime: bool,
    csp_src: Vec<Vec<String>>,
) -> Result<String, Option<String>> {
    let id = child.next_id();
    let req = NetRequest {
        url: url.to_string(),
        method: "GET".into(),
        headers: Vec::new(),
        body: None,
        mode: mode.into(),
        credentials: credentials.into(),
        cache: "default".into(),
        redirect: "follow".into(),
        referrer_policy: String::new(),
        integrity: String::new(),
        keepalive: false,
        destination,
        csp_src,
        paced: false,
        priority: Priority::Auto,
        progress: false,
        files: Vec::new(),
    };
    child.send(Up::Fetch(id, Box::new(req)));
    let (mut status, mut ct, mut bytes, mut too_big) = (0u16, None::<String>, Vec::new(), false);
    let failed = || Some(format!("Failed to load the worker script '{url}'."));
    loop {
        if child.closing() {
            child.send(Up::Abort(id));
            return Err(None);
        }
        let m = match child.down.recv_timeout(Duration::from_millis(200), false) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Err(None),
        };
        match m {
            Down::Head(i, h) if i == id => {
                *child.csp.borrow_mut() = rsm_webapi_host::csp::response_policies(&h.headers);
                status = h.status;
                ct = h.headers.iter().find(|x| x.0.eq_ignore_ascii_case("content-type")).map(|x| x.1.clone());
            }
            Down::Data(i, d) if i == id => {
                if bytes.len() + d.len() > crate::scripts::MAX_SCRIPT_BYTES {
                    too_big = true;
                } else {
                    bytes.extend_from_slice(&d);
                }
            }
            Down::Done(i, ok) if i == id => {
                if !ok || too_big || !(status == 0 || (200..300).contains(&status)) {
                    return Err(failed());
                }
                if check_mime && let Some(t) = &ct {
                    let essence = t.split(';').next().unwrap_or("").trim().to_ascii_lowercase();
                    if !crate::scripts::is_js_mime(&essence) {
                        return Err(Some(format!("Refused to execute script from '{url}' because its MIME type ('{essence}') is not executable.")));
                    }
                }
                let charset = ct.as_deref().and_then(|t| t.split(';').find_map(|x| x.trim().strip_prefix("charset=").map(|c| c.trim_matches('"').to_string())));
                return Ok(crate::scripts::decode(&bytes, charset.as_deref(), None));
            }
            Down::Terminate => {
                child.shared.closing.store(true, Ordering::SeqCst);
                return Err(None);
            }
            other => child.deferred.borrow_mut().push_back(other),
        }
    }
}

/// Respuesta de una peticion que el worker espero bloqueado (XHR sincrono).
#[doc(hidden)] // interno de rsm-webapi
pub struct BlockingResponse {
    pub head: Option<ResponseHead>,
    pub body: Vec<u8>,
    pub ok: bool,
    pub timed_out: bool,
}

/// Peticion que bloquea el hilo del worker hasta que termina, como pide `XMLHttpRequest` sincrono.
/// Solo espera en el canal propio del worker (la ventana sigue a lo suyo) y como mucho `limit`;
/// lo demas que llegue mientras tanto queda para el bucle de eventos. `None` fuera de un worker.
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_blocking(cx: &Cx, request: crate::host::FetchRequest, limit: Duration, max_bytes: usize) -> Option<BlockingResponse> {
    let child = child(cx)?;
    let id = child.next_id();
    child.send(Up::Fetch(id, Box::new(request.into())));
    let end = std::time::Instant::now() + limit;
    let mut out = BlockingResponse { head: None, body: Vec::new(), ok: false, timed_out: false };
    loop {
        let now = std::time::Instant::now();
        if child.closing() || now >= end {
            out.timed_out = now >= end;
            child.send(Up::Abort(id));
            return Some(out);
        }
        let m = match child.down.recv_timeout((end - now).min(Duration::from_millis(200)), false) {
            Ok(m) => m,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Some(out),
        };
        match m {
            Down::Head(i, h) if i == id => out.head = Some(h),
            Down::Data(i, d) if i == id => {
                if out.body.len() + d.len() > max_bytes {
                    child.send(Up::Abort(id));
                    out.body.clear();
                    return Some(out);
                }
                out.body.extend_from_slice(&d);
            }
            Down::Done(i, ok) if i == id => {
                out.ok = ok && out.head.is_some();
                return Some(out);
            }
            Down::Terminate => {
                child.shared.closing.store(true, Ordering::SeqCst);
                return Some(out);
            }
            other => child.deferred.borrow_mut().push_back(other),
        }
    }
}

/// No se pudo cargar el script principal de un worker de modulo.
#[doc(hidden)] // interno de rsm-webapi
pub fn load_failed(cx: &Cx, msg: &str) {
    if let Some(c) = child(cx) {
        c.send(Up::LoadError(msg.to_string()));
        c.closing.set(true);
    }
}

/// Este contexto es el hilo de un `SharedWorker`.
pub(crate) fn is_shared_worker(cx: &Cx) -> bool {
    child(cx).is_some_and(|c| c.shared_worker)
}

/// Excepcion sin capturar en un worker: sube a la ventana. Devuelve si este contexto es un worker.
pub(crate) fn forward_error(cx: &Cx, message: &str, source: &str, line: u32, col: u32) -> bool {
    match child(cx) {
        Some(c) => {
            c.send(Up::Error(message.to_string(), source.to_string(), line, col));
            true
        }
        None => false,
    }
}

fn import_scripts(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(c) = child(cx) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    if c.module {
        return Err(cx.type_error(rt, "Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts()."));
    }
    let mut urls = Vec::new();
    for i in 0..call.args.len() {
        let s = crate::csp::trusted_text(cx, rt, call.arg(i), crate::csp::Trusted::ScriptUrl, "WorkerGlobalScope importScripts")?;
        match crate::page::resolve(cx, &s) {
            Some(u) => urls.push(u),
            None => {
                return Err(dom_err(cx, rt, "SyntaxError", &format!("Failed to execute 'importScripts' on 'WorkerGlobalScope': The URL '{s}' is invalid.")));
            }
        }
    }
    let doc = crate::page::doc_url(cx);
    for u in urls {
        let net_err = |cx: &Cx, rt: &mut Runtime| {
            dom_err(
                cx,
                rt,
                "NetworkError",
                &format!("Failed to execute 'importScripts' on 'WorkerGlobalScope': The script at '{}' failed to load.", u.as_str()),
            )
        };
        if !crate::csp::check(cx, "script-src-elem", u.as_str(), |p| p.allows_url(&u, &doc, "", false)) {
            return Err(net_err(cx, rt));
        }
        let src = if matches!(u.scheme(), "data" | "blob") {
            match crate::net::local_response(cx, rt, &u)? {
                Some((b, _)) => crate::scripts::decode(&b, None, None),
                None => return Err(net_err(cx, rt)),
            }
        } else {
            // Con cookies tambien de otro origen, como Chrome (la norma deja el modo por defecto).
            match fetch_sync(&c, u.as_str(), Destination::Script, ("no-cors", "include"), true, crate::csp::script_lists(cx, "")) {
                Ok(s) => s,
                Err(Some(_)) => return Err(net_err(cx, rt)),
                Err(None) => {
                    cx.terminated.set(true);
                    return Err(cx.hp().terminate);
                }
            }
        };
        rt.eval(&src, u.as_str()).map_err(|e| cx.jerr(e))?;
    }
    UNDEF
}

/// Si la ventana no lee, el worker espera (sin dejar de poder terminarse).
fn wait_room(cx: &Cx, c: &Child, size: usize) -> Res<()> {
    while c.shared.up_bytes.load(Ordering::SeqCst) + size > MAX_QUEUED_BYTES || c.shared.up_count.load(Ordering::SeqCst) >= MAX_QUEUED_MESSAGES {
        if c.closing() {
            cx.terminated.set(true);
            return Err(cx.hp().terminate);
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}

fn scope_post(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let Some(c) = child(cx) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    need(cx, rt, call, 1, "postMessage")?;
    let transfer = transfer_arg(cx, rt, call.arg(1))?;
    let items = serialize(cx, rt, call.arg(0), transfer)?;
    if c.closing() {
        return UNDEF;
    }
    let size = message_size(&items);
    wait_room(cx, &c, size)?;
    c.shared.up_bytes.fetch_add(size, Ordering::SeqCst);
    c.shared.up_count.fetch_add(1, Ordering::SeqCst);
    c.send(Up::Message(items, size));
    UNDEF
}

/// Nombres del global que existen en un worker (los anadidos por este crate; los del
/// lenguaje se quedan todos).
const WORKER_GLOBALS: &[&str] = &[
    // Del lenguaje, pero solo con `crossOriginIsolated` (se publica despues de `before`).
    "SharedArrayBuffer",
    // Propiedad del propio global, que se crea al leerla por primera vez.
    "console",
    "EventTarget",
    "Event",
    "CustomEvent",
    "ErrorEvent",
    "MessageEvent",
    "PromiseRejectionEvent",
    "ProgressEvent",
    "DOMException",
    "DOMStringList",
    "QuotaExceededError",
    "AbortController",
    "AbortSignal",
    "MessageChannel",
    "MessagePort",
    "Blob",
    "File",
    "FileReader",
    "FileReaderSync",
    "FileList",
    "MediaSource",
    "MediaSourceHandle",
    "SourceBuffer",
    "SourceBufferList",
    "TimeRanges",
    "URL",
    "URLSearchParams",
    "Origin",
    "FormData",
    "TextEncoder",
    "ByteLengthQueuingStrategy",
    "CompressionStream",
    "CountQueuingStrategy",
    "DecompressionStream",
    "ReadableByteStreamController",
    "ReadableStream",
    "ReadableStreamBYOBReader",
    "ReadableStreamBYOBRequest",
    "ReadableStreamDefaultController",
    "ReadableStreamDefaultReader",
    "TextDecoderStream",
    "TextEncoderStream",
    "TransformStream",
    "TransformStreamDefaultController",
    "WritableStream",
    "WritableStreamDefaultController",
    "WritableStreamDefaultWriter",
    "TextDecoder",
    "Headers",
    "Request",
    "Response",
    "XMLHttpRequest",
    "XMLHttpRequestEventTarget",
    "XMLHttpRequestUpload",
    "fetch",
    "setTimeout",
    "setInterval",
    "clearTimeout",
    "clearInterval",
    "queueMicrotask",
    "structuredClone",
    "Performance",
    "PerformanceEntry",
    "PerformanceMark",
    "PerformanceMeasure",
    "PerformanceObserver",
    "PerformanceObserverEntryList",
    "PerformanceResourceTiming",
    "PerformanceServerTiming",
    "Crypto",
    "SubtleCrypto",
    "CryptoKey",
    "WebAssembly",
    "DOMRect",
    "DOMRectReadOnly",
    "DOMPoint",
    "DOMPointReadOnly",
    "DOMMatrix",
    "DOMMatrixReadOnly",
    "DOMQuad",
    "WorkerGlobalScope",
    "DedicatedWorkerGlobalScope",
    "SharedWorkerGlobalScope",
    "WorkerNavigator",
    "WorkerLocation",
    "MediaCapabilities",
    "NetworkInformation",
    "ImageData",
    "ImageBitmap",
    "OffscreenCanvas",
    "OffscreenCanvasRenderingContext2D",
    "Path2D",
    "CanvasGradient",
    "CanvasPattern",
    "TextMetrics",
    "createImageBitmap",
    "WebSocket",
    "CloseEvent",
    "EventSource",
];
/// Lo que un worker tiene y un service worker no (como en Chrome).
const NOT_IN_SERVICE_WORKERS: &[&str] = &[
    "DedicatedWorkerGlobalScope",
    "SharedWorkerGlobalScope",
    "Worker",
    "XMLHttpRequest",
    "XMLHttpRequestEventTarget",
    "XMLHttpRequestUpload",
    "FileReaderSync",
];
/// Lo que un worker dedicado tiene y uno compartido no.
const NOT_IN_SHARED_WORKERS: &[&str] = &["DedicatedWorkerGlobalScope", "MediaSource", "MediaSourceHandle", "SourceBuffer", "SourceBufferList", "TimeRanges"];

/// Interfaces que solo existen en los workers.
const WORKER_ONLY: &[&str] = &[
    "WorkerGlobalScope",
    "DedicatedWorkerGlobalScope",
    "SharedWorkerGlobalScope",
    "WorkerNavigator",
    "WorkerLocation",
    "OffscreenCanvasRenderingContext2D",
    "FileReaderSync",
];

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let et = reg.get("EventTarget");
    let w = Cls::new(cx, "Worker").parent(et).ctor(worker_ctor).method("postMessage", 1, worker_post).method("terminate", 0, worker_terminate);
    crate::events::handler_props(w, &["message", "messageerror", "error"]).obj(rt, reg);
    let sh = Cls::new(cx, "SharedWorker").parent(et).ctor(shared::ctor).getter("port", |cx, rt, call| {
        let class = cx.c().get("SharedWorker");
        if !matches!(rt.host_data(call.this), Some((c, _)) if c == class) {
            return Err(cx.type_error(rt, "Illegal invocation"));
        }
        cx.slot_get(rt, call.this, "port")
    });
    crate::events::handler_props(sh, &["error"]).obj(rt, reg);
    let mut loc = Cls::new(cx, "WorkerLocation");
    for p in ["href", "origin", "protocol", "host", "hostname", "port", "pathname", "search", "hash"] {
        loc = loc.getter(p, crate::window_api::loc_part(p));
    }
    loc.method("toString", 0, crate::window_api::loc_part("href")).obj(rt, reg);
    crate::window_api::navigator_common(Cls::new(cx, "WorkerNavigator")).obj(rt, reg);
    let scope = Cls::new(cx, "WorkerGlobalScope")
        .parent(et)
        .getter("self", |_, rt, _| Ok(rt.global_object()))
        .getter("location", crate::window_api::win_obj("WorkerLocation", "location"))
        .getter("navigator", crate::window_api::win_obj("WorkerNavigator", "navigator"))
        .getter("performance", crate::window_api::win_obj("Performance", "performance"))
        .getter("crypto", crate::window_api::win_obj("Crypto", "crypto"))
        .getter("isSecureContext", |cx, _, _| boolean(crate::page::secure_context(cx)))
        .getter("crossOriginIsolated", |cx, _, _| boolean(cx.page.borrow().cross_origin_isolated))
        .getter("origin", |cx, rt, _| {
            let o = cx.page.borrow().origin().serialize();
            sv(rt, &o)
        })
        .method("importScripts", 0, import_scripts)
        .getter("trustedTypes", |cx, rt, call| (crate::areas::areas().trusted_types)(cx, rt, call))
        .method("btoa", 1, crate::window_api::btoa)
        .method("atob", 1, crate::window_api::atob)
        .method("reportError", 1, |cx, rt, call| {
            need(cx, rt, call, 1, "reportError")?;
            crate::events::report_exception(cx, rt, call.arg(0))?;
            UNDEF
        });
    let scope = crate::events::handler_props(scope, &["error", "languagechange", "offline", "online", "rejectionhandled", "unhandledrejection"]).plain(rt, reg);
    let ded = Cls::new(cx, "DedicatedWorkerGlobalScope")
        .parent(scope)
        .getter("name", |cx, rt, _| {
            let n = child(cx).map(|c| c.name.clone()).unwrap_or_default();
            sv(rt, &n)
        })
        .method("postMessage", 1, scope_post)
        .method("close", 0, |cx, _, _| {
            if let Some(c) = child(cx) {
                c.closing.set(true);
            }
            UNDEF
        });
    crate::events::handler_props(ded, &["message", "messageerror"]).plain(rt, reg);
    let shared = Cls::new(cx, "SharedWorkerGlobalScope")
        .parent(scope)
        .getter("name", |cx, rt, _| {
            let n = child(cx).map(|c| c.name.clone()).unwrap_or_default();
            sv(rt, &n)
        })
        .method("close", 0, |cx, _, _| {
            if let Some(c) = child(cx) {
                c.closing.set(true);
            }
            UNDEF
        });
    crate::events::handler_props(shared, &["connect"]).plain(rt, reg);
    Ok(())
}

/// Ayudantes del serializador; en la ventana, ademas, se ocultan las interfaces de los workers.
pub(crate) fn install(cx: &Rc<Cx>, rt: &mut Runtime, worker: bool) -> Res<()> {
    let h = rt.eval_internal(SER_JS, "rsm:clone").map_err(|e| cx.jerr(e))?;
    for (k, name) in [("ser", "wSer"), ("deser", "wDeser")] {
        let v = get(cx, rt, h, k)?;
        cx.set_misc(rt, name, v);
    }
    let c1 = cx.clone();
    let kind = rt.new_function("", 1, move |rt, call| {
        let v = call.arg(0);
        let kind = if crate::exc::is_exception(&c1, rt, v) { 6 } else { kind_of(&c1, rt, v) };
        Ok(Value::number(kind as f64))
    });
    let c2 = cx.clone();
    let fail = rt.new_function("", 1, move |rt, call| {
        let m = rt.value_to_string(call.arg(0)).unwrap_or_default();
        Ok(dom_err(&c2, rt, "DataCloneError", &m))
    });
    let tracking = view_tracking_hook(rt);
    let hooks = get(cx, rt, h, "hooks")?;
    let c3 = cx.clone();
    let exc = rt.new_function("", 1, move |rt, call| crate::exc::clone_record(&c3, rt, call.arg(0)));
    let class = class_hook(rt);
    let c4 = cx.clone();
    let geometry = rt.new_function("", 1, move |rt, call| Ok(Value::boolean(crate::geometry::is_geometry(&c4, rt, call.arg(0))?)));
    call(cx, rt, hooks, Value::UNDEFINED, &[kind, fail, tracking, exc, class, geometry])?;
    if !worker {
        let g = rt.global_object();
        for n in WORKER_ONLY {
            rt.delete_property(g, n).map_err(|e| cx.jerr(e))?;
        }
    }
    Ok(())
}

/// Todos los nombres propios (cadenas) del global, enumerables o no.
#[doc(hidden)] // interno de rsm-webapi
pub fn global_names(rt: &mut Runtime) -> Result<Vec<String>, rsm_js::JsError> {
    let a = rt.eval_internal("Object.getOwnPropertyNames(globalThis)", "rsm:names")?;
    let keep = rt.root(a);
    let n = rt.get_property(a, "length")?.as_number().unwrap_or(0.0) as u32;
    let mut out = Vec::with_capacity(n as usize);
    for i in 0..n {
        let v = rt.get_index(a, i)?;
        out.push(rt.value_to_string(v)?);
    }
    drop(keep);
    Ok(out)
}

/// Convierte el global en `DedicatedWorkerGlobalScope`: prototipo nuevo y fuera todo lo que
/// no existe en un worker. `before` son los nombres propios del global antes de registrar
/// las clases (los del lenguaje).
#[doc(hidden)] // interno de rsm-webapi
pub fn setup_scope(cx: &Cx, rt: &mut Runtime, before: &[String], link: Rc<Child>) -> Res<()> {
    let g = rt.global_object();
    // El de un service worker es `ServiceWorkerGlobalScope`, que pone su area sobre
    // `WorkerGlobalScope`.
    let scope = match (link.service, link.shared_worker) {
        (true, _) => "WorkerGlobalScope",
        (_, true) => "SharedWorkerGlobalScope",
        _ => "DedicatedWorkerGlobalScope",
    };
    let proto = rt.class_prototype(cx.c().get(scope));
    let f = cx.misc(rt, "setProto");
    call(cx, rt, f, Value::UNDEFINED, &[g, proto])?;
    let now = global_names(rt).map_err(|e| cx.jerr(e))?;
    for name in now {
        if before.contains(&name)
            || WORKER_GLOBALS.contains(&name.as_str())
            || (crate::areas::areas().lazy_is_global)(&name)
            || (crate::areas::areas().webgl_is_global)(&name)
        {
            continue;
        }
        rt.delete_property(g, &name).map_err(|e| cx.jerr(e))?;
    }
    let gone: &[&str] = match (link.service, link.shared_worker) {
        (true, _) => NOT_IN_SERVICE_WORKERS,
        (_, true) => NOT_IN_SHARED_WORKERS,
        _ => &["SharedWorkerGlobalScope"],
    };
    for name in gone {
        rt.delete_property(g, name).map_err(|e| cx.jerr(e))?;
    }
    // IndexedDB y las demas perezosas, y Cache Storage, se instalan en el prototipo del global, que acaba de cambiar.
    (crate::areas::areas().lazy_install)(&cx.self_rc(), rt)?;
    (crate::areas::areas().cache_install)(&cx.self_rc(), rt)?;
    cx.cv.set_budget(link.canvas_budget.clone());
    *cx.wk.child.borrow_mut() = Some(link);
    Ok(())
}
