//! `DOMMatrix`, `DOMMatrixReadOnly` y `DOMPoint` (Geometry Interfaces), escritos en el propio
//! lenguaje de las paginas: son calculo puro, sin estado del anfitrion.
//!
//! No soportado: la lista de transformaciones del constructor solo admite `none`, `matrix()`,
//! `matrix3d()`, `translate*()`, `scale*()`, `rotate()`, `rotateZ()` y `skew*()` con px, grados o
//! radianes; `rotateAxisAngle` y `skew*Self` no existen.

use rsm_js::{Runtime, Value};
use rsm_webapi_core::cx::{Cx, Res};

const SOURCE: &str = r#"(function (classOf, member) { 'use strict';
const K = ['m11','m12','m13','m14','m21','m22','m23','m24','m31','m32','m33','m34','m41','m42','m43','m44'];
const ID = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
// Los metodos se llaman cuando ya ha corrido la pagina: lo que usan se toma ahora, y ni los
// estados ni las listas internas pasan por nada que ella pueda cambiar.
const apply = Reflect.apply, create = Object.create, dp = Object.defineProperty, TE = TypeError, DE = globalThis.DOMException;
const Num = Number, Str = String, num = parseFloat, finite = isFinite, F32 = Float32Array, F64 = Float64Array;
const { cos, sin, tan, PI } = Math;
const call = f => (o, ...a) => apply(f, o, a);
const trim = call(Str.prototype.trim), lower = call(Str.prototype.toLowerCase), codeAt = call(Str.prototype.charCodeAt), slice = call(Str.prototype.slice), exec = call(RegExp.prototype.exec);
const S = new WeakMap();
dp(S, 'get', { __proto__: null, value: S.get }); dp(S, 'set', { __proto__: null, value: S.set });
const get = m => { const v = S.get(m); if (!v) throw new TE('Illegal invocation'); return v; };
const copy = v => [v[0],v[1],v[2],v[3], v[4],v[5],v[6],v[7], v[8],v[9],v[10],v[11], v[12],v[13],v[14],v[15]];
const state = (v, flat) => ({ __proto__: null, v, flat });
// Los que se pueden escribir (`DOMPoint`, `DOMMatrix`): al clonar, cada uno sale de su interfaz.
const MUTABLE = new WeakSet();
dp(MUTABLE, 'add', { __proto__: null, value: MUTABLE.add }); dp(MUTABLE, 'has', { __proto__: null, value: MUTABLE.has });
const mul = (a, b) => { const o = copy(ID); for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) { let s = 0; for (let k = 0; k < 4; k++) s += b[r * 4 + k] * a[k * 4 + c]; o[r * 4 + c] = s; } return o; };
const from6 = v => [v[0],v[1],0,0, v[2],v[3],0,0, 0,0,1,0, v[4],v[5],0,1];
const unit = (s, u) => s.length >= u.length && slice(s, s.length - u.length) === u;
const angle = s => { const n = num(s); return unit(s, 'rad') && !unit(s, 'grad') ? n : unit(s, 'turn') ? n * 2 * PI : unit(s, 'grad') ? n * PI / 200 : n * PI / 180; };
const rot = a => { const c = cos(a), s = sin(a); return [c,s,0,0, -s,c,0,0, 0,0,1,0, 0,0,0,1]; };
const tr = (x, y, z) => [1,0,0,0, 0,1,0,0, 0,0,1,0, x,y,z,1];
const sc = (x, y, z) => [x,0,0,0, 0,y,0,0, 0,0,z,0, 0,0,0,1];
const bad = () => { throw new DE("Failed to parse the transform list.", 'SyntaxError'); };
// Los argumentos, separados por espacios o comas.
const words = s => {
  const out = [];
  let from = -1, n = 0;
  for (let i = 0; i <= s.length; i++) {
    const c = i < s.length ? codeAt(s, i) : 32;
    if (c === 32 || c === 44 || (c >= 9 && c <= 13)) {
      if (from >= 0) dp(out, n++, { __proto__: null, value: slice(s, from, i), writable: true, enumerable: true, configurable: true });
      from = -1;
    } else if (from < 0) from = i;
  }
  return out;
};
function parse(text) {
  let m = copy(ID), flat = true; const t = trim(Str(text));
  if (t === '' || t === 'none') return state(m, true);
  const re = /([a-zA-Z0-9]+)\(([^)]*)\)\s*/y; let at = 0, f;
  while (at < t.length) {
    re.lastIndex = at; f = exec(re, t); if (!f) bad(); at = re.lastIndex;
    const a = words(f[2]), n = [];
    for (let i = 0; i < a.length; i++) { const v = num(a[i]); if (v !== v) bad(); dp(n, i, { __proto__: null, value: v }); }
    const n0 = n.length > 0 ? n[0] : undefined, n1 = n.length > 1 ? n[1] : undefined, n2 = n.length > 2 ? n[2] : undefined;
    const name = lower(f[1]);
    let x;
    switch (name) {
      case 'matrix': if (n.length !== 6) bad(); x = from6(n); break;
      case 'matrix3d': if (n.length !== 16) bad(); x = copy(n); flat = false; break;
      case 'translate': x = tr(n0, n1 || 0, 0); break;
      case 'translatex': x = tr(n0, 0, 0); break;
      case 'translatey': x = tr(0, n0, 0); break;
      case 'translatez': x = tr(0, 0, n0); flat = false; break;
      case 'translate3d': x = tr(n0, n1, n2); flat = false; break;
      case 'scale': x = sc(n0, n.length > 1 ? n1 : n0, 1); break;
      case 'scalex': x = sc(n0, 1, 1); break;
      case 'scaley': x = sc(1, n0, 1); break;
      case 'scale3d': x = sc(n0, n1, n2); flat = false; break;
      case 'rotate': case 'rotatez': x = rot(angle(a[0])); break;
      case 'skewx': x = copy(ID); x[4] = tan(angle(a[0])); break;
      case 'skewy': x = copy(ID); x[1] = tan(angle(a[0])); break;
      case 'skew': x = copy(ID); x[4] = tan(angle(a[0])); x[1] = a.length > 1 ? tan(angle(a[1])) : 0; break;
      default: bad();
    }
    m = mul(m, x);
  }
  return state(m, flat);
}
const flatOf = v => v[2] === 0 && v[3] === 0 && v[6] === 0 && v[7] === 0 && v[8] === 0 && v[9] === 0 && v[10] === 1 && v[11] === 0 && v[14] === 0 && v[15] === 1;
const ArrayFrom = Array.from, ArrayC = Array;
function init(self, a) {
  let s;
  if (a === undefined) s = state(copy(ID), true);
  else if (typeof a === 'string') s = parse(a);
  else {
    const l = apply(ArrayFrom, ArrayC, [a, Num]);
    if (l.length === 6) s = state(from6(l), true);
    else if (l.length === 16) s = state(copy(l), false);
    else throw new TE('The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.');
  }
  S.set(self, s);
}
// Los nombres de `a`..`f` y el elemento de la matriz que es cada uno.
const TWO = [['a', 0], ['b', 1], ['c', 4], ['d', 5], ['e', 12], ['f', 13]];
const dict = o => {
  if (o instanceof DOMMatrixReadOnly) return get(o).v;
  o = o || { __proto__: null };
  const v = copy(ID);
  for (let i = 0; i < 16; i++) { const x = o[K[i]]; if (x !== undefined) v[i] = Num(x); }
  for (let i = 0; i < 6; i++) {
    const k = TWO[i][0], at = TWO[i][1];
    if (o[k] !== undefined && o['m' + (at < 4 ? 1 : at < 8 ? 2 : 4) + (at % 4 + 1)] === undefined) v[at] = Num(o[k]);
  }
  return v;
};
const inv = m => {
  const o = copy(ID);
  const c = (r0, r1, r2, c0, c1, c2) => m[r0*4+c0] * (m[r1*4+c1] * m[r2*4+c2] - m[r1*4+c2] * m[r2*4+c1]) - m[r0*4+c1] * (m[r1*4+c0] * m[r2*4+c2] - m[r1*4+c2] * m[r2*4+c0]) + m[r0*4+c2] * (m[r1*4+c0] * m[r2*4+c1] - m[r1*4+c1] * m[r2*4+c0]);
  // Las tres filas o columnas que quedan al quitar una.
  const without = x => [x === 0 ? 1 : 0, x <= 1 ? 2 : 1, x <= 2 ? 3 : 2];
  let det = 0;
  for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) { const rs = without(r), cs = without(k); const cof = ((r + k) % 2 ? -1 : 1) * c(rs[0], rs[1], rs[2], cs[0], cs[1], cs[2]); o[k * 4 + r] = cof; if (r === 0) det += m[k] * cof; }
  if (det === 0) return null;
  for (let i = 0; i < 16; i++) o[i] /= det;
  return o;
};
const times = (self, o) => { const s = get(self), b = dict(o); s.v = mul(s.v, b); s.flat = s.flat && flatOf(b); return self; };
const before = (self, o) => { const s = get(self), b = dict(o); s.v = mul(b, s.v); s.flat = s.flat && flatOf(b); return self; };
const move = (self, x, y, z) => { const s = get(self); s.v = mul(s.v, tr(+x, +y, +z)); if (+z) s.flat = false; return self; };
const grow = (self, x, y, z, ox, oy, oz) => { if (y === undefined) y = x; const s = get(self); s.v = mul(mul(mul(s.v, tr(+ox, +oy, +oz)), sc(+x, +y, +z)), tr(-ox, -oy, -oz)); if (+z !== 1 || +oz) s.flat = false; return self; };
const rad = d => d * PI / 180;
const turn = (self, x, y, z) => {
  if (y === undefined && z === undefined) { z = x; x = 0; y = 0; }
  const s = get(self);
  if (+x || +y) {
    s.flat = false;
    const cx = cos(rad(+x)), sx = sin(rad(+x)), cy = cos(rad(+y || 0)), sy = sin(rad(+y || 0));
    s.v = mul(mul(mul(s.v, rot(rad(+z || 0))), [cy,0,-sy,0, 0,1,0,0, sy,0,cy,0, 0,0,0,1]), [1,0,0,0, 0,cx,sx,0, 0,-sx,cx,0, 0,0,0,1]);
  } else s.v = mul(s.v, rot(rad(+z || 0)));
  return self;
};
const invert = self => { const s = get(self), i = inv(s.v); if (i) s.v = i; else { const n = copy(ID); for (let k = 0; k < 16; k++) n[k] = 0 / 0; s.v = n; s.flat = false; } return self; };
const point = (m, p) => {
  p = p || { __proto__: null };
  const x = +p.x || 0, y = +p.y || 0, z = +p.z || 0, w = p.w === undefined ? 1 : +p.w;
  return new DOMPoint(m[0]*x + m[4]*y + m[8]*z + m[12]*w, m[1]*x + m[5]*y + m[9]*z + m[13]*w, m[2]*x + m[6]*y + m[10]*z + m[14]*w, m[3]*x + m[7]*y + m[11]*z + m[15]*w);
};
const fill = (a, v) => { for (let i = 0; i < 16; i++) a[i] = v[i]; return a; };
const set = (o, k, v) => dp(o, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true });
const NAMES = ['a','b','c','d','e','f','m11','m12','m13','m14','m21','m22','m23','m24','m31','m32','m33','m34','m41','m42','m43','m44'];
class DOMMatrixReadOnly {
  constructor(a) { init(this, a); }
  static fromMatrix(o) { const r = new this(); const s = get(r); s.v = copy(dict(o)); s.flat = flatOf(s.v); return r; }
  static fromFloat32Array(a) { return new this(a); }
  static fromFloat64Array(a) { return new this(a); }
  get is2D() { return get(this).flat; }
  get isIdentity() { const v = get(this).v; for (let i = 0; i < 16; i++) if (v[i] !== ID[i]) return false; return true; }
  multiply(o) { return times(new DOMMatrix(this), o); }
  translate(x = 0, y = 0, z = 0) { return move(new DOMMatrix(this), x, y, z); }
  scale(x = 1, y, z = 1, ox = 0, oy = 0, oz = 0) { return grow(new DOMMatrix(this), x, y, z, ox, oy, oz); }
  scale3d(k = 1, ox = 0, oy = 0, oz = 0) { return grow(new DOMMatrix(this), k, k, k, ox, oy, oz); }
  rotate(x = 0, y, z) { return turn(new DOMMatrix(this), x, y, z); }
  inverse() { return invert(new DOMMatrix(this)); }
  flipX() { const r = new DOMMatrix(this), s = get(r); s.v = mul(s.v, from6([-1, 0, 0, 1, 0, 0])); return r; }
  flipY() { const r = new DOMMatrix(this), s = get(r); s.v = mul(s.v, from6([1, 0, 0, -1, 0, 0])); return r; }
  transformPoint(p) { return point(get(this).v, p); }
  toFloat32Array() { return fill(new F32(16), get(this).v); }
  toFloat64Array() { return fill(new F64(16), get(this).v); }
  toJSON() {
    const s = get(this), o = {};
    for (let i = 0; i < 6; i++) set(o, NAMES[i], s.v[TWO[i][1]]);
    for (let i = 0; i < 16; i++) set(o, K[i], s.v[i]);
    set(o, 'is2D', s.flat);
    let identity = true;
    for (let i = 0; i < 16; i++) if (s.v[i] !== ID[i]) identity = false;
    set(o, 'isIdentity', identity);
    return o;
  }
  toString() {
    const s = get(this), v = s.v;
    for (let i = 0; i < 16; i++) if (!finite(v[i])) throw new DE('The matrix has non-finite values.', 'InvalidStateError');
    if (s.flat) return 'matrix(' + v[0] + ', ' + v[1] + ', ' + v[4] + ', ' + v[5] + ', ' + v[12] + ', ' + v[13] + ')';
    let out = 'matrix3d(' + v[0];
    for (let i = 1; i < 16; i++) out += ', ' + v[i];
    return out + ')';
  }
}
class DOMMatrix extends DOMMatrixReadOnly {
  constructor(a) { if (a instanceof DOMMatrixReadOnly) { super(); const s = get(a); S.set(this, state(copy(s.v), s.flat)); } else super(a); MUTABLE.add(this); }
  multiplySelf(o) { return times(this, o); }
  preMultiplySelf(o) { return before(this, o); }
  translateSelf(x = 0, y = 0, z = 0) { return move(this, x, y, z); }
  scaleSelf(x = 1, y, z = 1, ox = 0, oy = 0, oz = 0) { return grow(this, x, y, z, ox, oy, oz); }
  scale3dSelf(k = 1, ox = 0, oy = 0, oz = 0) { return grow(this, k, k, k, ox, oy, oz); }
  rotateSelf(x = 0, y, z) { return turn(this, x, y, z); }
  invertSelf() { return invert(this); }
  setMatrixValue(t) { S.set(this, parse(t)); return this; }
}
const prop = (C, name, i, write) => Object.defineProperty(C.prototype, name, { get() { return get(this).v[i]; }, set: write ? function (x) { const s = get(this); s.v[i] = Num(x); if (!flatOf(s.v)) s.flat = false; } : undefined, enumerable: true, configurable: true });
K.forEach((k, i) => { prop(DOMMatrixReadOnly, k, i, false); prop(DOMMatrix, k, i, true); });
[['a', 0], ['b', 1], ['c', 4], ['d', 5], ['e', 12], ['f', 13]].forEach(([k, i]) => { prop(DOMMatrixReadOnly, k, i, false); prop(DOMMatrix, k, i, true); });
class DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { S.set(this, state([+x, +y, +z, +w], true)); }
  static fromPoint(p) { p = p || { __proto__: null }; return new this(p.x, p.y, p.z, p.w); }
  matrixTransform(m) { return point(dict(m), this); }
  toJSON() { const v = get(this).v, o = {}; set(o, 'x', v[0]); set(o, 'y', v[1]); set(o, 'z', v[2]); set(o, 'w', v[3]); return o; }
}
class DOMPoint extends DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { super(x, y, z, w); MUTABLE.add(this); }
}
['x', 'y', 'z', 'w'].forEach((k, i) => { prop(DOMPointReadOnly, k, i, false); Object.defineProperty(DOMPoint.prototype, k, { get() { return get(this).v[i]; }, set(x) { get(this).v[i] = Num(x); }, enumerable: true, configurable: true }); });
for (const [n, C] of [['DOMMatrixReadOnly', DOMMatrixReadOnly], ['DOMMatrix', DOMMatrix], ['WebKitCSSMatrix', DOMMatrix], ['DOMPointReadOnly', DOMPointReadOnly], ['DOMPoint', DOMPoint]]) {
  if (n !== 'WebKitCSSMatrix') Object.defineProperty(C.prototype, Symbol.toStringTag, { value: n, configurable: true });
  Object.defineProperty(globalThis, n, { value: C, writable: true, configurable: true });
}
// Fabricas de `<svg>`: SVGRect es DOMRect, SVGPoint es DOMPoint y SVGMatrix es DOMMatrix.
for (const [k, f] of [['createSVGRect', () => new (classOf('DOMRect'))()], ['createSVGPoint', () => new DOMPoint()], ['createSVGMatrix', () => new DOMMatrix()]])
  member('SVGSVGElement', k, true, { [k]() { return f(); } }[k]);
// `viewBox`: SVGAnimatedRect con `baseVal` vivo (lee y escribe el atributo) y `animVal` de solo
// lectura (no hay animaciones de SVG). Sin `viewBox` valido, todo es 0.
const VB = new WeakMap(), getA = Element.prototype.getAttribute, setA = Element.prototype.setAttribute;
dp(VB, 'get', { __proto__: null, value: VB.get }); dp(VB, 'set', { __proto__: null, value: VB.set });
const parseVB = el => {
  const s = apply(getA, el, ['viewBox']);
  const w = s === null ? [] : words(Str(s));
  if (w.length !== 4) return [0, 0, 0, 0];
  const p = [Num(w[0]), Num(w[1]), Num(w[2]), Num(w[3])];
  return finite(p[0]) && finite(p[1]) && finite(p[2]) && finite(p[3]) && p[2] >= 0 && p[3] >= 0 ? p : [0, 0, 0, 0];
};
const rectProto = (ro) => {
  const o = {};
  ['x', 'y', 'width', 'height'].forEach((k, i) => Object.defineProperty(o, k, {
    get() { return parseVB(VB.get(this)) [i]; },
    set(v) {
      if (ro) throw new DE('The object is read-only.', 'NoModificationAllowedError');
      const p = parseVB(VB.get(this)); p[i] = Num(v); apply(setA, VB.get(this), ['viewBox', p[0] + ' ' + p[1] + ' ' + p[2] + ' ' + p[3]]);
    }, enumerable: true, configurable: true }));
  return o;
};
const BASE = rectProto(false), ANIM = rectProto(true);
class SVGAnimatedRect { constructor() { throw new TE('Illegal constructor'); } }
const AR = SVGAnimatedRect.prototype;
for (const [k, P] of [['baseVal', BASE], ['animVal', ANIM]]) Object.defineProperty(AR, k, { get() {
  const s = VB.get(this); if (!s) throw new TE('Illegal invocation');
  if (!s[k]) { s[k] = create(P); VB.set(s[k], s.el); }
  return s[k];
}, enumerable: true, configurable: true });
Object.defineProperty(AR, Symbol.toStringTag, { value: 'SVGAnimatedRect', configurable: true });
Object.defineProperty(globalThis, 'SVGAnimatedRect', { value: SVGAnimatedRect, writable: true, configurable: true });
for (const n of ['SVGSVGElement', 'SVGSymbolElement', 'SVGMarkerElement', 'SVGPatternElement', 'SVGViewElement']) {
  member(n, 'viewBox', false, { get() {
    if (!(this instanceof classOf(n))) throw new TE('Illegal invocation');
    let a = VB.get(this);
    if (!a) { a = create(AR); VB.set(a, { __proto__: null, el: this, baseVal: undefined, animVal: undefined }); VB.set(this, a); }
    return a;
  } }.get);
}
// Para lo que devuelve el anfitrion (`getCTM`, `getPointAtLength`): sin buscar las clases en la
// ventana ni recorrer sus numeros con un iterador.
const made = (C, st, mutable) => { const o = create(C.prototype); S.set(o, st); if (mutable) MUTABLE.add(o); return o; };
return {
  __proto__: null,
  matrix: v => made(DOMMatrix, v.length === 6 ? state(from6(v), true) : state(copy(v), false), true),
  // Escribe los 16 de `v` en una `DOMMatrix` que se pueda cambiar (`populateMatrix`).
  write: (o, v) => { const s = S.get(o); if (!s || !MUTABLE.has(o) || s.v.length !== 16) return false; s.v = copy(v); s.flat = false; return true; },
  point: (x, y) => new DOMPoint(x, y),
  // Para clonar (ver `geometry::Kind`): lo que viaja de un punto o una matriz, y al reves.
  read: o => {
    const s = S.get(o);
    if (!s) return;
    const v = s.v;
    if (v.length === 4) return [MUTABLE.has(o) ? 2 : 3, v[0], v[1], v[2], v[3]];
    const k = MUTABLE.has(o) ? 4 : 5;
    return s.flat ? [k, v[0], v[1], v[4], v[5], v[12], v[13]] : [k, v[0],v[1],v[2],v[3], v[4],v[5],v[6],v[7], v[8],v[9],v[10],v[11], v[12],v[13],v[14],v[15]];
  },
  make: (k, v) => k === 2 || k === 3 ? made(k === 2 ? DOMPoint : DOMPointReadOnly, state([v[0], v[1], v[2], v[3]], true), k === 2)
    : made(k === 4 ? DOMMatrix : DOMMatrixReadOnly, v.length === 6 ? state(from6(v), true) : state(copy(v), false), k === 4),
};
})"#;

/// Define las clases en el objeto global.
pub(crate) fn install(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let f = rt.eval_internal(SOURCE, "rsm:matrix").map_err(|e| cx.jerr(e))?;
    let cx_rc = cx.self_rc();
    let [class_of, member, ..] = rsm_webapi_core::deferred::completers(&cx_rc, rt);
    let made = rt.call_raw(f, Value::UNDEFINED, &[class_of, member])?;
    for (k, name) in [("matrix", "domMatrix"), ("point", "domPoint"), ("read", "domRead"), ("make", "domMake"), ("write", "domWrite")] {
        let v = rsm_webapi_core::bind::get(cx, rt, made, k)?;
        cx.set_misc(rt, name, v);
    }
    Ok(())
}
