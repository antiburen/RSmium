// `DataTransfer`, `DataTransferItemList` y `DataTransferItem`: los que crean los scripts
// (`new DataTransfer()`) y los de los eventos del portapapeles. No hay arrastrar y soltar.
// Devuelve lo que el navegador necesita para estos ultimos (`make`, `seal`, `read`).
(lazy, ran, fileList) => {
  'use strict';
  // Nada se busca al usarlo (la pagina podria cambiarlo y ver los datos): se toma al cargar.
  const g = globalThis, O = Object, create = O.create, freeze = O.freeze, dp = O.defineProperty, setProto = O.setPrototypeOf, apply = Reflect.apply, rget = Reflect.get, rhas = Reflect.has;
  const S = new WeakMap(), TE = TypeError, DOMEx = g.DOMException, Str = String, FileC = g.File, U8 = g.Uint8Array, ProxyC = Proxy, later = g.queueMicrotask, iterator = Symbol.iterator;
  const lower = Str.prototype.toLowerCase, exec = RegExp.prototype.exec, DIGITS = /^\d+$/; S.get = S.get; S.set = S.set;
  const nil = () => setProto([], null), add = (a, v) => { a[a.length] = v; };  // Listas sin prototipo.
  const keep = (l, f) => { const out = nil(); for (let i = 0; i < l.length; i++) if (f(l[i], i)) add(out, l[i]); return out; };
  const first = (l, f) => { for (let i = 0; i < l.length; i++) if (f(l[i])) return l[i]; return null; };
  const shown = (l, f) => { const out = []; for (let i = 0; i < l.length; i++) dp(out, i, { __proto__: null, value: f(l[i]), enumerable: true }); return freeze(out); };
  const one = v => ({ __proto__: null, [iterator]() { let n = 0; return { __proto__: null, next: () => ({ __proto__: null, done: n++ > 0, value: v }) }; } });
  const st = o => { const s = S.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  const norm = t => { t = apply(lower, Str(t), []); return t === 'text' ? 'text/plain' : t === 'url' ? 'text/uri-list' : t; };
  const toStringTag = Symbol.toStringTag;
  const tag = (C, n) => dp(C.prototype, toStringTag, { __proto__: null, value: n, configurable: true });

  // Las clases, al primer uso: una pagina sin portapapeles ni `new DataTransfer()` no las paga. Lo
  // que corre entonces no busca nada en lo que la pagina pueda haber cambiado.
  const NAMES = ['DataTransfer', 'DataTransferItemList', 'DataTransferItem'];
  const values = [][Symbol.iterator], iteratorKey = Symbol.iterator;
  let built;
  const loaded = () => built || (built = build());
  const build = () => {
    class DataTransferItem {
      constructor() { throw new TE('Illegal constructor'); }
      get kind() { return st(this).kind; }
      get type() { return st(this).type; }
      getAsString(cb) {
        const s = st(this);
        if (s.kind !== 'string' || typeof cb !== 'function') return;
        const v = s.data;
        later(() => cb(v));
      }
      getAsFile() { const s = st(this); return s.kind === 'file' ? s.data : null; } }
    const item = (kind, type, data) => { const i = create(DataTransferItem.prototype); S.set(i, { kind, type, data }); return i; };
    const isString = i => S.get(i).kind === 'string', textOf = (l, t) => first(l, i => isString(i) && S.get(i).type === t), append = (s, i) => { add(s.list, i); return i; };

    class DataTransferItemList {
      constructor() { throw new TE('Illegal constructor'); }
      get length() { const s = st(this); return s.mode === 'none' ? 0 : s.list.length; }
      add(data, type) {
        const s = st(this);
        if (s.mode !== 'rw') return null;
        if (data instanceof FileC) return append(s, item('file', data.type, data));
        if (type === undefined) throw new TE("Failed to execute 'add' on 'DataTransferItemList': 2 arguments required.");
        const t = norm(type);
        if (textOf(s.list, t)) throw new DOMEx(`An item already exists for type '${t}'.`, 'NotSupportedError');
        return append(s, item('string', t, Str(data)));
      }
      remove(i) { const s = st(this), at = i >>> 0; if (s.mode === 'rw') s.list = keep(s.list, (_, k) => k !== at); }
      clear() { const s = st(this); if (s.mode === 'rw') s.list.length = 0; } }
    // La lista se indexa como un array (`items[0]`).
    const listFor = s => {
      const l = create(DataTransferItemList.prototype), index = k => typeof k === 'string' && apply(exec, DIGITS, [k]) !== null;
      S.set(l, s);
      const p = new ProxyC(l, {
        __proto__: null,
        get(t, k) { if (index(k)) return s.mode === 'none' || +k >= s.list.length ? undefined : s.list[+k]; return rget(t, k, t); },
        has(t, k) { if (index(k)) return s.mode !== 'none' && +k < s.list.length; return rhas(t, k); },
      });
      S.set(p, s);
      return p;
    };

    const EFFECTS = ['none', 'copy', 'link', 'move'], ALLOWED = ['none', 'copy', 'copyLink', 'copyMove', 'link', 'linkMove', 'move', 'all', 'uninitialized'];
    class DataTransfer {
      constructor() {
        S.set(this, { list: nil(), drop: 'none', allowed: 'none', items: null, mode: 'rw' });
      }
      get items() { const s = st(this); return s.items || (s.items = listFor(s)); }
      get types() {
        const s = st(this);
        if (s.mode === 'none') return freeze([]);
        const t = keep(s.list, isString);
        for (let i = 0; i < t.length; i++) t[i] = S.get(t[i]).type;
        if (first(s.list, i => !isString(i))) add(t, 'Files'); return shown(t, x => x);
      }
      get files() {
        const s = st(this), l = s.mode === 'none' ? nil() : keep(s.list, i => !isString(i));
        for (let i = 0; i < l.length; i++) l[i] = S.get(l[i]).data;
        return fileList(l);
      }
      get dropEffect() { return st(this).drop; }
      set dropEffect(v) { if (first(EFFECTS, e => e === v)) st(this).drop = v; }
      get effectAllowed() { return st(this).allowed; }
      set effectAllowed(v) { if (first(ALLOWED, e => e === v)) st(this).allowed = v; }
      getData(type) { const s = st(this), t = norm(type); const i = s.mode !== 'none' && textOf(s.list, t); return i ? S.get(i).data : ''; }
      setData(type, data) {
        const s = st(this), t = norm(type);
        if (s.mode !== 'rw') return;
        s.list = keep(s.list, i => !(isString(i) && S.get(i).type === t));
        add(s.list, item('string', t, Str(data)));
      }
      clearData(type) {
        const s = st(this);
        if (s.mode !== 'rw') return;
        const t = type === undefined ? null : norm(type);
        s.list = keep(s.list, i => !isString(i) || (t !== null && S.get(i).type !== t));
      }
      setDragImage() {} }

    dp(DataTransferItemList.prototype, iteratorKey, { __proto__: null, value: values, writable: true, configurable: true });
    const classes = { __proto__: null, DataTransfer, DataTransferItemList, DataTransferItem };
    // El `clipboardData` de un evento (`readonly`: el de `paste`); `png`: la imagen, como `image.png`.
    const make = (text, html, png, readonly) => {
      const d = new DataTransfer(), s = S.get(d);
      if (typeof text === 'string') add(s.list, item('string', 'text/plain', text));
      if (typeof html === 'string') add(s.list, item('string', 'text/html', html));
      if (png !== undefined) add(s.list, item('file', 'image/png', new FileC(one(new U8(png)), 'image.png', { __proto__: null, type: 'image/png' })));
      s.mode = readonly ? 'ro' : 'rw';
      return d;
    };
    const seal = d => { S.get(d).mode = 'none'; }; // Terminado el evento, sus datos dejan de verse.
    // Lo que los oyentes de `copy` o `cut` pusieron: (texto, HTML), `undefined` lo que no.
    const read = d => {
      const out = [undefined, undefined];
      for (let i = 0, l = S.get(d).list; i < l.length; i++) {
        const x = S.get(l[i]);
        if (x.type === 'text/plain') out[0] = x.data; else if (x.type === 'text/html') out[1] = x.data;
      }
      return out;
    };
    const is = d => S.has(d);
      for (let i = 0; i < NAMES.length; i++) tag(classes[NAMES[i]], NAMES[i]);
      ran('datatransfer', classes);
      return { __proto__: null, classes, make, seal, read, is };
  };
  for (let i = 0; i < NAMES.length; i++) {
    const name = NAMES[i];
    lazy(g, name, () => loaded().classes[name]);
  }
  // Para el navegador. Sin el guion cargado no hay ningun `DataTransfer` que reconocer.
  return {
    __proto__: null,
    make: (text, html, png, readonly) => loaded().make(text, html, png, readonly),
    seal: d => loaded().seal(d),
    read: d => loaded().read(d),
    is: d => built !== undefined && built.is(d),
  };
}
