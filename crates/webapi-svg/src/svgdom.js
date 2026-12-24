// Valores animables de SVG: `SVGAnimatedLength`, numeros, enumeraciones, listas y
// transformaciones, todos sobre el atributo (leer lo interpreta, escribir lo cambia). Sin
// animaciones SMIL, `animVal` es lo mismo que `baseVal`, de solo lectura.
// No soportado: `points` y `marker.orient`.
(viewport, animString, later, ran, classOf, member, constantsOf, capture) => {
  'use strict';
  const g = globalThis;
  const getAttr = Element.prototype.getAttribute, setAttr = Element.prototype.setAttribute, delAttr = Element.prototype.removeAttribute;
  const TE = TypeError, DE = g.DOMException, Matrix = g.DOMMatrix, apply = Reflect.apply;
  // Los miembros se llaman cuando ya ha corrido la pagina: lo que usan se toma ahora, y los estados
  // y las listas internas no pasan por nada que ella pueda cambiar.
  const call = f => (o, ...a) => apply(f, o, a);
  const O = Object, dp = O.defineProperty, create = O.create, gopd = O.getOwnPropertyDescriptor, setProto = O.setPrototypeOf, keysOf = O.keys, Sym = Symbol;
  const Num = Number, Str = String, isFin = Number.isFinite, fround = Math.fround, { cos, sin, tan, sqrt, min, PI } = Math, parseF = parseFloat;
  const toPrecision = call(Num.prototype.toPrecision), lower = call(Str.prototype.toLowerCase), upper = call(Str.prototype.toUpperCase), codeAt = call(Str.prototype.charCodeAt), slice = call(Str.prototype.slice), trim = call(Str.prototype.trim);
  const exec = call(RegExp.prototype.exec), values$ = Array.prototype.values, get$ = Reflect.get, MapC = Map, mapGet = call(Map.prototype.get), mapSet = call(Map.prototype.set), P$ = Proxy;
  const bare = () => setProto([], null);
  const each = (a, f) => { for (let i = 0; i < a.length; i++) f(a[i], i); };
  const push = (a, x) => { a[a.length] = x; };
  const indexOf = (a, x) => { for (let i = 0; i < a.length; i++) if (a[i] === x) return i; return -1; };
  const insert = (a, i, x) => { for (let j = a.length; j > i; j--) a[j] = a[j - 1]; a[i] = x; };
  const removeAt = (a, i) => { for (let j = i; j < a.length - 1; j++) a[j] = a[j + 1]; a.length -= 1; };
  const keep = m => { dp(m, 'get', { __proto__: null, value: m.get }); dp(m, 'set', { __proto__: null, value: m.set }); dp(m, 'has', { __proto__: null, value: m.has }); return m; };
  const space = c => c === 32 || (c >= 9 && c <= 13) || c === 160;
  // Las palabras de `s`, separadas por espacios o comas.
  const words = s => {
    const out = bare();
    let from = -1;
    for (let i = 0; i <= s.length; i++) {
      const c = i < s.length ? codeAt(s, i) : 32;
      if (space(c) || c === 44) { if (from >= 0) push(out, slice(s, from, i)); from = -1; } else if (from < 0) from = i;
    }
    return out;
  };
  const blank = s => words(s).length === 0;
  const attr = (el, n) => apply(getAttr, el, [n]);
  const fail = (name, msg) => { throw new DE(msg, name); };
  const readOnly = () => fail('NoModificationAllowedError', 'This object is read-only.');
  const finite = v => { v = Num(v); if (!isFin(v)) throw new TE('The provided float value is non-finite.'); return v; };
  // Como los `float` de los demas navegadores: 6 cifras.
  const fmt = v => Str(Num(toPrecision(fround(v), 6)) || 0);
  const method = (o, name, f) => dp(o, name, { __proto__: null, value: f, writable: true, enumerable: true, configurable: true });
  const getter = (o, name, get, set) => dp(o, name, { __proto__: null, get, set, enumerable: true, configurable: true });
  const constants = (C, values) => {
    if (!C) return;
    const names = keysOf(values), owners = [C, C.prototype];
    for (let i = 0; i < names.length; i++) {
      for (let j = 0; j < 2; j++) dp(owners[j], names[i], { __proto__: null, value: values[names[i]], enumerable: true });
    }
  };
  // Estado de cada objeto de valor; `of` rechaza los que no lo son.
  const S = keep(new WeakMap());
  const of = (o, C) => { const s = S.get(o); if (!s || !(o instanceof C)) throw new TE('Illegal invocation'); return s; };
  const make = (C, state) => { const o = create(C.prototype); S.set(o, state); return o; };
  // Un objeto por elemento y propiedad, el mismo en cada lectura.
  const CACHE = keep(new WeakMap());
  const cached = (el, key, f) => {
    let m = CACHE.get(el);
    if (!m) CACHE.set(el, m = new MapC());
    let v = mapGet(m, key);
    if (v === undefined) mapSet(m, key, v = f());
    return v;
  };

  const PARTS = ['a', 'b', 'c', 'd', 'e', 'f'];
  const NATIVE = PARTS.map(k => gopd(Matrix.prototype, k)), multiply = Matrix.prototype.multiply;
  // Las interfaces propias. Con sus prototipos se crean al primer uso de cualquiera (ver `build`):
  // estan en el global desde ahora, en este orden.
  const NAMES = ['SVGLength', 'SVGNumber', 'SVGAnimatedLength', 'SVGAnimatedNumber', 'SVGAnimatedEnumeration', 'SVGPreserveAspectRatio',
    'SVGAnimatedPreserveAspectRatio', 'SVGLengthList', 'SVGNumberList', 'SVGTransform', 'SVGTransformList', 'SVGAnimatedLengthList',
    'SVGAnimatedNumberList', 'SVGAnimatedTransformList', 'SVGUnitTypes'];
  let built;
  const loaded = () => built || (built = build());
  each(NAMES, name => later(g, name, () => loaded()[name]));

  // Las clases. Corre cuando ya ha corrido la pagina: nada de `for of`, desestructurar ni buscar
  // metodos en prototipos que ella pueda cambiar.
  const build = () => {
    const classes = { __proto__: null };
    const iface = name => {
      const C = { [name]: class { constructor() { throw new TE('Illegal constructor'); } } }[name];
      dp(C.prototype, Sym.toStringTag, { __proto__: null, value: name, configurable: true });
      classes[name] = C;
      return C;
    };
    // --- Longitudes ---
    const UNITS = ['', '', '%', 'em', 'ex', 'px', 'cm', 'mm', 'in', 'pt', 'pc'];
    const LENGTH = /^\s*([+-]?(?:\d+\.?\d*|\.\d+)(?:e[+-]?\d+)?)(%|em|ex|px|cm|mm|in|pt|pc)?\s*$/i;
    // Valor y unidad de una longitud escrita.
    const parseLength = s => {
      const m = exec(LENGTH, s);
      if (!m) return null;
      let unit = 1;
      if (m[2]) { const u = lower(m[2]); for (unit = 2; UNITS[unit] !== u; unit++); }
      return { __proto__: null, n: Num(m[1]), u: unit };
    };
    // Pixeles por unidad; los porcentajes van contra el viewport en la direccion `dir`.
    const factor = (s, unit) => {
      if (unit === 1 || unit === 5) return 1;
      if (unit >= 6) return [96 / 2.54, 96 / 25.4, 96, 96 / 72, 16][unit - 6];
      const box = s.el ? viewport(s.el) : null, w = box ? box[0] : 0, h = box ? box[1] : 0, em = box ? box[2] : 16;
      if (unit === 3) return em;
      if (unit === 4) return em / 2;
      return (s.dir === 'x' ? w : s.dir === 'y' ? h : sqrt((w * w + h * h) / 2)) / 100;
    };
    const SVGLength = iface('SVGLength');
    const LP = SVGLength.prototype;
    const ZERO = { __proto__: null, n: 0, u: 1 };
    const current = s => parseLength(s.read()) || ZERO;
    const write = (s, text) => { if (s.ro) readOnly(); s.write(text); };
    getter(LP, 'unitType', function () { return current(of(this, SVGLength)).u; });
    getter(LP, 'value', function () {
      const s = of(this, SVGLength), c = current(s);
      return fround(c.n * factor(s, c.u));
    }, function (v) {
      const s = of(this, SVGLength), u = current(s).u, f = factor(s, u);
      v = finite(v);
      write(s, fmt(f ? v / f : 0) + UNITS[u]);
    });
    getter(LP, 'valueInSpecifiedUnits', function () { return fround(current(of(this, SVGLength)).n); },
      function (v) { const s = of(this, SVGLength); write(s, fmt(finite(v)) + UNITS[current(s).u]); });
    const asString = function () { const c = current(of(this, SVGLength)); return fmt(c.n) + UNITS[c.u]; };
    getter(LP, 'valueAsString', asString, function (v) {
      const s = of(this, SVGLength), p = parseLength(Str(v));
      if (!p) fail('SyntaxError', "The value provided ('" + v + "') is invalid.");
      write(s, fmt(p.n) + UNITS[p.u]);
    });
    const unitArg = u => { u = Num(u) >>> 0; if (u < 1 || u > 10) fail('NotSupportedError', 'Cannot set value with unknown or invalid units (' + u + ').'); return u; };
    method(LP, 'newValueSpecifiedUnits', function newValueSpecifiedUnits(unit, v) {
      const s = of(this, SVGLength);
      if (arguments.length < 2) throw new TE('2 arguments required.');
      const u = unitArg(unit);
      write(s, fmt(finite(v)) + UNITS[u]);
    });
    method(LP, 'convertToSpecifiedUnits', function convertToSpecifiedUnits(unit) {
      const s = of(this, SVGLength), u = unitArg(unit), c = current(s), f = factor(s, u);
      write(s, fmt(f ? c.n * factor(s, c.u) / f : 0) + UNITS[u]);
    });
    constants(SVGLength, { __proto__: null, SVG_LENGTHTYPE_UNKNOWN: 0, SVG_LENGTHTYPE_NUMBER: 1, SVG_LENGTHTYPE_PERCENTAGE: 2, SVG_LENGTHTYPE_EMS: 3, SVG_LENGTHTYPE_EXS: 4,
      SVG_LENGTHTYPE_PX: 5, SVG_LENGTHTYPE_CM: 6, SVG_LENGTHTYPE_MM: 7, SVG_LENGTHTYPE_IN: 8, SVG_LENGTHTYPE_PT: 9, SVG_LENGTHTYPE_PC: 10 });

    // --- Numeros ---
    const numberOf = text => {
      const t = trim(text), n = parseF(t);
      return isFin(n) ? fround(t.length && t[t.length - 1] === '%' ? n / 100 : n) : 0;
    };
    const SVGNumber = iface('SVGNumber');
    getter(SVGNumber.prototype, 'value', function () { return numberOf(of(this, SVGNumber).read()); },
      function (v) { write(of(this, SVGNumber), fmt(finite(v))); });

    // --- Pares `baseVal`/`animVal` de un valor ---
    const pair = (name, build) => {
      const C = iface(name);
      getter(C.prototype, 'baseVal', function () { const s = of(this, C); return s.base || (s.base = build(s, false)); });
      getter(C.prototype, 'animVal', function () { const s = of(this, C); return s.anim || (s.anim = build(s, true)); });
      return C;
    };
    const backed = (el, name, def, dir, ro) => ({
      __proto__: null, el, dir, ro, owner: null,
      read: () => { const v = attr(el, name); return v === null || !parseLength(v) ? def(el) : v; },
      write: t => apply(setAttr, el, [name, t]),
    });
    const AnimatedLength = pair('SVGAnimatedLength', (s, ro) => make(SVGLength, backed(s.el, s.name, s.def, s.dir, ro)));
    const AnimatedNumber = iface('SVGAnimatedNumber');
    const animatedNumber = function () { const s = of(this, AnimatedNumber); return numberOf(attr(s.el, s.name) || ''); };
    getter(AnimatedNumber.prototype, 'baseVal', animatedNumber, function (v) { const s = of(this, AnimatedNumber); apply(setAttr, s.el, [s.name, fmt(finite(v))]); });
    getter(AnimatedNumber.prototype, 'animVal', function () { return apply(animatedNumber, this, []); });
    const AnimatedEnum = iface('SVGAnimatedEnumeration');
    const animatedEnum = function () {
      const s = of(this, AnimatedEnum), i = indexOf(s.values, attr(s.el, s.name));
      return i > 0 ? i : s.def;
    };
    getter(AnimatedEnum.prototype, 'baseVal', animatedEnum, function (v) {
      const s = of(this, AnimatedEnum), i = Num(v) >>> 0;
      if (i < 1 || i >= s.values.length) throw new TE('The enumeration value provided (' + v + ') is out of range.');
      apply(setAttr, s.el, [s.name, s.values[i]]);
    });
    getter(AnimatedEnum.prototype, 'animVal', function () { return apply(animatedEnum, this, []); });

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
    const aspectConstants = { __proto__: null, SVG_PRESERVEASPECTRATIO_UNKNOWN: 0, SVG_MEETORSLICE_UNKNOWN: 0, SVG_MEETORSLICE_MEET: 1, SVG_MEETORSLICE_SLICE: 2 };
    for (let i = 1; i < ALIGN.length; i++) aspectConstants['SVG_PRESERVEASPECTRATIO_' + upper(ALIGN[i])] = i;
    constants(AspectRatio, aspectConstants);
    const AnimatedAspectRatio = pair('SVGAnimatedPreserveAspectRatio', (s, ro) => make(AspectRatio, { el: s.el, ro }));

    // --- Listas ---
    // El elemento de una lista lleva su texto y sabe en que lista esta; la lista se vuelve a leer
    // cuando el atributo cambia por otra via.
    const itemText = item => S.get(item).text();
    const detach = item => {
      const s = S.get(item), list = s.owner;
      if (!list) return;
      const i = indexOf(list.items, item);
      if (i >= 0) removeAt(list.items, i);
      s.owner = null;
      commit(list);
    };
    const sync = list => {
      const raw = attr(list.el, list.name);
      if (raw === list.raw) return;
      each(list.items, item => { S.get(item).owner = null; });
      list.raw = raw;
      list.items = list.type.parse(raw === null ? '' : raw, list);
      each(list.items, item => { S.get(item).owner = list; });
    };
    const commit = list => {
      if (list.items.length) {
        let raw = itemText(list.items[0]);
        for (let i = 1; i < list.items.length; i++) raw += ' ' + itemText(list.items[i]);
        list.raw = raw;
        apply(setAttr, list.el, [list.name, raw]);
      } else {
        list.raw = null;
        apply(delAttr, list.el, [list.name]);
      }
    };
    const only = item => { const a = bare(); a[0] = item; return a; };
    const listType = (name, Item, parse) => {
      const C = iface(name), P = C.prototype, type = { __proto__: null, C, parse };
      const read = o => { const s = of(o, C); sync(s); return s; };
      const change = o => { const s = read(o); if (s.ro) readOnly(); return s; };
      const index = (s, i) => {
        i = Num(i) >>> 0;
        if (i >= s.items.length) fail('IndexSizeError', 'The index provided (' + i + ') is greater than or equal to the maximum bound (' + s.items.length + ').');
        return i;
      };
      // Un elemento que ya esta en una lista sale de ella.
      const adopt = (s, item) => {
        if (!(item instanceof Item) || !S.has(item)) throw new TE("parameter 1 is not of type '" + Item.name + "'.");
        // Un valor que refleja un atributo entra como copia.
        if (!S.get(item).text) item = textItem(Item, apply(asString, item, []), null);
        detach(item);
        const t = S.get(item);
        t.owner = s;
        t.ro = false;
        t.attach(s);
        return item;
      };
      const length = function () { return read(this).items.length; };
      getter(P, 'numberOfItems', length);
      getter(P, 'length', function () { return apply(length, this, []); });
      method(P, 'getItem', function getItem(i) { const s = read(this); return s.items[index(s, i)]; });
      method(P, 'clear', function clear() {
        const s = change(this);
        each(s.items, item => { S.get(item).owner = null; });
        s.items = bare();
        commit(s);
      });
      method(P, 'initialize', function initialize(item) {
        const s = change(this);
        item = adopt(s, item);
        each(s.items, old => { S.get(old).owner = null; });
        s.items = only(item);
        commit(s);
        return item;
      });
      method(P, 'appendItem', function appendItem(item) {
        const s = change(this);
        item = adopt(s, item);
        push(s.items, item);
        commit(s);
        return item;
      });
      method(P, 'insertItemBefore', function insertItemBefore(item, i) {
        const s = change(this);
        item = adopt(s, item);
        insert(s.items, min(Num(i) >>> 0, s.items.length), item);
        commit(s);
        return item;
      });
      method(P, 'replaceItem', function replaceItem(item, i) {
        const s = change(this), at = index(s, i), old = s.items[at];
        if (old === item) return item;
        item = adopt(s, item);
        const now = indexOf(s.items, old);
        S.get(old).owner = null;
        s.items[now] = item;
        commit(s);
        return item;
      });
      method(P, 'removeItem', function removeItem(i) {
        const s = change(this), at = index(s, i), item = s.items[at];
        removeAt(s.items, at);
        S.get(item).owner = null;
        commit(s);
        return item;
      });
      // La pagina recorre una copia, con su propio iterador.
      method(P, Sym.iterator, function values() {
        const items = read(this).items, out = [];
        each(items, (item, i) => dp(out, i, { __proto__: null, value: item, writable: true, enumerable: true, configurable: true }));
        return apply(values$, out, []);
      });
      type.create = (el, name, ro, dir) => {
        const state = { __proto__: null, el, name, ro, dir, raw: null, items: bare(), type };
        const target = create(P);
        const list = new P$(target, {
          __proto__: null,
          get(t, k, r) {
            if (typeof k === 'string' && exec(/^(0|[1-9]\d*)$/, k)) { sync(state); return state.items[k]; }
            return get$(t, k, r);
          },
        });
        S.set(list, state);
        return list;
      };
      return type;
    };
    // Un elemento de lista de longitud o numero: guarda su texto y avisa a su lista al cambiar.
    const textItem = (Item, text, list) => {
      const s = { __proto__: null, owner: null, ro: list ? list.ro : false, el: list ? list.el : null, dir: list ? list.dir : 'x', value: text };
      s.read = () => s.value;
      s.write = t => { s.value = t; if (s.owner) commit(s.owner); };
      s.text = s.read;
      s.attach = l => { s.el = l.el; s.dir = l.dir; };
      return make(Item, s);
    };
    const lengthList = listType('SVGLengthList', SVGLength, (raw, list) => {
      const all = words(raw), out = bare();
      for (let i = 0; i < all.length && parseLength(all[i]); i++) push(out, textItem(SVGLength, all[i], list));
      return out;
    });
    const numberList = listType('SVGNumberList', SVGNumber, (raw, list) => {
      const out = bare();
      each(words(raw), w => { if (isFin(Num(w))) push(out, textItem(SVGNumber, w, list)); });
      return out;
    });

    // --- Transformaciones ---
    const KINDS = ['', 'matrix', 'translate', 'scale', 'rotate', 'skewX', 'skewY'];
    const ARITY = [[], [6], [1, 2], [1, 2], [1, 3], [1], [1]];
    const SVGTransform = iface('SVGTransform');
    const TP = SVGTransform.prototype;
    constants(SVGTransform, { __proto__: null, SVG_TRANSFORM_UNKNOWN: 0, SVG_TRANSFORM_MATRIX: 1, SVG_TRANSFORM_TRANSLATE: 2, SVG_TRANSFORM_SCALE: 3,
      SVG_TRANSFORM_ROTATE: 4, SVG_TRANSFORM_SKEWX: 5, SVG_TRANSFORM_SKEWY: 6 });
    const rad = d => d * PI / 180;
    const values = (type, a) => {
      if (type === 1) return [a[0], a[1], a[2], a[3], a[4], a[5]];
      if (type === 2) return [1, 0, 0, 1, a[0], a.length > 1 && a[1] ? a[1] : 0];
      if (type === 3) return [a[0], 0, 0, a.length > 1 ? a[1] : a[0], 0, 0];
      if (type === 4) {
        const c = cos(rad(a[0])), s = sin(rad(a[0])), x = a.length > 2 ? a[1] || 0 : 0, y = a.length > 2 ? a[2] || 0 : 0;
        return [c, s, -s, c, x - c * x + s * y, y - s * x - c * y];
      }
      return type === 5 ? [1, 0, tan(rad(a[0])), 1, 0, 0] : [1, tan(rad(a[0])), 0, 1, 0, 0];
    };
    const list = a => { const out = bare(); for (let i = 0; i < a.length; i++) out[i] = a[i]; return out; };
    const transformText = s => {
      let out = KINDS[s.type] + '(';
      for (let i = 0; i < s.args.length; i++) out += (i ? ' ' : '') + fmt(s.args[i]);
      return out + ')';
    };
    const newTransform = (type, args, owner) => {
      const s = { __proto__: null, owner: null, ro: owner ? owner.ro : false, type, args: list(args), matrix: null };
      s.text = () => transformText(s);
      s.attach = () => {};
      return make(SVGTransform, s);
    };
    getter(TP, 'type', function () { return of(this, SVGTransform).type; });
    getter(TP, 'angle', function () { const s = of(this, SVGTransform); return s.type >= 4 ? fround(s.args[0]) : 0; });
    // `matrix` es viva: cambiar `a`..`f` la convierte en una transformacion `matrix`.
    const readPart = (m, i) => apply(NATIVE[i].get, m, []);
    const writePart = (m, i, v) => apply(NATIVE[i].set, m, [v]);
    const matrixOf = v => { const m = new Matrix(); for (let i = 0; i < 6; i++) writePart(m, i, v[i]); return m; };
    getter(TP, 'matrix', function () {
      const s = of(this, SVGTransform);
      if (s.matrix) return s.matrix;
      const m = matrixOf(values(s.type, s.args));
      each(PARTS, (k, i) => getter(m, k, () => readPart(m, i), v => {
        if (s.ro) readOnly();
        writePart(m, i, finite(v));
        s.type = 1;
        s.args = list([readPart(m, 0), readPart(m, 1), readPart(m, 2), readPart(m, 3), readPart(m, 4), readPart(m, 5)]);
        if (s.owner) commit(s.owner);
      }));
      return s.matrix = m;
    });
    const assign = (self, type, args) => {
      const s = of(self, SVGTransform);
      if (s.ro) readOnly();
      s.type = type;
      s.args = list(args);
      if (s.matrix) { const v = values(s.type, s.args); for (let i = 0; i < 6; i++) writePart(s.matrix, i, v[i]); }
      if (s.owner) commit(s.owner);
    };
    const need = (args, n) => { if (args.length < n) throw new TE(n + ' arguments required.'); };
    const fromMatrix = m => {
      if (m === null || typeof m !== 'object') throw new TE("parameter 1 is not of type 'SVGMatrix'.");
      const identity = [1, 0, 0, 1, 0, 0], out = [1, 0, 0, 1, 0, 0];
      for (let i = 0; i < 6; i++) { const v = m[PARTS[i]]; out[i] = v === undefined ? identity[i] : finite(v); }
      return out;
    };
    method(TP, 'setMatrix', function setMatrix(m) { assign(this, 1, fromMatrix(m)); });
    method(TP, 'setTranslate', function setTranslate(x, y) { need(arguments, 2); assign(this, 2, [finite(x), finite(y)]); });
    method(TP, 'setScale', function setScale(x, y) { need(arguments, 2); assign(this, 3, [finite(x), finite(y)]); });
    method(TP, 'setRotate', function setRotate(a, x, y) { need(arguments, 3); assign(this, 4, [finite(a), finite(x), finite(y)]); });
    method(TP, 'setSkewX', function setSkewX(a) { need(arguments, 1); assign(this, 5, [finite(a)]); });
    method(TP, 'setSkewY', function setSkewY(a) { need(arguments, 1); assign(this, 6, [finite(a)]); });
    const TRANSFORM = /[\s,]*(matrix|translate|scale|rotate|skewX|skewY)\s*\(([^)]*)\)/y;
    // `translate(1-2)` separa los numeros sin espacio.
    const spaced = s => {
      let out = '';
      for (let i = 0; i < s.length; i++) out += s[i] === '-' && i && s[i - 1] >= '0' && s[i - 1] <= '9' ? ' -' : s[i];
      return out;
    };
    const transformList = listType('SVGTransformList', SVGTransform, (raw, owner) => {
      const out = bare();
      TRANSFORM.lastIndex = 0;
      let end = 0;
      for (let m; (m = exec(TRANSFORM, raw)); end = TRANSFORM.lastIndex) {
        const type = indexOf(KINDS, m[1]), args = words(spaced(m[2]));
        let ok = type === 4 ? args.length === 1 || args.length === 3 : indexOf(ARITY[type], args.length) >= 0;
        for (let i = 0; i < args.length; i++) { args[i] = Num(args[i]); if (!isFin(args[i])) ok = false; }
        if (!ok) return bare();
        push(out, newTransform(type, args, owner));
      }
      // Lo que no se entienda invalida el atributo entero.
      return blank(slice(raw, end)) ? out : bare();
    });
    const TL = transformList.C.prototype;
    method(TL, 'createSVGTransformFromMatrix', function createSVGTransformFromMatrix(m) { of(this, transformList.C); return newTransform(1, fromMatrix(m), null); });
    method(TL, 'consolidate', function consolidate() {
      const owner = of(this, transformList.C);
      sync(owner);
      if (owner.ro) readOnly();
      if (!owner.items.length) return null;
      let m = new Matrix();
      each(owner.items, item => { const s = S.get(item); m = apply(multiply, m, [matrixOf(values(s.type, s.args))]); s.owner = null; });
      const one = newTransform(1, [readPart(m, 0), readPart(m, 1), readPart(m, 2), readPart(m, 3), readPart(m, 4), readPart(m, 5)], owner);
      S.get(one).owner = owner;
      owner.items = only(one);
      commit(owner);
      return one;
    });
    const animatedList = (name, type) => pair(name, (s, ro) => type.create(s.el, s.name, ro, s.dir));
    const AnimatedLengthList = animatedList('SVGAnimatedLengthList', lengthList);
    const AnimatedNumberList = animatedList('SVGAnimatedNumberList', numberList);
    const AnimatedTransformList = animatedList('SVGAnimatedTransformList', transformList);

    const units = iface('SVGUnitTypes');
    constants(units, { __proto__: null, SVG_UNIT_TYPE_UNKNOWN: 0, SVG_UNIT_TYPE_USERSPACEONUSE: 1, SVG_UNIT_TYPE_OBJECTBOUNDINGBOX: 2 });
    // Para las fabricas de `<svg>`.
    classes.number = () => textItem(SVGNumber, '0', null);
    classes.length = () => textItem(SVGLength, '0', null);
    classes.transform = () => newTransform(1, [1, 0, 0, 1, 0, 0], null);
    classes.fromMatrix = m => newTransform(1, fromMatrix(m), null);
    ran('svgdom', classes);
    return classes;
  };

  // --- Propiedades de cada elemento ---
  // Las interfaces de elemento no se construyen aqui (ver `completers`).
  const on = (name, prop, f) => {
    member(name, prop, false, function () {
      if (!(this instanceof classOf(name))) throw new TE('Illegal invocation');
      return cached(this, prop, () => f(this));
    });
  };
  const lengths = (name, list) => {
    for (const [prop, dir, def] of list) {
      const fallback = typeof def === 'function' ? def : () => def;
      on(name, prop, el => make(loaded().SVGAnimatedLength, { __proto__: null, el, name: prop, dir, def: fallback, base: null, anim: null }));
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
  const own = { __proto__: null };
  capture('SVGTextContentElement', 'getComputedTextLength', own, 'measure');
  lengths('SVGTextContentElement', [['textLength', 'x', el => Str(apply(own.measure, el, []))]]);
  const enumeration = (name, prop, values, def) => on(name, prop, el => make(loaded().SVGAnimatedEnumeration, { __proto__: null, el, name: prop, values, def }));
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
    on(n, 'preserveAspectRatio', el => make(loaded().SVGAnimatedPreserveAspectRatio, { __proto__: null, el }));
  }
  const numbers = (name, prop) => on(name, prop, el => make(loaded().SVGAnimatedNumber, { __proto__: null, el, name: prop }));
  numbers('SVGGeometryElement', 'pathLength');
  numbers('SVGStopElement', 'offset');
  const lists = (name, prop, C, dir, source = prop) => on(name, prop, el => make(loaded()[C], { __proto__: null, el, name: source, dir, base: null, anim: null }));
  lists('SVGTextPositioningElement', 'x', 'SVGAnimatedLengthList', 'x');
  lists('SVGTextPositioningElement', 'y', 'SVGAnimatedLengthList', 'y');
  lists('SVGTextPositioningElement', 'dx', 'SVGAnimatedLengthList', 'x');
  lists('SVGTextPositioningElement', 'dy', 'SVGAnimatedLengthList', 'y');
  lists('SVGTextPositioningElement', 'rotate', 'SVGAnimatedNumberList', 'o');
  lists('SVGGraphicsElement', 'transform', 'SVGAnimatedTransformList', 'o');
  lists('SVGGradientElement', 'gradientTransform', 'SVGAnimatedTransformList', 'o');
  lists('SVGPatternElement', 'patternTransform', 'SVGAnimatedTransformList', 'o');
  for (const n of ['SVGGradientElement', 'SVGPatternElement', 'SVGUseElement', 'SVGImageElement', 'SVGAElement', 'SVGTextPathElement',
    'SVGFEImageElement', 'SVGMPathElement', 'SVGAnimationElement', 'SVGScriptElement']) on(n, 'href', el => animString(el, 'href'));
  on('SVGAElement', 'target', el => animString(el, 'target'));
  // El `<svg>` que da el viewport; `null` en el mas externo.
  const parentOf = gopd(g.Node.prototype, 'parentElement') || gopd(g.Element.prototype, 'parentElement');
  member('SVGElement', 'viewportElement', false, function () {
    if (!(this instanceof classOf('SVGElement'))) throw new TE('Illegal invocation');
    for (let e = apply(parentOf.get, this, []); e; e = apply(parentOf.get, e, [])) if (e instanceof classOf('SVGSVGElement')) return e;
    return null;
  });
  constantsOf('SVGTextContentElement', { LENGTHADJUST_UNKNOWN: 0, LENGTHADJUST_SPACING: 1, LENGTHADJUST_SPACINGANDGLYPHS: 2 });
  constantsOf('SVGGradientElement', { SVG_SPREADMETHOD_UNKNOWN: 0, SVG_SPREADMETHOD_PAD: 1, SVG_SPREADMETHOD_REFLECT: 2, SVG_SPREADMETHOD_REPEAT: 3 });
  // Fabricas de `<svg>`.
  const factory = (name, f) => member('SVGSVGElement', name, true, f);
  factory('createSVGNumber', function createSVGNumber() { return loaded().number(); });
  factory('createSVGLength', function createSVGLength() { return loaded().length(); });
  factory('createSVGTransform', function createSVGTransform() { return loaded().transform(); });
  factory('createSVGTransformFromMatrix', function createSVGTransformFromMatrix(m) { return loaded().fromMatrix(m); });
}
