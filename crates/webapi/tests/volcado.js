// Volcado de todo lo que un guion puede ver del global sin llamar a ningun accesor: claves en su
// orden, descriptores, `name`, `length`, `toString` y cadena de prototipos. Cada objeto se
// describe la primera vez que se alcanza (a lo ancho) y despues se nombra por ese camino, asi que
// tambien quedan las identidades: dos nombres para lo mismo, `prototype.constructor` y la cadena.
(function () {
  'use strict';
  const O = Object, gOPD = O.getOwnPropertyDescriptor, gPO = O.getPrototypeOf, keys = Reflect.ownKeys;
  const source = Function.prototype.toString, json = JSON.stringify;
  const paths = new Map(), queue = [], out = [];
  const label = k => typeof k === 'symbol' ? '[' + k.description + ']' : k;
  const isObject = v => v !== null && (typeof v === 'object' || typeof v === 'function');
  const see = (v, path) => {
    if (!paths.has(v)) { paths.set(v, path); queue.push(v); return true; }
    return false;
  };
  const value = (v, path) => {
    if (!isObject(v)) return typeof v + ' ' + (typeof v === 'string' ? json(v) : String(v));
    return see(v, path) ? 'nuevo' : '= ' + paths.get(v);
  };
  // El global y su cadena, antes que nada: sus caminos son los cortos.
  let p = globalThis, path = 'global';
  while (p !== null) {
    see(p, path);
    p = gPO(p);
    path += '.__proto__';
  }
  for (let i = 0; i < queue.length; i++) {
    const o = queue[i], at = paths.get(o);
    const proto = gPO(o);
    if (proto !== null) see(proto, at + '.__proto__');
    let head = at + ' : ' + typeof o + ' proto ' + (proto === null ? 'null' : paths.get(proto)) + (O.isExtensible(o) ? '' : ' cerrado');
    if (typeof o === 'function') head += ' ' + json(source.call(o));
    out.push(head);
    for (const k of keys(o)) {
      const d = gOPD(o, k), name = at + '.' + label(k);
      let flags = (d.enumerable ? 'e' : '-') + (d.configurable ? 'c' : '-');
      if ('value' in d) {
        flags = (d.writable ? 'w' : '-') + flags;
        out.push('  ' + label(k) + ' ' + flags + ' ' + value(d.value, name));
      } else {
        const g = d.get === undefined ? 'no' : value(d.get, 'get ' + name), s = d.set === undefined ? 'no' : value(d.set, 'set ' + name);
        out.push('  ' + label(k) + ' ' + flags + ' get ' + g + ' set ' + s);
      }
    }
  }
  return out.join('\n');
})()
