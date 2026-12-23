// Web Animations: `Element.animate()`, `Animation`, `KeyframeEffect`, `DocumentTimeline` y
// `getAnimations()`. El reloj y los estados se llevan aqui; el motor solo muestrea los fotogramas
// clave con el tiempo local que se le da en cada cambio (`RsmAnimHost.set`).
// No soportado: composicion distinta de `replace`, `iterationStart` en el pintado, linea de tiempo
// distinta de la del documento y animaciones de CSS en `getAnimations()`.
(() => {
  'use strict';
  const g = globalThis, H = g.RsmAnimHost;
  delete g.RsmAnimHost;
  const hostSet = H.set, hostFrame = H.frameTime, hostTask = H.task, apply = Reflect.apply, TE = TypeError, P = Promise, DE = g.DOMException;
  // Los globales de la ventana aun no existen al cargar esto: se toman al usarlos por primera vez.
  const W = {};
  const win = k => W[k] || (W[k] = g[k]);
  const perfNow = g.Performance.prototype.now;
  // Tiempo de la linea de tiempo del documento. Como en los navegadores, no cambia dentro de una
  // tarea ni entre tareas seguidas: avanza con cada fotograma de animacion y, si no hay ninguno, en
  // la primera tarea que llega cuando ya paso lo que dura uno. Las comparaciones exactas de tiempos
  // (`timelineTime` de un evento contra `document.timeline.currentTime`) cuentan con ello.
  const FRAME_MS = 1000 / 60;
  let held = null, heldTask = 0;
  const now = () => {
    const f = apply(hostFrame, H, []), task = apply(hostTask, H, []);
    if (f !== null) { held = f; heldTask = task; return f; }
    if (held === null || task !== heldTask) {
      const t = apply(perfNow, win('performance'), []);
      if (held === null || t - held >= FRAME_MS) held = t;
      heldTask = task;
    }
    return held;
  };
  const sT = (f, ms) => apply(win('setTimeout'), g, [f, ms]), cT = id => apply(win('clearTimeout'), g, [id]), qM = f => apply(win('queueMicrotask'), g, [f]);
  const def = (o, k, v) => Object.defineProperty(o, k, { __proto__: null, value: v, writable: true, configurable: true, enumerable: typeof k === 'number' });
  const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
  // Elemento suelto donde componer un `style` antes de escribirlo.
  const createElementNS = g.Document.prototype.createElementNS;
  const scratch = () => apply(createElementNS, win('document'), ['http://www.w3.org/1999/xhtml', 'div']);
  const quiet = p => { p.then(undefined, () => {}); return p; };
  const deferred = () => { let res, rej; const p = new P((a, b) => { res = a; rej = b; }); return { p, res, rej, done: false }; };
  const MAX_LIVE = 10000;

  // ---- curvas, para `getComputedTiming().progress` ----
  const bezier = (x1, y1, x2, y2) => t => {
    if (t <= 0 || t >= 1) return t;
    const b = (a, c, s) => { const u = 1 - s; return 3 * u * u * s * a + 3 * u * s * s * c + s * s * s; };
    let lo = 0, hi = 1;
    for (let i = 0; i < 24; i++) { const m = (lo + hi) / 2; if (b(x1, x2, m) < t) lo = m; else hi = m; }
    return b(y1, y2, (lo + hi) / 2);
  };
  const NAMED = { linear: t => t, ease: bezier(0.25, 0.1, 0.25, 1), 'ease-in': bezier(0.42, 0, 1, 1), 'ease-out': bezier(0, 0, 0.58, 1), 'ease-in-out': bezier(0.42, 0, 0.58, 1) };
  const curve = e => {
    const s = String(e).trim().toLowerCase();
    if (NAMED[s]) return NAMED[s];
    let m = /^cubic-bezier\(([^,]+),([^,]+),([^,]+),([^)]+)\)$/.exec(s.replace(/\s+/g, ''));
    if (m) return bezier(+m[1], +m[2], +m[3], +m[4]);
    m = /^steps\((\d+)(?:,(jump-start|start|jump-end|end|jump-none|jump-both))?\)$/.exec(s.replace(/\s+/g, ''));
    if (m) {
      const n = Math.max(1, +m[1]), pos = m[2] || 'end';
      const [off, jumps] = pos === 'start' || pos === 'jump-start' ? [1, n] : pos === 'jump-none' ? [0, Math.max(1, n - 1)] : pos === 'jump-both' ? [1, n + 1] : [0, n];
      return t => Math.min(1, Math.max(0, ((t >= 1 ? n : Math.floor(Math.max(0, t) * n)) + off) / jumps));
    }
    return NAMED.linear;
  };

  // ---- fotogramas clave ----
  const SKIP = new Set(['offset', 'easing', 'composite']);
  const cssName = k => k === 'cssFloat' ? 'float' : k === 'cssOffset' ? 'offset' : k.startsWith('--') ? k : k.replace(/[A-Z]/g, c => '-' + c.toLowerCase());
  const jsName = k => k === 'float' ? 'cssFloat' : k === 'offset' ? 'cssOffset' : k.startsWith('--') ? k : k.replace(/-([a-z])/g, (_, c) => c.toUpperCase());
  const offsetOf = v => {
    if (v === null || v === undefined) return null;
    const n = Number(v);
    if (!(n >= 0 && n <= 1)) throw new TE('Offsets must be null or in the range [0,1].');
    return n;
  };
  const parseFrames = kf => {
    if (kf === null || kf === undefined) return [];
    if (typeof kf !== 'object' && typeof kf !== 'function') throw new TE('Keyframes must be an object or null.');
    let out = [];
    if (typeof kf[Symbol.iterator] === 'function') {
      for (const f of kf) {
        if (f === null || f === undefined) { out.push({ offset: null, easing: 'linear', composite: 'auto', props: new Map() }); continue; }
        if (typeof f !== 'object') throw new TE('Keyframes must be objects.');
        const props = new Map();
        for (const k of Object.keys(f)) if (!SKIP.has(k) && f[k] !== undefined) props.set(cssName(k), String(f[k]));
        out.push({ offset: offsetOf(f.offset), easing: f.easing === undefined ? 'linear' : String(f.easing), composite: f.composite === undefined ? 'auto' : String(f.composite), props });
      }
    } else {
      const map = new Map();
      for (const k of Object.keys(kf)) {
        if (SKIP.has(k)) continue;
        const v = kf[k];
        const list = Array.isArray(v) ? v.map(String) : [String(v)];
        list.forEach((x, i) => {
          const at = list.length === 1 ? 1 : i / (list.length - 1);
          let f = map.get(at);
          if (!f) map.set(at, f = { offset: null, easing: 'linear', composite: 'auto', props: new Map(), at });
          f.props.set(cssName(k), x);
        });
      }
      out = [...map.values()].sort((a, b) => a.at - b.at);
      const offs = kf.offset, eas = kf.easing;
      if (Array.isArray(offs)) offs.forEach((o, i) => { if (out[i]) out[i].offset = offsetOf(o); });
      else if (offs !== undefined && out[0]) out[0].offset = offsetOf(offs);
      if (Array.isArray(eas)) { if (eas.length) out.forEach((f, i) => { f.easing = String(eas[i % eas.length]); }); }
      else if (eas !== undefined) out.forEach(f => { f.easing = String(eas); });
      // Sin posicion explicita, las de cada propiedad se reparten por su cuenta.
      if (offs === undefined) out.forEach(f => { f.computed = f.at; });
    }
    let last = -Infinity;
    for (const f of out) if (f.offset !== null) { if (f.offset < last) throw new TE('Offsets must be monotonically non-decreasing.'); last = f.offset; }
    // Posiciones calculadas: extremos en 0 y 1 y el resto repartido entre las conocidas.
    const c = out.map(f => f.computed !== undefined ? f.computed : f.offset);
    if (c.length > 1 && c[0] === null) c[0] = 0;
    if (c.length && c[c.length - 1] === null) c[c.length - 1] = 1;
    for (let i = 1; i < c.length; i++) {
      if (c[i] !== null) continue;
      let j = i;
      while (c[j] === null) j++;
      for (let k = i; k < j; k++) c[k] = c[i - 1] + (c[j] - c[i - 1]) * (k - i + 1) / (j - i + 1);
      i = j;
    }
    out.forEach((f, i) => { f.computed = c[i]; });
    return out;
  };

  // ---- tiempos ----
  const DIRS = ['normal', 'reverse', 'alternate', 'alternate-reverse'], FILLS = ['none', 'forwards', 'backwards', 'both', 'auto'];
  const timing = (o, base) => {
    const t = base ? { ...base } : { delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' };
    if (o === undefined || o === null) return t;
    if (typeof o !== 'object') o = { duration: Number(o) };
    for (const k of ['delay', 'endDelay', 'iterationStart', 'iterations']) if (o[k] !== undefined) t[k] = Number(o[k]);
    if (o.duration !== undefined) t.duration = o.duration === 'auto' ? 'auto' : Number(o.duration);
    if (o.fill !== undefined) t.fill = String(o.fill);
    if (o.direction !== undefined) t.direction = String(o.direction);
    if (o.easing !== undefined) t.easing = String(o.easing);
    if (t.duration !== 'auto' && !(t.duration >= 0)) throw new TE('duration must be non-negative or auto.');
    if (!(t.iterations >= 0)) throw new TE('iterations must be non-negative.');
    if (!(t.iterationStart >= 0) || !Number.isFinite(t.iterationStart)) throw new TE('iterationStart must be non-negative.');
    if (!Number.isFinite(t.delay) || !Number.isFinite(t.endDelay)) throw new TE('delay must be finite.');
    if (!DIRS.includes(t.direction)) throw new TE(`The provided value '${t.direction}' is not a valid enum value of type PlaybackDirection.`);
    if (!FILLS.includes(t.fill)) throw new TE(`The provided value '${t.fill}' is not a valid enum value of type FillMode.`);
    return t;
  };
  const dur = t => t.duration === 'auto' ? 0 : t.duration;
  const fill = t => t.fill === 'auto' ? 'none' : t.fill;
  const activeDuration = t => { const d = dur(t); return d === 0 || t.iterations === 0 ? 0 : d * t.iterations; };
  const endTime = t => Math.max(t.delay + activeDuration(t) + t.endDelay, 0);

  // ---- KeyframeEffect ----
  const E = new WeakMap();
  Object.defineProperty(E, 'get', { __proto__: null, value: E.get });
  Object.defineProperty(E, 'set', { __proto__: null, value: E.set });
  const ef = o => { const s = E.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  const props = s => { const out = new Set(); for (const f of s.frames) for (const k of f.props.keys()) out.add(k); return out; };
  class AnimationEffect {
    constructor() { throw new TE('Illegal constructor'); }
  }
  const computedTiming = (s, lt) => {
    const t = s.timing, d = dur(t), ad = activeDuration(t), end = endTime(t), fm = fill(t);
    const r = { delay: t.delay, endDelay: t.endDelay, fill: fm, iterationStart: t.iterationStart, iterations: t.iterations, duration: d, direction: t.direction, easing: t.easing, endTime: end, activeDuration: ad, localTime: lt, progress: null, currentIteration: null };
    if (lt === null || lt === undefined) { r.localTime = null; return r; }
    const before = lt < Math.min(t.delay, end), after = lt >= Math.min(t.delay + ad, end);
    let active;
    if (before) active = fm === 'backwards' || fm === 'both' ? Math.max(Math.min(lt - t.delay, ad), 0) : null;
    else if (after) active = fm === 'forwards' || fm === 'both' ? Math.max(Math.min(lt - t.delay, ad), 0) : null;
    else active = lt - t.delay;
    if (active === null) return r;
    let overall = d === 0 ? (before ? 0 : t.iterations) : active / d;
    overall += t.iterationStart;
    let simple = overall === Infinity ? t.iterationStart % 1 : overall % 1;
    if (simple === 0 && (after || (!before && active === ad)) && t.iterations !== 0 && overall !== 0) simple = 1;
    let iter = overall === Infinity ? Infinity : Math.floor(overall);
    if (simple === 1 && iter > 0) iter -= 1;
    const odd = iter % 2 === 1;
    const rev = t.direction === 'reverse' || (t.direction === 'alternate' && odd) || (t.direction === 'alternate-reverse' && !odd);
    r.currentIteration = iter;
    r.progress = curve(t.easing)(rev ? 1 - simple : simple);
    return r;
  };
  class KeyframeEffect extends AnimationEffect {
    constructor(target, keyframes, options) {
      const self = Object.create(new.target.prototype);
      if (target instanceof KeyframeEffect && arguments.length === 1) {
        const o = ef(target);
        E.set(self, { target: o.target, frames: o.frames, timing: { ...o.timing }, anim: null });
        return self;
      }
      if (target !== null && !(target instanceof g.Element)) throw new TE("Failed to construct 'KeyframeEffect': parameter 1 is not of type 'Element'.");
      E.set(self, { target, frames: parseFrames(keyframes), timing: timing(options), anim: null });
      return self;
    }
    get target() { return ef(this).target; }
    set target(v) { const s = ef(this); if (v !== null && !(v instanceof g.Element)) throw new TE("Failed to set the 'target' property: The provided value is not of type 'Element'."); if (s.anim) sync(s.anim, true); s.target = v; if (s.anim) sync(s.anim); }
    get pseudoElement() { ef(this); return null; }
    get composite() { ef(this); return 'replace'; }
    set composite(v) { ef(this); }
    getKeyframes() {
      return ef(this).frames.map(f => {
        const o = { offset: f.offset, computedOffset: f.computed, easing: f.easing, composite: f.composite };
        for (const [k, v] of f.props) o[jsName(k)] = v;
        return o;
      });
    }
    setKeyframes(kf) { const s = ef(this); s.frames = parseFrames(kf); if (s.anim) sync(s.anim); }
    getTiming() { const t = ef(this).timing; return { ...t }; }
    getComputedTiming() { const s = ef(this); return computedTiming(s, s.anim ? currentTime(st(s.anim)) : null); }
    updateTiming(o) { const s = ef(this); s.timing = timing(o, s.timing); if (s.anim) { const a = st(s.anim); update(a, false); sync(s.anim); } }
  }
  tag(AnimationEffect, 'AnimationEffect');
  tag(KeyframeEffect, 'KeyframeEffect');

  // ---- lineas de tiempo ----
  class AnimationTimeline {
    constructor() { throw new TE('Illegal constructor'); }
    get currentTime() { return now(); }
  }
  class DocumentTimeline extends AnimationTimeline {
    constructor(options) {
      const self = Object.create(new.target.prototype);
      def(self, '__origin', options && options.originTime !== undefined ? Number(options.originTime) : 0);
      return self;
    }
    get currentTime() { return now() - (this.__origin || 0); }
  }
  tag(AnimationTimeline, 'AnimationTimeline');
  tag(DocumentTimeline, 'DocumentTimeline');
  const timeline = Object.create(DocumentTimeline.prototype);
  def(timeline, '__origin', 0);

  // ---- Animation ----
  // `live` tiene todas las animaciones, tambien las de las sombras cerradas: ni ella ni los estados
  // se recorren o se leen con nada que la pagina pueda cambiar. Sus metodos son propiedades propias
  // con los originales, y las listas, sin prototipo y con bucles por indice.
  const own = (c, names) => { for (let i = 0; i < names.length; i++) Object.defineProperty(c, names[i], { __proto__: null, value: c[names[i]] }); return c; };
  const bare = () => Object.setPrototypeOf([], null);
  const A = own(new WeakMap(), ['get', 'set']);
  const live = own(new Set(), ['has', 'add', 'delete', 'forEach']);
  Object.defineProperty(live, 'size', { __proto__: null, get: Object.getOwnPropertyDescriptor(Set.prototype, 'size').get.bind(live) });
  const all = () => { const out = bare(); live.forEach(o => { out[out.length] = o; }); return out; };
  let seq = 0;
  const st = o => { const s = A.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  const effEnd = s => s.effect ? endTime(E.get(s.effect).timing) : 0;
  // Tiempo de inicio que da el tiempo actual `v` ahora. Mientras el reloj no avance se devuelve
  // `v` tal cual: restar y volver a sumar el reloj perdia el ultimo bit y una lectura exacta justo
  // despues de fijarlo fallaba segun el valor del reloj.
  const startFor = (s, v) => {
    const t = now();
    s.start = t - v / s.rate;
    s.exact = { at: t, start: s.start, rate: s.rate, v };
  };
  const runTime = s => {
    const x = s.exact, t = now();
    if (x && x.at === t && x.start === s.start && x.rate === s.rate) return x.v;
    return (t - s.start) * s.rate;
  };
  const currentTime = s => (s.hold !== null ? s.hold : s.start === null ? null : runTime(s));
  const playState = s => {
    const ct = currentTime(s);
    if (ct === null) return 'idle';
    if (s.paused) return 'paused';
    if ((s.rate > 0 && ct >= effEnd(s)) || (s.rate < 0 && ct <= 0)) return 'finished';
    return 'running';
  };
  // Los eventos esperan al paso "actualizar animaciones y enviar eventos" del siguiente
  // fotograma, que corre antes que los `requestAnimationFrame` (antes iban en un temporizador y,
  // segun quien llegara antes, salian antes o despues del fotograma).
  let pending = bare();
  const raf = f => apply(win('requestAnimationFrame'), g, [f]);
  const noop = () => {};
  apply(H.onFrame, H, [() => {
    const due = pending;
    pending = bare();
    for (let i = 0; i < due.length; i += 2) apply(dispatch, due[i], [due[i + 1]]);
  }]);
  const fire = (s, type) => {
    const ev = new AnimationPlaybackEvent(type, { currentTime: currentTime(s), timelineTime: now() });
    pending[pending.length] = s.self;
    pending[pending.length] = ev;
    if (pending.length === 2) raf(noop);
  };
  // Los que ya acabaron y rellenan, si otro posterior del mismo elemento tapa todas sus propiedades.
  const replaced = s => {
    const e = s.effect && E.get(s.effect);
    if (!e || !e.target) return;
    const mine = props(e);
    const others = all();
    for (let i = 0; i < others.length; i++) {
      const o = others[i], x = A.get(o);
      if (x === s || x.n > s.n || x.replace !== 'active' || playState(x) !== 'finished') continue;
      const xe = x.effect && E.get(x.effect);
      if (!xe || xe.target !== e.target) continue;
      if ([...props(xe)].every(p => mine.has(p))) {
        x.replace = 'removed';
        live.delete(o);
        sync(o, true);
        fire(x, 'remove');
      }
    }
  };
  // "Update the finished state": fija el tiempo al llegar al final y avisa una sola vez.
  const update = (s, seek) => {
    cT(s.timer);
    s.timer = 0;
    if (s.start !== null && !s.paused) {
      const ct = s.hold !== null && seek ? s.hold : s.start === null ? s.hold : runTime(s), end = effEnd(s);
      if (s.rate > 0 && ct >= end) s.hold = seek ? ct : end;
      else if (s.rate < 0 && ct <= 0) s.hold = seek ? ct : 0;
      else if (s.rate !== 0) { if (seek && s.hold !== null) startFor(s, s.hold); s.hold = null; }
    }
    const state = playState(s);
    if (state === 'finished') {
      if (!s.notified) {
        s.notified = true;
        qM(() => {
          if (playState(s) !== 'finished' || s.finished.done) return;
          s.finished.done = true;
          s.finished.res(s.self);
          fire(s, 'finish');
        });
        const e = s.effect && E.get(s.effect);
        const fm = e ? fill(e.timing) : 'none';
        if (fm === 'none' || fm === 'backwards') live.delete(s.self);
        else replaced(s);
      }
    } else {
      if (s.notified && s.finished.done) s.finished = deferred();
      s.notified = false;
      if (state === 'running' && s.rate !== 0) {
        const ct = currentTime(s), left = s.rate > 0 ? (effEnd(s) - ct) / s.rate : ct / -s.rate;
        if (Number.isFinite(left)) s.timer = sT(() => { s.timer = 0; update(s, false); sync(s.self); }, Math.max(0, left) + 1);
      }
    }
  };
  // Lo que el motor tiene que pintar.
  const sync = (o, remove) => {
    const s = A.get(o), e = s.effect && E.get(s.effect);
    if (!e || !e.target) return;
    const ct = currentTime(s);
    if (remove || ct === null || s.replace === 'removed') { hostSet(e.target, s.id, null); return; }
    const t = e.timing;
    const frames = e.frames.filter(f => f.props.size).map(f => [f.computed, f.easing === 'linear' ? null : f.easing, [...f.props].map(([k, v]) => `${k}:${v}`).join(';')]);
    hostSet(e.target, s.id, { k: frames, d: dur(t) / 1000, de: t.delay / 1000, it: t.iterations, dir: t.direction, fill: fill(t), e: t.easing, t: ct / 1000, r: s.rate, p: s.paused || s.hold !== null || s.start === null });
  };
  const track = o => {
    if (live.has(o)) return;
    if (live.size >= MAX_LIVE) {
      const old = all();
      for (let i = 0; i < old.length && live.size >= MAX_LIVE; i++) if (playState(A.get(old[i])) === 'finished') { live.delete(old[i]); sync(old[i], true); }
    }
    if (live.size < MAX_LIVE) live.add(o);
  };
  const setCurrent = (s, v) => {
    if (s.paused || s.start === null || s.rate === 0) { s.hold = v; if (s.start === null) s.paused = true; }
    else { startFor(s, v); s.hold = null; }
  };
  class Animation extends g.EventTarget {
    constructor(effect, tl) {
      super();
      if (effect !== undefined && effect !== null && !(effect instanceof AnimationEffect)) throw new TE("Failed to construct 'Animation': parameter 1 is not of type 'AnimationEffect'.");
      const s = { self: this, n: ++seq, id: seq, name: '', effect: null, start: null, hold: null, rate: 1, paused: false, notified: false, timer: 0, replace: 'active', finished: deferred(), handlers: {} };
      quiet(s.finished.p);
      A.set(this, s);
      if (effect) { const e = E.get(effect); if (e.anim) A.get(e.anim).effect = null; e.anim = this; s.effect = effect; }
      for (const type of ['finish', 'cancel', 'remove']) this.addEventListener(type, ev => { const h = s.handlers[type]; if (typeof h === 'function') apply(h, this, [ev]); });
      void tl;
    }
    get id() { return st(this).name; }
    set id(v) { st(this).name = String(v); }
    get effect() { return st(this).effect; }
    set effect(v) {
      const s = st(this);
      if (v !== null && !(v instanceof AnimationEffect)) throw new TE("Failed to set the 'effect' property: The provided value is not of type 'AnimationEffect'.");
      sync(this, true);
      if (s.effect) E.get(s.effect).anim = null;
      s.effect = v;
      if (v) { const e = E.get(v); if (e.anim && e.anim !== this) { sync(e.anim, true); A.get(e.anim).effect = null; } e.anim = this; }
      update(s, false);
      sync(this);
    }
    get timeline() { st(this); return timeline; }
    set timeline(v) { st(this); }
    get startTime() { const s = st(this); return s.paused ? null : s.start; }
    set startTime(v) {
      const s = st(this);
      if (v === null) { s.hold = currentTime(s); s.start = null; }
      else { s.start = Number(v); s.hold = null; s.paused = false; track(this); }
      update(s, true);
      sync(this);
    }
    get currentTime() { return currentTime(st(this)); }
    set currentTime(v) {
      const s = st(this);
      if (v === null) { if (currentTime(s) !== null) throw new TE('currentTime may not be changed from resolved to unresolved'); return; }
      setCurrent(s, Number(v));
      track(this);
      update(s, true);
      sync(this);
    }
    get playbackRate() { return st(this).rate; }
    set playbackRate(v) { const s = st(this), ct = currentTime(s); s.rate = Number(v); if (ct !== null) setCurrent(s, ct); update(s, true); sync(this); }
    updatePlaybackRate(v) { this.playbackRate = v; }
    get playState() { return playState(st(this)); }
    get pending() { st(this); return false; }
    get replaceState() { return st(this).replace; }
    get ready() { st(this); return P.resolve(this); }
    get finished() { return st(this).finished.p; }
    get onfinish() { return st(this).handlers.finish ?? null; }
    set onfinish(v) { st(this).handlers.finish = v; }
    get oncancel() { return st(this).handlers.cancel ?? null; }
    set oncancel(v) { st(this).handlers.cancel = v; }
    get onremove() { return st(this).handlers.remove ?? null; }
    set onremove(v) { st(this).handlers.remove = v; }
    play() {
      const s = st(this), ct = currentTime(s), end = effEnd(s);
      let at = null;
      if (s.rate > 0 && (ct === null || ct < 0 || ct >= end)) at = 0;
      else if (s.rate < 0 && (ct === null || ct <= 0 || ct > end)) {
        if (end === Infinity) throw new DE("Failed to execute 'play' on 'Animation': Cannot play reversed Animation with infinite target effect end.", 'InvalidStateError');
        at = end;
      } else if (s.rate === 0 && ct === null) at = 0;
      const t = at === null ? ct : at;
      s.paused = false;
      if (s.rate !== 0) { startFor(s, t); s.hold = null; }
      else { s.start = now(); s.hold = t; }
      track(this);
      update(s, at !== null);
      sync(this);
    }
    pause() {
      const s = st(this);
      if (s.paused) return;
      let ct = currentTime(s);
      if (ct === null) {
        if (s.rate < 0 && effEnd(s) === Infinity) throw new DE("Failed to execute 'pause' on 'Animation': Cannot pause reversed Animation with infinite target effect end.", 'InvalidStateError');
        ct = s.rate >= 0 ? 0 : effEnd(s);
      }
      s.hold = ct;
      s.start = null;
      s.paused = true;
      track(this);
      update(s, false);
      sync(this);
    }
    cancel() {
      const s = st(this);
      if (playState(s) !== 'idle') {
        sync(this, true);
        if (!s.finished.done) s.finished.rej(new DE('The user aborted a request.', 'AbortError'));
        s.finished = deferred();
        quiet(s.finished.p);
        s.hold = null; s.start = null; s.paused = false; s.notified = false;
        fire(s, 'cancel');
      }
      cT(s.timer);
      s.timer = 0;
      live.delete(this);
    }
    finish() {
      const s = st(this), end = effEnd(s);
      if (s.rate === 0 || (s.rate > 0 && end === Infinity)) throw new DE("Failed to execute 'finish' on 'Animation': Cannot finish Animation with a playbackRate of 0 or an infinite target effect end.", 'InvalidStateError');
      const limit = s.rate > 0 ? end : 0;
      s.paused = false;
      startFor(s, limit);
      s.hold = limit;
      track(this);
      update(s, true);
      sync(this);
    }
    reverse() {
      const s = st(this);
      s.rate = -s.rate;
      try { this.play(); } catch (e) { s.rate = -s.rate; throw e; }
    }
    persist() { const s = st(this); if (s.replace === 'removed') track(this); s.replace = 'persisted'; sync(this); }
    commitStyles() {
      const s = st(this), e = s.effect && E.get(s.effect);
      if (!e || !e.target) return;
      const cs = g.getComputedStyle(e.target);
      // El atributo `style` se escribe una sola vez, como en Chrome: una mutacion y una reaccion de
      // elemento personalizado, no una por propiedad (dos ya hacian exponencial el comando dentro
      // de `attributeChangedCallback`).
      const done = scratch().style;
      done.cssText = e.target.style.cssText;
      for (const p of props(e)) done.setProperty(p, cs.getPropertyValue(p));
      e.target.style.cssText = done.cssText;
    }
  }
  tag(Animation, 'Animation');

  class AnimationPlaybackEvent extends g.Event {
    constructor(type, init) {
      super(type, init);
      def(this, '__t', [init && init.currentTime !== undefined ? init.currentTime : null, init && init.timelineTime !== undefined ? init.timelineTime : null]);
    }
    get currentTime() { return this.__t ? this.__t[0] : null; }
    get timelineTime() { return this.__t ? this.__t[1] : null; }
  }
  tag(AnimationPlaybackEvent, 'AnimationPlaybackEvent');

  // ---- Element, Document ----
  const relevant = s => {
    const ps = playState(s);
    if (ps === 'idle' || s.replace === 'removed') return false;
    if (ps !== 'finished') return true;
    const f = fill(E.get(s.effect).timing);
    return f === 'forwards' || f === 'both';
  };
  // Las que pasan `keep`, en el orden en que se crearon, en un array nuevo para la pagina.
  const list = keep => {
    const each = all(), out = [];
    let n = 0;
    for (let i = 0; i < each.length; i++) {
      const o = each[i], s = A.get(o);
      if (!(s.effect && E.get(s.effect).target && relevant(s) && keep(E.get(s.effect).target))) continue;
      let at = n++;
      for (; at > 0 && A.get(out[at - 1]).n > s.n; at--) def(out, at, out[at - 1]);
      def(out, at, o);
    }
    return out;
  };
  const dispatch = g.EventTarget.prototype.dispatchEvent;
  const EP = g.Element.prototype, contains = g.Node.prototype.contains, rootNode = g.Node.prototype.getRootNode;
  def(EP, 'animate', function animate(keyframes, options) {
    if (!(this instanceof g.Element)) throw new TE('Illegal invocation');
    const effect = new KeyframeEffect(this, keyframes, options);
    const a = new Animation(effect, timeline);
    if (options !== null && typeof options === 'object' && options.id !== undefined) a.id = options.id;
    a.play();
    return a;
  });
  def(EP, 'getAnimations', function getAnimations(options) {
    if (!(this instanceof g.Element)) throw new TE('Illegal invocation');
    const sub = !!(options && options.subtree);
    return list(t => t === this || (sub && apply(contains, this, [t])));
  });
  const DP = g.Document.prototype;
  def(DP, 'getAnimations', function getAnimations() { return list(t => apply(rootNode, t, []) === this); });
  Object.defineProperty(DP, 'timeline', { get() { return timeline; }, configurable: true, enumerable: true });
  for (const [k, v] of Object.entries({ Animation, AnimationEffect, KeyframeEffect, AnimationTimeline, DocumentTimeline, AnimationPlaybackEvent })) def(g, k, v);
})();
