// `DataTransfer`, `DataTransferItemList` y `DataTransferItem`: los que crean los scripts
// (`new DataTransfer()`) y los de los eventos del portapapeles. No hay arrastrar y soltar.
// Devuelve lo que el navegador necesita para estos ultimos (`make`, `seal`, `read`).
(() => {
  'use strict';
  const g = globalThis, S = new WeakMap(), TE = TypeError, FileC = g.File, U8 = g.Uint8Array;
  const sget = S.get.bind(S);
  const st = o => { const s = S.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  const norm = t => { t = String(t).toLowerCase(); return t === 'text' ? 'text/plain' : t === 'url' ? 'text/uri-list' : t; };
  const def = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true });
  const tag = (C, n) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: n, configurable: true });

  class DataTransferItem {
    constructor() { throw new TE('Illegal constructor'); }
    get kind() { return st(this).kind; }
    get type() { return st(this).type; }
    getAsString(cb) {
      const s = st(this);
      if (s.kind !== 'string' || typeof cb !== 'function') return;
      const v = s.data;
      g.queueMicrotask(() => cb(v));
    }
    getAsFile() { const s = st(this); return s.kind === 'file' ? s.data : null; }
  }
  const item = (kind, type, data) => { const i = Object.create(DataTransferItem.prototype); S.set(i, { kind, type, data }); return i; };
  const strings = list => list.filter(i => S.get(i).kind === 'string');

  class DataTransferItemList {
    constructor() { throw new TE('Illegal constructor'); }
    get length() { const s = st(this); return s.mode === 'none' ? 0 : s.list.length; }
    add(data, type) {
      const s = st(this);
      if (s.mode !== 'rw') return null;
      if (data instanceof g.File) { const it = item('file', data.type, data); s.list.push(it); return it; }
      if (type === undefined) throw new TE("Failed to execute 'add' on 'DataTransferItemList': 2 arguments required.");
      const t = norm(type);
      if (strings(s.list).some(i => S.get(i).type === t)) throw new g.DOMException(`An item already exists for type '${t}'.`, 'NotSupportedError');
      const it = item('string', t, String(data));
      s.list.push(it);
      return it;
    }
    remove(i) { const s = st(this); if (s.mode === 'rw') s.list.splice(i >>> 0, 1); }
    clear() { const s = st(this); if (s.mode === 'rw') s.list.length = 0; }
  }
  // La lista se indexa como un array (`items[0]`).
  const listFor = s => {
    const l = Object.create(DataTransferItemList.prototype);
    S.set(l, s);
    const p = new Proxy(l, {
      get(t, k) { if (typeof k === 'string' && /^\d+$/.test(k)) return s.mode === 'none' ? undefined : s.list[+k]; return Reflect.get(t, k, t); },
      has(t, k) { if (typeof k === 'string' && /^\d+$/.test(k)) return s.mode !== 'none' && +k < s.list.length; return Reflect.has(t, k); },
    });
    S.set(p, s);
    return p;
  };

  const EFFECTS = ['none', 'copy', 'link', 'move'];
  const ALLOWED = ['none', 'copy', 'copyLink', 'copyMove', 'link', 'linkMove', 'move', 'all', 'uninitialized'];
  class DataTransfer {
    constructor() {
      S.set(this, { list: [], drop: 'none', allowed: 'none', items: null, mode: 'rw' });
    }
    get items() { const s = st(this); return s.items || (s.items = listFor(s)); }
    get types() {
      const s = st(this);
      if (s.mode === 'none') return Object.freeze([]);
      const t = strings(s.list).map(i => S.get(i).type);
      if (s.list.some(i => S.get(i).kind === 'file')) t.push('Files');
      return Object.freeze(t);
    }
    get files() { const s = st(this); return Object.freeze(s.mode === 'none' ? [] : s.list.filter(i => S.get(i).kind === 'file').map(i => S.get(i).data)); }
    get dropEffect() { return st(this).drop; }
    set dropEffect(v) { if (EFFECTS.includes(v)) st(this).drop = v; }
    get effectAllowed() { return st(this).allowed; }
    set effectAllowed(v) { if (ALLOWED.includes(v)) st(this).allowed = v; }
    getData(type) { const s = st(this), t = norm(type); const i = s.mode !== 'none' && strings(s.list).find(x => S.get(x).type === t); return i ? S.get(i).data : ''; }
    setData(type, data) {
      const s = st(this), t = norm(type);
      if (s.mode !== 'rw') return;
      s.list = s.list.filter(i => !(S.get(i).kind === 'string' && S.get(i).type === t));
      s.list.push(item('string', t, String(data)));
    }
    clearData(type) {
      const s = st(this);
      if (s.mode !== 'rw') return;
      const t = type === undefined ? null : norm(type);
      s.list = s.list.filter(i => S.get(i).kind !== 'string' || (t !== null && S.get(i).type !== t));
    }
    setDragImage() {}
  }
  for (const [n, C] of [['DataTransfer', DataTransfer], ['DataTransferItemList', DataTransferItemList], ['DataTransferItem', DataTransferItem]]) {
    tag(C, n);
    def(g, n, C);
  }

  // El `clipboardData` de un evento. `readonly`: el de `paste`, con el contenido del portapapeles;
  // `png`: los bytes de la imagen, que se ofrece como el archivo `image.png`.
  const make = (text, html, png, readonly) => {
    const d = new DataTransfer(), s = sget(d);
    if (typeof text === 'string') s.list.push(item('string', 'text/plain', text));
    if (typeof html === 'string') s.list.push(item('string', 'text/html', html));
    if (png !== undefined) s.list.push(item('file', 'image/png', new FileC([new U8(png)], 'image.png', { type: 'image/png' })));
    s.mode = readonly ? 'ro' : 'rw';
    return d;
  };
  // Terminado el evento, sus datos dejan de estar a la vista.
  const seal = d => { sget(d).mode = 'none'; };
  // Lo que los oyentes de `copy` o `cut` pusieron: (texto, HTML), `undefined` lo que no.
  const read = d => {
    const out = [undefined, undefined];
    for (const i of sget(d).list) {
      const x = sget(i);
      if (x.type === 'text/plain') out[0] = x.data; else if (x.type === 'text/html') out[1] = x.data;
    }
    return out;
  };
  const is = d => S.has(d);
  return { make, seal, read, is };
})();
