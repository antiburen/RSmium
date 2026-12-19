// `DataTransfer`, `DataTransferItemList` y `DataTransferItem` de los objetos que crean los
// scripts (`new DataTransfer()`). No hay arrastrar y soltar ni portapapeles que los llenen.
(() => {
  'use strict';
  const g = globalThis, S = new WeakMap(), TE = TypeError;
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
    get length() { return st(this).list.length; }
    add(data, type) {
      const s = st(this);
      if (data instanceof g.File) { const it = item('file', data.type, data); s.list.push(it); return it; }
      if (type === undefined) throw new TE("Failed to execute 'add' on 'DataTransferItemList': 2 arguments required.");
      const t = norm(type);
      if (strings(s.list).some(i => S.get(i).type === t)) throw new g.DOMException(`An item already exists for type '${t}'.`, 'NotSupportedError');
      const it = item('string', t, String(data));
      s.list.push(it);
      return it;
    }
    remove(i) { st(this).list.splice(i >>> 0, 1); }
    clear() { st(this).list.length = 0; }
  }
  // La lista se indexa como un array (`items[0]`).
  const listFor = s => {
    const l = Object.create(DataTransferItemList.prototype);
    S.set(l, s);
    const p = new Proxy(l, {
      get(t, k) { if (typeof k === 'string' && /^\d+$/.test(k)) return s.list[+k]; return Reflect.get(t, k, t); },
      has(t, k) { if (typeof k === 'string' && /^\d+$/.test(k)) return +k < s.list.length; return Reflect.has(t, k); },
    });
    S.set(p, s);
    return p;
  };

  const EFFECTS = ['none', 'copy', 'link', 'move'];
  const ALLOWED = ['none', 'copy', 'copyLink', 'copyMove', 'link', 'linkMove', 'move', 'all', 'uninitialized'];
  class DataTransfer {
    constructor() {
      S.set(this, { list: [], drop: 'none', allowed: 'none', items: null });
    }
    get items() { const s = st(this); return s.items || (s.items = listFor(s)); }
    get types() {
      const s = st(this);
      const t = strings(s.list).map(i => S.get(i).type);
      if (s.list.some(i => S.get(i).kind === 'file')) t.push('Files');
      return Object.freeze(t);
    }
    get files() { return Object.freeze(st(this).list.filter(i => S.get(i).kind === 'file').map(i => S.get(i).data)); }
    get dropEffect() { return st(this).drop; }
    set dropEffect(v) { if (EFFECTS.includes(v)) st(this).drop = v; }
    get effectAllowed() { return st(this).allowed; }
    set effectAllowed(v) { if (ALLOWED.includes(v)) st(this).allowed = v; }
    getData(type) { const t = norm(type); const i = strings(st(this).list).find(x => S.get(x).type === t); return i ? S.get(i).data : ''; }
    setData(type, data) {
      const s = st(this), t = norm(type);
      s.list = s.list.filter(i => !(S.get(i).kind === 'string' && S.get(i).type === t));
      s.list.push(item('string', t, String(data)));
    }
    clearData(type) {
      const s = st(this);
      const t = type === undefined ? null : norm(type);
      s.list = s.list.filter(i => S.get(i).kind !== 'string' || (t !== null && S.get(i).type !== t));
    }
    setDragImage() {}
  }
  for (const [n, C] of [['DataTransfer', DataTransfer], ['DataTransferItemList', DataTransferItemList], ['DataTransferItem', DataTransferItem]]) {
    tag(C, n);
    def(g, n, C);
  }
})();
