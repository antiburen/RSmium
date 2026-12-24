// Arranque de Web Audio, al crear la ventana: captura los primordiales que usa `audio.js` (que se
// evalua al primer uso) y pone los accesores perezosos de los nombres globales.
(function (install, names) {
  'use strict';
  const g = globalThis, O = Object, sp = O.setPrototypeOf, define = O.defineProperty, dp = (o, k, d) => define(o, k, sp(d, null)), gopd = O.getOwnPropertyDescriptor, apply = Reflect.apply, ownKeys = Reflect.ownKeys;
  const TE = TypeError, RE = RangeError, DOMEx = g.DOMException, PromiseC = Promise, StringC = String, NumberC = Number;
  const MathFloor = Math.floor, MathCeil = Math.ceil, MathFround = Math.fround, MathMin = Math.min, MathMax = Math.max, isFiniteF = NumberC.isFinite;
  const MapC = Map, mGet = Map.prototype.get, mSet = Map.prototype.set, mDel = Map.prototype.delete;
  const WM = WeakMap, wmGet = WeakMap.prototype.get, wmSet = WeakMap.prototype.set, WS = WeakSet, wsHas = WeakSet.prototype.has, wsAdd = WeakSet.prototype.add;
  const F32 = Float32Array, U8 = Uint8Array, ABC = ArrayBuffer, f32Set = F32.prototype.set, f32Sub = F32.prototype.subarray, f32Slice = F32.prototype.slice;
  const abLenG = gopd(ABC.prototype, 'byteLength').get, abDetachedG = (gopd(ABC.prototype, 'detached') || {}).get, isView = ABC.isView;
  const taLenG = gopd(O.getPrototypeOf(F32.prototype), 'length').get;
  const tagSym = Symbol.toStringTag, iterSym = Symbol.iterator;
  const ET = g.EventTarget, EventC = g.Event, addEL = ET.prototype.addEventListener, prevDef = EventC.prototype.preventDefault;
  const clone = g.structuredClone, perfNow = g.performance ? g.performance.now : null, perf = g.performance;
  const MediaEl = g.HTMLMediaElement, WorkletC = typeof g.Worklet === 'function' ? g.Worklet : null;
  const mForEach = Map.prototype.forEach, idxOf = Array.prototype.indexOf, promReject = PromiseC.reject, promResolve = PromiseC.resolve, hasOwnF = O.prototype.hasOwnProperty, setProto = O.setPrototypeOf, create = O.create;
  // Los accesores perezosos puestos: `audio.js` los sustituye, lo que puso la pagina no.
  const lazy = new WS();
  const P = O.freeze({ __proto__: null, lazy, g, O, dp, gopd, apply, ownKeys, TE, RE, DOMEx, PromiseC, StringC, NumberC, MathFloor, MathCeil, MathFround, MathMin, MathMax, isFiniteF, MapC, mGet, mSet, mDel, WM, wmGet, wmSet, WS, wsHas, wsAdd, F32, U8, ABC, f32Set, f32Sub, f32Slice, abLenG, abDetachedG, isView, taLenG, tagSym, iterSym, ET, EventC, addEL, prevDef, clone, perfNow, perf, MediaEl, WorkletC, mForEach, idxOf, promReject, promResolve, hasOwnF, setProto, create });
  const p = O.getPrototypeOf(g);
  // Para quien necesita `audio.js` sin que la pagina haya tocado ningun nombre.
  const load = () => { install(P); };
  if (p === null || p === O.prototype) return load;
  for (let i = 0; i < names.length; i++) {
    const n = names[i];
    const d = {
      get() { install(P); return g[n]; },
      set(v) { dp(g, n, { value: v, writable: true, configurable: true, enumerable: false }); },
      enumerable: false, configurable: true,
    };
    apply(wsAdd, lazy, [d.get]);
    dp(p, n, d);
  }
  return load;
})
