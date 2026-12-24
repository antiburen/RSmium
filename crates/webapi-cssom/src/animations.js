// Web Animations: `Element.animate()`, `Animation`, `KeyframeEffect`, `DocumentTimeline` y
// `getAnimations()`. El reloj y los estados de las animaciones de scripts se llevan aqui; el motor
// solo muestrea los fotogramas clave con el tiempo local que se le da en cada cambio
// (`RsmAnimHost.set`). Las de CSS (`CSSAnimation`, `CSSTransition`) las lleva el motor: su objeto
// copia aqui su estado antes de leerlo (`get`) y le envia lo que el script cambia (`control`).
// No soportado: composicion distinta de `replace`, `iterationStart` en el pintado, linea de tiempo
// distinta de la del documento y el estado "pendiente" (`pending`).
(later, ran) => {
  'use strict';
  const g = globalThis, H = g.RsmAnimHost;
  delete g.RsmAnimHost;
  const hostList = H.list, hostGet = H.get, hostFrames = H.frames, hostControl = H.control, hostOnCss = H.onCss, hostPseudo = H.pseudo;
  const hostEventId = H.eventId;
  const construct = Reflect.construct;
  const hostSet = H.set, hostFrame = H.frameTime, hostTask = H.task, hostComputed = H.computed, apply = Reflect.apply, TE = TypeError, P = Promise, DE = g.DOMException;
  // Lo que se llama cuando ya ha corrido la pagina se toma antes de que corra: ni recibe las
  // funciones de aqui ni los estados de animaciones que no tiene (las de una sombra cerrada).
  const call = f => (o, ...a) => apply(f, o, a);
  const O = Object, create = O.create, dp = O.defineProperty, gopd = O.getOwnPropertyDescriptor, keysOf = O.keys, setProto = O.setPrototypeOf, isArray = Array.isArray;
  const Num = Number, Str = String, isFin = Number.isFinite, { floor, max, min } = Math;
  const MapC = Map, mapGet = call(Map.prototype.get), mapSet = call(Map.prototype.set), mapEach = call(Map.prototype.forEach), mapSize = call(gopd(Map.prototype, 'size').get), mapDelete = call(Map.prototype.delete), mapClear = call(Map.prototype.clear);
  const SetC = Set, setAdd = call(Set.prototype.add), setHas = call(Set.prototype.has), setEach = call(Set.prototype.forEach);
  const Sym = Symbol;
  const lower = call(Str.prototype.toLowerCase), upper = call(Str.prototype.toUpperCase), trim = call(Str.prototype.trim), codeAt = call(Str.prototype.charCodeAt), slice = call(Str.prototype.slice);
  const exec = call(RegExp.prototype.exec), resolve = P.resolve, El = g.Element;
  const each = (a, f) => { for (let i = 0; i < a.length; i++) f(a[i], i); };
  const bare = () => setProto([], null);
  const def = (o, k, v) => dp(o, k, { __proto__: null, value: v, writable: true, configurable: true, enumerable: typeof k === 'number' });
  const own_ = (o, k, v) => dp(o, k, { __proto__: null, value: v, writable: true, configurable: true, enumerable: true });
  const tag = (C, name) => dp(C.prototype, Sym.toStringTag, { __proto__: null, value: name, configurable: true });
  // Los globales de la ventana no existen aun: el anfitrion llama a lo que devuelve este guion
  // cuando estan, antes de la pagina.
  let perf, perfNow, setTimer, clearTimer, microtask, frame, computed, ownerDocument, createElementNS, getAttr, setAttr, htmlStyle, svgStyle, getText, setText, getProp, setProp;
  let ETarget, Ev, addListener, dispatch, contains, rootNode;
  const bind = () => {
    const get = (C, k) => call(gopd(C.prototype, k).get);
    perf = g.performance; perfNow = call(g.Performance.prototype.now);
    setTimer = g.setTimeout; clearTimer = g.clearTimeout; microtask = g.queueMicrotask; frame = g.requestAnimationFrame; computed = g.getComputedStyle;
    ownerDocument = get(g.Node, 'ownerDocument'); createElementNS = call(g.Document.prototype.createElementNS);
    getAttr = call(El.prototype.getAttribute); setAttr = call(El.prototype.setAttribute);
    htmlStyle = get(g.HTMLElement, 'style'); svgStyle = g.SVGElement && get(g.SVGElement, 'style');
    const css = g.CSSStyleDeclaration.prototype, text = gopd(css, 'cssText');
    if (text) { getText = call(text.get); setText = call(text.set); }
    getProp = call(css.getPropertyValue); setProp = call(css.setProperty);
    ETarget = g.EventTarget; Ev = g.Event; addListener = ETarget.prototype.addEventListener; dispatch = ETarget.prototype.dispatchEvent;
    contains = g.Node.prototype.contains; rootNode = g.Node.prototype.getRootNode;
  };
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
      const t = perfNow(perf);
      if (held === null || t - held >= FRAME_MS) held = t;
      heldTask = task;
    }
    return held;
  };
  const sT = (f, ms) => apply(setTimer, g, [f, ms]), cT = id => apply(clearTimer, g, [id]), qM = f => apply(microtask, g, [f]);
  // Para que una promesa rechazada no se informe: `await` no consulta nada de la pagina si
  // `constructor` es propio mientras la espera se registra.
  const quiet = p => {
    dp(p, 'constructor', { __proto__: null, value: P, configurable: true });
    (async () => { try { await p; } catch (e) { /* cancelada */ } })();
    delete p.constructor;
    return p;
  };
  const deferred = () => { let res, rej; const p = new P((a, b) => { res = a; rej = b; }); return { __proto__: null, p, res, rej, done: false }; };
  const MAX_LIVE = 10000;

  const E = new WeakMap();
  dp(E, 'get', { __proto__: null, value: E.get });
  dp(E, 'set', { __proto__: null, value: E.set });
  const ef = o => { const s = E.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  // `live` tiene todas las animaciones, tambien las de las sombras cerradas: ni ella ni los estados
  // se recorren o se leen con nada que la pagina pueda cambiar. Sus metodos son propiedades propias
  // con los originales, y las listas, sin prototipo y con bucles por indice.
  const keep = (c, names) => { for (let i = 0; i < names.length; i++) dp(c, names[i], { __proto__: null, value: c[names[i]] }); return c; };
  const A = keep(new WeakMap(), ['get', 'set']);
  const live = keep(new SetC(), ['has', 'add', 'delete', 'forEach']);
  dp(live, 'size', { __proto__: null, get: gopd(SetC.prototype, 'size').get.bind(live) });

  // Las clases. Corre cuando ya ha corrido la pagina, al primer uso de cualquiera de ellas: nada
  // de `for of` sobre lo propio ni de buscar en lo que ella pueda haber cambiado.
  const build = () => {
    // ---- curvas, para `getComputedTiming().progress` ----
    const bezier = (x1, y1, x2, y2) => t => {
      if (t <= 0 || t >= 1) return t;
      const b = (a, c, s) => { const u = 1 - s; return 3 * u * u * s * a + 3 * u * s * s * c + s * s * s; };
      let lo = 0, hi = 1;
      for (let i = 0; i < 24; i++) { const m = (lo + hi) / 2; if (b(x1, x2, m) < t) lo = m; else hi = m; }
      return b(y1, y2, (lo + hi) / 2);
    };
    const NAMED = { __proto__: null, linear: t => t, ease: bezier(0.25, 0.1, 0.25, 1), 'ease-in': bezier(0.42, 0, 1, 1), 'ease-out': bezier(0, 0, 0.58, 1), 'ease-in-out': bezier(0.42, 0, 0.58, 1) };
    const curve = e => {
      const s = lower(trim(Str(e)));
      if (NAMED[s]) return NAMED[s];
      let tight = '';
      for (let i = 0; i < s.length; i++) { const c = codeAt(s, i); if (!(c === 32 || (c >= 9 && c <= 13) || c === 160)) tight += s[i]; }
      let m = exec(/^cubic-bezier\(([^,]+),([^,]+),([^,]+),([^)]+)\)$/, tight);
      if (m) return bezier(+m[1], +m[2], +m[3], +m[4]);
      m = exec(/^steps\((\d+)(?:,(jump-start|start|jump-end|end|jump-none|jump-both))?\)$/, tight);
      if (m) {
        const n = max(1, +m[1]), pos = m[2] || 'end';
        let off = 0, jumps = n;
        if (pos === 'start' || pos === 'jump-start') off = 1;
        else if (pos === 'jump-none') jumps = max(1, n - 1);
        else if (pos === 'jump-both') { off = 1; jumps = n + 1; }
        return t => min(1, max(0, ((t >= 1 ? n : floor(max(0, t) * n)) + off) / jumps));
      }
      return NAMED.linear;
    };

    // ---- fotogramas clave ----
    // Las listas y los fotogramas son internos, sin prototipo: nada de la pagina los ve.
    const skip = k => k === 'offset' || k === 'easing' || k === 'composite';
    const cssName = k => {
      if (k === 'cssFloat') return 'float';
      if (k === 'cssOffset') return 'offset';
      if (k[0] === '-' && k[1] === '-') return k;
      let out = '';
      for (let i = 0; i < k.length; i++) { const n = codeAt(k, i); out += n >= 65 && n <= 90 ? '-' + lower(k[i]) : k[i]; }
      return out;
    };
    const jsName = k => {
      if (k === 'float') return 'cssFloat';
      if (k === 'offset') return 'cssOffset';
      if (k[0] === '-' && k[1] === '-') return k;
      let out = '';
      for (let i = 0; i < k.length; i++) {
        const n = i + 1 < k.length ? codeAt(k, i + 1) : 0;
        if (k[i] === '-' && n >= 97 && n <= 122) { out += upper(k[++i]); continue; }
        out += k[i];
      }
      return out;
    };
    const offsetOf = v => {
      if (v === null || v === undefined) return null;
      const n = Num(v);
      if (!(n >= 0 && n <= 1)) throw new TE('Offsets must be null or in the range [0,1].');
      return n;
    };
    // `composite`: como se compone cada fotograma con lo que hay debajo; `auto`, lo del efecto.
    const COMPOSITES = { __proto__: null, replace: 1, add: 1, accumulate: 1 };
    const compositeOf = (v, auto) => {
      const c = Str(v);
      if (!COMPOSITES[c] && !(auto && c === 'auto')) throw new TE(`The provided value '${c}' is not a valid enum value of type CompositeOperation${auto ? 'OrAuto' : ''}.`);
      return c;
    };
    const frameOf = (offset, easing, composite) => ({ __proto__: null, offset, easing, composite, props: new MapC(), at: undefined, computed: undefined });
    const push = (a, v) => { a[a.length] = v; };
    // La secuencia que entrega la pagina se recorre con su iterador, como en la plataforma: en estos
    // guiones un array corriente se recorre con el de fabrica.
    const sequence = v => { const f = v[Sym.iterator]; return { __proto__: null, [Sym.iterator]: () => apply(f, v, []) }; };
    const parseFrames = kf => {
      const out = bare();
      if (kf === null || kf === undefined) return out;
      if (typeof kf !== 'object' && typeof kf !== 'function') throw new TE('Keyframes must be an object or null.');
      if (typeof kf[Sym.iterator] === 'function') {
        for (const f of sequence(kf)) {
          if (f === null || f === undefined) { push(out, frameOf(null, 'linear', 'auto')); continue; }
          if (typeof f !== 'object') throw new TE('Keyframes must be objects.');
          const frame = frameOf(null, 'linear', 'auto'), keys = keysOf(f);
          for (let i = 0; i < keys.length; i++) { const k = keys[i]; if (!skip(k) && f[k] !== undefined) mapSet(frame.props, cssName(k), Str(f[k])); }
          frame.offset = offsetOf(f.offset);
          frame.easing = f.easing === undefined ? 'linear' : Str(f.easing);
          frame.composite = f.composite === undefined ? 'auto' : compositeOf(f.composite, true);
          push(out, frame);
        }
      } else {
        const map = new MapC(), keys = keysOf(kf);
        for (let i = 0; i < keys.length; i++) {
          const k = keys[i];
          if (skip(k)) continue;
          const v = kf[k], many = isArray(v), n = many ? v.length : 1;
          for (let j = 0; j < n; j++) {
            const at = n === 1 ? 1 : j / (n - 1);
            let f = mapGet(map, at);
            if (!f) {
              f = frameOf(null, 'linear', 'auto');
              f.at = at;
              mapSet(map, at, f);
              let p = out.length;
              for (; p > 0 && out[p - 1].at > at; p--) out[p] = out[p - 1];
              out[p] = f;
            }
            mapSet(f.props, cssName(k), Str(many ? v[j] : v));
          }
        }
        const offs = kf.offset, eas = kf.easing;
        if (isArray(offs)) { for (let i = 0; i < offs.length && i < out.length; i++) out[i].offset = offsetOf(offs[i]); }
        else if (offs !== undefined && out.length) out[0].offset = offsetOf(offs);
        if (isArray(eas)) { if (eas.length) each(out, (f, i) => { f.easing = Str(eas[i % eas.length]); }); }
        else if (eas !== undefined) each(out, f => { f.easing = Str(eas); });
        const com = kf.composite;
        if (isArray(com)) { if (com.length) each(out, (f, i) => { f.composite = compositeOf(com[i % com.length], true); }); }
        else if (com !== undefined) { const c = compositeOf(com, true); each(out, f => { f.composite = c; }); }
        // Sin posicion explicita, las de cada propiedad se reparten por su cuenta.
        if (offs === undefined) each(out, f => { f.computed = f.at; });
      }
      let last = -Infinity;
      each(out, f => { if (f.offset !== null) { if (f.offset < last) throw new TE('Offsets must be monotonically non-decreasing.'); last = f.offset; } });
      // Posiciones calculadas: extremos en 0 y 1 y el resto repartido entre las conocidas.
      const c = bare();
      each(out, f => push(c, f.computed !== undefined ? f.computed : f.offset));
      if (c.length > 1 && c[0] === null) c[0] = 0;
      if (c.length && c[c.length - 1] === null) c[c.length - 1] = 1;
      for (let i = 1; i < c.length; i++) {
        if (c[i] !== null) continue;
        let j = i;
        while (c[j] === null) j++;
        for (let k = i; k < j; k++) c[k] = c[i - 1] + (c[j] - c[i - 1]) * (k - i + 1) / (j - i + 1);
        i = j;
      }
      each(out, (f, i) => { f.computed = c[i]; });
      return out;
    };

    // ---- tiempos ----
    const DIRS = { __proto__: null, normal: 1, reverse: 1, alternate: 1, 'alternate-reverse': 1 }, FILLS = { __proto__: null, none: 1, forwards: 1, backwards: 1, both: 1, auto: 1 };
    const NUMBERS = ['delay', 'endDelay', 'iterationStart', 'iterations'];
    const timing = (o, base) => {
      const t = base ? { __proto__: null, ...base } : { __proto__: null, delay: 0, endDelay: 0, fill: 'auto', iterationStart: 0, iterations: 1, duration: 'auto', direction: 'normal', easing: 'linear' };
      if (o === undefined || o === null) return t;
      if (typeof o !== 'object') o = { __proto__: null, duration: Num(o) };
      each(NUMBERS, k => { if (o[k] !== undefined) t[k] = Num(o[k]); });
      if (o.duration !== undefined) t.duration = o.duration === 'auto' ? 'auto' : Num(o.duration);
      if (o.fill !== undefined) t.fill = Str(o.fill);
      if (o.direction !== undefined) t.direction = Str(o.direction);
      if (o.easing !== undefined) t.easing = Str(o.easing);
      if (t.duration !== 'auto' && !(t.duration >= 0)) throw new TE('duration must be non-negative or auto.');
      if (!(t.iterations >= 0)) throw new TE('iterations must be non-negative.');
      if (!(t.iterationStart >= 0) || !isFin(t.iterationStart)) throw new TE('iterationStart must be non-negative.');
      if (!isFin(t.delay) || !isFin(t.endDelay)) throw new TE('delay must be finite.');
      if (!DIRS[t.direction]) throw new TE(`The provided value '${t.direction}' is not a valid enum value of type PlaybackDirection.`);
      if (!FILLS[t.fill]) throw new TE(`The provided value '${t.fill}' is not a valid enum value of type FillMode.`);
      return t;
    };
    const dur = t => t.duration === 'auto' ? 0 : t.duration;
    const fill = t => t.fill === 'auto' ? 'none' : t.fill;
    const activeDuration = t => { const d = dur(t); return d === 0 || t.iterations === 0 ? 0 : d * t.iterations; };
    const endTime = t => max(t.delay + activeDuration(t) + t.endDelay, 0);

    // ---- KeyframeEffect ----
    // Los de una animacion de CSS cambian con sus reglas: se piden cada vez.
    const framesOf = s => s.frames || cssFrames(s.css);
    const cssFrames = id => {
      const out = bare();
      each(apply(hostFrames, H, [id]), f => {
        const frame = frameOf(f[0], f[1], f[3]);
        frame.computed = f[0];
        each(f[2], pair => mapSet(frame.props, pair[0], pair[1]));
        push(out, frame);
      });
      return out;
    };
    const pseudoOf = v => {
      if (v === null || v === undefined) return null;
      const p = apply(hostPseudo, H, [Str(v)]);
      if (p === null) throw new DE('The pseudoElement is not a valid pseudo-element selector.', 'SyntaxError');
      return p;
    };
    const props = s => { const out = new SetC(); each(framesOf(s), f => mapEach(f.props, (v, k) => setAdd(out, k))); return out; };
    class AnimationEffect {
      constructor() { throw new TE('Illegal constructor'); }
    }
    const computedTiming = (s, lt) => {
      const t = s.timing, d = dur(t), ad = activeDuration(t), end = endTime(t), fm = fill(t);
      const r = { delay: t.delay, endDelay: t.endDelay, fill: fm, iterationStart: t.iterationStart, iterations: t.iterations, duration: d, direction: t.direction, easing: t.easing, endTime: end, activeDuration: ad, localTime: lt, progress: null, currentIteration: null };
      if (lt === null || lt === undefined) { r.localTime = null; return r; }
      const before = lt < min(t.delay, end), after = lt >= min(t.delay + ad, end);
      let active;
      if (before) active = fm === 'backwards' || fm === 'both' ? max(min(lt - t.delay, ad), 0) : null;
      else if (after) active = fm === 'forwards' || fm === 'both' ? max(min(lt - t.delay, ad), 0) : null;
      else active = lt - t.delay;
      if (active === null) return r;
      let overall = d === 0 ? (before ? 0 : t.iterations) : active / d;
      overall += t.iterationStart;
      let simple = overall === Infinity ? t.iterationStart % 1 : overall % 1;
      if (simple === 0 && (after || (!before && active === ad)) && t.iterations !== 0 && overall !== 0) simple = 1;
      let iter = overall === Infinity ? Infinity : floor(overall);
      if (simple === 1 && iter > 0) iter -= 1;
      const odd = iter % 2 === 1;
      const rev = t.direction === 'reverse' || (t.direction === 'alternate' && odd) || (t.direction === 'alternate-reverse' && !odd);
      r.currentIteration = iter;
      r.progress = curve(t.easing)(rev ? 1 - simple : simple);
      return r;
    };
    class KeyframeEffect extends AnimationEffect {
      constructor(target, keyframes, options) {
        const self = create(new.target.prototype);
        if (target instanceof KeyframeEffect && arguments.length === 1) {
          const o = ef(target);
          E.set(self, { __proto__: null, target: o.target, pseudo: o.pseudo, frames: framesOf(o), composite: o.composite, timing: { __proto__: null, ...o.timing }, anim: null, css: 0 });
          return self;
        }
        if (target !== null && !(target instanceof El)) throw new TE("Failed to construct 'KeyframeEffect': parameter 1 is not of type 'Element'.");
        const pseudo = options !== null && typeof options === 'object' ? pseudoOf(options.pseudoElement) : null;
        const composite = options !== null && typeof options === 'object' && options.composite !== undefined ? compositeOf(options.composite, false) : 'replace';
        E.set(self, { __proto__: null, target, pseudo, frames: parseFrames(keyframes), composite, timing: timing(options), anim: null, css: 0 });
        return self;
      }
      get target() { return ef(this).target; }
      set target(v) { const s = ef(this); if (v !== null && !(v instanceof El)) throw new TE("Failed to set the 'target' property: The provided value is not of type 'Element'."); own(s); if (s.anim) sync(s.anim, true); s.target = v; if (s.anim) sync(s.anim); }
      get pseudoElement() { return ef(this).pseudo; }
      set pseudoElement(v) { const s = ef(this), p = pseudoOf(v); own(s); if (s.anim) sync(s.anim, true); s.pseudo = p; if (s.anim) sync(s.anim); }
      get composite() { return ef(this).composite || 'replace'; }
      set composite(v) {
        const s = ef(this), c = Str(v);
        // Un valor fuera de la enumeracion no cambia nada, como en cualquier atributo.
        if (!COMPOSITES[c]) return;
        own(s); s.composite = c; if (s.anim) sync(s.anim);
      }
      getKeyframes() {
        const s = ef(this), out = [];
        each(framesOf(s), (f, i) => {
          const o = { offset: f.offset, computedOffset: f.computed, easing: f.easing, composite: f.composite };
          mapEach(f.props, (v, k) => own_(o, jsName(k), v));
          own_(out, i, o);
        });
        return out;
      }
      setKeyframes(kf) { const s = ef(this), frames = parseFrames(kf); own(s); s.frames = frames; if (s.anim) sync(s.anim); }
      getTiming() { const s = ef(this); if (s.anim) st(s.anim); return { ...s.timing }; }
      getComputedTiming() { const s = ef(this); const a = s.anim ? st(s.anim) : null; return computedTiming(s, a ? currentTime(a) : null); }
      updateTiming(o) {
        const s = ef(this);
        if (s.anim) st(s.anim);
        s.timing = timing(o, s.timing);
        if (!s.anim) return;
        const a = A.get(s.anim), t = s.timing;
        // Las de CSS siguen en sus manos, y sus propiedades ya no cambian estos tiempos.
        if (a.css) {
          const given = (key, v) => (o !== null && typeof o === 'object' && key in o ? v : null);
          apply(hostControl, H, [a.css.id, 'timing', given('delay', t.delay), given('duration', dur(t)), given('iterations', t.iterations), given('direction', t.direction), given('fill', fill(t))]);
        }
        update(a, false);
        sync(s.anim);
      }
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
        const self = create(new.target.prototype);
        def(self, '__origin', options && options.originTime !== undefined ? Num(options.originTime) : 0);
        return self;
      }
      get currentTime() { return now() - (this.__origin || 0); }
    }
    tag(AnimationTimeline, 'AnimationTimeline');
    tag(DocumentTimeline, 'DocumentTimeline');
    const timeline = create(DocumentTimeline.prototype);
    def(timeline, '__origin', 0);

    // ---- Animation ----
    const all = () => { const out = bare(); live.forEach(o => { out[out.length] = o; }); return out; };
    let seq = 0;
    // De las de CSS, antes de leer nada, como esta ahora en el motor.
    const st = o => { const s = A.get(o); if (!s) throw new TE('Illegal invocation'); if (s.css) refresh(s); return s; };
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
    const raf = f => apply(frame, g, [f]);
    const noop = () => {};
    apply(H.onFrame, H, [() => {
      // La linea de tiempo avanza con cada fotograma, se la consulte o no mientras dura.
      now();
      const due = pending;
      pending = bare();
      for (let i = 0; i < due.length; i += 2) apply(dispatch, due[i], [due[i + 1]]);
    }]);
    const fire = (s, type) => {
      const ev = new AnimationPlaybackEvent(type, { __proto__: null, currentTime: currentTime(s), timelineTime: now() });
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
        if (x === s || x.css || x.n > s.n || x.replace !== 'active' || playState(x) !== 'finished') continue;
        const xe = x.effect && E.get(x.effect);
        if (!xe || xe.target !== e.target) continue;
        let covered = true;
        setEach(props(xe), p => { if (!setHas(mine, p)) covered = false; });
        if (covered) {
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
          else if (!s.css) replaced(s);
        }
      } else {
        if (s.notified && s.finished.done) s.finished = deferred();
        s.notified = false;
        if (state === 'running' && s.rate !== 0) {
          const ct = currentTime(s), left = s.rate > 0 ? (effEnd(s) - ct) / s.rate : ct / -s.rate;
          if (isFin(left)) s.timer = sT(() => { s.timer = 0; if (s.css) { refresh(s); return; } update(s, false); sync(s.self); }, max(0, left) + 1);
        }
      }
    };
    // Lo que el motor tiene que pintar.
    const sync = (o, remove) => {
      const s = A.get(o), e = s.effect && E.get(s.effect);
      // De las de CSS solo va al motor lo que un script acaba de cambiar.
      if (s.css) { send(s); return; }
      if (!e || !e.target) return;
      const ct = currentTime(s);
      if (remove || ct === null || s.replace === 'removed') { hostSet(e.target, s.id, null); return; }
      const t = e.timing;
      const frames = [];
      let count = 0;
      each(framesOf(e), f => {
        if (!mapSize(f.props)) return;
        let css = '';
        // Las propiedades `animation-*` de un fotograma no se animan: las de tiempo y composicion
        // que lleva la declaracion son las de sus campos.
        mapEach(f.props, (v, k) => { if (k !== 'animation-composition' && k !== 'animation-timing-function') css += (css === '' ? '' : ';') + k + ':' + v; });
        const composite = f.composite === 'auto' ? e.composite : f.composite;
        if (composite && composite !== 'replace') css += ';animation-composition:' + composite;
        own_(frames, count++, [f.computed, f.easing === 'linear' ? null : f.easing, css]);
      });
      hostSet(e.target, s.id, { __proto__: null, pe: e.pseudo || '', k: frames, d: dur(t) / 1000, de: t.delay / 1000, it: t.iterations, dir: t.direction, fill: fill(t), e: t.easing, t: ct / 1000, r: s.rate, p: s.paused || s.hold !== null || s.start === null });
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
    const EVENTS = ['finish', 'cancel', 'remove'];
    // Lo que hace el constructor de `Animation` con el objeto ya creado.
    const init = (self, effect) => {
      const s = { __proto__: null, self, n: ++seq, id: seq, name: '', effect: null, start: null, hold: null, exact: null, rate: 1, paused: false, notified: false, timer: 0, replace: 'active', finished: deferred(), handlers: { __proto__: null }, css: null, cssName: '' };
      quiet(s.finished.p);
      A.set(self, s);
      // Un efecto que pasa a otra animacion deja a la anterior sin el; la de CSS deja de serlo.
      if (effect) { const e = E.get(effect); if (e.anim) { const o = A.get(e.anim); detach(o); o.effect = null; } e.anim = self; s.effect = effect; }
      each(EVENTS, type => apply(addListener, self, [type, ev => { const h = s.handlers[type]; if (typeof h === 'function') apply(h, self, [ev]); }]));
      return s;
    };
    // Marca que el script cambia una de CSS; con `takes`, su pausa ya no la manda el CSS.
    const mark = (s, takes) => { if (s.css) { s.css.dirty = true; if (takes) s.css.own = true; } };
    const send = s => {
      const c = s.css;
      if (!c.dirty) return;
      c.dirty = false;
      const ct = currentTime(s);
      if (ct === null) return;
      const rev = apply(hostControl, H, [c.id, 'playback', ct, s.rate, s.paused, c.own]);
      if (rev !== null) c.rev = rev;
    };
    // El script sustituye algo que era del CSS: desde aqui es una animacion suya.
    const detach = s => {
      const c = s.css;
      if (!c) return;
      const e = s.effect && E.get(s.effect);
      if (e) { e.frames = framesOf(e); e.css = 0; }
      apply(hostControl, H, [c.id, 'detach']);
      mapDelete(cssMap, c.id);
      s.css = null;
      track(s.self);
    };
    // Antes de cambiar el efecto de una de CSS.
    const own = e => { if (e.anim) detach(st(e.anim)); };
    const doCancel = s => {
      if (playState(s) !== 'idle') {
        sync(s.self, true);
        if (!s.finished.done) s.finished.rej(new DE('The user aborted a request.', 'AbortError'));
        s.finished = deferred();
        quiet(s.finished.p);
        s.hold = null; s.start = null; s.paused = false; s.notified = false;
        fire(s, 'cancel');
      }
      cT(s.timer);
      s.timer = 0;
      live.delete(s.self);
    };

    // ---- las de CSS ----
    const cssMap = new MapC();
    // Las que el motor ya no tiene, para que un evento posterior de ellas de el mismo objeto.
    const past = new MapC();
    const retire = id => {
      const o = mapGet(cssMap, id);
      if (!o) return;
      mapDelete(cssMap, id);
      if (mapSize(past) >= 64) mapClear(past);
      mapSet(past, id, o);
    };
    // Los campos de `record`, en `animation.rs`.
    const cssTiming = r => ({ __proto__: null, delay: r[9], endDelay: 0, fill: r[13], iterationStart: 0, iterations: r[11], duration: r[10], direction: r[12], easing: r[14] });
    const take = (s, r) => {
      // El motor ya no la tiene: cancelada, con lo que el script le hubiera puesto.
      if (r[17]) { gone(s); return; }
      const c = s.css, e = E.get(s.effect);
      e.target = r[1];
      e.pseudo = r[2];
      e.timing = cssTiming(r);
      // Cancelada por el script: queda como la dejo.
      if (r[16]) return;
      if (r[8] !== c.rev) {
        c.rev = r[8];
        s.rate = r[7];
        if (r[6]) { s.hold = r[5]; s.start = null; s.paused = true; }
        else {
          s.paused = false;
          if (s.rate !== 0) { startFor(s, r[5]); s.hold = null; }
          else { s.start = now(); s.hold = r[5]; }
        }
        track(s.self);
      }
      const done = r[15], last = endTime(e.timing);
      if (done) {
        const end = s.rate > 0 ? last : 0;
        s.paused = false;
        startFor(s, end);
        s.hold = end;
      } else if (!r[6] && s.rate > 0 && r[5] >= last && currentTime(s) < last) {
        // El motor llega al final antes que el reloj de la pagina: `finished` se cumple antes de
        // que llegue `animationend`.
        startFor(s, r[5]);
      }
      update(s, false);
      // El motor ya no la tiene: se queda terminada.
      if (done) { retire(c.id); s.css = null; }
    };
    // Ya no la pide el estilo: se cancela.
    const gone = s => {
      const c = s.css, e = E.get(s.effect);
      if (e.css) { e.frames = bare(); e.css = 0; }
      retire(c.id);
      s.css = null;
      doCancel(s);
    };
    const refresh = s => {
      const r = apply(hostGet, H, [s.css.id]);
      if (r === null) gone(s); else take(s, r);
    };
    let hooked = false;
    // El objeto de una de CSS, el mismo en cada llamada.
    const adopt = r => {
      let o = mapGet(cssMap, r[0]);
      if (!o) {
        const transition = r[3];
        o = construct(ETarget, [], transition ? CSSTransition : CSSAnimation);
        const effect = create(KeyframeEffect.prototype);
        // Las transiciones no cambian de fotogramas, y el motor las olvida al acabar.
        E.set(effect, { __proto__: null, target: r[1], pseudo: r[2], frames: transition ? cssFrames(r[0]) : null, timing: cssTiming(r), anim: null, css: transition ? 0 : r[0] });
        const s = init(o, effect);
        s.css = { __proto__: null, id: r[0], rev: -1, own: false, dirty: false, transition };
        s.cssName = r[4];
        mapSet(cssMap, r[0], o);
        if (!hooked) {
          hooked = true;
          apply(hostOnCss, H, [() => mapEach(cssMap, a => { const s = A.get(a); if (s.css) refresh(s); })]);
        }
      }
      take(A.get(o), r);
      return o;
    };

    class Animation extends ETarget {
      constructor(effect, tl) {
        super();
        if (effect !== undefined && effect !== null && !(effect instanceof AnimationEffect)) throw new TE("Failed to construct 'Animation': parameter 1 is not of type 'AnimationEffect'.");
        init(this, effect);
        void tl;
      }
      get id() { return st(this).name; }
      set id(v) { st(this).name = Str(v); }
      get effect() { return st(this).effect; }
      set effect(v) {
        const s = st(this);
        if (v !== null && !(v instanceof AnimationEffect)) throw new TE("Failed to set the 'effect' property: The provided value is not of type 'AnimationEffect'.");
        detach(s);
        sync(this, true);
        if (s.effect) E.get(s.effect).anim = null;
        s.effect = v;
        if (v) { const e = E.get(v); if (e.anim && e.anim !== this) { const o = A.get(e.anim); detach(o); sync(e.anim, true); o.effect = null; } e.anim = this; }
        update(s, false);
        sync(this);
      }
      get timeline() { st(this); return timeline; }
      set timeline(v) { st(this); }
      get startTime() { const s = st(this); return s.paused ? null : s.start; }
      set startTime(v) {
        const s = st(this), was = playState(s) === 'paused';
        if (v === null) { s.hold = currentTime(s); s.start = null; if (s.css) s.paused = s.hold !== null; }
        else { s.start = Num(v); s.hold = null; s.paused = false; track(this); }
        update(s, true);
        mark(s, was !== (playState(s) === 'paused'));
        sync(this);
      }
      get currentTime() { return currentTime(st(this)); }
      set currentTime(v) {
        const s = st(this);
        if (v === null) { if (currentTime(s) !== null) throw new TE('currentTime may not be changed from resolved to unresolved'); return; }
        setCurrent(s, Num(v));
        track(this);
        update(s, true);
        mark(s);
        sync(this);
      }
      get playbackRate() { return st(this).rate; }
      set playbackRate(v) { const s = st(this), ct = currentTime(s); s.rate = Num(v); if (ct !== null) setCurrent(s, ct); update(s, true); mark(s); sync(this); }
      updatePlaybackRate(v) { setRate(this, v); }
      get playState() { return playState(st(this)); }
      get pending() { st(this); return false; }
      get replaceState() { return st(this).replace; }
      get ready() { st(this); return apply(resolve, P, [this]); }
      get finished() { return st(this).finished.p; }
      get onfinish() { return st(this).handlers.finish ?? null; }
      set onfinish(v) { st(this).handlers.finish = v; }
      get oncancel() { return st(this).handlers.cancel ?? null; }
      set oncancel(v) { st(this).handlers.cancel = v; }
      get onremove() { return st(this).handlers.remove ?? null; }
      set onremove(v) { st(this).handlers.remove = v; }
      play() { start(st(this), true); }
      pause() {
        const s = st(this);
        if (s.paused) { mark(s, true); sync(this); return; }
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
        mark(s, true);
        sync(this);
      }
      cancel() {
        const s = st(this), c = s.css;
        // El motor deja de tener una transicion cancelada: `play()` la repite como suya.
        const e = c && c.transition && s.effect && E.get(s.effect);
        doCancel(s);
        if (!c) return;
        apply(hostControl, H, [c.id, 'cancel']);
        if (e) { mapDelete(cssMap, c.id); s.css = null; }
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
        mark(s);
        sync(this);
      }
      reverse() {
        const s = st(this), was = playState(s) === 'paused';
        s.rate = -s.rate;
        try { start(s, was); } catch (e) { s.rate = -s.rate; throw e; }
      }
      persist() { const s = st(this); if (s.replace === 'removed') track(this); s.replace = 'persisted'; sync(this); }
      commitStyles() {
        const s = st(this), e = s.effect && E.get(s.effect);
        if (!e || !e.target) return;
        const target = e.target, cs = apply(computed, g, [target]);
        // El atributo `style` se escribe una sola vez, como en Chrome: una mutacion y una reaccion de
        // elemento personalizado, no una por propiedad (dos ya hacian exponencial el comando dentro
        // de `attributeChangedCallback`). Se compone en un elemento suelto.
        const done = styleOf(createElementNS(ownerDocument(target), 'http://www.w3.org/1999/xhtml', 'div')), style = styleOf(target);
        setText(done, getText(style));
        setEach(props(e), p => setProp(done, p, p === 'transform' ? hostComputed(target, p) : getProp(cs, p)));
        setText(style, getText(done));
      }
    }
    class CSSAnimation extends Animation {
      constructor() { throw new TE('Illegal constructor'); }
      get animationName() { return st(this).cssName; }
    }
    class CSSTransition extends Animation {
      constructor() { throw new TE('Illegal constructor'); }
      get transitionProperty() { return st(this).cssName; }
    }
    tag(CSSAnimation, 'CSSAnimation');
    tag(CSSTransition, 'CSSTransition');
    // `play()`; con `takes`, la pausa de una de CSS ya no la manda el CSS.
    const start = (s, takes) => {
      const ct = currentTime(s), end = effEnd(s);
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
      track(s.self);
      update(s, at !== null);
      mark(s, takes);
      sync(s.self);
    };
    // Los metodos publicos que se usan por dentro: una subclase o la pagina pueden cambiarlos.
    const play = call(Animation.prototype.play);
    const setRate = call(gopd(Animation.prototype, 'playbackRate').set), setId = call(gopd(Animation.prototype, 'id').set);
    const styleOf = el => { try { return htmlStyle(el); } catch (e) { return svgStyle(el); } };
    tag(Animation, 'Animation');

    class AnimationPlaybackEvent extends Ev {
      constructor(type, init) {
        super(type, init);
        def(this, '__t', [init && init.currentTime !== undefined ? init.currentTime : null, init && init.timelineTime !== undefined ? init.timelineTime : null]);
      }
      get currentTime() { return this.__t ? this.__t[0] : null; }
      get timelineTime() { return this.__t ? this.__t[1] : null; }
    }
    tag(AnimationPlaybackEvent, 'AnimationPlaybackEvent');

    // ---- lo que ve cada elemento ----
    const relevant = s => {
      const ps = playState(s);
      if (ps === 'idle' || s.replace === 'removed') return false;
      if (ps !== 'finished') return true;
      const f = fill(E.get(s.effect).timing);
      return f === 'forwards' || f === 'both';
    };
    // Las que pasan `keep`, en un array nuevo para la pagina: las de CSS (`css`, que ya llegan en
    // su orden) y despues las de scripts en el que se crearon.
    const list = (css, keep) => {
      const out = [];
      let n = 0;
      each(css, r => {
        if (!keep(r[1], r[2])) return;
        const o = adopt(r);
        if (relevant(A.get(o))) def(out, n++, o);
      });
      const first = n, others = all();
      for (let i = 0; i < others.length; i++) {
        const o = others[i], s = A.get(o), e = !s.css && s.effect && E.get(s.effect);
        if (!(e && e.target && relevant(s) && keep(e.target, e.pseudo))) continue;
        let at = n++;
        for (; at > first && A.get(out[at - 1]).n > s.n; at--) def(out, at, out[at - 1]);
        def(out, at, o);
      }
      return out;
    };

    // La de CSS `id`, este o no todavia en el motor.
    const byId = id => {
      const known = mapGet(cssMap, id) || mapGet(past, id);
      if (known) return known;
      const r = apply(hostGet, H, [id]);
      return r === null ? null : adopt(r);
    };

    const animate = (el, keyframes, options) => {
      const effect = new KeyframeEffect(el, keyframes, options);
      const a = new Animation(effect, timeline);
      if (options !== null && typeof options === 'object' && options.id !== undefined) setId(a, options.id);
      play(a);
      return a;
    };
    const classes = { __proto__: null, Animation, CSSAnimation, CSSTransition, AnimationEffect, KeyframeEffect, AnimationTimeline, DocumentTimeline, AnimationPlaybackEvent };
    ran('animations', classes);
    return { __proto__: null, classes, timeline, list, animate, byId };
  };
  let built;
  const loaded = () => built || (built = build());

  // ---- `animation` de AnimationEvent y TransitionEvent ----
  // Los de la pagina guardan lo que les dio; los del motor la buscan al leerlo.
  const eventAnimations = keep(new WeakMap(), ['get', 'set']);
  const eventClasses = ['AnimationEvent', 'TransitionEvent'];
  for (let i = 0; i < eventClasses.length; i++) {
    const proto = g[eventClasses[i]].prototype, stored = gopd(proto, 'animation').get;
    dp(proto, 'animation', {
      __proto__: null, configurable: true, enumerable: true,
      get: gopd({
        get animation() {
          const v = apply(stored, this, []);
          if (v !== null) return v;
          let o = eventAnimations.get(this);
          if (o !== undefined) return o;
          const id = apply(hostEventId, H, [this]);
          if (!id) return null;
          o = loaded().byId(id);
          if (o) eventAnimations.set(this, o);
          return o;
        },
      }, 'animation').get,
    });
  }

  // ---- Element, Document ----
  const EP = g.Element.prototype;
  def(EP, 'animate', function animate(keyframes, options) {
    if (!(this instanceof El)) throw new TE('Illegal invocation');
    return loaded().animate(this, keyframes, options);
  });
  // Sin el guion cargado ni animaciones de CSS no hay nada que dar.
  def(EP, 'getAnimations', function getAnimations(options) {
    if (!(this instanceof El)) throw new TE('Illegal invocation');
    const sub = !!(options && options.subtree);
    const css = apply(hostList, H, [this, sub]);
    if (!built && !css.length) return [];
    return loaded().list(css, (t, pseudo) => (sub ? t === this || apply(contains, this, [t]) : t === this && !pseudo));
  });
  const DP = g.Document.prototype;
  def(DP, 'getAnimations', function getAnimations() {
    const css = apply(hostList, H, [null, false]);
    if (!built && !css.length) return [];
    return loaded().list(css, t => apply(rootNode, t, []) === this);
  });
  dp(DP, 'timeline', { get() { return loaded().timeline; }, configurable: true, enumerable: true });
  const NAMES = ['Animation', 'CSSAnimation', 'CSSTransition', 'AnimationEffect', 'KeyframeEffect', 'AnimationTimeline', 'DocumentTimeline', 'AnimationPlaybackEvent'];
  each(NAMES, name => later(g, name, () => loaded().classes[name]));
  return bind;
}
