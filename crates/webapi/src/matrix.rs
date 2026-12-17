//! `DOMMatrix`, `DOMMatrixReadOnly` y `DOMPoint` (Geometry Interfaces), escritos en el propio
//! lenguaje de las paginas: son calculo puro, sin estado del anfitrion.
//!
//! No soportado: la lista de transformaciones del constructor solo admite `none`, `matrix()`,
//! `matrix3d()`, `translate*()`, `scale*()`, `rotate()`, `rotateZ()` y `skew*()` con px, grados o
//! radianes; `rotateAxisAngle` y `skew*Self` no existen.

use crate::cx::{Cx, Res};
use rsm_js::{Runtime, Value};

const SOURCE: &str = r#"(function () { 'use strict';
const K = ['m11','m12','m13','m14','m21','m22','m23','m24','m31','m32','m33','m34','m41','m42','m43','m44'];
const ID = [1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1];
const S = new WeakMap();
const get = m => { const v = S.get(m); if (!v) throw new TypeError('Illegal invocation'); return v; };
const mul = (a, b) => { const o = new Array(16); for (let r = 0; r < 4; r++) for (let c = 0; c < 4; c++) { let s = 0; for (let k = 0; k < 4; k++) s += b[r * 4 + k] * a[k * 4 + c]; o[r * 4 + c] = s; } return o; };
const from6 = v => [v[0],v[1],0,0, v[2],v[3],0,0, 0,0,1,0, v[4],v[5],0,1];
const angle = s => { const n = parseFloat(s); return /rad$/.test(s) ? n : /turn$/.test(s) ? n * 2 * Math.PI : /grad$/.test(s) ? n * Math.PI / 200 : n * Math.PI / 180; };
const rot = a => { const c = Math.cos(a), s = Math.sin(a); return [c,s,0,0, -s,c,0,0, 0,0,1,0, 0,0,0,1]; };
const tr = (x, y, z) => [1,0,0,0, 0,1,0,0, 0,0,1,0, x,y,z,1];
const sc = (x, y, z) => [x,0,0,0, 0,y,0,0, 0,0,z,0, 0,0,0,1];
const bad = () => { throw new DOMException("Failed to parse the transform list.", 'SyntaxError'); };
function parse(text) {
  let m = ID.slice(), flat = true; const t = String(text).trim();
  if (t === '' || t === 'none') return [m, true];
  const re = /([a-zA-Z0-9]+)\(([^)]*)\)\s*/y; let at = 0, f;
  while (at < t.length) {
    re.lastIndex = at; f = re.exec(t); if (!f) bad(); at = re.lastIndex;
    const a = f[2].split(/[\s,]+/).filter(x => x !== ''), n = a.map(parseFloat);
    if (n.some(x => x !== x)) bad();
    let x;
    switch (f[1].toLowerCase()) {
      case 'matrix': if (n.length !== 6) bad(); x = from6(n); break;
      case 'matrix3d': if (n.length !== 16) bad(); x = n; flat = false; break;
      case 'translate': x = tr(n[0], n[1] || 0, 0); break;
      case 'translatex': x = tr(n[0], 0, 0); break;
      case 'translatey': x = tr(0, n[0], 0); break;
      case 'translatez': x = tr(0, 0, n[0]); flat = false; break;
      case 'translate3d': x = tr(n[0], n[1], n[2]); flat = false; break;
      case 'scale': x = sc(n[0], n.length > 1 ? n[1] : n[0], 1); break;
      case 'scalex': x = sc(n[0], 1, 1); break;
      case 'scaley': x = sc(1, n[0], 1); break;
      case 'scale3d': x = sc(n[0], n[1], n[2]); flat = false; break;
      case 'rotate': case 'rotatez': x = rot(angle(a[0])); break;
      case 'skewx': x = ID.slice(); x[4] = Math.tan(angle(a[0])); break;
      case 'skewy': x = ID.slice(); x[1] = Math.tan(angle(a[0])); break;
      case 'skew': x = ID.slice(); x[4] = Math.tan(angle(a[0])); x[1] = a.length > 1 ? Math.tan(angle(a[1])) : 0; break;
      default: bad();
    }
    m = mul(m, x);
  }
  return [m, flat];
}
const flatOf = v => v[2] === 0 && v[3] === 0 && v[6] === 0 && v[7] === 0 && v[8] === 0 && v[9] === 0 && v[10] === 1 && v[11] === 0 && v[14] === 0 && v[15] === 1;
function init(self, a) {
  let v, flat = true;
  if (a === undefined) v = ID.slice();
  else if (typeof a === 'string') [v, flat] = parse(a);
  else { const l = Array.from(a, Number); if (l.length === 6) v = from6(l); else if (l.length === 16) { v = l; flat = false; } else throw new TypeError('The sequence must contain 6 elements for a 2D matrix or 16 elements for a 3D matrix.'); }
  S.set(self, { v, flat });
}
const dict = o => { if (o instanceof DOMMatrixReadOnly) return get(o).v; o = o || {}; const v = ID.slice(); const two = { a: 0, b: 1, c: 4, d: 5, e: 12, f: 13 };
  K.forEach((k, i) => { if (o[k] !== undefined) v[i] = Number(o[k]); }); for (const k in two) if (o[k] !== undefined && o['m' + (two[k] < 4 ? 1 : two[k] < 8 ? 2 : 4) + (two[k] % 4 + 1)] === undefined) v[two[k]] = Number(o[k]); return v; };
const inv = m => { const o = new Array(16);
  const c = (r0, r1, r2, c0, c1, c2) => m[r0*4+c0] * (m[r1*4+c1] * m[r2*4+c2] - m[r1*4+c2] * m[r2*4+c1]) - m[r0*4+c1] * (m[r1*4+c0] * m[r2*4+c2] - m[r1*4+c2] * m[r2*4+c0]) + m[r0*4+c2] * (m[r1*4+c0] * m[r2*4+c1] - m[r1*4+c1] * m[r2*4+c0]);
  const idx = [0, 1, 2, 3]; let det = 0;
  for (let r = 0; r < 4; r++) for (let k = 0; k < 4; k++) { const rs = idx.filter(i => i !== r), cs = idx.filter(i => i !== k); const cof = ((r + k) % 2 ? -1 : 1) * c(rs[0], rs[1], rs[2], cs[0], cs[1], cs[2]); o[k * 4 + r] = cof; if (r === 0) det += m[k] * cof; }
  return det === 0 ? null : o.map(x => x / det); };
class DOMMatrixReadOnly {
  constructor(a) { init(this, a); }
  static fromMatrix(o) { const r = new this(); const s = get(r); s.v = dict(o).slice(); s.flat = flatOf(s.v); return r; }
  static fromFloat32Array(a) { return new this(a); }
  static fromFloat64Array(a) { return new this(a); }
  get is2D() { return get(this).flat; }
  get isIdentity() { return get(this).v.every((x, i) => x === ID[i]); }
  multiply(o) { return new DOMMatrix(this).multiplySelf(o); }
  translate(x, y, z) { return new DOMMatrix(this).translateSelf(x, y, z); }
  scale(x, y, z, ox, oy, oz) { return new DOMMatrix(this).scaleSelf(x, y, z, ox, oy, oz); }
  scale3d(s, ox, oy, oz) { return new DOMMatrix(this).scale3dSelf(s, ox, oy, oz); }
  rotate(x, y, z) { return new DOMMatrix(this).rotateSelf(x, y, z); }
  inverse() { return new DOMMatrix(this).invertSelf(); }
  flipX() { return new DOMMatrix(this).multiplySelf(new DOMMatrix([-1, 0, 0, 1, 0, 0])); }
  flipY() { return new DOMMatrix(this).multiplySelf(new DOMMatrix([1, 0, 0, -1, 0, 0])); }
  transformPoint(p) { p = p || {}; const m = get(this).v, x = +p.x || 0, y = +p.y || 0, z = +p.z || 0, w = p.w === undefined ? 1 : +p.w;
    return new DOMPoint(m[0]*x + m[4]*y + m[8]*z + m[12]*w, m[1]*x + m[5]*y + m[9]*z + m[13]*w, m[2]*x + m[6]*y + m[10]*z + m[14]*w, m[3]*x + m[7]*y + m[11]*z + m[15]*w); }
  toFloat32Array() { return new Float32Array(get(this).v); }
  toFloat64Array() { return new Float64Array(get(this).v); }
  toJSON() { const o = {}; for (const k of ['a','b','c','d','e','f'].concat(K, ['is2D', 'isIdentity'])) o[k] = this[k]; return o; }
  toString() { const s = get(this); if (s.v.some(x => !isFinite(x))) throw new DOMException('The matrix has non-finite values.', 'InvalidStateError');
    return s.flat ? 'matrix(' + [s.v[0], s.v[1], s.v[4], s.v[5], s.v[12], s.v[13]].join(', ') + ')' : 'matrix3d(' + s.v.join(', ') + ')'; }
}
class DOMMatrix extends DOMMatrixReadOnly {
  constructor(a) { if (a instanceof DOMMatrixReadOnly) { super(); const s = get(a); S.set(this, { v: s.v.slice(), flat: s.flat }); } else super(a); }
  multiplySelf(o) { const s = get(this), b = dict(o); s.v = mul(s.v, b); s.flat = s.flat && flatOf(b); return this; }
  preMultiplySelf(o) { const s = get(this), b = dict(o); s.v = mul(b, s.v); s.flat = s.flat && flatOf(b); return this; }
  translateSelf(x = 0, y = 0, z = 0) { const s = get(this); s.v = mul(s.v, tr(+x, +y, +z)); if (+z) s.flat = false; return this; }
  scaleSelf(x = 1, y, z = 1, ox = 0, oy = 0, oz = 0) { if (y === undefined) y = x; const s = get(this); s.v = mul(mul(mul(s.v, tr(+ox, +oy, +oz)), sc(+x, +y, +z)), tr(-ox, -oy, -oz)); if (+z !== 1 || +oz) s.flat = false; return this; }
  scale3dSelf(k = 1, ox = 0, oy = 0, oz = 0) { return this.scaleSelf(k, k, k, ox, oy, oz); }
  rotateSelf(x = 0, y, z) { if (y === undefined && z === undefined) { z = x; x = 0; y = 0; } const s = get(this), r = d => d * Math.PI / 180;
    if (+x || +y) { s.flat = false; const cx = Math.cos(r(+x)), sx = Math.sin(r(+x)), cy = Math.cos(r(+y || 0)), sy = Math.sin(r(+y || 0));
      s.v = mul(mul(mul(s.v, rot(r(+z || 0))), [cy,0,-sy,0, 0,1,0,0, sy,0,cy,0, 0,0,0,1]), [1,0,0,0, 0,cx,sx,0, 0,-sx,cx,0, 0,0,0,1]); }
    else s.v = mul(s.v, rot(r(+z || 0)));
    return this; }
  invertSelf() { const s = get(this), i = inv(s.v); if (i) s.v = i; else { s.v = new Array(16).fill(NaN); s.flat = false; } return this; }
  setMatrixValue(t) { const [v, flat] = parse(t); S.set(this, { v, flat }); return this; }
}
const prop = (C, name, i, write) => Object.defineProperty(C.prototype, name, { get() { return get(this).v[i]; }, set: write ? function (x) { const s = get(this); s.v[i] = Number(x); if (!flatOf(s.v)) s.flat = false; } : undefined, enumerable: true, configurable: true });
K.forEach((k, i) => { prop(DOMMatrixReadOnly, k, i, false); prop(DOMMatrix, k, i, true); });
[['a', 0], ['b', 1], ['c', 4], ['d', 5], ['e', 12], ['f', 13]].forEach(([k, i]) => { prop(DOMMatrixReadOnly, k, i, false); prop(DOMMatrix, k, i, true); });
class DOMPointReadOnly {
  constructor(x = 0, y = 0, z = 0, w = 1) { S.set(this, { v: [+x, +y, +z, +w] }); }
  static fromPoint(p) { p = p || {}; return new this(p.x, p.y, p.z, p.w); }
  matrixTransform(m) { return DOMMatrixReadOnly.fromMatrix(m).transformPoint(this); }
  toJSON() { return { x: this.x, y: this.y, z: this.z, w: this.w }; }
}
class DOMPoint extends DOMPointReadOnly {}
['x', 'y', 'z', 'w'].forEach((k, i) => { prop(DOMPointReadOnly, k, i, false); Object.defineProperty(DOMPoint.prototype, k, { get() { return get(this).v[i]; }, set(x) { get(this).v[i] = Number(x); }, enumerable: true, configurable: true }); });
for (const [n, C] of [['DOMMatrixReadOnly', DOMMatrixReadOnly], ['DOMMatrix', DOMMatrix], ['WebKitCSSMatrix', DOMMatrix], ['DOMPointReadOnly', DOMPointReadOnly], ['DOMPoint', DOMPoint]]) {
  if (n !== 'WebKitCSSMatrix') Object.defineProperty(C.prototype, Symbol.toStringTag, { value: n, configurable: true });
  Object.defineProperty(globalThis, n, { value: C, writable: true, configurable: true });
}
// Fabricas de `<svg>`: SVGRect es DOMRect, SVGPoint es DOMPoint y SVGMatrix es DOMMatrix.
const SP = globalThis.SVGSVGElement && globalThis.SVGSVGElement.prototype, R = globalThis.DOMRect;
if (SP && R) for (const [k, f] of [['createSVGRect', () => new R()], ['createSVGPoint', () => new DOMPoint()], ['createSVGMatrix', () => new DOMMatrix()]])
  Object.defineProperty(SP, k, { value: { [k]() { return f(); } }[k], writable: true, enumerable: true, configurable: true });
// `viewBox`: SVGAnimatedRect con `baseVal` vivo (lee y escribe el atributo) y `animVal` de solo
// lectura (no hay animaciones de SVG). Sin `viewBox` valido, todo es 0.
const VB = new WeakMap(), getA = Element.prototype.getAttribute, setA = Element.prototype.setAttribute;
const parseVB = el => {
  const s = getA.call(el, 'viewBox');
  const p = s === null ? [] : String(s).trim().split(/[\s,]+/).map(Number);
  return p.length === 4 && p.every(Number.isFinite) && p[2] >= 0 && p[3] >= 0 ? p : [0, 0, 0, 0];
};
const rectProto = (ro) => {
  const o = {};
  ['x', 'y', 'width', 'height'].forEach((k, i) => Object.defineProperty(o, k, {
    get() { return parseVB(VB.get(this)) [i]; },
    set(v) {
      if (ro) throw new DOMException('The object is read-only.', 'NoModificationAllowedError');
      const p = parseVB(VB.get(this)); p[i] = Number(v); setA.call(VB.get(this), 'viewBox', p.join(' '));
    }, enumerable: true, configurable: true }));
  return o;
};
const BASE = rectProto(false), ANIM = rectProto(true);
class SVGAnimatedRect { constructor() { throw new TypeError('Illegal constructor'); } }
const AR = SVGAnimatedRect.prototype;
for (const [k, P] of [['baseVal', BASE], ['animVal', ANIM]]) Object.defineProperty(AR, k, { get() {
  const s = VB.get(this); if (!s) throw new TypeError('Illegal invocation');
  if (!s[k]) { s[k] = Object.create(P); VB.set(s[k], s.el); }
  return s[k];
}, enumerable: true, configurable: true });
Object.defineProperty(AR, Symbol.toStringTag, { value: 'SVGAnimatedRect', configurable: true });
Object.defineProperty(globalThis, 'SVGAnimatedRect', { value: SVGAnimatedRect, writable: true, configurable: true });
for (const n of ['SVGSVGElement', 'SVGSymbolElement', 'SVGMarkerElement', 'SVGPatternElement', 'SVGViewElement']) {
  const C = globalThis[n]; if (!C) continue;
  Object.defineProperty(C.prototype, 'viewBox', { get() {
    if (!(this instanceof C)) throw new TypeError('Illegal invocation');
    let a = VB.get(this);
    if (!a) { a = Object.create(AR); VB.set(a, { el: this }); VB.set(this, a); }
    return a;
  }, enumerable: true, configurable: true });
}
})"#;

/// Define las clases en el objeto global.
pub(crate) fn install(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let f = rt.eval(SOURCE, "rsm:matrix").map_err(|e| cx.jerr(e))?;
    rt.call_raw(f, Value::UNDEFINED, &[])?;
    Ok(())
}
