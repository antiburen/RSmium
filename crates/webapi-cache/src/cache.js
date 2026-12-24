// Cache Storage: `CacheStorage` y `Cache` sobre las primitivas de `cache.rs` (N). Los datos viven
// en el proceso navegador; aqui estan las comprobaciones del estandar, la lectura de los cuerpos y
// las promesas. Ver `cache.rs` y `rsm-cache-wire` (limites y codigos de respuesta).
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
(function (N, W) {
  'use strict';
  const g = globalThis, O = W.Object, dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), gopd = W['Object.getOwnPropertyDescriptor'], apply = W['Reflect.apply'], ownKeys = W['Reflect.ownKeys'], freeze = W['Object.freeze'];
  const TE = W.TypeError, DOMEx = W.DOMException, QuotaEx = W.QuotaExceededError, PromiseC = W.Promise, StringC = W.String;
  const thenF = W['Promise.then'];
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mDel = W['Map.delete'], mHas = W['Map.has'], mForEach = W['Map.forEach'], mClear = W['Map.clear'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const RequestC = W.Request, FR = W.FinalizationRegistry, frRegister = W['FinalizationRegistry.register'];
  const urlOf = W['Request.url'], indexOfF = W['String.indexOf'], sliceF = W['String.slice'];
  const iterSym = W.Symbol.iterator, tagSym = W.Symbol.toStringTag;
  // Arrays internos sin prototipo: un setter que la pagina ponga en Array.prototype no los toca.
  const nil = () => W['Object.setPrototypeOf']([], null);
  const add = (a, x) => { a[a.length] = x; };
  // Array para la pagina, con sus elementos como propios.
  function pub(a, frozen) {
    const out = [];
    for (let i = 0; i < a.length; i++) dp(out, i, { value: a[i], writable: true, enumerable: true, configurable: true });
    return frozen ? freeze(out) : out;
  }
  const ex = (name, msg) => (name === 'QuotaExceededError' ? new QuotaEx(msg) : new DOMEx(msg, name));
  // Las promesas internas (nunca salen a la pagina) llevan `then` y `constructor` propios: ni al
  // escucharlas ni al cumplir otra con ellas se consulta nada que la pagina pueda cambiar.
  const NONE = { __proto__: null, value: undefined }, THEN = { __proto__: null, value: thenF };
  const sealed = p => { dp(p, 'constructor', NONE); dp(p, 'then', THEN); return p; };
  const then = (p, a, b) => sealed(apply(thenF, sealed(p), [a, b]));
  // Escucha una promesa interna (`N.readBody`, `N.fetch`), que la pagina no ve y que se cumple con
  // una caja sin prototipo (`{ v }`): ningun `then` de la pagina puede cambiar lo que se guarda.
  const inner = (p, a, b) => { then(p, x => a(x.v), b); };
  // Promesa con el resultado de `f` (o rechazada con lo que lance).
  const run = f => new PromiseC(res => { res(f()); });

  // Codigos de `Outcome` en `cache.rs`.
  const HANDLE = 0, BOOL = 1, NAMES = 2, ENTRIES = 3, BATCH = 4, FAILED = 5, USAGE = 6;
  // Lo que `estimate()` suma al uso como cuota: lo mismo que Chrome (10 GiB, tambien en incognito,
  // para no delatarlo ni el tamano del disco).
  const QUOTA_EXTRA = 10 * 1024 * 1024 * 1024;
  // Modos de consulta.
  const FIRST = 0, ALL = 1, KEYS = 2;
  // `rsm_cache_wire::MAX_BATCH`.
  const MAX_BATCH = 1000;

  const KEY = {};
  const D = new WM();
  const own = (o, kind) => { const x = o !== null && typeof o === 'object' ? apply(wmGet, D, [o]) : undefined; if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  const bind = (o, x) => { W['Object.setPrototypeOf'](x, null); apply(wmSet, D, [o, x]); return x; };
  const illegal = t => { if (t !== KEY) throw new TE('Illegal constructor'); };
  function need(n, got, where, iface) { if (got < n) throw new TE(`Failed to execute '${where}' on '${iface}': ${n} argument${n > 1 ? 's' : ''} required, but only ${got} present.`); }
  function allowed(where, iface) {
    if (!N.allowed()) throw ex('SecurityError', `Failed to execute '${where}' on '${iface}': An attempt was made to break through the security policy of the user agent.`);
  }

  // ---- peticiones al navegador ----
  const pending = new MapC();
  let next = 0, broken = false;
  function newId() {
    do { next = next >= 0xFFFFFFF0 ? 1 : next + 1; } while (apply(mHas, pending, [next]));
    return next;
  }
  // Promesa de la respuesta `[codigo, a, b]`; `send(id)` encola la llamada y da `false` si no
  // hace falta (la consulta no puede encontrar nada): entonces la promesa da `null`.
  function call(send) {
    return sealed(new PromiseC((res, rej) => {
      if (broken) throw ex('UnknownError', 'Cache Storage is not available in this page.');
      const id = newId();
      if (send(id) === false) { res(null); return; }
      apply(mSet, pending, [id, { res, rej }]);
    }));
  }
  function want(r, code) {
    if (r === null || r[0] !== code) throw ex('UnknownError', 'Unexpected reply from the browser.');
    return r[1];
  }
  function receive(id, code, a, b) {
    const p = apply(mGet, pending, [id]);
    if (p === undefined) return;
    apply(mDel, pending, [id]);
    if (code === FAILED) { p.rej(a === 'TypeError' ? new TE(b) : ex(a, b)); return; }
    const r = nil(); r[0] = code; r[1] = a; r[2] = b;
    p.res(r);
  }
  function fail() {
    broken = true;
    const all = nil();
    apply(mForEach, pending, [p => add(all, p)]);
    apply(mClear, pending, []);
    for (let i = 0; i < all.length; i++) all[i].rej(ex('UnknownError', 'Cache Storage stopped working in this page.'));
  }

  // ---- argumentos ----
  // `RequestInfo`: el mismo `Request` o uno nuevo a partir de la cadena.
  const toRequest = v => N.isRequest(v) ? v : new RequestC(StringC(v));
  function options(o, multi, where, iface) {
    const r = { s: false, m: false, v: false, name: undefined };
    if (o === undefined || o === null) return r;
    if (typeof o !== 'object' && typeof o !== 'function') throw new TE(`Failed to execute '${where}' on '${iface}': The provided value is not of type '${multi ? 'MultiCacheQueryOptions' : 'CacheQueryOptions'}'.`);
    r.m = !!o.ignoreMethod; r.s = !!o.ignoreSearch; r.v = !!o.ignoreVary;
    if (multi) { const n = o.cacheName; if (n !== undefined) r.name = StringC(n); }
    return r;
  }
  // `sequence<RequestInfo>`: recorre el iterable de la pagina.
  function sequence(v, where) {
    if (v === null || (typeof v !== 'object' && typeof v !== 'function')) throw new TE(`Failed to execute '${where}' on 'Cache': The provided value cannot be converted to a sequence.`);
    const f = v[iterSym];
    if (typeof f !== 'function') throw new TE(`Failed to execute '${where}' on 'Cache': The object must have a callable @@iterator property.`);
    const out = nil(), it = apply(f, v, []);
    for (;;) {
      const s = it.next();
      if (s === null || typeof s !== 'object') throw new TE('The iterator result is not an object.');
      if (s.done) break;
      add(out, N.isRequest(s.value) ? s.value : StringC(s.value));
    }
    return out;
  }

  // ---- consultas ----
  // Entradas `[peticion, respuesta]` de una consulta, pidiendo las paginas que hagan falta.
  // `request` es un `Request` o `null` (todas).
  function collect(target, name, request, o, mode) {
    const acc = nil();
    const page = skip => then(call(id => N.query(id, target, name, request, o.s, o.m, o.v, mode, skip)), r => {
      if (r === null) return acc;
      const list = want(r, ENTRIES);
      for (let i = 0; i < list.length; i++) add(acc, list[i]);
      if (r[2] === true && mode !== FIRST && list.length > 0) return page(skip + list.length);
      return acc;
    });
    return page(0);
  }
  // Peticion de una consulta: `undefined` si no puede encontrar nada (otro metodo que GET).
  function queryRequest(request, o) {
    if (N.isRequest(request)) return (!o.m && N.method(request) !== 'GET') ? undefined : request;
    return new RequestC(StringC(request));
  }
  function first(target, name, request, o) {
    const r = queryRequest(request, o);
    if (r === undefined) return undefined;
    return then(collect(target, name, r, o, FIRST), l => l.length > 0 ? l[0][1] : undefined);
  }
  function many(target, request, o, mode) {
    let r = null;
    if (request !== undefined) {
      r = queryRequest(request, o);
      if (r === undefined) return pub(nil(), true);
    }
    return then(collect(target, undefined, r, o, mode), l => {
      const out = nil();
      for (let i = 0; i < l.length; i++) { const x = l[i][mode === KEYS ? 0 : 1]; if (x !== null) add(out, x); }
      return pub(out, true);
    });
  }

  // ---- escritura ----
  // Comprobaciones de una respuesta que se va a guardar (`put` y `addAll`).
  function checkResponse(r, where, fetched) {
    const info = N.respInfo(r);
    if (fetched && (info[3] === 'error' || info[0] < 200 || info[0] > 299)) throw new TE(`Failed to execute '${where}' on 'Cache': Request failed`);
    if (info[0] === 206) throw new TE(`Failed to execute '${where}' on 'Cache': Partial response (status code 206) is unsupported`);
    if (info[2]) throw new TE(`Failed to execute '${where}' on 'Cache': Vary header contains *`);
    if (info[1]) throw new TE(`Failed to execute '${where}' on 'Cache': Response body is already used`);
    return info;
  }
  function checkRequest(r, where) {
    if (!N.httpUrl(r)) throw new TE(`Failed to execute '${where}' on 'Cache': Request scheme '${schemeOf(r)}' is unsupported`);
    if (N.method(r) !== 'GET') throw new TE(`Failed to execute '${where}' on 'Cache': Request method '${N.method(r)}' is unsupported`);
  }
  function schemeOf(r) {
    const u = StringC(apply(urlOf, r, []));
    const i = apply(indexOfF, u, [':']);
    return i < 0 ? u : apply(sliceF, u, [0, i]);
  }
  // Lee los cuerpos (la respuesta queda usada) y guarda todo en un lote.
  function store(C, reqs, resps) {
    const bodies = nil();
    let left = resps.length, done = null, failed = null;
    const all = new PromiseC((res, rej) => { done = res; failed = rej; });
    // Sin cuerpo no se lee nada (la respuesta no queda usada). El de una opaca lo guarda el
    // navegador: se espera a que lo tenga entero.
    for (let i = 0; i < resps.length; i++) {
      if (N.respInfo(resps[i])[4]) {
        const arriving = N.parked(resps[i]);
        const ready = ok => { if (ok === false) return failed(new TE(`Failed to execute 'put' on 'Cache': Request failed`)); bodies[i] = null; if (--left === 0) done(); };
        if (arriving === undefined) ready(true); else then(arriving, ready, failed);
        continue;
      }
      inner(N.readBody(resps[i]), b => { bodies[i] = b; if (--left === 0) done(); }, e => failed(e));
    }
    const sent = then(all, () => call(id => {
      const ops = nil();
      for (let i = 0; i < reqs.length; i++) { const op = nil(); op[0] = 0; op[1] = reqs[i]; op[2] = resps[i]; op[3] = bodies[i]; add(ops, op); }
      N.batch(id, C.h, ops);
    }));
    return then(sent, r => { want(r, BATCH); return undefined; });
  }

  // ---- interfaces ----
  function finish(C, name) {
    const p = C.prototype;
    const keys = ownKeys(p);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      if (k === 'constructor' || typeof k !== 'string') continue;
      const d = gopd(p, k);
      d.enumerable = true;
      dp(p, k, d);
    }
    dp(p, tagSym, { value: name, configurable: true });
    dp(g, name, { value: C, writable: true, configurable: true, enumerable: false });
  }

  // Se suelta el manejador del navegador cuando la pagina ya no tiene el `Cache`.
  const handles = new FR(h => N.release(h));

  class Cache {
    constructor(t = void 0) { illegal(t); }
    match(request, options_ = void 0) {
      return run(() => {
        const C = own(this, 'cache'); need(1, arguments.length, 'match', 'Cache'); allowed('match', 'Cache');
        return first(C.h, undefined, request, options(options_, false, 'match', 'Cache'));
      });
    }
    matchAll(request = void 0, options_) {
      return run(() => {
        const C = own(this, 'cache'); allowed('matchAll', 'Cache');
        return many(C.h, request, options(options_, false, 'matchAll', 'Cache'), ALL);
      });
    }
    keys(request = void 0, options_) {
      return run(() => {
        const C = own(this, 'cache'); allowed('keys', 'Cache');
        return many(C.h, request, options(options_, false, 'keys', 'Cache'), KEYS);
      });
    }
    add(request) {
      return run(() => {
        own(this, 'cache'); need(1, arguments.length, 'add', 'Cache');
        const one = nil(); add(one, N.isRequest(request) ? request : StringC(request));
        return addAll(this, one, 'add');
      });
    }
    addAll(requests) {
      return run(() => {
        own(this, 'cache'); need(1, arguments.length, 'addAll', 'Cache');
        return addAll(this, sequence(requests, 'addAll'), 'addAll');
      });
    }
    put(request, response) {
      return run(() => {
        const C = own(this, 'cache'); need(2, arguments.length, 'put', 'Cache');
        const req = N.isRequest(request) ? request : StringC(request);
        if (!N.isResponse(response)) throw new TE("Failed to execute 'put' on 'Cache': parameter 2 is not of type 'Response'.");
        allowed('put', 'Cache');
        const r = toRequest(req);
        checkRequest(r, 'put');
        checkResponse(response, 'put', false);
        const rq = nil(), rs = nil(); add(rq, r); add(rs, response);
        return store(C, rq, rs);
      });
    }
    delete(request, options_ = void 0) {
      return run(() => {
        const C = own(this, 'cache'); need(1, arguments.length, 'delete', 'Cache');
        const req = N.isRequest(request) ? request : StringC(request);
        const o = options(options_, false, 'delete', 'Cache');
        allowed('delete', 'Cache');
        const r = queryRequest(req, o);
        if (r === undefined || !N.httpUrl(r)) return false;
        return then(call(id => {
          const op = nil(); op[0] = 1; op[1] = r; op[2] = o.s; op[3] = o.m; op[4] = o.v;
          const ops = nil(); add(ops, op);
          N.batch(id, C.h, ops);
        }), x => want(x, BATCH)[0] === true);
      });
    }
  }

  function addAll(cache, list, where) {
    const C = own(cache, 'cache');
    allowed(where, 'Cache');
    const reqs = nil();
    for (let i = 0; i < list.length; i++) {
      const r = toRequest(list[i]);
      checkRequest(r, where);
      add(reqs, r);
    }
    if (reqs.length === 0) return undefined;
    if (reqs.length > MAX_BATCH) throw ex('QuotaExceededError', `Failed to execute '${where}' on 'Cache': Too many requests in one operation.`);
    const resps = nil();
    let left = reqs.length, done = null, failed = null;
    const all = new PromiseC((res, rej) => { done = res; failed = rej; });
    for (let i = 0; i < reqs.length; i++) {
      inner(N.fetch(reqs[i]), r => {
        try { checkResponse(r, where, true); } catch (e) { failed(e); return; }
        resps[i] = r;
        if (--left === 0) done();
      }, e => failed(e));
    }
    return then(all, () => store(C, reqs, resps));
  }

  class CacheStorage {
    constructor(t = void 0) { illegal(t); }
    match(request, options_ = void 0) {
      return run(() => {
        own(this, 'storage'); need(1, arguments.length, 'match', 'CacheStorage');
        const req = N.isRequest(request) ? request : StringC(request);
        const o = options(options_, true, 'match', 'CacheStorage');
        allowed('match', 'CacheStorage');
        return first(-1, o.name === undefined ? null : o.name, req, o);
      });
    }
    has(cacheName) {
      return run(() => {
        own(this, 'storage'); need(1, arguments.length, 'has', 'CacheStorage');
        const n = StringC(cacheName);
        allowed('has', 'CacheStorage');
        return then(call(id => { N.has(id, n); }), r => want(r, BOOL));
      });
    }
    open(cacheName) {
      return run(() => {
        own(this, 'storage'); need(1, arguments.length, 'open', 'CacheStorage');
        const n = StringC(cacheName);
        allowed('open', 'CacheStorage');
        return then(call(id => { N.open(id, n); }), r => {
          const h = want(r, HANDLE);
          const c = new Cache(KEY);
          bind(c, { kind: 'cache', h });
          apply(frRegister, handles, [c, h]);
          return c;
        });
      });
    }
    delete(cacheName) {
      return run(() => {
        own(this, 'storage'); need(1, arguments.length, 'delete', 'CacheStorage');
        const n = StringC(cacheName);
        allowed('delete', 'CacheStorage');
        return then(call(id => { N.del(id, n); }), r => want(r, BOOL));
      });
    }
    keys() {
      return run(() => {
        own(this, 'storage'); allowed('keys', 'CacheStorage');
        return then(call(id => { N.names(id); }), r => {
          const l = want(r, NAMES), out = nil();
          for (let i = 0; i < l.length; i++) add(out, l[i]);
          return pub(out, false);
        });
      });
    }
  }

  // `navigator.storage`: el uso de la particion (solo la suya) y la cuota de Chrome. Sin
  // particion (origen opaco) rechaza con TypeError, como Chrome.
  function storageAllowed(where) {
    if (!N.allowed()) throw new TE(`Failed to execute '${where}' on 'StorageManager': Access to storage is not allowed in this context.`);
  }
  class StorageManager {
    constructor(t = void 0) { illegal(t); }
    estimate() {
      return run(() => {
        own(this, 'manager'); storageAllowed('estimate');
        return then(call(id => { N.estimate(id); }), r => {
          const idb = want(r, USAGE), cache = r[2], usage = idb + cache;
          const usageDetails = {};
          if (idb > 0) usageDetails.indexedDB = idb;
          if (cache > 0) usageDetails.caches = cache;
          return { quota: usage + QUOTA_EXTRA, usage, usageDetails };
        });
      });
    }
    // Sin permiso de almacenamiento persistente (como Chrome en un sitio sin interaccion).
    persisted() {
      return run(() => { own(this, 'manager'); storageAllowed('persisted'); return false; });
    }
    persist() {
      return run(() => { own(this, 'manager'); storageAllowed('persist'); return false; });
    }
  }

  finish(Cache, 'Cache');
  finish(CacheStorage, 'CacheStorage');
  // `persist()` solo existe en la ventana.
  if (typeof g.WorkerGlobalScope === 'function') delete StorageManager.prototype.persist;
  finish(StorageManager, 'StorageManager');
  const storage = new CacheStorage(KEY);
  bind(storage, { kind: 'storage' });
  dp(g, 'caches', { get() { return storage; }, enumerable: true, configurable: true });
  const manager = new StorageManager(KEY);
  bind(manager, { kind: 'manager' });
  const nav = g.navigator, navP = nav !== null && typeof nav === 'object' ? W['Object.getPrototypeOf'](nav) : null;
  if (navP !== null) dp(navP, 'storage', gopd({ get storage() { if (this !== nav) throw new TE('Illegal invocation'); return manager; } }, 'storage'));
  return { receive, broken: fail };
})
