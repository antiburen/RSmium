// Web Audio: las interfaces con la forma de Chrome sobre las primitivas de `audio.rs` (N). El
// grafo y su proceso estan en Rust (`rsm-webaudio`); aqui, las comprobaciones del estandar, los
// estados de los contextos, las promesas y los eventos. Lo que existe sin procesar (worklets,
// elementos multimedia, flujos) esta en `docs/estado/webaudio.md`.
(function (N, P, streams) {
  'use strict';
  // Primordiales capturados al crear la ventana (`audio_boot.js`), antes que cualquier script de
  // la pagina: lo que esta cambie despues en los globales no llega aqui.
  const { g, O, dp, gopd, apply, ownKeys, TE, RE, DOMEx, PromiseC, StringC, NumberC, MathFloor, MathCeil, MathFround, MathMin, MathMax, isFiniteF, MapC, mGet, mSet, mDel, WM, wmGet, wmSet, WS, wsHas, wsAdd, F32, U8, ABC, f32Set, f32Sub, f32Slice, abLenG, abDetachedG, isView, taLenG, tagSym, iterSym, ET, EventC, addEL, prevDef, clone, perfNow, perf, MediaEl, WorkletC, mForEach, idxOf, promReject, promResolve, hasOwnF, setProto, lazy, create } = P;
  const later = (f, ms) => N.later(f, ms || 0);
  const indexIn = (list, v) => apply(idxOf, list, [v]);
  const rejected = e => apply(promReject, PromiseC, [e]), resolved = () => apply(promResolve, PromiseC, []);
  const FLT_MAX = 3.4028234663852886e38;
  const QUANTUM = 128, MAX_CHANNELS = 32, MIN_RATE = 3000, MAX_RATE = 768000;
  // Los de Chrome en Windows (ver `docs/estado/webaudio.md`).
  const DEFAULT_RATE = 48000, BASE_LATENCY = 0.01;

  // ---- utilidades ----
  const D = new WM();
  // Ni los registros ni las listas internas heredan: leer o escribir en ellos no pasa por los
  // accesores que la pagina ponga en `Object.prototype` y `Array.prototype`.
  const bare = () => setProto([], null);
  const bind = (o, x) => { setProto(x, null); if (x.kinds) setProto(x.kinds, null); apply(wmSet, D, [o, x]); return o; };
  const data = o => (o !== null && (typeof o === 'object' || typeof o === 'function') ? apply(wmGet, D, [o]) : undefined);
  const own = (o, kind) => { const x = data(o); if (x === undefined || (x.kind !== kind && !(x.kinds && x.kinds[kind]))) throw new TE('Illegal invocation'); return x; };
  const mget = (m, k) => apply(mGet, m, [k]), mset = (m, k, v) => apply(mSet, m, [k, v]), mdel = (m, k) => apply(mDel, m, [k]);
  const ex = (name, msg) => new DOMEx(msg, name);
  const KEY = {};
  const illegal = t => { if (t !== KEY) throw new TE('Illegal constructor'); };
  const need = (n, len, what, on) => { if (len < n) throw new TE(`Failed to execute '${what}' on '${on}': ${n} argument${n > 1 ? 's' : ''} required, but only ${len} present.`); };
  const needC = (n, len, on) => { if (len < n) throw new TE(`Failed to construct '${on}': ${n} argument${n > 1 ? 's' : ''} required, but only ${len} present.`); };
  function float(v, what) {
    const n = NumberC(v);
    if (!isFiniteF(n)) throw new TE(`${what}The provided ${typeof v === 'number' || n === n ? 'float' : 'double'} value is non-finite.`);
    return n;
  }
  const dbl = (v, what) => { const n = NumberC(v); if (!isFiniteF(n)) throw new TE(`${what}The provided double value is non-finite.`); return n; };
  function ulong(v) {
    const n = NumberC(v);
    if (!isFiniteF(n)) return 0;
    const t = n < 0 ? -MathFloor(-n) : MathFloor(n);
    return ((t % 4294967296) + 4294967296) % 4294967296;
  }
  function dict(v, what) {
    if (v === undefined || v === null) return { __proto__: null };
    if (typeof v !== 'object' && typeof v !== 'function') throw new TE(`${what}The provided value is not of type 'dictionary'.`);
    return v;
  }
  function enumOf(v, list, type, what) {
    const s = StringC(v);
    for (let i = 0; i < list.length; i++) if (list[i] === s) return i;
    throw new TE(`${what}The provided value '${s}' is not a valid enum value of type ${type}.`);
  }
  const isF32 = v => isView(v) && v instanceof F32;
  const isU8 = v => isView(v) && v instanceof U8;
  const taLen = v => apply(taLenG, v, []);
  // Ninguna vista de estas interfaces es `[AllowShared]`: sobre un `SharedArrayBuffer`, `TypeError`.
  const notShared = (v, what, type = 'Float32Array') => { if (N.shared(v)) throw new TE(`${what}The provided ${type} value must not be shared.`); };
  const fire = (t, type) => N.event(t, type);
  // Numero de una AudioBuffer para el lado nativo (que comparte su copia entre los nodos).
  const bufKey = b => b.key || (b.key = N.bufkey());

  const handlerStore = new WM();
  function handlers(C, names) {
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      dp(C.prototype, 'on' + name, {
        get() { data(this) || own(this, ''); const h = apply(wmGet, handlerStore, [this]); const f = h && h[name]; return f === undefined ? null : f; },
        set(f) {
          if (!data(this)) throw new TE('Illegal invocation');
          let h = apply(wmGet, handlerStore, [this]);
          if (!h) { h = { __proto__: null }; apply(wmSet, handlerStore, [this, h]); }
          const first = !(name in h);
          h[name] = typeof f === 'function' || (f !== null && typeof f === 'object') ? f : null;
          if (first) {
            apply(addEL, this, [name, function (e) {
              const fn = h[name];
              if (typeof fn !== 'function') return;
              const r = apply(fn, this, [e]);
              if (r === false) apply(prevDef, e, []);
            }]);
          }
        },
        enumerable: true, configurable: true,
      });
    }
  }
  function finish(C, name) {
    const p = C.prototype;
    const keys = ownKeys(p);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      if (k === 'constructor' || typeof k !== 'string') continue;
      const d = gopd(p, k);
      d.enumerable = true;
      dp(p, k, d);
    }
    dp(p, tagSym, { value: name, configurable: true });
    // Lo que la pagina ya puso con ese nombre se queda; el accesor perezoso, no.
    const own = gopd(g, name);
    if (own === undefined || apply(wsHas, lazy, [own.get])) dp(g, name, { value: C, writable: true, configurable: true, enumerable: false });
  }

  // ---- AudioParam ----
  const RATES = ['a-rate', 'k-rate'];
  class AudioParam {
    constructor(t = void 0) { illegal(t); }
    get value() { const p = own(this, 'param'); return N.pget(p.ctx.id, p.node, p.idx); }
    set value(v) {
      const p = own(this, 'param');
      let n = float(v, "Failed to set the 'value' property on 'AudioParam': ");
      if (n < p.min || n > p.max) {
        N.warn(`value ${n} outside nominal range [${p.min}, ${p.max}]; value will be clamped.`);
        n = MathMin(p.max, MathMax(p.min, n));
      }
      N.pset(p.ctx.id, p.node, p.idx, n);
    }
    get automationRate() { return own(this, 'param').rate; }
    set automationRate(v) {
      const p = own(this, 'param');
      const s = StringC(v);
      if (s !== 'a-rate' && s !== 'k-rate') return;
      if (p.fixed && s !== p.rate) throw ex('InvalidStateError', `Failed to set the 'automationRate' property on 'AudioParam': ${p.fixedWhat} must have automationRate "${p.rate}"`);
      p.rate = s;
      N.prate(p.ctx.id, p.node, p.idx, s === 'a-rate');
    }
    get defaultValue() { return own(this, 'param').def; }
    get minValue() { return own(this, 'param').min; }
    get maxValue() { return own(this, 'param').max; }
    setValueAtTime(value, startTime) {
      const p = own(this, 'param');
      need(2, arguments.length, 'setValueAtTime', 'AudioParam');
      const w = "Failed to execute 'setValueAtTime' on 'AudioParam': ";
      const v = float(value, w), t = dbl(startTime, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      return sched(p, this, 'setValueAtTime', 0, v, t, 0);
    }
    linearRampToValueAtTime(value, endTime) {
      const p = own(this, 'param');
      need(2, arguments.length, 'linearRampToValueAtTime', 'AudioParam');
      const w = "Failed to execute 'linearRampToValueAtTime' on 'AudioParam': ";
      const v = float(value, w), t = dbl(endTime, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      return sched(p, this, 'linearRampToValueAtTime', 1, v, t, 0);
    }
    exponentialRampToValueAtTime(value, endTime) {
      const p = own(this, 'param');
      need(2, arguments.length, 'exponentialRampToValueAtTime', 'AudioParam');
      const w = "Failed to execute 'exponentialRampToValueAtTime' on 'AudioParam': ";
      const v = float(value, w), t = dbl(endTime, w);
      if (MathFround(v) === 0) throw new RE(`${w}The float target value provided (${v}) should not be in the range (${-1.401298464324817e-45}, ${1.401298464324817e-45}).`);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      return sched(p, this, 'exponentialRampToValueAtTime', 2, v, t, 0);
    }
    setTargetAtTime(target, startTime, timeConstant) {
      const p = own(this, 'param');
      need(3, arguments.length, 'setTargetAtTime', 'AudioParam');
      const w = "Failed to execute 'setTargetAtTime' on 'AudioParam': ";
      const v = float(target, w), t = dbl(startTime, w), c = float(timeConstant, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      if (c < 0) throw new RE(`${w}Time constant must be a finite non-negative number: ${c}`);
      return sched(p, this, 'setTargetAtTime', 3, v, t, c);
    }
    setValueCurveAtTime(values, startTime, duration) {
      const p = own(this, 'param');
      need(3, arguments.length, 'setValueCurveAtTime', 'AudioParam');
      const w = "Failed to execute 'setValueCurveAtTime' on 'AudioParam': ";
      const curve = floatList(values, w);
      const t = dbl(startTime, w), d = dbl(duration, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      if (d <= 0) throw new RE(`${w}The curve duration provided (${d}) is less than or equal to the minimum bound (0).`);
      if (taLen(curve) < 2) throw ex('InvalidStateError', `${w}The curve length provided (${taLen(curve)}) is less than the minimum bound (2).`);
      return sched(p, this, 'setValueCurveAtTime', 4, t, d, 0, curve);
    }
    cancelScheduledValues(cancelTime) {
      const p = own(this, 'param');
      need(1, arguments.length, 'cancelScheduledValues', 'AudioParam');
      const w = "Failed to execute 'cancelScheduledValues' on 'AudioParam': ";
      const t = dbl(cancelTime, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      N.cancel(p.ctx.id, p.node, p.idx, t, false);
      return this;
    }
    cancelAndHoldAtTime(cancelTime) {
      const p = own(this, 'param');
      need(1, arguments.length, 'cancelAndHoldAtTime', 'AudioParam');
      const w = "Failed to execute 'cancelAndHoldAtTime' on 'AudioParam': ";
      const t = dbl(cancelTime, w);
      if (t < 0) throw new RE(`${w}Time must be a finite non-negative number: ${t}`);
      N.cancel(p.ctx.id, p.node, p.idx, t, true);
      return this;
    }
  }
  function sched(p, self, what, type, a, b, c, curve) {
    if (!N.sched(p.ctx.id, p.node, p.idx, type, a, b, c, curve)) {
      throw ex('NotSupportedError', `Failed to execute '${what}' on 'AudioParam': ${what} overlaps an existing setValueCurveAtTime.`);
    }
    return self;
  }
  // La secuencia que entrega la pagina se recorre con su iterador, como en la plataforma: en estos
  // guiones un array corriente se recorre con el de fabrica.
  const sequence = v => { const f = v[iterSym]; return { __proto__: null, [iterSym]: () => apply(f, v, []) }; };
  // sequence<float> a Float32Array propio (copia).
  function floatList(v, w) {
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) throw new TE(`${w}The provided value cannot be converted to a sequence.`);
    if (isF32(v)) return apply(f32Slice, v, []);
    if (typeof v[iterSym] !== 'function') throw new TE(`${w}The provided value cannot be converted to a sequence.`);
    const tmp = bare();
    for (const x of sequence(v)) {
      if (tmp.length >= 1 << 24) throw new RE(`${w}The sequence is too long.`);
      tmp[tmp.length] = float(x, w);
    }
    return new F32(tmp);
  }
  function doubleList(v, w) {
    if (v === null || (typeof v !== 'object' && typeof v !== 'function') || typeof v[iterSym] !== 'function') throw new TE(`${w}The provided value cannot be converted to a sequence.`);
    const out = bare();
    for (const x of sequence(v)) {
      if (out.length > 64) break;
      out[out.length] = dbl(x, w);
    }
    return out;
  }
  // `fixed`: el nombre de la interfaz que no deja cambiar el ritmo.
  function param(C, node, idx, def, min, max, rate, fixed) {
    return bind(new AudioParam(KEY), { kind: 'param', ctx: C, node, idx, def, min, max, rate: rate || 'a-rate', fixed: !!fixed, fixedWhat: fixed });
  }

  // ---- AudioNode ----
  const MODES = ['max', 'clamped-max', 'explicit'], INTERPS = ['speakers', 'discrete'];
  const KINDS = { gain: 0, constant: 1, oscillator: 2, buffer: 3, analyser: 4, delay: 5, stereo: 6, biquad: 7, iir: 8, shaper: 9, splitter: 10, merger: 11, compressor: 12, panner: 13, convolver: 14, silent: 15, script: 16 };
  class AudioNode extends ET {
    constructor(t = void 0) { illegal(t); super(); }
    get context() { return own(this, 'node').ctx.pub; }
    get numberOfInputs() { return own(this, 'node').ins; }
    get numberOfOutputs() { return own(this, 'node').outs; }
    get channelCount() { return own(this, 'node').cc; }
    set channelCount(v) {
      const n = own(this, 'node');
      const c = ulong(v), w = "Failed to set the 'channelCount' property on 'AudioNode': ";
      if (n.rule) n.rule(n, 'count', c, w);
      else if (c === 0 || c > MAX_CHANNELS) throw ex('NotSupportedError', `${w}The channel count provided (${c}) is outside the range [1, ${MAX_CHANNELS}].`);
      n.cc = c;
      sendCfg(n);
    }
    get channelCountMode() { return MODES[own(this, 'node').mode]; }
    set channelCountMode(v) {
      const n = own(this, 'node');
      const m = indexIn(MODES, StringC(v));
      if (m < 0) return;
      if (n.rule) n.rule(n, 'mode', m, "Failed to set the 'channelCountMode' property on 'AudioNode': ");
      n.mode = m;
      sendCfg(n);
    }
    get channelInterpretation() { return INTERPS[own(this, 'node').interp]; }
    set channelInterpretation(v) {
      const n = own(this, 'node');
      const m = indexIn(INTERPS, StringC(v));
      if (m < 0) return;
      if (n.rule) n.rule(n, 'interp', m, "Failed to set the 'channelInterpretation' property on 'AudioNode': ");
      n.interp = m;
      sendCfg(n);
    }
    connect(destination, output = 0, input = 0) {
      const n = own(this, 'node');
      const w = "Failed to execute 'connect' on 'AudioNode': ";
      need(1, arguments.length, 'connect', 'AudioNode');
      const d = data(destination);
      const o = ulong(output);
      if (n.noOutput && d) throw ex('InvalidAccessError', `${w}cannot connect a ScriptProcessorNode with 0 output channels to any destination node.`);
      if (d && d.kind === 'param') {
        if (d.ctx !== n.ctx) throw ex('InvalidAccessError', `${w}cannot connect to an AudioParam belonging to a different audio context.`);
        if (o >= n.outs) throw ex('IndexSizeError', `${w}output index (${o}) exceeds number of outputs (${n.outs}).`);
        N.connectParam(n.ctx.id, n.id, o, d.node, d.idx);
        return undefined;
      }
      if (!d || !(d.kind === 'node')) throw new TE(`${w}Overload resolution failed.`);
      const i = ulong(input);
      if (d.ctx !== n.ctx) throw ex('InvalidAccessError', `${w}cannot connect to an AudioNode belonging to a different audio context.`);
      if (o >= n.outs) throw ex('IndexSizeError', `${w}output index (${o}) exceeds number of outputs (${n.outs}).`);
      if (i >= d.ins) throw ex('IndexSizeError', `${w}input index (${i}) exceeds number of inputs (${d.ins}).`);
      N.connect(n.ctx.id, n.id, o, d.id, i);
      return destination;
    }
    disconnect() {
      const n = own(this, 'node');
      const w = "Failed to execute 'disconnect' on 'AudioNode': ";
      const len = arguments.length, a = len ? arguments[0] : undefined;
      if (len === 0) { N.disconnect(n.ctx.id, n.id, -1, -1, -1); return; }
      if (typeof a === 'number' || (len >= 1 && !data(a))) {
        const o = ulong(a);
        if (typeof a !== 'number' && !isFiniteF(NumberC(a))) throw new TE(`${w}Overload resolution failed.`);
        if (o >= n.outs) throw ex('IndexSizeError', `${w}The output index provided (${o}) is outside the range [0, ${n.outs - 1}].`);
        N.disconnect(n.ctx.id, n.id, o, -1, -1);
        return;
      }
      const d = data(a);
      const o = len >= 2 ? ulong(arguments[1]) : -1;
      if (o >= 0 && o >= n.outs) throw ex('IndexSizeError', `${w}The output index provided (${o}) is outside the range [0, ${n.outs - 1}].`);
      if (d.kind === 'param') {
        if (!N.disconnectParam(n.ctx.id, n.id, o, d.node, d.idx)) throw ex('InvalidAccessError', `${w}the given AudioParam is not connected.`);
        return;
      }
      if (d.kind !== 'node') throw new TE(`${w}Overload resolution failed.`);
      const i = len >= 3 ? ulong(arguments[2]) : -1;
      if (i >= 0 && i >= d.ins) throw ex('IndexSizeError', `${w}The input index provided (${i}) is outside the range [0, ${d.ins - 1}].`);
      if (!N.disconnect(n.ctx.id, n.id, o, d.id, i)) throw ex('InvalidAccessError', `${w}the given destination is not connected.`);
    }
  }
  const sendCfg = n => N.channels(n.ctx.id, n.id, n.cc, n.mode, n.interp);
  // Reglas de los nodos que limitan sus canales.
  function upTo2(name) {
    return (n, what, v, w) => {
      if (what === 'count' && v === 0) throw ex('NotSupportedError', `${w}The channel count provided (0) is outside the range [1, 2].`);
      if (what === 'count' && v > 2) throw ex('NotSupportedError', `${w}${name}: channelCount cannot be greater than 2`);
      if (what === 'mode' && v === 0) throw ex('NotSupportedError', `${w}${name}: 'max' is not allowed`);
    };
  }
  function ctxOf(context, on) {
    const c = data(context);
    if (!c || !c.kinds || !c.kinds.ctx) throw new TE(`Failed to construct '${on}': parameter 1 is not of type 'BaseAudioContext'.`);
    return c;
  }
  // Crea el nodo del grafo y le aplica las opciones de canales de `o`.
  function node(self, C, kind, on, o, cfg, a, b, c) {
    const id = N.node(C.id, kind, a, b, c);
    if (id < 0) throw ex('NotSupportedError', `Failed to construct '${on}': too many audio nodes.`);
    const n = { kind: 'node', kinds: { node: true }, ctx: C, id, ins: N.ins(C.id, id), outs: N.outs(C.id, id), cc: cfg[0], mode: cfg[1], interp: cfg[2], rule: cfg[3] };
    bind(self, n);
    const w = `Failed to construct '${on}': `;
    let dirty = cfg[0] !== 2 || cfg[1] !== 0 || cfg[2] !== 0;
    if (o.channelCount !== undefined) {
      const v = ulong(o.channelCount);
      if (n.rule) n.rule(n, 'count', v, w); else if (v === 0 || v > MAX_CHANNELS) throw ex('NotSupportedError', `${w}The channel count provided (${v}) is outside the range [1, ${MAX_CHANNELS}].`);
      n.cc = v; dirty = true;
    }
    if (o.channelCountMode !== undefined) {
      const v = enumOf(o.channelCountMode, MODES, 'ChannelCountMode', w);
      if (n.rule) n.rule(n, 'mode', v, w);
      n.mode = v; dirty = true;
    }
    if (o.channelInterpretation !== undefined) {
      const v = enumOf(o.channelInterpretation, INTERPS, 'ChannelInterpretation', w);
      if (n.rule) n.rule(n, 'interp', v, w);
      n.interp = v; dirty = true;
    }
    if (dirty) sendCfg(n);
    return n;
  }
  const STD = [2, 0, 0, null];
  // Valor inicial de un parametro desde las opciones del constructor.
  function initParam(o, v, w) { const p = data(o); if (v !== undefined) N.pset(p.ctx.id, p.node, p.idx, float(v, w)); }

  // ---- nodos que suenan cuando se les dice ----
  class AudioScheduledSourceNode extends AudioNode {
    constructor(t = void 0) { illegal(t); super(t); }
    start(when = 0) { const n = own(this, 'node'); startNode(n, this, 'AudioScheduledSourceNode', when, 0, undefined); }
    stop(when = 0) {
      const n = own(this, 'node');
      const w = "Failed to execute 'stop' on 'AudioScheduledSourceNode': ";
      if (!n.started) throw ex('InvalidStateError', `${w}cannot call stop without calling start first.`);
      const t = dbl(when, w);
      if (t < 0) throw new RE(`${w}The stop time provided (${t}) is less than the minimum bound (0).`);
      N.stop(n.ctx.id, n.id, t);
    }
  }
  handlers(AudioScheduledSourceNode, ['ended']);
  function startNode(n, self, on, when, offset, duration) {
    const w = `Failed to execute 'start' on '${on}': `;
    const t = dbl(when, w);
    if (n.started) throw ex('InvalidStateError', `${w}cannot call start more than once.`);
    if (t < 0) throw new RE(`${w}The start time provided (${t}) is less than the minimum bound (0).`);
    n.started = true;
    mset(n.ctx.sources, n.id, self);
    N.start(n.ctx.id, n.id, t, offset, duration === undefined ? NaN : duration);
    wake(n.ctx);
  }

  class GainNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'GainNode');
      const C = ctxOf(context, 'GainNode'), o = dict(options, "Failed to construct 'GainNode': ");
      super(KEY);
      const n = node(this, C, KINDS.gain, 'GainNode', o, STD);
      n.gain = param(C, n.id, 0, 1, -FLT_MAX, FLT_MAX);
      initParam(n.gain, o.gain, "Failed to construct 'GainNode': ");
    }
    get gain() { return own(this, 'node').gain; }
  }

  class ConstantSourceNode extends AudioScheduledSourceNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'ConstantSourceNode');
      const C = ctxOf(context, 'ConstantSourceNode'), o = dict(options, "Failed to construct 'ConstantSourceNode': ");
      super(KEY);
      const n = node(this, C, KINDS.constant, 'ConstantSourceNode', o, STD);
      n.offset = param(C, n.id, 0, 1, -FLT_MAX, FLT_MAX);
      initParam(n.offset, o.offset, "Failed to construct 'ConstantSourceNode': ");
    }
    get offset() { return own(this, 'node').offset; }
  }

  const OSC = ['sine', 'square', 'sawtooth', 'triangle', 'custom'];
  class OscillatorNode extends AudioScheduledSourceNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'OscillatorNode');
      const C = ctxOf(context, 'OscillatorNode'), o = dict(options, "Failed to construct 'OscillatorNode': ");
      const w = "Failed to construct 'OscillatorNode': ";
      const type = o.type === undefined ? 0 : enumOf(o.type, OSC, 'OscillatorType', w);
      const wave = o.periodicWave === undefined ? null : data(o.periodicWave);
      if (o.periodicWave !== undefined && (!wave || wave.kind !== 'wave')) throw new TE(`${w}Failed to read the 'periodicWave' property from 'OscillatorOptions': Failed to convert value to 'PeriodicWave'.`);
      if (type === 4 && !wave) throw ex('InvalidStateError', `${w}A PeriodicWave must be specified if the type is set to "custom"`);
      super(KEY);
      const n = node(this, C, KINDS.oscillator, 'OscillatorNode', o, STD);
      const ny = C.rate / 2;
      n.frequency = param(C, n.id, 0, 440, -ny, ny);
      n.detune = param(C, n.id, 1, 0, -153600, 153600);
      initParam(n.frequency, o.frequency, w);
      initParam(n.detune, o.detune, w);
      n.type = type;
      if (wave) setWave(n, wave); else if (type) N.osc(C.id, n.id, type);
    }
    get type() { return OSC[own(this, 'node').type]; }
    set type(v) {
      const n = own(this, 'node');
      const t = indexIn(OSC, StringC(v));
      if (t < 0) return;
      if (t === 4) { if (n.type !== 4) throw ex('InvalidStateError', "Failed to set the 'type' property on 'OscillatorNode': 'type' cannot be set directly to 'custom'.  Use setPeriodicWave() to create a custom Oscillator type."); return; }
      n.type = t;
      N.osc(n.ctx.id, n.id, t);
    }
    get frequency() { return own(this, 'node').frequency; }
    get detune() { return own(this, 'node').detune; }
    setPeriodicWave(periodicWave) {
      const n = own(this, 'node');
      need(1, arguments.length, 'setPeriodicWave', 'OscillatorNode');
      const p = data(periodicWave);
      if (!p || p.kind !== 'wave') throw new TE("Failed to execute 'setPeriodicWave' on 'OscillatorNode': parameter 1 is not of type 'PeriodicWave'.");
      setWave(n, p);
    }
  }
  // Los osciladores de un mismo PeriodicWave comparten tabla (por su clave).
  function setWave(n, p) { n.type = 4; N.wave(n.ctx.id, n.id, p.real, p.imag, p.normalize, bufKey(p)); }

  class AudioBufferSourceNode extends AudioScheduledSourceNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'AudioBufferSourceNode');
      const C = ctxOf(context, 'AudioBufferSourceNode'), o = dict(options, "Failed to construct 'AudioBufferSourceNode': ");
      const w = "Failed to construct 'AudioBufferSourceNode': ";
      super(KEY);
      const n = node(this, C, KINDS.buffer, 'AudioBufferSourceNode', o, STD);
      n.playbackRate = param(C, n.id, 0, 1, -FLT_MAX, FLT_MAX, 'k-rate', 'AudioBufferSourceNode');
      n.detune = param(C, n.id, 1, 0, -FLT_MAX, FLT_MAX, 'k-rate', 'AudioBufferSourceNode');
      initParam(n.playbackRate, o.playbackRate, w);
      initParam(n.detune, o.detune, w);
      n.buffer = null; n.loop = false; n.loopStart = 0; n.loopEnd = 0;
      if (o.loop !== undefined) n.loop = !!o.loop;
      if (o.loopStart !== undefined) n.loopStart = dbl(o.loopStart, w);
      if (o.loopEnd !== undefined) n.loopEnd = dbl(o.loopEnd, w);
      if (o.buffer !== undefined && o.buffer !== null) this.buffer = o.buffer;
      sendLoop(n);
    }
    get buffer() { return own(this, 'node').buffer; }
    set buffer(v) {
      const n = own(this, 'node');
      const w = "Failed to set the 'buffer' property on 'AudioBufferSourceNode': ";
      const b = v === null || v === undefined ? null : data(v);
      if (b !== null && (!b || b.kind !== 'buffer')) throw new TE(`${w}The provided value is not of type 'AudioBuffer'.`);
      if (b && n.bufferSet) throw ex('InvalidStateError', `${w}Cannot set buffer to non-null after it has been already been set to a non-null buffer.`);
      n.buffer = b ? v : null;
      if (b) { n.bufferSet = true; N.buffer(n.ctx.id, n.id, b.rate, b.chans, bufKey(b)); } else N.buffer(n.ctx.id, n.id, 0, null, 0);
    }
    get playbackRate() { return own(this, 'node').playbackRate; }
    get detune() { return own(this, 'node').detune; }
    get loop() { return own(this, 'node').loop; }
    set loop(v) { const n = own(this, 'node'); n.loop = !!v; sendLoop(n); }
    get loopStart() { return own(this, 'node').loopStart; }
    set loopStart(v) { const n = own(this, 'node'); n.loopStart = dbl(v, "Failed to set the 'loopStart' property on 'AudioBufferSourceNode': "); sendLoop(n); }
    get loopEnd() { return own(this, 'node').loopEnd; }
    set loopEnd(v) { const n = own(this, 'node'); n.loopEnd = dbl(v, "Failed to set the 'loopEnd' property on 'AudioBufferSourceNode': "); sendLoop(n); }
    start(when = 0, offset = undefined, duration = undefined) {
      const n = own(this, 'node');
      const w = "Failed to execute 'start' on 'AudioBufferSourceNode': ";
      const off = offset === undefined ? 0 : dbl(offset, w);
      const dur = duration === undefined ? undefined : dbl(duration, w);
      if (off < 0) throw new RE(`${w}The offset provided (${off}) is less than the minimum bound (0).`);
      if (dur !== undefined && dur < 0) throw new RE(`${w}The duration provided (${dur}) is less than the minimum bound (0).`);
      // Como el estandar: el contenido de la AudioBuffer se toma al empezar (lo escrito despues de asignarla cuenta).
      const b = data(n.buffer);
      if (b && !n.started) N.buffer(n.ctx.id, n.id, b.rate, b.chans, bufKey(b));
      startNode(n, this, 'AudioBufferSourceNode', when, off, dur);
    }
  }
  const sendLoop = n => N.loop(n.ctx.id, n.id, n.loop, n.loopStart, n.loopEnd);

  class AnalyserNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'AnalyserNode');
      const C = ctxOf(context, 'AnalyserNode'), o = dict(options, "Failed to construct 'AnalyserNode': ");
      const w = "Failed to construct 'AnalyserNode': ";
      super(KEY);
      const n = node(this, C, KINDS.analyser, 'AnalyserNode', o, [2, 0, 0, null]);
      n.fft = 2048; n.minDb = -100; n.maxDb = -30; n.smooth = 0.8;
      if (o.fftSize !== undefined) n.fft = fftSize(ulong(o.fftSize), w);
      const mn = o.minDecibels === undefined ? n.minDb : dbl(o.minDecibels, w), mx = o.maxDecibels === undefined ? n.maxDb : dbl(o.maxDecibels, w);
      if (mn >= mx) throw ex('IndexSizeError', `${w}The minDecibels value (${mn}) must be less than the maxDecibels value (${mx}).`);
      n.minDb = mn; n.maxDb = mx;
      if (o.smoothingTimeConstant !== undefined) n.smooth = smoothing(dbl(o.smoothingTimeConstant, w), w);
      sendAnalyser(n);
    }
    get fftSize() { return own(this, 'node').fft; }
    set fftSize(v) { const n = own(this, 'node'); n.fft = fftSize(ulong(v), "Failed to set the 'fftSize' property on 'AnalyserNode': "); sendAnalyser(n); }
    get frequencyBinCount() { return own(this, 'node').fft / 2; }
    get minDecibels() { return own(this, 'node').minDb; }
    set minDecibels(v) {
      const n = own(this, 'node');
      const w = "Failed to set the 'minDecibels' property on 'AnalyserNode': ", d = dbl(v, w);
      if (d >= n.maxDb) throw ex('IndexSizeError', `${w}The minDecibels provided (${d}) is greater than or equal to the maximum bound (${n.maxDb}).`);
      n.minDb = d; sendAnalyser(n);
    }
    get maxDecibels() { return own(this, 'node').maxDb; }
    set maxDecibels(v) {
      const n = own(this, 'node');
      const w = "Failed to set the 'maxDecibels' property on 'AnalyserNode': ", d = dbl(v, w);
      if (d <= n.minDb) throw ex('IndexSizeError', `${w}The maxDecibels provided (${d}) is less than or equal to the minimum bound (${n.minDb}).`);
      n.maxDb = d; sendAnalyser(n);
    }
    get smoothingTimeConstant() { return own(this, 'node').smooth; }
    set smoothingTimeConstant(v) { const n = own(this, 'node'); const w = "Failed to set the 'smoothingTimeConstant' property on 'AnalyserNode': "; n.smooth = smoothing(dbl(v, w), w); sendAnalyser(n); }
    getFloatFrequencyData(array) { readAnalyser(this, array, 0, 'getFloatFrequencyData', arguments.length); }
    getByteFrequencyData(array) { readAnalyser(this, array, 1, 'getByteFrequencyData', arguments.length); }
    getFloatTimeDomainData(array) { readAnalyser(this, array, 2, 'getFloatTimeDomainData', arguments.length); }
    getByteTimeDomainData(array) { readAnalyser(this, array, 3, 'getByteTimeDomainData', arguments.length); }
  }
  function fftSize(v, w) {
    if (v < 32 || v > 32768 || (v & (v - 1)) !== 0) throw ex('IndexSizeError', `${w}The value provided (${v}) is not a power of two, or is outside the range [32, 32768].`);
    return v;
  }
  function smoothing(v, w) {
    if (v < 0 || v > 1) throw ex('IndexSizeError', `${w}The smoothing value provided (${v}) is outside the range [0, 1].`);
    return v;
  }
  const sendAnalyser = n => N.analyser(n.ctx.id, n.id, n.fft, n.minDb, n.maxDb, n.smooth);
  function readAnalyser(self, array, what, name, len) {
    const n = own(self, 'node');
    need(1, len, name, 'AnalyserNode');
    const ok = what === 0 || what === 2 ? isF32(array) : isU8(array);
    if (!ok) throw new TE(`Failed to execute '${name}' on 'AnalyserNode': parameter 1 is not of type '${what === 0 || what === 2 ? 'Float32Array' : 'Uint8Array'}'.`);
    notShared(array, `Failed to execute '${name}' on 'AnalyserNode': `, what === 0 || what === 2 ? 'Float32Array' : 'Uint8Array');
    N.aread(n.ctx.id, n.id, array, what);
  }

  class DelayNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'DelayNode');
      const C = ctxOf(context, 'DelayNode'), o = dict(options, "Failed to construct 'DelayNode': ");
      const w = "Failed to construct 'DelayNode': ";
      const max = o.maxDelayTime === undefined ? 1 : dbl(o.maxDelayTime, w);
      if (!(max > 0 && max < 180)) throw ex('NotSupportedError', `${w}The max delay time provided (${max}) is outside the range (0, 180).`);
      super(KEY);
      const n = node(this, C, KINDS.delay, 'DelayNode', o, STD, max);
      n.delayTime = param(C, n.id, 0, 0, 0, max);
      initParam(n.delayTime, o.delayTime, w);
    }
    get delayTime() { return own(this, 'node').delayTime; }
  }

  class StereoPannerNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'StereoPannerNode');
      const C = ctxOf(context, 'StereoPannerNode'), o = dict(options, "Failed to construct 'StereoPannerNode': ");
      super(KEY);
      const n = node(this, C, KINDS.stereo, 'StereoPannerNode', o, [2, 1, 0, upTo2('StereoPanner')]);
      n.pan = param(C, n.id, 0, 0, -1, 1);
      initParam(n.pan, o.pan, "Failed to construct 'StereoPannerNode': ");
    }
    get pan() { return own(this, 'node').pan; }
  }

  const FILTERS = ['lowpass', 'highpass', 'bandpass', 'lowshelf', 'highshelf', 'peaking', 'notch', 'allpass'];
  class BiquadFilterNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'BiquadFilterNode');
      const C = ctxOf(context, 'BiquadFilterNode'), o = dict(options, "Failed to construct 'BiquadFilterNode': ");
      const w = "Failed to construct 'BiquadFilterNode': ";
      const type = o.type === undefined ? 0 : enumOf(o.type, FILTERS, 'BiquadFilterType', w);
      super(KEY);
      const n = node(this, C, KINDS.biquad, 'BiquadFilterNode', o, STD);
      n.frequency = param(C, n.id, 0, 350, 0, C.rate / 2);
      n.detune = param(C, n.id, 1, 0, -153600, 153600);
      n.Q = param(C, n.id, 2, 1, -FLT_MAX, FLT_MAX);
      n.gain = param(C, n.id, 3, 0, -FLT_MAX, 1541.273681640625);
      initParam(n.frequency, o.frequency, w);
      initParam(n.detune, o.detune, w);
      initParam(n.Q, o.Q, w);
      initParam(n.gain, o.gain, w);
      n.type = type;
      if (type) N.filter(C.id, n.id, type);
    }
    get type() { return FILTERS[own(this, 'node').type]; }
    set type(v) { const n = own(this, 'node'); const t = indexIn(FILTERS, StringC(v)); if (t >= 0) { n.type = t; N.filter(n.ctx.id, n.id, t); } }
    get frequency() { return own(this, 'node').frequency; }
    get detune() { return own(this, 'node').detune; }
    get Q() { return own(this, 'node').Q; }
    get gain() { return own(this, 'node').gain; }
    getFrequencyResponse(frequencyHz, magResponse, phaseResponse) { response(this, 'BiquadFilterNode', arguments.length, frequencyHz, magResponse, phaseResponse); }
  }
  function response(self, on, len, f, m, p) {
    const n = own(self, 'node');
    need(3, len, 'getFrequencyResponse', on);
    const w = `Failed to execute 'getFrequencyResponse' on '${on}': `;
    if (!isF32(f)) throw new TE(`${w}parameter 1 is not of type 'Float32Array'.`);
    if (!isF32(m)) throw new TE(`${w}parameter 2 is not of type 'Float32Array'.`);
    if (!isF32(p)) throw new TE(`${w}parameter 3 is not of type 'Float32Array'.`);
    notShared(f, w); notShared(m, w); notShared(p, w);
    const fl = taLen(f);
    if (taLen(m) !== fl) throw ex('InvalidAccessError', `${w}magResponse length (${taLen(m)}) must match frequencyHz length (${fl})`);
    if (taLen(p) !== fl) throw ex('InvalidAccessError', `${w}phaseResponse length (${taLen(p)}) must match frequencyHz length (${fl})`);
    N.response(n.ctx.id, n.id, f, m, p);
  }

  class IIRFilterNode extends AudioNode {
    constructor(context, options) {
      needC(2, arguments.length, 'IIRFilterNode');
      const C = ctxOf(context, 'IIRFilterNode'), o = dict(options, "Failed to construct 'IIRFilterNode': ");
      const w = "Failed to construct 'IIRFilterNode': ";
      if (o.feedforward === undefined) throw new TE(`${w}Failed to read the 'feedforward' property from 'IIRFilterOptions': Required member is undefined.`);
      if (o.feedback === undefined) throw new TE(`${w}Failed to read the 'feedback' property from 'IIRFilterOptions': Required member is undefined.`);
      const ff = doubleList(o.feedforward, w), fb = doubleList(o.feedback, w);
      checkIir(ff, fb, w);
      super(KEY);
      node(this, C, KINDS.iir, 'IIRFilterNode', o, STD, ff, fb);
    }
    getFrequencyResponse(frequencyHz, magResponse, phaseResponse) { response(this, 'IIRFilterNode', arguments.length, frequencyHz, magResponse, phaseResponse); }
  }
  function checkIir(ff, fb, w) {
    if (ff.length === 0 || ff.length > 20) throw ex('NotSupportedError', `${w}The number of feedforward coefficients provided (${ff.length}) is outside the range [1, 20].`);
    if (fb.length === 0 || fb.length > 20) throw ex('NotSupportedError', `${w}The number of feedback coefficients provided (${fb.length}) is outside the range [1, 20].`);
    let any = false;
    for (let i = 0; i < ff.length; i++) if (ff[i] !== 0) any = true;
    if (!any) throw ex('InvalidStateError', `${w}At least one feedforward coefficient must be non-zero.`);
    if (fb[0] === 0) throw ex('InvalidStateError', `${w}First feedback coefficient cannot be zero.`);
  }

  const OVERS = ['none', '2x', '4x'];
  class WaveShaperNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'WaveShaperNode');
      const C = ctxOf(context, 'WaveShaperNode'), o = dict(options, "Failed to construct 'WaveShaperNode': ");
      const w = "Failed to construct 'WaveShaperNode': ";
      const over = o.oversample === undefined ? 0 : enumOf(o.oversample, OVERS, 'OverSampleType', w);
      super(KEY);
      const n = node(this, C, KINDS.shaper, 'WaveShaperNode', o, STD);
      n.curve = null; n.over = over;
      if (o.curve !== undefined && o.curve !== null) setCurve(n, floatList(o.curve, w), w);
      if (over) N.oversample(C.id, n.id, over);
    }
    get curve() { return own(this, 'node').curve; }
    set curve(v) {
      const n = own(this, 'node');
      const w = "Failed to set the 'curve' property on 'WaveShaperNode': ";
      if (v === null || v === undefined) { n.curve = null; N.curve(n.ctx.id, n.id, null); return; }
      if (!isF32(v)) throw new TE(`${w}The provided value is not of type 'Float32Array'.`);
      notShared(v, w);
      setCurve(n, v, w);
    }
    get oversample() { return OVERS[own(this, 'node').over]; }
    set oversample(v) { const n = own(this, 'node'); const t = indexIn(OVERS, StringC(v)); if (t >= 0) { n.over = t; N.oversample(n.ctx.id, n.id, t); } }
  }
  function setCurve(n, c, w) {
    if (taLen(c) < 2) throw ex('InvalidStateError', `${w}The curve length provided (${taLen(c)}) is less than the minimum bound (2).`);
    n.curve = c;
    N.curve(n.ctx.id, n.id, apply(f32Slice, c, []));
  }

  class ChannelSplitterNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'ChannelSplitterNode');
      const C = ctxOf(context, 'ChannelSplitterNode'), o = dict(options, "Failed to construct 'ChannelSplitterNode': ");
      const w = "Failed to construct 'ChannelSplitterNode': ";
      const outs = o.numberOfOutputs === undefined ? 6 : ulong(o.numberOfOutputs);
      if (outs === 0 || outs > MAX_CHANNELS) throw ex('IndexSizeError', `${w}The number of outputs provided (${outs}) is outside the range [1, ${MAX_CHANNELS}].`);
      super(KEY);
      node(this, C, KINDS.splitter, 'ChannelSplitterNode', o, [outs, 2, 1, (n, what, v, w2) => {
        if (what === 'count' && v !== n.outs) throw ex('InvalidStateError', `${w2}ChannelSplitter: channelCount cannot be changed from ${n.outs}`);
        if (what === 'mode' && v !== 2) throw ex('InvalidStateError', `${w2}ChannelSplitter: channelCountMode cannot be changed from 'explicit'`);
        if (what === 'interp' && v !== 1) throw ex('InvalidStateError', `${w2}ChannelSplitter: channelInterpretation cannot be changed from 'discrete'`);
      }], outs);
    }
  }
  class ChannelMergerNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'ChannelMergerNode');
      const C = ctxOf(context, 'ChannelMergerNode'), o = dict(options, "Failed to construct 'ChannelMergerNode': ");
      const w = "Failed to construct 'ChannelMergerNode': ";
      const ins = o.numberOfInputs === undefined ? 6 : ulong(o.numberOfInputs);
      if (ins === 0 || ins > MAX_CHANNELS) throw ex('IndexSizeError', `${w}The number of inputs provided (${ins}) is outside the range [1, ${MAX_CHANNELS}].`);
      super(KEY);
      node(this, C, KINDS.merger, 'ChannelMergerNode', o, [1, 2, 0, (n, what, v, w2) => {
        if (what === 'count' && v !== 1) throw ex('InvalidStateError', `${w2}ChannelMerger: channelCount cannot be changed from 1`);
        if (what === 'mode' && v !== 2) throw ex('InvalidStateError', `${w2}ChannelMerger: channelCountMode cannot be changed from 'explicit'`);
      }], ins);
    }
  }

  class DynamicsCompressorNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'DynamicsCompressorNode');
      const C = ctxOf(context, 'DynamicsCompressorNode'), o = dict(options, "Failed to construct 'DynamicsCompressorNode': ");
      const w = "Failed to construct 'DynamicsCompressorNode': ";
      super(KEY);
      const n = node(this, C, KINDS.compressor, 'DynamicsCompressorNode', o, [2, 1, 0, upTo2('DynamicsCompressor')]);
      const k = 'DynamicsCompressorNode';
      n.threshold = param(C, n.id, 0, -24, -100, 0, 'k-rate', k);
      n.knee = param(C, n.id, 1, 30, 0, 40, 'k-rate', k);
      n.ratio = param(C, n.id, 2, 12, 1, 20, 'k-rate', k);
      n.attack = param(C, n.id, 3, 0.003000000026077032, 0, 1, 'k-rate', k);
      n.release = param(C, n.id, 4, 0.25, 0, 1, 'k-rate', k);
      initParam(n.threshold, o.threshold, w);
      initParam(n.knee, o.knee, w);
      initParam(n.ratio, o.ratio, w);
      initParam(n.attack, o.attack, w);
      initParam(n.release, o.release, w);
    }
    get threshold() { return own(this, 'node').threshold; }
    get knee() { return own(this, 'node').knee; }
    get ratio() { return own(this, 'node').ratio; }
    get reduction() { const n = own(this, 'node'); return N.reduction(n.ctx.id, n.id); }
    get attack() { return own(this, 'node').attack; }
    get release() { return own(this, 'node').release; }
  }

  const PANNING = ['equalpower', 'HRTF'], DISTANCE = ['linear', 'inverse', 'exponential'];
  class PannerNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'PannerNode');
      const C = ctxOf(context, 'PannerNode'), o = dict(options, "Failed to construct 'PannerNode': ");
      const w = "Failed to construct 'PannerNode': ";
      super(KEY);
      const n = node(this, C, KINDS.panner, 'PannerNode', o, [2, 1, 0, upTo2('PannerNode')]);
      const names = ['positionX', 'positionY', 'positionZ', 'orientationX', 'orientationY', 'orientationZ'];
      for (let i = 0; i < 6; i++) {
        n[names[i]] = param(C, n.id, i, i === 3 ? 1 : 0, -FLT_MAX, FLT_MAX);
        initParam(n[names[i]], o[names[i]], w);
      }
      n.model = o.panningModel === undefined ? 0 : enumOf(o.panningModel, PANNING, 'PanningModelType', w);
      n.dist = o.distanceModel === undefined ? 1 : enumOf(o.distanceModel, DISTANCE, 'DistanceModelType', w);
      n.ref = 1; n.max = 10000; n.rolloff = 1; n.inner = 360; n.outer = 360; n.outerGain = 0;
      if (o.refDistance !== undefined) n.ref = refDistance(dbl(o.refDistance, w), w);
      if (o.maxDistance !== undefined) n.max = maxDistance(dbl(o.maxDistance, w), w);
      if (o.rolloffFactor !== undefined) n.rolloff = rolloff(dbl(o.rolloffFactor, w), w);
      if (o.coneInnerAngle !== undefined) n.inner = dbl(o.coneInnerAngle, w);
      if (o.coneOuterAngle !== undefined) n.outer = dbl(o.coneOuterAngle, w);
      if (o.coneOuterGain !== undefined) n.outerGain = outerGain(dbl(o.coneOuterGain, w), w);
      sendPanner(n);
    }
    get panningModel() { return PANNING[own(this, 'node').model]; }
    set panningModel(v) { const n = own(this, 'node'); const t = indexIn(PANNING, StringC(v)); if (t >= 0) { n.model = t; sendPanner(n); } }
    get positionX() { return own(this, 'node').positionX; }
    get positionY() { return own(this, 'node').positionY; }
    get positionZ() { return own(this, 'node').positionZ; }
    get orientationX() { return own(this, 'node').orientationX; }
    get orientationY() { return own(this, 'node').orientationY; }
    get orientationZ() { return own(this, 'node').orientationZ; }
    get distanceModel() { return DISTANCE[own(this, 'node').dist]; }
    set distanceModel(v) { const n = own(this, 'node'); const t = indexIn(DISTANCE, StringC(v)); if (t >= 0) { n.dist = t; sendPanner(n); } }
    get refDistance() { return own(this, 'node').ref; }
    set refDistance(v) { const n = own(this, 'node'); const w = "Failed to set the 'refDistance' property on 'PannerNode': "; n.ref = refDistance(dbl(v, w), w); sendPanner(n); }
    get maxDistance() { return own(this, 'node').max; }
    set maxDistance(v) { const n = own(this, 'node'); const w = "Failed to set the 'maxDistance' property on 'PannerNode': "; n.max = maxDistance(dbl(v, w), w); sendPanner(n); }
    get rolloffFactor() { return own(this, 'node').rolloff; }
    set rolloffFactor(v) { const n = own(this, 'node'); const w = "Failed to set the 'rolloffFactor' property on 'PannerNode': "; n.rolloff = rolloff(dbl(v, w), w); sendPanner(n); }
    get coneInnerAngle() { return own(this, 'node').inner; }
    set coneInnerAngle(v) { const n = own(this, 'node'); n.inner = dbl(v, "Failed to set the 'coneInnerAngle' property on 'PannerNode': "); sendPanner(n); }
    get coneOuterAngle() { return own(this, 'node').outer; }
    set coneOuterAngle(v) { const n = own(this, 'node'); n.outer = dbl(v, "Failed to set the 'coneOuterAngle' property on 'PannerNode': "); sendPanner(n); }
    get coneOuterGain() { return own(this, 'node').outerGain; }
    set coneOuterGain(v) { const n = own(this, 'node'); const w = "Failed to set the 'coneOuterGain' property on 'PannerNode': "; n.outerGain = outerGain(dbl(v, w), w); sendPanner(n); }
    setPosition(x, y, z) {
      const n = own(this, 'node');
      need(3, arguments.length, 'setPosition', 'PannerNode');
      const w = "Failed to execute 'setPosition' on 'PannerNode': ";
      setValues(n.ctx, n.id, 0, [float(x, w), float(y, w), float(z, w)]);
    }
    setOrientation(x, y, z) {
      const n = own(this, 'node');
      need(3, arguments.length, 'setOrientation', 'PannerNode');
      const w = "Failed to execute 'setOrientation' on 'PannerNode': ";
      setValues(n.ctx, n.id, 3, [float(x, w), float(y, w), float(z, w)]);
    }
  }
  function setValues(C, id, first, vals) { for (let i = 0; i < vals.length; i++) N.pset(C.id, id, first + i, vals[i]); }
  function refDistance(v, w) { if (v < 0) throw new RE(`${w}The refDistance provided (${v}) is less than the minimum bound (0).`); return v; }
  function maxDistance(v, w) { if (!(v > 0)) throw new RE(`${w}The maxDistance provided (${v}) is less than or equal to the minimum bound (0).`); return v; }
  function rolloff(v, w) { if (v < 0) throw new RE(`${w}The rolloffFactor provided (${v}) is less than the minimum bound (0).`); return v; }
  function outerGain(v, w) { if (v < 0 || v > 1) throw ex('InvalidStateError', `${w}The coneOuterGain provided (${v}) is outside the range [0, 1].`); return v; }
  const sendPanner = n => N.panner(n.ctx.id, n.id, n.model, n.dist, n.ref, n.max, n.rolloff, n.inner, n.outer, n.outerGain);

  class ConvolverNode extends AudioNode {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'ConvolverNode');
      const C = ctxOf(context, 'ConvolverNode'), o = dict(options, "Failed to construct 'ConvolverNode': ");
      super(KEY);
      const n = node(this, C, KINDS.convolver, 'ConvolverNode', o, [2, 1, 0, upTo2('ConvolverNode')]);
      n.normalize = o.disableNormalization === undefined ? true : !o.disableNormalization;
      n.buffer = null;
      if (o.buffer !== undefined && o.buffer !== null) this.buffer = o.buffer;
    }
    get buffer() { return own(this, 'node').buffer; }
    set buffer(v) {
      const n = own(this, 'node');
      const w = "Failed to set the 'buffer' property on 'ConvolverNode': ";
      const b = v === null || v === undefined ? null : data(v);
      if (b !== null && (!b || b.kind !== 'buffer')) throw new TE(`${w}The provided value is not of type 'AudioBuffer'.`);
      if (b) {
        if (b.rate !== n.ctx.rate) throw ex('NotSupportedError', `${w}The buffer sample rate ${b.rate} does not match the context rate ${n.ctx.rate} Hz.`);
        const c = b.chans.length;
        if (c !== 1 && c !== 2 && c !== 4) throw ex('NotSupportedError', `${w}The buffer must have 1, 2, or 4 channels, not ${c}`);
      }
      n.buffer = b ? v : null;
      N.convolver(n.ctx.id, n.id, b ? b.rate : 0, b ? b.chans : null, n.normalize, b ? bufKey(b) : 0);
    }
    get normalize() { return own(this, 'node').normalize; }
    set normalize(v) { own(this, 'node').normalize = !!v; }
  }

  // Nodos que existen sin procesar: no suenan ni dan datos (ver `docs/estado/webaudio.md`).
  class MediaElementAudioSourceNode extends AudioNode {
    constructor(context, options) {
      needC(2, arguments.length, 'MediaElementAudioSourceNode');
      const C = ctxOf(context, 'MediaElementAudioSourceNode'), o = dict(options, "Failed to construct 'MediaElementAudioSourceNode': ");
      const w = "Failed to construct 'MediaElementAudioSourceNode': ";
      if (o.mediaElement === undefined) throw new TE(`${w}Failed to read the 'mediaElement' property from 'MediaElementAudioSourceOptions': Required member is undefined.`);
      const el = o.mediaElement;
      if (!MediaEl || !(el instanceof MediaEl)) throw new TE(`${w}Failed to read the 'mediaElement' property from 'MediaElementAudioSourceOptions': Failed to convert value to 'HTMLMediaElement'.`);
      if (apply(wsHas, usedElements, [el])) throw ex('InvalidStateError', `${w}HTMLMediaElement already connected previously to a different MediaElementSourceNode.`);
      if (C.offline) throw new TE(`${w}parameter 1 is not of type 'AudioContext'.`);
      super(KEY);
      const n = node(this, C, KINDS.silent, 'MediaElementAudioSourceNode', o, STD, 0, 1, 2);
      apply(wsAdd, usedElements, [el]);
      n.el = el;
    }
    get mediaElement() { return own(this, 'node').el; }
  }
  const usedElements = new WS();

  class ScriptProcessorNode extends AudioNode {
    constructor(t = void 0) { illegal(t); super(t); }
    get bufferSize() { return own(this, 'node').size; }
  }
  handlers(ScriptProcessorNode, ['audioprocess']);

  class AudioWorkletNode extends AudioNode {
    constructor(context, name, options = undefined) {
      needC(2, arguments.length, 'AudioWorkletNode');
      ctxOf(context, 'AudioWorkletNode');
      throw ex('InvalidStateError', `Failed to construct 'AudioWorkletNode': AudioWorkletNode cannot be created: The node name '${StringC(name)}' is not defined in AudioWorkletGlobalScope.`);
    }
    get parameters() { return own(this, 'node').params; }
    get port() { return own(this, 'node').port; }
  }
  handlers(AudioWorkletNode, ['processorerror']);
  class AudioParamMap {
    constructor(t = void 0) { illegal(t); }
    get size() { own(this, 'pmap'); return 0; }
    entries() { own(this, 'pmap'); return [][iterSym](); }
    forEach(cb) { own(this, 'pmap'); if (typeof cb !== 'function') throw new TE("Failed to execute 'forEach' on 'AudioParamMap': The callback provided as parameter 1 is not a function."); }
    get(k) { own(this, 'pmap'); return undefined; }
    has(k) { own(this, 'pmap'); return false; }
    keys() { own(this, 'pmap'); return [][iterSym](); }
    values() { own(this, 'pmap'); return [][iterSym](); }
  }
  dp(AudioParamMap.prototype, iterSym, { value: AudioParamMap.prototype.entries, writable: true, configurable: true });
  const AW = WorkletC || O;
  class AudioWorklet extends AW {
    constructor(t = void 0) { illegal(t); super(); }
  }
  // Sin hilo de audio para los procesadores: addModule falla como una carga fallida.
  const addModule = function addModule(moduleURL, options = undefined) {
    if (!data(this) || data(this).kind !== 'worklet') return rejected(new TE('Illegal invocation'));
    return rejected(ex('AbortError', 'Unable to load a worklet\'s module.'));
  };
  if (!WorkletC) dp(AudioWorklet.prototype, 'addModule', { value: addModule, writable: true, configurable: true, enumerable: true });

  // ---- AudioDestinationNode y AudioListener ----
  class AudioDestinationNode extends AudioNode {
    constructor(t = void 0) { illegal(t); super(t); }
    get maxChannelCount() { return own(this, 'node').maxc; }
  }
  class AudioListener {
    constructor(t = void 0) { illegal(t); }
    get positionX() { return own(this, 'listener').p[0]; }
    get positionY() { return own(this, 'listener').p[1]; }
    get positionZ() { return own(this, 'listener').p[2]; }
    get forwardX() { return own(this, 'listener').p[3]; }
    get forwardY() { return own(this, 'listener').p[4]; }
    get forwardZ() { return own(this, 'listener').p[5]; }
    get upX() { return own(this, 'listener').p[6]; }
    get upY() { return own(this, 'listener').p[7]; }
    get upZ() { return own(this, 'listener').p[8]; }
    setPosition(x, y, z) {
      const l = own(this, 'listener');
      need(3, arguments.length, 'setPosition', 'AudioListener');
      const w = "Failed to execute 'setPosition' on 'AudioListener': ";
      setValues(l.ctx, 1, 0, [float(x, w), float(y, w), float(z, w)]);
    }
    setOrientation(x, y, z, xUp, yUp, zUp) {
      const l = own(this, 'listener');
      need(6, arguments.length, 'setOrientation', 'AudioListener');
      const w = "Failed to execute 'setOrientation' on 'AudioListener': ";
      setValues(l.ctx, 1, 3, [float(x, w), float(y, w), float(z, w), float(xUp, w), float(yUp, w), float(zUp, w)]);
    }
  }

  // ---- AudioBuffer y PeriodicWave ----
  class AudioBuffer {
    constructor(options) {
      needC(1, arguments.length, 'AudioBuffer');
      const w = "Failed to construct 'AudioBuffer': ";
      const o = dict(options, w);
      if (o.length === undefined) throw new TE(`${w}Failed to read the 'length' property from 'AudioBufferOptions': Required member is undefined.`);
      if (o.sampleRate === undefined) throw new TE(`${w}Failed to read the 'sampleRate' property from 'AudioBufferOptions': Required member is undefined.`);
      const ch = o.numberOfChannels === undefined ? 1 : ulong(o.numberOfChannels);
      makeBuffer(this, ch, ulong(o.length), float(o.sampleRate, w), w);
    }
    get length() { return own(this, 'buffer').length; }
    get duration() { const b = own(this, 'buffer'); return b.length / b.rate; }
    get sampleRate() { return own(this, 'buffer').rate; }
    get numberOfChannels() { return own(this, 'buffer').chans.length; }
    getChannelData(channelIndex) {
      const b = own(this, 'buffer');
      need(1, arguments.length, 'getChannelData', 'AudioBuffer');
      const i = ulong(channelIndex);
      if (i >= b.chans.length) throw ex('IndexSizeError', `Failed to execute 'getChannelData' on 'AudioBuffer': channel index (${i}) exceeds number of channels (${b.chans.length})`);
      return b.chans[i];
    }
    copyFromChannel(destination, channelNumber, bufferOffset = 0) {
      const b = own(this, 'buffer');
      need(2, arguments.length, 'copyFromChannel', 'AudioBuffer');
      const w = "Failed to execute 'copyFromChannel' on 'AudioBuffer': ";
      if (!isF32(destination)) throw new TE(`${w}parameter 1 is not of type 'Float32Array'.`);
      notShared(destination, w);
      const c = ulong(channelNumber), off = ulong(bufferOffset);
      if (c >= b.chans.length) throw ex('IndexSizeError', `${w}The channelNumber provided (${c}) is outside the range [0, ${b.chans.length - 1}].`);
      if (off >= b.length) return;
      const n = MathMin(taLen(destination), b.length - off);
      apply(f32Set, destination, [apply(f32Sub, b.chans[c], [off, off + n])]);
    }
    copyToChannel(source, channelNumber, bufferOffset = 0) {
      const b = own(this, 'buffer');
      need(2, arguments.length, 'copyToChannel', 'AudioBuffer');
      const w = "Failed to execute 'copyToChannel' on 'AudioBuffer': ";
      if (!isF32(source)) throw new TE(`${w}parameter 1 is not of type 'Float32Array'.`);
      notShared(source, w);
      const c = ulong(channelNumber), off = ulong(bufferOffset);
      if (c >= b.chans.length) throw ex('IndexSizeError', `${w}The channelNumber provided (${c}) is outside the range [0, ${b.chans.length - 1}].`);
      if (off >= b.length) return;
      const n = MathMin(taLen(source), b.length - off);
      apply(f32Set, b.chans[c], [apply(f32Sub, source, [0, n]), off]);
    }
  }
  function makeBuffer(self, ch, length, rate, w) {
    if (ch === 0 || ch > MAX_CHANNELS) throw ex('NotSupportedError', `${w}The number of channels provided (${ch}) is outside the range [1, ${MAX_CHANNELS}].`);
    if (length === 0) throw ex('NotSupportedError', `${w}The number of frames provided (0) is less than or equal to the minimum bound (0).`);
    if (!(rate >= MIN_RATE && rate <= MAX_RATE)) throw ex('NotSupportedError', `${w}The sample rate provided (${rate}) is outside the range [${MIN_RATE}, ${MAX_RATE}].`);
    if (ch * length > (1 << 28)) throw new RE(`${w}Array buffer allocation failed`);
    const chans = bare();
    for (let i = 0; i < ch; i++) chans[i] = new F32(length);
    return bind(self, { kind: 'buffer', chans, length, rate: MathFround(rate), key: 0 });
  }
  function bufferFrom(rate, list) {
    const b = create(AudioBuffer.prototype);
    const chans = bare();
    // Los canales ya son `Float32Array` nuevos (de `decodeAudioData` o del calculo sin conexion).
    for (let i = 0; i < list.length; i++) chans[i] = isF32(list[i]) ? list[i] : new F32(list[i]);
    return bind(b, { kind: 'buffer', chans, length: chans.length ? taLen(chans[0]) : 0, rate: MathFround(rate), key: 0 });
  }

  class PeriodicWave {
    constructor(context, options = undefined) {
      needC(1, arguments.length, 'PeriodicWave');
      ctxOf(context, 'PeriodicWave');
      const w = "Failed to construct 'PeriodicWave': ";
      const o = dict(options, w);
      const real = o.real === undefined ? null : floatList(o.real, w), imag = o.imag === undefined ? null : floatList(o.imag, w);
      makeWave(this, real, imag, !o.disableNormalization, w);
    }
  }
  function makeWave(self, real, imag, normalize, w) {
    if (real && imag && taLen(real) !== taLen(imag)) throw ex('IndexSizeError', `${w}real and imag arrays must have the same length: ${taLen(real)} versus ${taLen(imag)}`);
    let r = real, i = imag;
    if (!r && !i) { r = new F32(2); i = new F32(2); i[1] = 1; }
    else if (!r) r = new F32(taLen(i));
    else if (!i) i = new F32(taLen(r));
    if (taLen(r) < 2) throw ex('IndexSizeError', `${w}The length of the real array provided (${taLen(r)}) is less than the minimum bound (2).`);
    return bind(self, { kind: 'wave', real: r, imag: i, normalize });
  }

  // ---- contextos ----
  const STATES = ['suspended', 'running', 'closed'];
  class BaseAudioContext extends ET {
    constructor(t = void 0) { illegal(t); super(); }
    get destination() { return own(this, 'ctx').dest; }
    get sampleRate() { return own(this, 'ctx').rate; }
    get currentTime() { const C = own(this, 'ctx'); return C.closedAt !== undefined ? C.closedAt : N.time(C.id); }
    get listener() { return own(this, 'ctx').listener; }
    get state() { return own(this, 'ctx').state; }
    get renderQuantumSize() { own(this, 'ctx'); return QUANTUM; }
    get audioWorklet() { return own(this, 'ctx').worklet; }
    createAnalyser() { own(this, 'ctx'); return new AnalyserNode(this); }
    createBiquadFilter() { own(this, 'ctx'); return new BiquadFilterNode(this); }
    createBuffer(numberOfChannels, numberOfFrames, sampleRate) {
      own(this, 'ctx');
      need(3, arguments.length, 'createBuffer', 'BaseAudioContext');
      const w = "Failed to execute 'createBuffer' on 'BaseAudioContext': ";
      return makeBuffer(create(AudioBuffer.prototype), ulong(numberOfChannels), ulong(numberOfFrames), float(sampleRate, w), w);
    }
    createBufferSource() { own(this, 'ctx'); return new AudioBufferSourceNode(this); }
    createChannelMerger(numberOfInputs = 6) {
      own(this, 'ctx');
      try { return new ChannelMergerNode(this, { __proto__: null, numberOfInputs }); } catch (e) { throw rewrite(e, 'createChannelMerger'); }
    }
    createChannelSplitter(numberOfOutputs = 6) {
      own(this, 'ctx');
      try { return new ChannelSplitterNode(this, { __proto__: null, numberOfOutputs }); } catch (e) { throw rewrite(e, 'createChannelSplitter'); }
    }
    createConstantSource() { own(this, 'ctx'); return new ConstantSourceNode(this); }
    createConvolver() { own(this, 'ctx'); return new ConvolverNode(this); }
    createDelay(maxDelayTime = 1) {
      own(this, 'ctx');
      try { return new DelayNode(this, { __proto__: null, maxDelayTime }); } catch (e) { throw rewrite(e, 'createDelay'); }
    }
    createDynamicsCompressor() { own(this, 'ctx'); return new DynamicsCompressorNode(this); }
    createGain() { own(this, 'ctx'); return new GainNode(this); }
    createIIRFilter(feedforward, feedback) {
      own(this, 'ctx');
      need(2, arguments.length, 'createIIRFilter', 'BaseAudioContext');
      try { return new IIRFilterNode(this, { __proto__: null, feedforward, feedback }); } catch (e) { throw rewrite(e, 'createIIRFilter'); }
    }
    createOscillator() { own(this, 'ctx'); return new OscillatorNode(this); }
    createPanner() { own(this, 'ctx'); return new PannerNode(this); }
    createPeriodicWave(real, imag, constraints = undefined) {
      own(this, 'ctx');
      need(2, arguments.length, 'createPeriodicWave', 'BaseAudioContext');
      const w = "Failed to execute 'createPeriodicWave' on 'BaseAudioContext': ";
      const c = dict(constraints, w);
      return makeWave(create(PeriodicWave.prototype), floatList(real, w), floatList(imag, w), !c.disableNormalization, w);
    }
    createScriptProcessor(bufferSize = 0, numberOfInputChannels = 2, numberOfOutputChannels = 2) {
      const C = own(this, 'ctx');
      const w = "Failed to execute 'createScriptProcessor' on 'BaseAudioContext': ";
      let size = ulong(bufferSize);
      const ins = ulong(numberOfInputChannels), outs = ulong(numberOfOutputChannels);
      // Los de Chrome: 2048 en tiempo real y 256 sin conexion.
      if (size === 0) size = C.offline ? 256 : 2048;
      if (size < 256 || size > 16384 || (size & (size - 1)) !== 0) throw ex('IndexSizeError', `${w}buffer size (${size}) must be 0 or a power of two between 256 and 16384.`);
      if (ins === 0 && outs === 0) throw ex('IndexSizeError', `${w}number of input channels and output channels cannot both be zero.`);
      if (ins > MAX_CHANNELS) throw ex('IndexSizeError', `${w}number of input channels (${ins}) exceeds maximum (${MAX_CHANNELS}).`);
      if (outs > MAX_CHANNELS) throw ex('IndexSizeError', `${w}number of output channels (${outs}) exceeds maximum (${MAX_CHANNELS}).`);
      const s = new ScriptProcessorNode(KEY);
      const n = node(s, C, KINDS.script, 'ScriptProcessorNode', { __proto__: null }, [ins, 2, 0, (n2, what, v, w2) => {
        if (what === 'count' && v !== n2.cc) throw ex('NotSupportedError', `${w2}channelCount cannot be changed from ${n2.cc} to ${v}`);
        if (what === 'mode' && v !== 2) throw ex('NotSupportedError', `${w2}channelCountMode cannot be changed from 'explicit' to '${MODES[v]}'`);
      }], size, ins, outs);
      n.size = size;
      n.noOutput = outs === 0;
      if (C.scripts === undefined) {
        C.scripts = new MapC();
        if (!C.offline) N.hook(C.id, () => scriptStep(C));
      }
      // Los mismos dos `AudioBuffer` en todos sus eventos, como Chrome.
      mset(C.scripts, n.id, { __proto__: null, node: s, size, ins, outs, input: null, output: null, zero: null });
      return s;
    }
    createStereoPanner() { own(this, 'ctx'); return new StereoPannerNode(this); }
    createWaveShaper() { own(this, 'ctx'); return new WaveShaperNode(this); }
    decodeAudioData(audioData, successCallback = undefined, errorCallback = undefined) {
      let C;
      try {
        C = own(this, 'ctx');
        need(1, arguments.length, 'decodeAudioData', 'BaseAudioContext');
      } catch (e) { return rejected(e); }
      const ok = typeof successCallback === 'function' ? successCallback : null, bad = typeof errorCallback === 'function' ? errorCallback : null;
      if (!(audioData instanceof ABC) || isView(audioData)) return rejected(new TE("Failed to execute 'decodeAudioData' on 'BaseAudioContext': parameter 1 is not of type 'ArrayBuffer'."));
      if (abDetachedG && apply(abDetachedG, audioData, [])) {
        const e = ex('DataCloneError', "Failed to execute 'decodeAudioData' on 'BaseAudioContext': Cannot decode detached ArrayBuffer");
        if (bad) later(() => apply(bad, undefined, [e]));
        return rejected(e);
      }
      // Como Chrome: el ArrayBuffer pasa a la decodificacion y la pagina se queda sin el.
      let bytes = audioData;
      if (clone) { try { bytes = clone(audioData, { transfer: [audioData] }); } catch (e) { bytes = audioData; } }
      return new PromiseC((resolve, reject) => {
        const fail = () => {
          const e = ex('EncodingError', 'Unable to decode audio data');
          if (bad) apply(bad, undefined, [e]);
          reject(e);
        };
        // Por pasos, cada uno en su tarea: un archivo grande no bloquea la pagina.
        const start = () => {
          const r = N.decode(bytes, C.rate);
          if (r === -1) { later(start, 10); return; }
          if (r === null) { fail(); return; }
          // Audio comprimido: se decodifica (y remuestrea) por pasos y sus canales pasan tal cual.
          if (r.length === 1) {
            const more = () => {
              const m = N.decodemore(r[0], bytes, C.rate);
              if (m === null) { fail(); return; }
              if (m === false) { later(more); return; }
              take(m);
            };
            more();
            return;
          }
          ready(r);
        };
        const deliver = (buf) => {
          if (ok) apply(ok, undefined, [buf]);
          resolve(buf);
        };
        const take = (m) => {
          const id = m[0], chans = bare();
          try {
            for (let i = 0; i < m[3]; i++) {
              const ab = N.decodetake(id);
              if (ab === null) { fail(); return; }
              chans[i] = new F32(ab);
            }
          } catch (e) {
            // Sin memoria para el resultado: como un archivo que no se puede decodificar.
            N.decodedrop(id);
            fail();
            return;
          }
          deliver(bufferFrom(m[1], chans));
        };
        const ready = (r) => {
          const id = r[0], chans = bare();
          try {
            for (let i = 0; i < r[3]; i++) chans[i] = new F32(r[2]);
          } catch (e) {
            // Sin memoria para el resultado: como un archivo que no se puede decodificar.
            N.decodedrop(id);
            fail();
            return;
          }
          const step = () => {
            const done = N.decodestep(id, chans);
            if (done === null) { fail(); return; }
            if (!done) { later(step); return; }
            deliver(bufferFrom(r[1], chans));
          };
          step();
        };
        later(start);
      });
    }
  }
  handlers(BaseAudioContext, ['statechange']);
  function rewrite(e, what) {
    if (e && typeof e.message === 'string') {
      const m = e.message.replace(/^Failed to construct '[A-Za-z]+': /, `Failed to execute '${what}' on 'BaseAudioContext': `);
      if (m !== e.message) return e instanceof DOMEx ? ex(e.name, m) : new e.constructor(m);
    }
    return e;
  }
  function baseCtx(self, rate, channels, offline) {
    const id = N.ctx(rate, channels, !offline);
    if (id < 0) throw ex('NotSupportedError', `Failed to construct '${offline ? 'OfflineAudioContext' : 'AudioContext'}': The number of hardware contexts provided (${64}) is greater than or equal to the maximum bound (${64}).`);
    const C = { kind: 'ctx', kinds: { ctx: true }, id, rate: MathFround(rate), state: 'suspended', offline, live: !offline, pub: self, sources: new MapC(), resumes: bare(), timer: false, latency: 0, heard: 0, heardAt: 0 };
    bind(self, C);
    const dest = new AudioDestinationNode(KEY);
    bind(dest, { kind: 'node', kinds: { node: true }, ctx: C, id: 0, ins: 1, outs: 0, cc: channels, mode: 2, interp: 0, maxc: offline ? channels : 2, rule: (n, what, v, w) => {
      if (what === 'count' && (v === 0 || v > n.maxc)) throw ex(offline ? 'InvalidStateError' : 'IndexSizeError', `${w}The channel count provided (${v}) is outside the range [1, ${n.maxc}].`);
      if (offline && what === 'count' && v !== n.cc) throw ex('InvalidStateError', `${w}Cannot change channel count of an OfflineAudioContext's destination`);
    } });
    C.dest = dest;
    const listener = new AudioListener(KEY);
    const lp = bare(), defs = [0, 0, 0, 0, 0, -1, 0, 1, 0];
    for (let i = 0; i < 9; i++) lp[i] = param(C, 1, i, defs[i], -FLT_MAX, FLT_MAX);
    bind(listener, { kind: 'listener', ctx: C, p: lp });
    C.listener = listener;
    C.worklet = bind(create(AudioWorklet.prototype), { kind: 'worklet' });
    return C;
  }
  // Cambia el estado y avisa con `statechange` en otra tarea.
  function setState(C, s) {
    if (C.state === s) return;
    C.state = s;
    later(() => fire(C.pub, 'statechange'));
  }
  function endedEvents(C, ids) {
    for (let i = 0; i < ids.length; i++) {
      const s = mget(C.sources, ids[i]);
      if (s === undefined) continue;
      mdel(C.sources, ids[i]);
      fire(s, 'ended');
    }
  }
  // Un contexto en marcha se calcula a golpe de temporizador mientras le queda algo que hacer.
  function wake(C) {
    if (!C.live || C.state !== 'running' || C.timer) return;
    C.timer = true;
    later(() => { C.timer = false; if (C.state !== 'running') return; endedEvents(C, N.pump(C.id)); wake(C); }, 20);
  }
  function startRunning(C) {
    N.resume(C.id);
    setState(C, 'running');
    const r = C.resumes;
    C.resumes = bare();
    for (let i = 0; i < r.length; i++) r[i]();
    wake(C);
  }

  const HINTS = ['balanced', 'interactive', 'playback'];
  class AudioContext extends BaseAudioContext {
    constructor(contextOptions = undefined) {
      const w = "Failed to construct 'AudioContext': ";
      const o = dict(contextOptions, w);
      if (o.latencyHint !== undefined && typeof o.latencyHint !== 'number') enumOf(o.latencyHint, HINTS, 'AudioContextLatencyCategory', w);
      let rate = DEFAULT_RATE;
      if (o.sampleRate !== undefined) {
        rate = float(o.sampleRate, w);
        if (!(rate >= MIN_RATE && rate <= MAX_RATE)) throw ex('NotSupportedError', `${w}The provided sample rate ${rate} is outside the range [${MIN_RATE}, ${MAX_RATE}]`);
      }
      super(KEY);
      const C = baseCtx(this, rate, 2, false);
      C.sinkId = '';
      // Politica de reproduccion automatica de Chrome: sin activacion del usuario, en pausa.
      if (N.activated()) startRunning(C);
      else N.warn('The AudioContext was not allowed to start. It must be resumed (or created) after a user gesture on the page. https://developer.chrome.com/blog/autoplay/#web_audio');
    }
    get baseLatency() { own(this, 'ctx'); return BASE_LATENCY; }
    get outputLatency() { const C = own(this, 'ctx'); return C.state === 'closed' ? C.latency : N.latency(C.id); }
    get sinkId() { return own(this, 'ctx').sinkId; }
    getOutputTimestamp() {
      const C = own(this, 'ctx');
      if (C.state === 'closed') return { contextTime: 0, performanceTime: 0 };
      const s = N.stamp(C.id);
      // La misma posicion conserva su instante (en pausa, el de cuando se oyo); ninguno retrocede.
      if (s[0] > C.heard) {
        C.heard = s[0];
        C.heardAt = MathMax(C.heardAt, perfNow ? apply(perfNow, perf, []) - s[1] : 0);
      }
      return { contextTime: C.heard, performanceTime: C.heardAt };
    }
    resume() {
      let C;
      try { C = own(this, 'ctx'); } catch (e) { return rejected(e); }
      if (C.state === 'closed') return rejected(ex('InvalidStateError', "Failed to execute 'resume' on 'AudioContext': Cannot resume a closed AudioContext."));
      return new PromiseC(resolve => {
        if (C.state === 'running') { resolve(); return; }
        // Sin activacion, la promesa espera a que el contexto arranque (como Chrome).
        C.resumes[C.resumes.length] = () => resolve();
        if (N.activated()) startRunning(C);
      });
    }
    suspend() {
      let C;
      try { C = own(this, 'ctx'); } catch (e) { return rejected(e); }
      if (C.state === 'closed') return rejected(ex('InvalidStateError', "Failed to execute 'suspend' on 'AudioContext': Cannot suspend a closed AudioContext."));
      if (C.state === 'running') { N.suspend(C.id); setState(C, 'suspended'); }
      return resolved();
    }
    close() {
      let C;
      try { C = own(this, 'ctx'); } catch (e) { return rejected(e); }
      if (C.state === 'closed') return rejected(ex('InvalidStateError', "Failed to execute 'close' on 'AudioContext': Cannot close a closed AudioContext."));
      C.closedAt = N.time(C.id);
      C.latency = N.latency(C.id);
      N.close(C.id);
      setState(C, 'closed');
      C.live = false;
      const r = C.resumes;
      C.resumes = bare();
      for (let i = 0; i < r.length; i++) r[i]();
      return resolved();
    }
    setSinkId(sinkId) {
      let C;
      try { C = own(this, 'ctx'); need(1, arguments.length, 'setSinkId', 'AudioContext'); } catch (e) { return rejected(e); }
      const s = typeof sinkId === 'object' && sinkId !== null ? '' : StringC(sinkId);
      if (s !== '' && s !== 'default') return rejected(ex('NotFoundError', "Failed to execute 'setSinkId' on 'AudioContext': Sink not found"));
      C.sinkId = s;
      return resolved();
    }
    createMediaElementSource(mediaElement) {
      own(this, 'ctx');
      need(1, arguments.length, 'createMediaElementSource', 'AudioContext');
      try { return new MediaElementAudioSourceNode(this, { __proto__: null, mediaElement }); } catch (e) { throw rewrite(e, 'createMediaElementSource'); }
    }
    createMediaStreamSource(mediaStream) {
      own(this, 'ctx');
      return Stream.createSource(this, arguments);
    }
    createMediaStreamDestination() {
      own(this, 'ctx');
      return new Stream.MediaStreamAudioDestinationNode(this);
    }
  }
  handlers(AudioContext, ['error', 'sinkchange']);

  class OfflineAudioContext extends BaseAudioContext {
    constructor(contextOptions, length = undefined, sampleRate = undefined) {
      needC(1, arguments.length, 'OfflineAudioContext');
      const w = "Failed to construct 'OfflineAudioContext': ";
      let ch, len, rate;
      if (arguments.length >= 3) {
        ch = ulong(contextOptions); len = ulong(length); rate = float(sampleRate, w);
      } else {
        if (arguments.length !== 1) throw new TE(`${w}Overload resolution failed.`);
        const o = dict(contextOptions, w);
        if (o.length === undefined) throw new TE(`${w}Failed to read the 'length' property from 'OfflineAudioContextOptions': Required member is undefined.`);
        if (o.sampleRate === undefined) throw new TE(`${w}Failed to read the 'sampleRate' property from 'OfflineAudioContextOptions': Required member is undefined.`);
        ch = o.numberOfChannels === undefined ? 1 : ulong(o.numberOfChannels); len = ulong(o.length); rate = float(o.sampleRate, w);
      }
      if (ch === 0 || ch > MAX_CHANNELS) throw ex('NotSupportedError', `${w}The number of channels provided (${ch}) is outside the range [1, ${MAX_CHANNELS}].`);
      if (len === 0) throw ex('NotSupportedError', `${w}The number of frames provided (0) is less than the minimum bound (1).`);
      if (!(rate >= MIN_RATE && rate <= MAX_RATE)) throw ex('NotSupportedError', `${w}The sampleRate provided (${rate}) is outside the range [${MIN_RATE}, ${MAX_RATE}].`);
      if (ch * len > (1 << 28)) throw ex('NotSupportedError', `${w}OfflineAudioContext(${ch}, ${len}, ${rate}) is too large.`);
      super(KEY);
      const C = baseCtx(this, rate, ch, true);
      C.length = len; C.channels = ch; C.pos = 0; C.suspends = new MapC(); C.started = false;
    }
    get length() { return own(this, 'ctx').length; }
    startRendering() {
      let C;
      try { C = own(this, 'ctx'); } catch (e) { return rejected(e); }
      if (C.started) return rejected(ex('InvalidStateError', "Failed to execute 'startRendering' on 'OfflineAudioContext': cannot call startRendering more than once"));
      C.started = true;
      const buf = makeBuffer(create(AudioBuffer.prototype), C.channels, C.length, C.rate, '');
      C.out = buf;
      return new PromiseC(resolve => {
        C.done = resolve;
        setState(C, 'running');
        later(() => renderStep(C));
      });
    }
    resume() {
      let C;
      try { C = own(this, 'ctx'); } catch (e) { return rejected(e); }
      if (C.state === 'closed') return rejected(ex('InvalidStateError', "Failed to execute 'resume' on 'OfflineAudioContext': cannot resume a closed offline context"));
      if (!C.started) return rejected(ex('InvalidStateError', "Failed to execute 'resume' on 'OfflineAudioContext': cannot resume an offline context that has not started"));
      if (C.state === 'suspended') { setState(C, 'running'); later(() => renderStep(C)); }
      return resolved();
    }
    suspend(suspendTime) {
      let C, t;
      try {
        C = own(this, 'ctx');
        need(1, arguments.length, 'suspend', 'OfflineAudioContext');
        t = dbl(suspendTime, "Failed to execute 'suspend' on 'OfflineAudioContext': ");
      } catch (e) { return rejected(e); }
      const w = "Failed to execute 'suspend' on 'OfflineAudioContext': ";
      if (t < 0) return rejected(ex('InvalidStateError', `${w}negative suspend time (${t}) is not allowed`));
      // Como Chrome: al siguiente limite de cuanto.
      const frame = MathCeil(t * C.rate / QUANTUM) * QUANTUM;
      if (frame >= C.length) return rejected(ex('InvalidStateError', `${w}cannot schedule a suspend at frame ${frame} (${t} seconds) because it is greater than or equal to the total render duration of ${C.length} frames`));
      if (C.started && frame < C.pos) return rejected(ex('InvalidStateError', `${w}cannot schedule a suspend at frame ${frame} (${t} seconds) because the current frame is ${C.pos}`));
      if (mget(C.suspends, frame) !== undefined) return rejected(ex('InvalidStateError', `${w}cannot schedule more than one suspend at frame ${frame} (${t} seconds)`));
      return new PromiseC(resolve => mset(C.suspends, frame, resolve));
    }
  }
  handlers(OfflineAudioContext, ['complete']);
  // Un trozo del calculo sin conexion por tarea, hasta el final o la siguiente pausa.
  function renderStep(C) {
    if (C.state !== 'running') return;
    let stop = C.length;
    const keys = bare();
    apply(mForEach, C.suspends, [(v, k) => { keys[keys.length] = k; }]);
    for (let i = 0; i < keys.length; i++) if (keys[i] >= C.pos && keys[i] < stop) stop = keys[i];
    const pending = mget(C.suspends, C.pos);
    if (pending !== undefined && stop === C.pos) {
      mdel(C.suspends, C.pos);
      // Como Chrome: la promesa primero; `statechange` en otra tarea (ve el estado de entonces).
      setState(C, 'suspended');
      pending();
      return;
    }
    // El trozo lo acota `audio.rs` (`MAX_RENDER_CHUNK` y el presupuesto de la tarea).
    const r = N.render(C.id, stop - C.pos, C.out ? own(C.out, 'buffer').chans : bare(), C.pos);
    // r[0]: tramas calculadas (menos si se acabo el presupuesto de la tarea o se lleno un bloque
    // de `ScriptProcessor`, r[1]); detras, las fuentes que acabaron.
    const ended = bare();
    for (let i = 2; i < r.length; i++) ended[i - 2] = r[i];
    endedEvents(C, ended);
    C.pos += r[0];
    if (r[1]) scriptStep(C, () => renderNext(C)); else renderNext(C);
  }
  function renderNext(C) {
    if (C.pos < C.length) { later(() => renderStep(C)); return; }
    N.close(C.id);
    C.closedAt = C.length / C.rate;
    C.state = 'closed';
    const buf = C.out;
    C.done(buf);
    // Como Chrome: la promesa, `complete` y despues `statechange`.
    later(() => {
      // Creado en Rust, no con el constructor: la pagina no puede cambiar lo que devuelve `super()`.
      const ev = N.trusted('complete');
      setProto(ev, OfflineAudioCompletionEvent.prototype);
      bind(ev, { kind: 'ocevent', buffer: buf });
      N.dispatch(C.pub, ev);
      fire(C.pub, 'statechange');
    });
  }

  // ---- ScriptProcessorNode ----
  // Un `AudioBuffer` de `ch` canales listo para un evento: el de antes, salvo los canales que la
  // pagina haya transferido.
  function scriptBuffer(old, ch, size, rate) {
    if (old === null) return makeBuffer(create(AudioBuffer.prototype), ch, size, rate, '');
    const b = data(old);
    for (let i = 0; i < ch; i++) if (taLen(b.chans[i]) !== size) b.chans[i] = new F32(size);
    b.key = 0;
    return old;
  }
  // Da el evento del bloque lleno mas antiguo y, en la tarea siguiente (tras las microtareas),
  // devuelve lo escrito. Cuando no quedan, `then`.
  function scriptStep(C, then) {
    const b = C.state === 'closed' ? undefined : N.block(C.id);
    if (b === undefined) { if (then) then(); return; }
    const s = mget(C.scripts, b[0]);
    if (s.ins) {
      s.input = scriptBuffer(s.input, s.ins, s.size, C.rate);
      const chans = data(s.input).chans;
      for (let i = 0; i < s.ins; i++) apply(f32Set, chans[i], [new F32(b[3 + i])]);
    }
    if (s.outs) {
      s.output = scriptBuffer(s.output, s.outs, s.size, C.rate);
      const chans = data(s.output).chans;
      if (s.zero === null) s.zero = new F32(s.size);
      for (let i = 0; i < s.outs; i++) apply(f32Set, chans[i], [s.zero]);
    }
    // Creado en Rust, como `complete`: con el constructor la pagina podria cambiar el evento.
    const ev = N.trusted('audioprocess');
    setProto(ev, AudioProcessingEvent.prototype);
    bind(ev, { kind: 'apevent', t: b[1], i: s.input, o: s.output });
    N.dispatch(s.node, ev);
    later(() => {
      const out = bare();
      if (s.outs) {
        const chans = data(s.output).chans;
        for (let i = 0; i < s.outs; i++) out[i] = chans[i];
      }
      N.answer(C.id, b[0], out);
      scriptStep(C, then);
    });
  }

  // ---- eventos ----
  class OfflineAudioCompletionEvent extends EventC {
    constructor(type, eventInitDict) {
      needC(2, arguments.length, 'OfflineAudioCompletionEvent');
      const o = dict(eventInitDict, "Failed to construct 'OfflineAudioCompletionEvent': ");
      const b = data(o.renderedBuffer);
      if (!b || b.kind !== 'buffer') throw new TE("Failed to construct 'OfflineAudioCompletionEvent': Failed to read the 'renderedBuffer' property from 'OfflineAudioCompletionEventInit': Required member is undefined.");
      super(type, o);
      bind(this, { kind: 'ocevent', buffer: o.renderedBuffer });
    }
    get renderedBuffer() { return own(this, 'ocevent').buffer; }
  }
  class AudioProcessingEvent extends EventC {
    constructor(type, eventInitDict) {
      needC(2, arguments.length, 'AudioProcessingEvent');
      const o = dict(eventInitDict, "Failed to construct 'AudioProcessingEvent': ");
      super(type, o);
      bind(this, { kind: 'apevent', t: dbl(o.playbackTime === undefined ? 0 : o.playbackTime, ''), i: o.inputBuffer, o: o.outputBuffer });
    }
    get playbackTime() { return own(this, 'apevent').t; }
    get inputBuffer() { return own(this, 'apevent').i; }
    get outputBuffer() { return own(this, 'apevent').o; }
  }

  const Stream = streams(N, P, { __proto__: null, AudioNode, KEY, node, ctxOf, own, ex, dict, needC, need, bare, STD, later, DEFAULT_RATE, GAIN: KINDS.gain });

  // Los `readonly` de Chrome que son objetos y la forma de sus clases.
  const classes = [
    [AudioParam, 'AudioParam'], [AudioNode, 'AudioNode'], [AudioScheduledSourceNode, 'AudioScheduledSourceNode'],
    [GainNode, 'GainNode'], [ConstantSourceNode, 'ConstantSourceNode'], [OscillatorNode, 'OscillatorNode'],
    [AudioBufferSourceNode, 'AudioBufferSourceNode'], [AnalyserNode, 'AnalyserNode'], [DelayNode, 'DelayNode'],
    [StereoPannerNode, 'StereoPannerNode'], [BiquadFilterNode, 'BiquadFilterNode'], [IIRFilterNode, 'IIRFilterNode'],
    [WaveShaperNode, 'WaveShaperNode'], [ChannelSplitterNode, 'ChannelSplitterNode'], [ChannelMergerNode, 'ChannelMergerNode'],
    [DynamicsCompressorNode, 'DynamicsCompressorNode'], [PannerNode, 'PannerNode'], [ConvolverNode, 'ConvolverNode'],
    [MediaElementAudioSourceNode, 'MediaElementAudioSourceNode'], [Stream.MediaStreamAudioSourceNode, 'MediaStreamAudioSourceNode'],
    [Stream.MediaStreamAudioDestinationNode, 'MediaStreamAudioDestinationNode'], [ScriptProcessorNode, 'ScriptProcessorNode'],
    [AudioWorkletNode, 'AudioWorkletNode'], [AudioParamMap, 'AudioParamMap'], [AudioWorklet, 'AudioWorklet'],
    [AudioDestinationNode, 'AudioDestinationNode'], [AudioListener, 'AudioListener'], [AudioBuffer, 'AudioBuffer'],
    [PeriodicWave, 'PeriodicWave'], [BaseAudioContext, 'BaseAudioContext'], [AudioContext, 'AudioContext'],
    [OfflineAudioContext, 'OfflineAudioContext'], [OfflineAudioCompletionEvent, 'OfflineAudioCompletionEvent'],
    [AudioProcessingEvent, 'AudioProcessingEvent'],
  ];
  for (let i = 0; i < classes.length; i++) finish(classes[i][0], classes[i][1]);
  return Stream.play;
})
