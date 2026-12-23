// Valores animables de SVG: `SVGAnimatedLength`, numeros, enumeraciones, listas y
// transformaciones, todos sobre el atributo (leer lo interpreta, escribir lo cambia). Sin
// animaciones SMIL, `animVal` es lo mismo que `baseVal`, de solo lectura.
// No soportado: `points` y `marker.orient`.
(viewport, animString) => {
  'use strict';
  const g = globalThis;
  const getAttr = Element.prototype.getAttribute, setAttr = Element.prototype.setAttribute, delAttr = Element.prototype.removeAttribute;
  const TE = TypeError, DE = g.DOMException, Matrix = g.DOMMatrix, apply = Reflect.apply;
  const attr = (el, n) => apply(getAttr, el, [n]);
  const fail = (name, msg) => { throw new DE(msg, name); };
  const readOnly = () => fail('NoModificationAllowedError', 'This object is read-only.');
  const finite = v => { v = Number(v); if (!Number.isFinite(v)) throw new TE('The provided float value is non-finite.'); return v; };
  // Como los `float` de los demas navegadores: 6 cifras.
  const fmt = v => String(Number(Math.fround(v).toPrecision(6)) || 0);
  const method = (o, name, f) => Object.defineProperty(o, name, { value: f, writable: true, enumerable: true, configurable: true });
  const getter = (o, name, get, set) => Object.defineProperty(o, name, { get, set, enumerable: true, configurable: true });
  const iface = (name, parent) => {
    const C = { [name]: class { constructor() { throw new TE('Illegal constructor'); } } }[name];
    if (parent) { Object.setPrototypeOf(C, parent); Object.setPrototypeOf(C.prototype, parent.prototype); }
    Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
    Object.defineProperty(g, name, { value: C, writable: true, configurable: true });
    return C;
  };
  const constants = (C, values) => {
    if (!C) return;
    for (const [k, v] of Object.entries(values)) for (const o of [C, C.prototype]) Object.defineProperty(o, k, { value: v, enumerable: true });
  };
  // Estado de cada objeto de valor; `of` rechaza los que no lo son.
  const S = new WeakMap();
  const of = (o, C) => { const s = S.get(o); if (!s || !(o instanceof C)) throw new TE('Illegal invocation'); return s; };
  const make = (C, state) => { const o = Object.create(C.prototype); S.set(o, state); return o; };
  // Un objeto por elemento y propiedad, el mismo en cada lectura.
  const CACHE = new WeakMap();
  const cached = (el, key, f) => {
    let m = CACHE.get(el);
    if (!m) CACHE.set(el, m = new Map());
    let v = m.get(key);
    if (v === undefined) m.set(key, v = f());
    return v;
  };

  // --- Longitudes ---
  const UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'];
  const LENGTH = /^\s*([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(%|em|ex|px|cm|mm|in|pt|pc)?\s*$/i;
  const parseLength = s => {
    const m = LENGTH.exec(s);
    return m ? [Number(m[1]), m[2] ? UNITS.indexOf(m[2].toLowerCase(), 2) : 1] : null;
  };
  // Pixeles por unidad; los porcentajes van contra el viewport en la direccion `dir`.
  const factor = (s, unit) => {
    if (unit === 1 || unit === 5) return 1;
    if (unit >= 6) return [96 / 2.54, 96 / 25.4, 96, 96 / 72, 16][unit - 6];
    const [w, h, em] = s.el ? viewport(s.el) : [0, 0, 16];
    if (unit === 3) return em;
    if (unit === 4) return em / 2;
    return (s.dir === 'x' ? w : s.dir === 'y' ? h : Math.sqrt((w * w + h * h) / 2)) / 100;
  };
  const SVGLength = iface('SVGLength');
  const LP = SVGLength.prototype;
  const current = s => parseLength(s.read()) || [0, 1];
  const write = (s, text) => { if (s.ro) readOnly(); s.write(text); };
  getter(LP, 'unitType', function () { return current(of(this, SVGLength))[1]; });
  getter(LP, 'value', function () {
    const s = of(this, SVGLength), [n, u] = current(s);
    return Math.fround(n * factor(s, u));
  }, function (v) {
    const s = of(this, SVGLength), u = current(s)[1], f = factor(s, u);
    v = finite(v);
    write(s, fmt(f ? v / f : 0) + UNITS[u]);
  });
  getter(LP, 'valueInSpecifiedUnits', function () { return Math.fround(current(of(this, SVGLength))[0]); },
    function (v) { const s = of(this, SVGLength); write(s, fmt(finite(v)) + UNITS[current(s)[1]]); });
  getter(LP, 'valueAsString', function () { const [n, u] = current(of(this, SVGLength)); return fmt(n) + UNITS[u]; }, function (v) {
    const s = of(this, SVGLength), p = parseLength(String(v));
    if (!p) fail('SyntaxError', "The value provided ('" + v + "') is invalid.");
    write(s, fmt(p[0]) + UNITS[p[1]]);
  });
  const unitArg = u => { u = Number(u) >>> 0; if (u < 1 || u > 10) fail('NotSupportedError', 'Cannot set value with unknown or invalid units (' + u + ').'); return u; };
  method(LP, 'newValueSpecifiedUnits', function newValueSpecifiedUnits(unit, v) {
    const s = of(this, SVGLength);
    if (arguments.length < 2) throw new TE('2 arguments required.');
    const u = unitArg(unit);
    write(s, fmt(finite(v)) + UNITS[u]);
  });
  method(LP, 'convertToSpecifiedUnits', function convertToSpecifiedUnits(unit) {
    const s = of(this, SVGLength), u = unitArg(unit), [n, from] = current(s), f = factor(s, u);
    write(s, fmt(f ? n * factor(s, from) / f : 0) + UNITS[u]);
  });
  constants(SVGLength, { SVG_LENGTHTYPE_UNKNOWN: 0, SVG_LENGTHTYPE_NUMBER: 1, SVG_LENGTHTYPE_PERCENTAGE: 2, SVG_LENGTHTYPE_EMS: 3, SVG_LENGTHTYPE_EXS: 4,
    SVG_LENGTHTYPE_PX: 5, SVG_LENGTHTYPE_CM: 6, SVG_LENGTHTYPE_MM: 7, SVG_LENGTHTYPE_IN: 8, SVG_LENGTHTYPE_PT: 9, SVG_LENGTHTYPE_PC: 10 });

  // --- Numeros ---
  const SVGNumber = iface('SVGNumber');
  getter(SVGNumber.prototype, 'value', function () {
    const t = of(this, SVGNumber).read().trim(), n = parseFloat(t);
    return Number.isFinite(n) ? Math.fround(t.endsWith('%') ? n / 100 : n) : 0;
  }, function (v) { write(of(this, SVGNumber), fmt(finite(v))); });

  // --- Pares `baseVal`/`animVal` de un valor ---
  const pair = (name, build) => {
    const C = iface(name);
    getter(C.prototype, 'baseVal', function () { const s = of(this, C); return s.base || (s.base = build(s, false)); });
    getter(C.prototype, 'animVal', function () { const s = of(this, C); return s.anim || (s.anim = build(s, true)); });
    return C;
  };
  const backed = (el, name, def, dir, ro) => ({
    el, dir, ro,
    read: () => { const v = attr(el, name); return v === null || !parseLength(v) ? def(el) : v; },
    write: t => apply(setAttr, el, [name, t]),
  });
  const AnimatedLength = pair('SVGAnimatedLength', (s, ro) => make(SVGLength, backed(s.el, s.name, s.def, s.dir, ro)));
  const AnimatedNumber = iface('SVGAnimatedNumber');
  getter(AnimatedNumber.prototype, 'baseVal', function () {
    const s = of(this, AnimatedNumber), t = (attr(s.el, s.name) || '').trim(), n = parseFloat(t);
    return Number.isFinite(n) ? Math.fround(t.endsWith('%') ? n / 100 : n) : 0;
  }, function (v) { const s = of(this, AnimatedNumber); apply(setAttr, s.el, [s.name, fmt(finite(v))]); });
  getter(AnimatedNumber.prototype, 'animVal', function () { return this.baseVal; });
  const AnimatedEnum = iface('SVGAnimatedEnumeration');
  getter(AnimatedEnum.prototype, 'baseVal', function () {
    const s = of(this, AnimatedEnum), i = s.values.indexOf(attr(s.el, s.name));
    return i > 0 ? i : s.def;
  }, function (v) {
    const s = of(this, AnimatedEnum), i = Number(v) >>> 0;
    if (i < 1 || i >= s.values.length) throw new TE('The enumeration value provided (' + v + ') is out of range.');
    apply(setAttr, s.el, [s.name, s.values[i]]);
  });
  getter(AnimatedEnum.prototype, 'animVal', function () { return this.baseVal; });

  // --- `preserveAspectRatio` ---
  const ALIGN = ['', 'none', 'xMinYMin', 'xMidYMin', 'xMaxYMin', 'xMinYMid', 'xMidYMid', 'xMaxYMid', 'xMinYMax', 'xMidYMax', 'xMaxYMax'];
  const MEET = ['', 'meet', 'slice'];
  const AspectRatio = iface('SVGPreserveAspectRatio');
  // `<align> [meet|slice]`; lo que no se entiende es el valor por omision.
  const aspect = s => {
    const words = (attr(s.el, 'preserveAspectRatio') || '').trim().split(/[\t\n\f\r ]+/);
    const align = ALIGN.indexOf(words[0]), meet = words.length > 1 ? MEET.indexOf(words[1]) : 1;
    return words.length <= 2 && align > 0 && meet > 0 ? [align, meet] : [6, 1];
  };
  const aspectPart = (name, index, values, what) => getter(AspectRatio.prototype, name, function () {
    return aspect(of(this, AspectRatio))[index];
  }, function (v) {
    const s = of(this, AspectRatio), i = Number(v) >>> 0;
    if (s.ro) readOnly();
    if (i < 1 || i >= values.length) fail('NotSupportedError', 'The ' + what + ' provided (' + i + ') is invalid.');
    const parts = aspect(s);
    parts[index] = i;
    apply(setAttr, s.el, ['preserveAspectRatio', ALIGN[parts[0]] + ' ' + MEET[parts[1]]]);
  });
  aspectPart('align', 0, ALIGN, 'alignment');
  aspectPart('meetOrSlice', 1, MEET, 'meetOrSlice');
  const aspectConstants = { SVG_PRESERVEASPECTRATIO_UNKNOWN: 0, SVG_MEETORSLICE_UNKNOWN: 0, SVG_MEETORSLICE_MEET: 1, SVG_MEETORSLICE_SLICE: 2 };
  ALIGN.slice(1).forEach((name, i) => { aspectConstants['SVG_PRESERVEASPECTRATIO_' + name.toUpperCase()] = i + 1; });
  constants(AspectRatio, aspectConstants);
  const AnimatedAspectRatio = pair('SVGAnimatedPreserveAspectRatio', (s, ro) => make(AspectRatio, { el: s.el, ro }));

  // --- Listas ---
  // El elemento de una lista lleva su texto y sabe en que lista esta; la lista se vuelve a leer
  // cuando el atributo cambia por otra via.
  const itemText = item => S.get(item).text();
  const detach = item => {
    const s = S.get(item), list = s.owner;
    if (!list) return;
    const i = list.items.indexOf(item);
    if (i >= 0) list.items.splice(i, 1);
    s.owner = null;
    commit(list);
  };
  const sync = list => {
    const raw = attr(list.el, list.name);
    if (raw === list.raw) return;
    for (const item of list.items) S.get(item).owner = null;
    list.raw = raw;
    list.items = list.type.parse(raw === null ? '' : raw, list).map(item => { S.get(item).owner = list; return item; });
  };
  const commit = list => {
    if (list.items.length) {
      list.raw = list.items.map(itemText).join(' ');
      apply(setAttr, list.el, [list.name, list.raw]);
    } else {
      list.raw = null;
      apply(delAttr, list.el, [list.name]);
    }
  };
  const listType = (name, Item, parse) => {
    const C = iface(name), P = C.prototype, type = { C, parse };
    const read = o => { const s = of(o, C); sync(s); return s; };
    const change = o => { const s = read(o); if (s.ro) readOnly(); return s; };
    const index = (s, i) => {
      i = Number(i) >>> 0;
      if (i >= s.items.length) fail('IndexSizeError', 'The index provided (' + i + ') is greater than or equal to the maximum bound (' + s.items.length + ').');
      return i;
    };
    // Un elemento que ya esta en una lista sale de ella.
    const adopt = (s, item) => {
      if (!(item instanceof Item) || !S.has(item)) throw new TE("parameter 1 is not of type '" + Item.name + "'.");
      // Un valor que refleja un atributo entra como copia.
      if (!S.get(item).text) item = textItem(Item, item.valueAsString, null);
      detach(item);
      const t = S.get(item);
      t.owner = s;
      t.ro = false;
      t.attach(s);
      return item;
    };
    getter(P, 'numberOfItems', function () { return read(this).items.length; });
    getter(P, 'length', function () { return read(this).items.length; });
    method(P, 'getItem', function getItem(i) { const s = read(this); return s.items[index(s, i)]; });
    method(P, 'clear', function clear() {
      const s = change(this);
      for (const item of s.items) S.get(item).owner = null;
      s.items = [];
      commit(s);
    });
    method(P, 'initialize', function initialize(item) {
      const s = change(this);
      item = adopt(s, item);
      for (const old of s.items) S.get(old).owner = null;
      s.items = [item];
      commit(s);
      return item;
    });
    method(P, 'appendItem', function appendItem(item) {
      const s = change(this);
      item = adopt(s, item);
      s.items.push(item);
      commit(s);
      return item;
    });
    method(P, 'insertItemBefore', function insertItemBefore(item, i) {
      const s = change(this);
      item = adopt(s, item);
      s.items.splice(Math.min(Number(i) >>> 0, s.items.length), 0, item);
      commit(s);
      return item;
    });
    method(P, 'replaceItem', function replaceItem(item, i) {
      const s = change(this), at = index(s, i), old = s.items[at];
      if (old === item) return item;
      item = adopt(s, item);
      const now = s.items.indexOf(old);
      S.get(old).owner = null;
      s.items[now] = item;
      commit(s);
      return item;
    });
    method(P, 'removeItem', function removeItem(i) {
      const s = change(this), at = index(s, i), item = s.items[at];
      s.items.splice(at, 1);
      S.get(item).owner = null;
      commit(s);
      return item;
    });
    method(P, Symbol.iterator, function values() { return read(this).items.slice()[Symbol.iterator](); });
    type.create = (el, name, ro, dir) => {
      const state = { el, name, ro, dir, raw: null, items: [], type };
      const target = Object.create(P);
      const list = new Proxy(target, {
        get(t, k, r) {
          if (typeof k === 'string' && /^(0|[1-9]\d*)$/.test(k)) { sync(state); return state.items[k]; }
          return Reflect.get(t, k, r);
        },
      });
      S.set(list, state);
      return list;
    };
    return type;
  };
  // Un elemento de lista de longitud o numero: guarda su texto y avisa a su lista al cambiar.
  const textItem = (Item, text, list, more) => {
    const s = { owner: null, ro: list ? list.ro : false, el: list ? list.el : null, dir: list ? list.dir : 'x', value: text, ...more };
    s.read = () => s.value;
    s.write = t => { s.value = t; if (s.owner) commit(s.owner); };
    s.text = s.read;
    s.attach = l => { s.el = l.el; s.dir = l.dir; };
    return make(Item, s);
  };
  const words = s => s.split(/[\s,]+/).filter(w => w !== '');
  const lengthList = listType('SVGLengthList', SVGLength, (raw, list) => {
    const out = words(raw);
    const bad = out.findIndex(w => !parseLength(w));
    return (bad < 0 ? out : out.slice(0, bad)).map(w => textItem(SVGLength, w, list));
  });
  const numberList = listType('SVGNumberList', SVGNumber, (raw, list) => words(raw).filter(w => Number.isFinite(Number(w))).map(w => textItem(SVGNumber, w, list)));

  // --- Transformaciones ---
  const KINDS = ['', 'matrix', 'translate', 'scale', 'rotate', 'skewX', 'skewY'];
  const ARITY = [[], [6], [1, 2], [1, 2], [1, 3], [1], [1]];
  const SVGTransform = iface('SVGTransform');
  const TP = SVGTransform.prototype;
  constants(SVGTransform, { SVG_TRANSFORM_UNKNOWN: 0, SVG_TRANSFORM_MATRIX: 1, SVG_TRANSFORM_TRANSLATE: 2, SVG_TRANSFORM_SCALE: 3,
    SVG_TRANSFORM_ROTATE: 4, SVG_TRANSFORM_SKEWX: 5, SVG_TRANSFORM_SKEWY: 6 });
  const rad = d => d * Math.PI / 180;
  const values = (type, a) => {
    if (type === 1) return a.slice();
    if (type === 2) return [1, 0, 0, 1, a[0], a[1] || 0];
    if (type === 3) return [a[0], 0, 0, a.length > 1 ? a[1] : a[0], 0, 0];
    if (type === 4) {
      const c = Math.cos(rad(a[0])), s = Math.sin(rad(a[0])), x = a[1] || 0, y = a[2] || 0;
      return [c, s, -s, c, x - c * x + s * y, y - s * x - c * y];
    }
    return type === 5 ? [1, 0, Math.tan(rad(a[0])), 1, 0, 0] : [1, Math.tan(rad(a[0])), 0, 1, 0, 0];
  };
  const newTransform = (type, args, list) => {
    const s = { owner: null, ro: list ? list.ro : false, type, args, matrix: null };
    s.text = () => KINDS[s.type] + '(' + s.args.map(fmt).join(' ') + ')';
    s.attach = () => {};
    return make(SVGTransform, s);
  };
  getter(TP, 'type', function () { return of(this, SVGTransform).type; });
  getter(TP, 'angle', function () { const s = of(this, SVGTransform); return s.type >= 4 ? Math.fround(s.args[0]) : 0; });
  // `matrix` es viva: cambiar `a`..`f` la convierte en una transformacion `matrix`.
  const PARTS = ['a', 'b', 'c', 'd', 'e', 'f'];
  const NATIVE = PARTS.map(k => Object.getOwnPropertyDescriptor(Matrix.prototype, k));
  const fill = s => values(s.type, s.args).forEach((v, i) => apply(NATIVE[i].set, s.matrix, [v]));
  getter(TP, 'matrix', function () {
    const s = of(this, SVGTransform);
    if (s.matrix) return s.matrix;
    const m = new Matrix(values(s.type, s.args));
    PARTS.forEach((k, i) => getter(m, k, () => apply(NATIVE[i].get, m, []), v => {
      if (s.ro) readOnly();
      apply(NATIVE[i].set, m, [finite(v)]);
      s.type = 1;
      s.args = NATIVE.map(d => apply(d.get, m, []));
      if (s.owner) commit(s.owner);
    }));
    return s.matrix = m;
  });
  const assign = (self, type, args) => {
    const s = of(self, SVGTransform);
    if (s.ro) readOnly();
    s.type = type;
    s.args = args;
    if (s.matrix) fill(s);
    if (s.owner) commit(s.owner);
  };
  const need = (args, n) => { if (args.length < n) throw new TE(n + ' arguments required.'); };
  const fromMatrix = m => {
    if (m === null || typeof m !== 'object') throw new TE("parameter 1 is not of type 'SVGMatrix'.");
    const identity = [1, 0, 0, 1, 0, 0];
    return PARTS.map((k, i) => m[k] === undefined ? identity[i] : finite(m[k]));
  };
  method(TP, 'setMatrix', function setMatrix(m) { assign(this, 1, fromMatrix(m)); });
  method(TP, 'setTranslate', function setTranslate(x, y) { need(arguments, 2); assign(this, 2, [finite(x), finite(y)]); });
  method(TP, 'setScale', function setScale(x, y) { need(arguments, 2); assign(this, 3, [finite(x), finite(y)]); });
  method(TP, 'setRotate', function setRotate(a, x, y) { need(arguments, 3); assign(this, 4, [finite(a), finite(x), finite(y)]); });
  method(TP, 'setSkewX', function setSkewX(a) { need(arguments, 1); assign(this, 5, [finite(a)]); });
  method(TP, 'setSkewY', function setSkewY(a) { need(arguments, 1); assign(this, 6, [finite(a)]); });
  const TRANSFORM = /[\s,]*(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/y;
  const transformList = listType('SVGTransformList', SVGTransform, (raw, list) => {
    const out = [];
    TRANSFORM.lastIndex = 0;
    let end = 0;
    for (let m; (m = TRANSFORM.exec(raw)); end = TRANSFORM.lastIndex) {
      const type = KINDS.indexOf(m[1]), args = words(m[2].replace(/(\d)-/g, '$1 -')).map(Number);
      const count = ARITY[type];
      const ok = type === 4 ? args.length === 1 || args.length === 3 : count.includes(args.length);
      if (!ok || !args.every(Number.isFinite)) return [];
      out.push(newTransform(type, args, list));
    }
    // Lo que no se entienda invalida el atributo entero.
    return /^[\s,]*$/.test(raw.slice(end)) ? out : [];
  });
  const TL = transformList.C.prototype;
  method(TL, 'createSVGTransformFromMatrix', function createSVGTransformFromMatrix(m) { of(this, transformList.C); return newTransform(1, fromMatrix(m), null); });
  method(TL, 'consolidate', function consolidate() {
    const list = of(this, transformList.C);
    sync(list);
    if (list.ro) readOnly();
    if (!list.items.length) return null;
    let m = new Matrix();
    for (const item of list.items) { const s = S.get(item); m = m.multiply(new Matrix(values(s.type, s.args))); s.owner = null; }
    const one = newTransform(1, [m.a, m.b, m.c, m.d, m.e, m.f], list);
    S.get(one).owner = list;
    list.items = [one];
    commit(list);
    return one;
  });
  const animatedList = (name, type) => pair(name, (s, ro) => type.create(s.el, s.name, ro, s.dir));
  const AnimatedLengthList = animatedList('SVGAnimatedLengthList', lengthList);
  const AnimatedNumberList = animatedList('SVGAnimatedNumberList', numberList);
  const AnimatedTransformList = animatedList('SVGAnimatedTransformList', transformList);

  // --- Propiedades de cada elemento ---
  const on = (name, prop, f) => {
    const C = g[name];
    if (!C) return;
    getter(C.prototype, prop, function () {
      if (!(this instanceof C)) throw new TE('Illegal invocation');
      return cached(this, prop, () => f(this));
    });
  };
  const lengths = (name, list) => {
    for (const [prop, dir, def] of list) {
      const fallback = typeof def === 'function' ? def : () => def;
      on(name, prop, el => make(AnimatedLength, { el, name: prop, dir, def: fallback }));
    }
  };
  const box = (w, h, x = '0', y = '0') => [['x', 'x', x], ['y', 'y', y], ['width', 'x', w], ['height', 'y', h]];
  lengths('SVGSVGElement', box('100%', '100%'));
  lengths('SVGRectElement', [...box('0', '0'), ['rx', 'x', '0'], ['ry', 'y', '0']]);
  for (const n of ['SVGImageElement', 'SVGUseElement', 'SVGForeignObjectElement', 'SVGPatternElement']) lengths(n, box('0', '0'));
  for (const n of ['SVGMaskElement', 'SVGFilterElement']) lengths(n, box('120%', '120%', '-10%', '-10%'));
  lengths('SVGCircleElement', [['cx', 'x', '0'], ['cy', 'y', '0'], ['r', 'o', '0']]);
  lengths('SVGEllipseElement', [['cx', 'x', '0'], ['cy', 'y', '0'], ['rx', 'x', '0'], ['ry', 'y', '0']]);
  lengths('SVGLineElement', [['x1', 'x', '0'], ['y1', 'y', '0'], ['x2', 'x', '0'], ['y2', 'y', '0']]);
  lengths('SVGLinearGradientElement', [['x1', 'x', '0%'], ['y1', 'y', '0%'], ['x2', 'x', '100%'], ['y2', 'y', '0%']]);
  lengths('SVGRadialGradientElement', [['cx', 'x', '50%'], ['cy', 'y', '50%'], ['r', 'o', '50%'],
    ['fx', 'x', el => attr(el, 'cx') || '50%'], ['fy', 'y', el => attr(el, 'cy') || '50%'], ['fr', 'o', '0%']]);
  lengths('SVGMarkerElement', [['refX', 'x', '0'], ['refY', 'y', '0'], ['markerWidth', 'x', '3'], ['markerHeight', 'y', '3']]);
  // Sin `textLength`, la longitud que tiene el texto.
  lengths('SVGTextContentElement', [['textLength', 'x', el => String(el.getComputedTextLength())]]);
  const enumeration = (name, prop, values, def) => on(name, prop, el => make(AnimatedEnum, { el, name: prop, values, def }));
  const UNIT = ['', 'userSpaceOnUse', 'objectBoundingBox'];
  enumeration('SVGTextContentElement', 'lengthAdjust', ['', 'spacing', 'spacingAndGlyphs'], 1);
  enumeration('SVGGradientElement', 'gradientUnits', UNIT, 2);
  enumeration('SVGGradientElement', 'spreadMethod', ['', 'pad', 'reflect', 'repeat'], 1);
  enumeration('SVGPatternElement', 'patternUnits', UNIT, 2);
  enumeration('SVGPatternElement', 'patternContentUnits', UNIT, 1);
  enumeration('SVGMaskElement', 'maskUnits', UNIT, 2);
  enumeration('SVGMaskElement', 'maskContentUnits', UNIT, 1);
  enumeration('SVGClipPathElement', 'clipPathUnits', UNIT, 1);
  enumeration('SVGFilterElement', 'filterUnits', UNIT, 2);
  enumeration('SVGFilterElement', 'primitiveUnits', UNIT, 1);
  enumeration('SVGMarkerElement', 'markerUnits', ['', 'userSpaceOnUse', 'strokeWidth'], 2);
  for (const n of ['SVGSVGElement', 'SVGSymbolElement', 'SVGMarkerElement', 'SVGPatternElement', 'SVGImageElement', 'SVGViewElement', 'SVGFEImageElement']) {
    on(n, 'preserveAspectRatio', el => make(AnimatedAspectRatio, { el }));
  }
  const numbers = (name, prop) => on(name, prop, el => make(AnimatedNumber, { el, name: prop }));
  numbers('SVGGeometryElement', 'pathLength');
  numbers('SVGStopElement', 'offset');
  const lists = (name, prop, C, dir, source = prop) => on(name, prop, el => make(C, { el, name: source, dir }));
  lists('SVGTextPositioningElement', 'x', AnimatedLengthList, 'x');
  lists('SVGTextPositioningElement', 'y', AnimatedLengthList, 'y');
  lists('SVGTextPositioningElement', 'dx', AnimatedLengthList, 'x');
  lists('SVGTextPositioningElement', 'dy', AnimatedLengthList, 'y');
  lists('SVGTextPositioningElement', 'rotate', AnimatedNumberList, 'o');
  lists('SVGGraphicsElement', 'transform', AnimatedTransformList, 'o');
  lists('SVGGradientElement', 'gradientTransform', AnimatedTransformList, 'o');
  lists('SVGPatternElement', 'patternTransform', AnimatedTransformList, 'o');
  for (const n of ['SVGGradientElement', 'SVGPatternElement', 'SVGUseElement', 'SVGImageElement', 'SVGAElement', 'SVGTextPathElement',
    'SVGFEImageElement', 'SVGMPathElement', 'SVGAnimationElement']) on(n, 'href', el => animString(el, 'href'));
  on('SVGAElement', 'target', el => animString(el, 'target'));
  // El `<svg>` que da el viewport; `null` en el mas externo.
  const EP = g.SVGElement && g.SVGElement.prototype;
  if (EP) getter(EP, 'viewportElement', function () {
    if (!(this instanceof g.SVGElement)) throw new TE('Illegal invocation');
    for (let e = this.parentElement; e; e = e.parentElement) if (e instanceof g.SVGSVGElement) return e;
    return null;
  });
  constants(g.SVGTextContentElement, { LENGTHADJUST_UNKNOWN: 0, LENGTHADJUST_SPACING: 1, LENGTHADJUST_SPACINGANDGLYPHS: 2 });
  constants(g.SVGGradientElement, { SVG_SPREADMETHOD_UNKNOWN: 0, SVG_SPREADMETHOD_PAD: 1, SVG_SPREADMETHOD_REFLECT: 2, SVG_SPREADMETHOD_REPEAT: 3 });
  const units = iface('SVGUnitTypes');
  constants(units, { SVG_UNIT_TYPE_UNKNOWN: 0, SVG_UNIT_TYPE_USERSPACEONUSE: 1, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX: 2 });
  // Fabricas de `<svg>`.
  const SP = g.SVGSVGElement && g.SVGSVGElement.prototype;
  if (!SP) return;
  method(SP, 'createSVGNumber', function createSVGNumber() { return textItem(SVGNumber, '0', null); });
  method(SP, 'createSVGLength', function createSVGLength() { return textItem(SVGLength, '0', null); });
  method(SP, 'createSVGTransform', function createSVGTransform() { return newTransform(1, [1, 0, 0, 1, 0, 0], null); });
  method(SP, 'createSVGTransformFromMatrix', function createSVGTransformFromMatrix(m) { return newTransform(1, fromMatrix(m), null); });
}
