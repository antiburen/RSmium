// IndexedDB: interfaces IDB* sobre las primitivas de `idb.rs` (N). Los datos viven en el
// proceso navegador; aqui estan los objetos, las comprobaciones sincronas del estandar, el ciclo
// de vida de las transacciones y los eventos. Ver `idb.rs` y `rsm-idb` (codigos de operacion).
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
(function (N, W) {
  'use strict';
  const g = globalThis, O = W.Object, dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), gopd = W['Object.getOwnPropertyDescriptor'], apply = W['Reflect.apply'], ownKeys = W['Reflect.ownKeys'];
  const hasOwnF = W['Object.hasOwnProperty'], hasOwn = (o, k) => apply(hasOwnF, o, [k]);
  const isArray = W['Array.isArray'], ArrayC = W.Array, StringC = W.String, NumberC = W.Number, MathTrunc = W['Math.trunc'], MathMin = W['Math.min'];
  const TE = W.TypeError, DOMEx = W.DOMException, QuotaEx = W.QuotaExceededError, PromiseC = W.Promise, Sym = W.Symbol;
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mHas = W['Map.has'], mDel = W['Map.delete'], mForEach = W['Map.forEach'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const sortF = W['Array.sort'], spliceF = W['Array.splice'], indexOfF = W['Array.indexOf'], splitF = W['String.split'];
  const dateTime = W['Date.getTime'], DateC = W.Date;
  const abLenG = W['ArrayBuffer.byteLength'], isView = W['ArrayBuffer.isView'], U8 = W.Uint8Array, ABC = W.ArrayBuffer, abSlice = W['ArrayBuffer.slice'];
  const iterSym = Sym.iterator, tagSym = Sym.toStringTag;
  const addEL = W['EventTarget.addEventListener'], prevDef = W['Event.preventDefault'], ET = W.EventTarget;
  // Arrays internos sin prototipo: un setter que la pagina ponga en Object.prototype no los toca.
  const nil = () => W['Object.setPrototypeOf']([], null);
  const mget = (m, k) => apply(mGet, m, [k]), mset = (m, k, v) => apply(mSet, m, [k, v]), mhas = (m, k) => apply(mHas, m, [k]), mdel = (m, k) => apply(mDel, m, [k]);
  const mvalues = m => { const a = nil(); apply(mForEach, m, [v => { a[a.length] = v; }]); return a; };
  const mkeys = m => { const a = nil(); apply(mForEach, m, [(v, k) => { a[a.length] = k; }]); return a; };
  const sorted = a => apply(sortF, a, []);
  const remove = (a, x) => { const i = apply(indexOfF, a, [x]); if (i >= 0) apply(spliceF, a, [i, 1]); };
  const split = (s, c) => apply(splitF, s, [c]);
  // Peticiones pendientes de una transaccion, en orden: casi siempre sale la primera.
  const pq = () => ({ a: nil(), h: 0 });
  const pLen = q => q.a.length - q.h;
  const pPush = (q, r) => { q.a[q.a.length] = r; };
  function pRemove(q, r) {
    if (q.a[q.h] === r) {
      q.a[q.h++] = undefined;
      if (q.h === q.a.length) { q.a.length = 0; q.h = 0; } else if (q.h > 1024 && q.h * 2 > q.a.length) { apply(spliceF, q.a, [0, q.h]); q.h = 0; }
      return;
    }
    const i = apply(indexOfF, q.a, [r, q.h]);
    if (i >= 0) apply(spliceF, q.a, [i, 1]);
  }
  function pTake(q) { const out = nil(); for (let i = q.h; i < q.a.length; i++) out[out.length] = q.a[i]; q.a.length = 0; q.h = 0; return out; }
  const ex = (name, msg) => (name === 'QuotaExceededError' ? new QuotaEx(msg) : new DOMEx(msg, name));

  // Codigos de `rsm_idb::engine::op`.
  const OPEN = 1, DELETE_DB = 2, DATABASES = 3, CLOSE = 4, BEGIN = 5, COMMIT = 6, ABORT = 7, VC_ACK = 8;
  const PUT = 20, GET = 21, GET_ALL = 22, COUNT = 23, DELETE = 24, CLEAR = 25, CURSOR = 26;
  const CREATE_STORE = 30, DELETE_STORE = 31, RENAME_STORE = 32, CREATE_INDEX = 33, DELETE_INDEX = 34, RENAME_INDEX = 35;
  const R_OK = 100, R_OPENED = 101, R_UPGRADE = 102, R_BLOCKED = 103, R_VERSIONCHANGE = 104, R_ERROR = 105, R_COMPLETE = 106, R_ABORTED = 107, R_FORCE_CLOSE = 108;
  const CANCELED = 1, THREW = 2;

  const KEY = {};
  const D = new WM();
  const own = (o, kind) => { const x = o !== null && (typeof o === 'object' || typeof o === 'function') ? apply(wmGet, D, [o]) : undefined; if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  const bind = (pub, x) => { W['Object.setPrototypeOf'](x, null); apply(wmSet, D, [pub, x]); return x; };

  // ---- cola de pasos (cada uno se ejecuta en la tarea de `idb.rs`, con microtareas detras) ----
  const Q = nil();
  let qHead = 0;
  const later = f => { if (qHead >= Q.length) N.wake(); Q[Q.length] = f; };
  const soon = f => { if (qHead >= Q.length) N.wake(); if (qHead > 0) { Q[--qHead] = f; } else { apply(spliceF, Q, [0, 0, f]); } };
  function step() {
    if (qHead >= Q.length) { Q.length = 0; qHead = 0; return false; }
    const f = Q[qHead]; Q[qHead++] = undefined;
    if (qHead > 1024 && qHead * 2 > Q.length) { apply(spliceF, Q, [0, qHead]); qHead = 0; }
    f();
    return true;
  }

  // ---- claves ----
  // Forma interna (la de los mensajes): numero, cadena, ArrayBuffer, { d: ms } (fecha) o array.
  const INVALID = Sym('invalid');
  const isDateObj = v => { try { apply(dateTime, v, []); return true; } catch (e) { return false; } };
  const isAB = v => { try { apply(abLenG, v, []); return true; } catch (e) { return false; } };
  function toKey(v, seen) {
    const t = typeof v;
    if (t === 'number') return v !== v ? INVALID : (v === 0 ? 0 : v);
    if (t === 'string') return v;
    if (t !== 'object' || v === null) return INVALID;
    if (isDateObj(v)) { const ms = apply(dateTime, v, []); return ms !== ms ? INVALID : { d: ms }; }
    // Decide la nativa que es binario (tambien un SharedArrayBuffer): este archivo se evalua al primer uso
    // y la pagina puede haber cambiado antes cualquier global. `null` en un buffer: esta separado.
    const b = N.binary(v);
    if (b !== null) return b;
    if (isAB(v) || isView(v)) return INVALID;
    if (isArray(v)) {
      if (seen === undefined) seen = nil();
      // Mas anidada no cabe en un mensaje (`rsm_idb::tlv::MAX_DEPTH`).
      if (seen.length >= 64 || apply(indexOfF, seen, [v]) >= 0) return INVALID;
      seen[seen.length] = v;
      const len = v.length, out = nil();
      for (let i = 0; i < len; i++) {
        if (!hasOwn(v, i)) return INVALID;
        const k = toKey(v[i], seen);
        if (k === INVALID) return INVALID;
        out[i] = k;
      }
      seen.length--;
      return out;
    }
    return INVALID;
  }
  const rank = k => typeof k === 'number' ? 0 : typeof k === 'string' ? 2 : isArray(k) ? 4 : hasOwn(k, 'd') ? 1 : 3;
  function cmp(a, b) {
    const ra = rank(a), rb = rank(b);
    if (ra !== rb) return ra < rb ? -1 : 1;
    switch (ra) {
      case 0: case 2: return a < b ? -1 : a > b ? 1 : 0;
      case 1: return a.d < b.d ? -1 : a.d > b.d ? 1 : 0;
      case 3: {
        const x = new U8(a), y = new U8(b), n = MathMin(x.length, y.length);
        for (let i = 0; i < n; i++) if (x[i] !== y[i]) return x[i] < y[i] ? -1 : 1;
        return x.length < y.length ? -1 : x.length > y.length ? 1 : 0;
      }
      default: {
        const n = MathMin(a.length, b.length);
        for (let i = 0; i < n; i++) { const c = cmp(a[i], b[i]); if (c !== 0) return c; }
        return a.length < b.length ? -1 : a.length > b.length ? 1 : 0;
      }
    }
  }
  function toValue(k) {
    switch (rank(k)) {
      case 0: case 2: return k;
      case 1: return new DateC(k.d);
      case 3: return apply(abSlice, k, [0]);
      default: { const a = new ArrayC(k.length); for (let i = 0; i < k.length; i++) dp(a, i, { value: toValue(k[i]), writable: true, enumerable: true, configurable: true }); return a; }
    }
  }
  function needKey(v) { const k = toKey(v); if (k === INVALID) throw ex('DataError', 'The parameter is not a valid key.'); return k; }

  // ---- rangos ----
  const rangeOf = r => [r.lower === undefined ? null : r.lower, r.upper === undefined ? null : r.upper, r.lowerOpen, r.upperOpen];
  function toRange(v, nullOk) {
    if (v !== null && typeof v === 'object') { const x = apply(wmGet, D, [v]); if (x !== undefined && x.kind === 'range') return rangeOf(x); }
    if (v === undefined || v === null) { if (nullOk) return null; throw ex('DataError', 'No key or key range specified.'); }
    const k = toKey(v);
    if (k === INVALID) throw ex('DataError', 'The parameter is not a valid key.');
    return [k, k, false, false];
  }
  function inRange(r, k) {
    if (r === null) return true;
    if (r[0] !== null) { const c = cmp(k, r[0]); if (c < 0 || (c === 0 && r[2])) return false; }
    if (r[1] !== null) { const c = cmp(k, r[1]); if (c > 0 || (c === 0 && r[3])) return false; }
    return true;
  }

  // ---- rutas de claves ----
  let idRe = null;
  try { idRe = new W.RegExp('^[\\p{ID_Start}$_][\\p{ID_Continue}$\\u200C\\u200D]*$', 'u'); } catch (e) { idRe = /^[A-Za-z$_ª-￿][A-Za-z0-9$_ª-￿]*$/; }
  const reExec = W['RegExp.exec'];
  const validId = s => apply(reExec, idRe, [s]) !== null;
  function validPathString(s) {
    if (s === '') return true;
    const parts = split(s, '.');
    for (let i = 0; i < parts.length; i++) if (!validId(parts[i])) return false;
    return true;
  }
  // La secuencia que entrega la pagina se recorre con su iterador, como en la plataforma: en estos
  // guiones un array corriente se recorre con el de fabrica.
  const sequence = v => { const f = v[iterSym]; return { __proto__: null, [iterSym]: () => apply(f, v, []) }; };
  // (DOMString or sequence<DOMString>)?
  function convertPath(v, nullable) {
    if (nullable && (v === null || v === undefined)) return null;
    if (v !== null && typeof v === 'object' && typeof v[iterSym] === 'function') {
      const out = nil();
      for (const x of sequence(v)) out[out.length] = StringC(x);
      return out;
    }
    return StringC(v);
  }
  function checkPath(p) {
    const ok = typeof p === 'string' ? validPathString(p) : p.length > 0 && (() => { for (let i = 0; i < p.length; i++) if (!validPathString(p[i])) return false; return true; })();
    if (!ok) throw ex('SyntaxError', 'The keyPath argument contains an invalid key path.');
  }
  function samePath(a, b) {
    if (typeof a === 'string' || typeof b === 'string') return a === b;
    if (a === null || b === null) return a === b;
    if (a.length !== b.length) return false;
    for (let i = 0; i < a.length; i++) if (a[i] !== b[i]) return false;
    return true;
  }
  // ---- conversiones de WebIDL ----
  function enforce(v, max, what) {
    const n = NumberC(v);
    if (n !== n || n === Infinity || n === -Infinity) throw new TE(`Value is not of type 'unsigned long${max > 4294967295 ? ' long' : ''}' (${what}).`);
    const t = MathTrunc(n);
    if (t < 0 || t > max) throw new TE(`Value is outside the range of ${what}.`);
    return t === 0 ? 0 : t;
  }
  const DIRS = { __proto__: null, next: 0, nextunique: 1, prev: 2, prevunique: 3 };
  const DIRNAMES = ['next', 'nextunique', 'prev', 'prevunique'];
  function direction(v) {
    if (v === undefined) return 0;
    const s = StringC(v), d = DIRS[s];
    if (d === undefined) throw new TE(`The provided value '${s}' is not a valid enum value of type IDBCursorDirection.`);
    return d;
  }
  const need = (n, len, what) => { if (len < n) throw new TE(`Failed to execute '${what}': ${n} argument${n > 1 ? 's' : ''} required, but only ${len} present.`); };

  // ---- interfaces publicas ----
  const handlerStore = new WM();
  function handlers(C, names) {
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      dp(C.prototype, 'on' + name, {
        get() { const h = apply(wmGet, handlerStore, [this]); const f = h && h[name]; return f === undefined ? null : f; },
        set(f) {
          let h = apply(wmGet, handlerStore, [this]);
          if (!h) { h = { __proto__: null }; apply(wmSet, handlerStore, [this, h]); }
          const first = !(name in h);
          h[name] = typeof f === 'function' || (f !== null && typeof f === 'object') ? f : null;
          if (first) {
            apply(addEL, this, [name, function (e) {
              const fn = h[name];
              if (typeof fn !== 'function') return;
              const r = apply(fn, this, [e]);
              if (r === false) apply(prevDef, e, []);
            }]);
          }
        },
        enumerable: true, configurable: true,
      });
    }
  }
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
  const illegal = t => { if (t !== KEY) throw new TE('Illegal constructor'); };

  const stringList = items => N.stringList(items);

  class IDBRequest extends ET {
    constructor(t = void 0) { illegal(t); super(); }
    get result() { const r = own(this, 'req'); if (!r.done) throw ex('InvalidStateError', 'The request has not finished.'); return r.result; }
    get error() { const r = own(this, 'req'); if (!r.done) throw ex('InvalidStateError', 'The request has not finished.'); return r.error; }
    get source() { return own(this, 'req').source; }
    get transaction() { const r = own(this, 'req'); return r.txn ? r.txn.pub : null; }
    get readyState() { return own(this, 'req').done ? 'done' : 'pending'; }
  }
  handlers(IDBRequest, ['success', 'error']);
  class IDBOpenDBRequest extends IDBRequest {
    constructor(t = void 0) { illegal(t); super(t); }
  }
  handlers(IDBOpenDBRequest, ['blocked', 'upgradeneeded']);

  // Peticiones vivas por identificador.
  const reqs = new MapC(), conns = new MapC(), txns = new MapC();
  let nextReq = 0, nextConn = 0, nextTxn = 0;

  function newReq(pub, source, txn) {
    return bind(pub, { kind: 'req', pub, id: 0, source, txn, done: false, result: undefined, error: null, ok: null, fail: null });
  }
  function register(r) { r.id = ++nextReq; mset(reqs, r.id, r); return r.id; }
  function take(id) {
    const r = mget(reqs, id);
    if (r === undefined) return undefined;
    mdel(reqs, id);
    if (r.txn) pRemove(r.txn.pending, r);
    return r;
  }

  // ---- eventos ----
  // Los padres de un evento van en una lista sin prototipo: el lado nativo no llama al iterador de
  // la pagina para leerla.
  const dbPath = T => { const a = nil(); if (T) { a[0] = T.pub; a[1] = T.conn.pub; } return a; };
  function afterEvent(T, f, isError, r) {
    if (!T || T.state !== 'active') return;
    T.state = 'inactive';
    if (f & THREW) { abortTxn(T, ex('AbortError', 'An exception was thrown in an event handler.'), false); return; }
    if (isError && !(f & CANCELED)) { abortTxn(T, r.error, false); return; }
    maybeCommit(T);
  }
  function fireSuccess(r) {
    const T = r.txn;
    if (T && T.state === 'finished') return;
    if (T && T.state === 'inactive') T.state = 'active';
    const f = N.dispatch(r.pub, 'success', 'Event', false, false, dbPath(T));
    soon(() => afterEvent(T, f, false, r));
  }
  function fireError(r) {
    const T = r.txn;
    if (T && T.state === 'finished') return;
    if (T && T.state === 'inactive') T.state = 'active';
    const f = N.dispatch(r.pub, 'error', 'Event', true, true, dbPath(T));
    soon(() => afterEvent(T, f, true, r));
  }
  function succeed(r, result) { later(() => { if (r.txn && r.txn.state === 'finished') return; r.done = true; r.result = result; r.error = null; fireSuccess(r); }); }
  function failReq(r, name, msg) { later(() => { if (r.txn && r.txn.state === 'finished') return; r.done = true; r.result = undefined; r.error = ex(name, msg); fireError(r); }); }

  // ---- transacciones ----
  class IDBTransaction extends ET {
    constructor(t = void 0) { illegal(t); super(); }
    get objectStoreNames() { const T = own(this, 'txn'); return stringList(T.upgrade ? storeNames(T.conn) : T.names); }
    get mode() { return own(this, 'txn').mode; }
    get durability() { return own(this, 'txn').durability; }
    get db() { return own(this, 'txn').conn.pub; }
    get error() { return own(this, 'txn').error; }
    objectStore(name) {
      const T = own(this, 'txn');
      need(1, arguments.length, 'objectStore');
      name = StringC(name);
      if (T.state === 'finished') throw ex('InvalidStateError', 'The transaction has finished.');
      const S = mget(T.conn.stores, name);
      if (S === undefined || (!T.upgrade && apply(indexOfF, T.names, [name]) < 0)) throw ex('NotFoundError', 'The specified object store was not found.');
      return storeHandle(T, S);
    }
    commit() {
      const T = own(this, 'txn');
      if (T.state !== 'active') throw ex('InvalidStateError', 'The transaction is not active.');
      T.state = 'committing';
      // Los errores de peticiones aun sin respuesta abortaran la transaccion.
      let first = nextReq + 1;
      for (let i = T.pending.h; i < T.pending.a.length; i++) if (T.pending.a[i].id < first) first = T.pending.a[i].id;
      N.send([COMMIT, T.id, true, first]);
    }
    abort() {
      const T = own(this, 'txn');
      if (T.state === 'committing' || T.state === 'finished') throw ex('InvalidStateError', 'The transaction has already been committed or aborted.');
      abortTxn(T, null, false);
    }
  }
  handlers(IDBTransaction, ['abort', 'complete', 'error']);

  function newTxn(C, id, mode, names, ids) {
    const pub = new IDBTransaction(KEY);
    const T = bind(pub, { kind: 'txn', pub, id, conn: C, mode, names, state: 'active', pending: pq(), error: null, stores: new MapC(), upgrade: mode === 'versionchange', openReq: null, writeSeq: 0, durability: 'default', snap: null, created: nil() });
    mset(txns, id, T);
    mset(C.txns, id, T);
    if (!T.upgrade) { fresh[fresh.length] = T; N.cleanupNeeded(); }
    return T;
  }
  const fresh = nil();
  function cleanup() {
    const l = apply(spliceF, fresh, [0, fresh.length]);
    for (let i = 0; i < l.length; i++) {
      const T = l[i];
      if (T.state === 'active') { T.state = 'inactive'; maybeCommit(T); }
    }
  }
  function maybeCommit(T) {
    if (T.state === 'inactive' && pLen(T.pending) === 0) {
      T.state = 'committing';
      N.send([COMMIT, T.id]);
    }
  }
  function endTxn(T) { mdel(txns, T.id); mdel(T.conn.txns, T.id); }
  function abortTxn(T, error, fromEngine) {
    if (T.state === 'finished') return;
    T.state = 'finished';
    T.error = error;
    if (!fromEngine) N.send([ABORT, T.id]);
    if (T.upgrade) revert(T);
    endTxn(T);
    const pend = pTake(T.pending);
    for (let i = 0; i < pend.length; i++) {
      const r = pend[i];
      mdel(reqs, r.id);
      later(() => { r.done = true; r.result = undefined; r.error = ex('AbortError', 'The transaction was aborted, so the request cannot be fulfilled.'); N.dispatch(r.pub, 'error', 'Event', true, true, dbPath(T)); });
    }
    later(() => {
      if (T.upgrade) { T.conn.upgradeTxn = null; T.conn.closePending = true; mdel(conns, T.conn.id); }
      const up = nil(); up[0] = T.conn.pub;
        N.dispatch(T.pub, 'abort', 'Event', true, false, up);
      if (T.upgrade && T.openReq) {
        const r = T.openReq;
        later(() => { r.done = true; r.result = undefined; r.error = ex('AbortError', 'The version change transaction was aborted.'); r.txn = null; N.dispatch(r.pub, 'error', 'Event', true, true, nil()); });
      }
    });
  }

  // ---- base de datos ----
  class IDBDatabase extends ET {
    constructor(t = void 0) { illegal(t); super(); }
    get name() { return own(this, 'db').name; }
    get version() { return own(this, 'db').version; }
    get objectStoreNames() { return stringList(storeNames(own(this, 'db'))); }
    transaction(storeNames, mode = void 0, options) {
      const C = own(this, 'db');
      need(1, arguments.length, 'transaction');
      let names = convertPath(storeNames, false);
      if (typeof names === 'string') names = [names];
      const m = mode === undefined ? 'readonly' : StringC(mode);
      if (m !== 'readonly' && m !== 'readwrite' && m !== 'versionchange') throw new TE(`The provided value '${m}' is not a valid enum value of type IDBTransactionMode.`);
      let dur = 'default';
      if (options !== undefined && options !== null) {
        const d = options.durability;
        if (d !== undefined) { dur = StringC(d); if (dur !== 'default' && dur !== 'strict' && dur !== 'relaxed') throw new TE(`The provided value '${dur}' is not a valid enum value of type IDBTransactionDurability.`); }
      }
      if (C.upgradeTxn) throw ex('InvalidStateError', 'A version change transaction is running.');
      if (C.closePending) throw ex('InvalidStateError', 'The database connection is closing.');
      const uniq = sorted(mkeys((() => { const s = new MapC(); for (let i = 0; i < names.length; i++) mset(s, names[i], true); return s; })()));
      const ids = nil();
      for (let i = 0; i < uniq.length; i++) {
        const S = mget(C.stores, uniq[i]);
        if (S === undefined) throw ex('NotFoundError', 'One of the specified object stores was not found.');
        ids[i] = S.id;
      }
      if (uniq.length === 0) throw ex('InvalidAccessError', 'The storeNames parameter was empty.');
      if (m === 'versionchange') throw new TE('The mode cannot be versionchange.');
      const id = ++nextTxn;
      const T = newTxn(C, id, m, uniq, ids);
      T.durability = dur;
      N.send([BEGIN, C.id, id, m === 'readwrite' ? 1 : 0, ids]);
      return T.pub;
    }
    close() {
      const C = own(this, 'db');
      if (C.closePending) return;
      C.closePending = true;
      mdel(conns, C.id);
      N.send([CLOSE, C.id]);
    }
    createObjectStore(name, options = void 0) {
      const C = own(this, 'db');
      need(1, arguments.length, 'createObjectStore');
      name = StringC(name);
      let keyPath = null, auto = false;
      if (options !== undefined && options !== null) {
        keyPath = convertPath(options.keyPath, true);
        auto = !!options.autoIncrement;
      }
      const T = C.upgradeTxn;
      if (!T) throw ex('InvalidStateError', 'The database is not running a version change transaction.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (keyPath !== null) checkPath(keyPath);
      if (mhas(C.stores, name)) throw ex('ConstraintError', 'An object store with the specified name already exists.');
      if (auto && (keyPath === '' || isArray(keyPath))) throw ex('InvalidAccessError', 'The autoIncrement option was set but the keyPath is empty or an array.');
      const S = { id: C.nextStore++, name, keyPath, auto, indexes: new MapC(), deleted: false };
      mset(C.stores, name, S);
      T.created[T.created.length] = S;
      N.send([CREATE_STORE, T.id, S.id, name, keyPath, auto]);
      return storeHandle(T, S);
    }
    deleteObjectStore(name) {
      const C = own(this, 'db');
      need(1, arguments.length, 'deleteObjectStore');
      name = StringC(name);
      const T = C.upgradeTxn;
      if (!T) throw ex('InvalidStateError', 'The database is not running a version change transaction.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      const S = mget(C.stores, name);
      if (S === undefined) throw ex('NotFoundError', 'The specified object store was not found.');
      mdel(C.stores, name);
      S.deleted = true;
      const xs = mvalues(S.indexes);
      for (let i = 0; i < xs.length; i++) xs[i].deleted = true;
      S.indexes = new MapC();
      N.send([DELETE_STORE, T.id, S.id]);
    }
  }
  handlers(IDBDatabase, ['abort', 'close', 'error', 'versionchange']);

  function storeNames(C) { return sorted(mkeys(C.stores)); }
  function newConn(id, meta) {
    const pub = new IDBDatabase(KEY);
    const C = bind(pub, { kind: 'db', pub, id, name: meta[0], version: meta[1], nextStore: meta[2], nextIndex: meta[3], stores: new MapC(), closePending: false, upgradeTxn: null, txns: new MapC() });
    const st = meta[4];
    for (let i = 0; i < st.length; i++) {
      const s = st[i];
      const S = { id: s[0], name: s[1], keyPath: s[2], auto: s[3], indexes: new MapC(), deleted: false };
      for (let j = 0; j < s[4].length; j++) {
        const x = s[4][j];
        mset(S.indexes, x[1], { id: x[0], name: x[1], keyPath: x[2], unique: x[3], multi: x[4], deleted: false });
      }
      mset(C.stores, S.name, S);
    }
    mset(conns, id, C);
    return C;
  }
  // Estado del esquema al empezar una actualizacion, para deshacerla si se aborta.
  function snapshot(C) {
    const stores = nil();
    const ss = mvalues(C.stores);
    for (let i = 0; i < ss.length; i++) {
      const S = ss[i], xs = mvalues(S.indexes), ix = nil();
      for (let j = 0; j < xs.length; j++) ix[j] = [xs[j], xs[j].name];
      stores[i] = [S, S.name, ix];
    }
    return { stores, version: C.version, nextStore: C.nextStore, nextIndex: C.nextIndex };
  }
  function revert(T) {
    const C = T.conn, s = T.snap;
    if (!s) return;
    for (let i = 0; i < T.created.length; i++) {
      const x = T.created[i];
      x.deleted = true;
      if (x.indexes) { const xs = mvalues(x.indexes); for (let j = 0; j < xs.length; j++) xs[j].deleted = true; x.indexes = new MapC(); }
    }
    const m = new MapC();
    for (let i = 0; i < s.stores.length; i++) {
      const entry = s.stores[i], S = entry[0], name = entry[1], ix = entry[2];
      S.name = name; S.deleted = false;
      const im = new MapC();
      for (let j = 0; j < ix.length; j++) { const X = ix[j][0], xn = ix[j][1]; X.name = xn; X.deleted = false; mset(im, xn, X); }
      S.indexes = im;
      mset(m, name, S);
    }
    C.stores = m;
    C.version = s.version;
    C.nextStore = s.nextStore;
    C.nextIndex = s.nextIndex;
  }

  // ---- almacenes ----
  class IDBObjectStore {
    constructor(t = void 0) { illegal(t); }
    get name() { return own(this, 'store').S.name; }
    set name(v) {
      const H = own(this, 'store'), T = H.T, S = H.S;
      v = StringC(v);
      if (!T.upgrade) throw ex('InvalidStateError', 'The object store can only be renamed during a version change transaction.');
      if (S.deleted) throw ex('InvalidStateError', 'The object store has been deleted.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (S.name === v) return;
      if (mhas(T.conn.stores, v)) throw ex('ConstraintError', 'An object store with the specified name already exists.');
      mdel(T.conn.stores, S.name);
      S.name = v;
      mset(T.conn.stores, v, S);
      N.send([RENAME_STORE, T.id, S.id, v]);
    }
    get keyPath() {
      const H = own(this, 'store'), p = H.S.keyPath;
      if (p === null || typeof p === 'string') return p;
      if (!H.pathPub) { const a = []; for (let i = 0; i < p.length; i++) dp(a, i, { value: p[i], writable: true, enumerable: true, configurable: true }); H.pathPub = a; }
      return H.pathPub;
    }
    get indexNames() { return stringList(sorted(mkeys(own(this, 'store').S.indexes))); }
    get transaction() { return own(this, 'store').T.pub; }
    get autoIncrement() { return own(this, 'store').S.auto; }
    put(value, key = void 0) { need(1, arguments.length, 'put'); return putReq(own(this, 'store'), value, key, arguments.length > 1, true, this); }
    add(value, key = void 0) { need(1, arguments.length, 'add'); return putReq(own(this, 'store'), value, key, arguments.length > 1, false, this); }
    delete(query) {
      const H = own(this, 'store');
      need(1, arguments.length, 'delete');
      writable(H);
      const r = toRange(query, false);
      return simple(H, null, this, [DELETE, 0, 0, H.S.id, r], () => undefined, true);
    }
    clear() {
      const H = own(this, 'store');
      writable(H);
      return simple(H, null, this, [CLEAR, 0, 0, H.S.id], () => undefined, true);
    }
    get(query) { const H = own(this, 'store'); need(1, arguments.length, 'get'); return getReq(H, null, this, query, false); }
    getKey(query) { const H = own(this, 'store'); need(1, arguments.length, 'getKey'); return getReq(H, null, this, query, true); }
    getAll(query = void 0, count) { return getAllReq(own(this, 'store'), null, this, query, count, 0, false); }
    getAllKeys(query = void 0, count) { return getAllReq(own(this, 'store'), null, this, query, count, 1, false); }
    getAllRecords(options = void 0) { return getAllReq(own(this, 'store'), null, this, options, undefined, 3, true); }
    count(query = void 0) { const H = own(this, 'store'); return countReq(H, null, this, query); }
    openCursor(query = void 0, dir) { return cursorReq(own(this, 'store'), null, this, query, dir, false); }
    openKeyCursor(query = void 0, dir) { return cursorReq(own(this, 'store'), null, this, query, dir, true); }
    index(name) {
      const H = own(this, 'store');
      need(1, arguments.length, 'index');
      name = StringC(name);
      if (H.S.deleted) throw ex('InvalidStateError', 'The object store has been deleted.');
      if (H.T.state === 'finished') throw ex('InvalidStateError', 'The transaction has finished.');
      const X = mget(H.S.indexes, name);
      if (X === undefined) throw ex('NotFoundError', 'The specified index was not found.');
      return indexHandle(H, X);
    }
    createIndex(name, keyPath, options = void 0) {
      const H = own(this, 'store'), T = H.T, S = H.S;
      need(2, arguments.length, 'createIndex');
      name = StringC(name);
      const path = convertPath(keyPath, false);
      let unique = false, multi = false;
      if (options !== undefined && options !== null) { unique = !!options.unique; multi = !!options.multiEntry; }
      if (!T.upgrade) throw ex('InvalidStateError', 'Indexes can only be created during a version change transaction.');
      if (S.deleted) throw ex('InvalidStateError', 'The object store has been deleted.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (mhas(S.indexes, name)) throw ex('ConstraintError', 'An index with the specified name already exists.');
      checkPath(path);
      if (multi && isArray(path)) throw ex('InvalidAccessError', 'The keyPath argument was an array and the multiEntry option is true.');
      const C = T.conn;
      const X = { id: C.nextIndex++, name, keyPath: path, unique, multi, deleted: false };
      mset(S.indexes, name, X);
      T.created[T.created.length] = X;
      N.send([CREATE_INDEX, T.id, S.id, X.id, name, path, unique, multi]);
      return indexHandle(H, X);
    }
    deleteIndex(name) {
      const H = own(this, 'store'), T = H.T, S = H.S;
      need(1, arguments.length, 'deleteIndex');
      name = StringC(name);
      if (!T.upgrade) throw ex('InvalidStateError', 'Indexes can only be deleted during a version change transaction.');
      if (S.deleted) throw ex('InvalidStateError', 'The object store has been deleted.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      const X = mget(S.indexes, name);
      if (X === undefined) throw ex('NotFoundError', 'The specified index was not found.');
      mdel(S.indexes, name);
      X.deleted = true;
      N.send([DELETE_INDEX, T.id, S.id, X.id]);
    }
  }
  function storeHandle(T, S) {
    let H = mget(T.stores, S);
    if (H === undefined) {
      const pub = new IDBObjectStore(KEY);
      H = bind(pub, { kind: 'store', pub, T, S, indexes: new MapC(), pathPub: null });
      mset(T.stores, S, H);
    }
    return H.pub;
  }
  function live(H, X) {
    if (H.S.deleted || (X && X.deleted)) throw ex('InvalidStateError', X ? 'The index or its object store has been deleted.' : 'The object store has been deleted.');
    if (H.T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
  }
  function writable(H) {
    live(H, null);
    if (H.T.mode === 'readonly') throw ex('ReadOnlyError', 'The transaction is read-only.');
  }
  // Envia una operacion de la transaccion con su peticion.
  function send(H, source, list, conv, write) {
    const T = H.T;
    const r = newReq(new IDBRequest(KEY), source, T);
    const id = register(r);
    list[1] = T.id; list[2] = id;
    // Sin memoria al reconstruir la respuesta (o ilegible): la peticion se rechaza, no se queda
    // pendiente.
    r.ok = v => {
      let out;
      try { out = conv(v); } catch (e) { failReq(r, 'UnknownError', 'The value could not be read.'); return; }
      succeed(r, out);
    };
    r.fail = (n, m) => failReq(r, n, m);
    pPush(T.pending, r);
    if (write) T.writeSeq++;
    N.send(list);
    return r;
  }
  function simple(H, X, source, list, conv, write) { live(H, X); return send(H, source, list, conv, write).pub; }
  function clone(T, value) {
    T.state = 'inactive';
    let buf;
    try { buf = N.ser(value); } finally { if (T.state === 'inactive') T.state = 'active'; }
    if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction was finished while the value was being cloned.');
    return buf;
  }
  function putReq(H, value, key, hasKey, overwrite, source, cursorKey) {
    writable(H);
    const S = H.S;
    const viaCursor = cursorKey !== undefined;
    if (S.keyPath !== null && hasKey && key !== undefined) throw ex('DataError', 'The object store uses in-line keys and the key parameter was provided.');
    if (!viaCursor && S.keyPath === null && !S.auto && (!hasKey || key === undefined)) throw ex('DataError', 'The object store uses out-of-line keys and has no key generator and the key parameter was not provided.');
    let k = null;
    if (hasKey && key !== undefined) k = needKey(key);
    const buf = clone(H.T, value);
    if (S.keyPath !== null) {
      const kp = N.extract(buf, S.keyPath);
      if (kp === null) throw ex('DataError', 'Evaluating the object store\'s key path yielded a value that is not a valid key.');
      if (kp === undefined) {
        if (cursorKey !== undefined) throw ex('DataError', 'Evaluating the key path of the value did not yield the cursor\'s effective key.');
        if (!S.auto) throw ex('DataError', 'Evaluating the object store\'s key path did not yield a value.');
        if (!N.injectable(buf, S.keyPath)) throw ex('DataError', 'A generated key could not be inserted into the value.');
      } else if (cursorKey !== undefined && cmp(kp, cursorKey) !== 0) {
        throw ex('DataError', 'The effective object store of this cursor uses in-line keys and evaluating the key path of the value parameter results in a different value than the cursor\'s effective key.');
      }
    }
    if (cursorKey !== undefined && S.keyPath === null) k = cursorKey;
    return send(H, source, [PUT, 0, 0, S.id, k, buf, overwrite], v => toValue(v), true).pub;
  }
  // Valor guardado: se reconstruye y, con generador y ruta, recibe su clave.
  function valueOf(S, rec) {
    return N.deser(rec[2]);
  }
  function getReq(H, X, source, query, keyOnly) {
    live(H, X);
    const r = toRange(query, false);
    const S = H.S;
    return send(H, source, [GET, 0, 0, S.id, X ? X.id : -1, r, keyOnly ? 1 : 2], v => v === undefined ? undefined : keyOnly ? toValue(v) : valueOf(S, v), false).pub;
  }
  // `getAll(query, count)` o `getAll(opciones)` (IDBGetAllOptions: query, count, direction).
  function isOptions(v) {
    if (v === null || typeof v !== 'object') return false;
    const x = apply(wmGet, D, [v]);
    if (x !== undefined && x.kind === 'range') return false;
    return !(isArray(v) || isDateObj(v) || isAB(v) || isView(v) || N.binary(v) !== null);
  }
  // kind: 0 valores, 1 claves primarias, 3 registros.
  function getAllReq(H, X, source, query, count, kind, forceOptions) {
    let q = query, n = 0, d = 0;
    if (forceOptions || isOptions(query)) {
      const o = query === undefined || query === null ? {} : query;
      const c = o.count;
      d = direction(o.direction);
      q = o.query;
      n = c === undefined ? 0 : enforce(c, 4294967295, 'count');
    } else if (count !== undefined) {
      n = enforce(count, 4294967295, 'count');
    }
    live(H, X);
    const r = toRange(q, true);
    const S = H.S;
    return send(H, source, [GET_ALL, 0, 0, S.id, X ? X.id : -1, r, n, kind === 1 ? 1 : 2, d], v => {
      const out = new ArrayC(v.length);
      for (let i = 0; i < v.length; i++) {
        const x = kind === 1 ? toValue(v[i]) : kind === 3 ? newRecord(v[i], X !== null) : valueOf(S, v[i]);
        dp(out, i, { value: x, writable: true, enumerable: true, configurable: true });
      }
      return out;
    }, false).pub;
  }
  class IDBRecord {
    constructor(t = void 0) { illegal(t); }
    get key() { return own(this, 'record').key; }
    get primaryKey() { return own(this, 'record').primaryKey; }
    get value() { return own(this, 'record').value; }
  }
  function newRecord(rec, fromIndex) {
    const pub = new IDBRecord(KEY);
    const pk = toValue(rec[1]);
    bind(pub, { kind: 'record', key: fromIndex ? toValue(rec[0]) : pk, primaryKey: pk, value: N.deser(rec[2]) });
    return pub;
  }
  function countReq(H, X, source, query) {
    live(H, X);
    const r = toRange(query, true);
    return send(H, source, [COUNT, 0, 0, H.S.id, X ? X.id : -1, r], v => v, false).pub;
  }

  // ---- indices ----
  class IDBIndex {
    constructor(t = void 0) { illegal(t); }
    get name() { return own(this, 'index').X.name; }
    set name(v) {
      const I = own(this, 'index'), H = I.H, T = H.T, X = I.X;
      v = StringC(v);
      if (!T.upgrade) throw ex('InvalidStateError', 'The index can only be renamed during a version change transaction.');
      if (X.deleted || H.S.deleted) throw ex('InvalidStateError', 'The index or its object store has been deleted.');
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (X.name === v) return;
      if (mhas(H.S.indexes, v)) throw ex('ConstraintError', 'An index with the specified name already exists.');
      mdel(H.S.indexes, X.name);
      X.name = v;
      mset(H.S.indexes, v, X);
      N.send([RENAME_INDEX, T.id, H.S.id, X.id, v]);
    }
    get objectStore() { return own(this, 'index').H.pub; }
    get keyPath() {
      const I = own(this, 'index'), p = I.X.keyPath;
      if (typeof p === 'string') return p;
      if (!I.pathPub) { const a = []; for (let i = 0; i < p.length; i++) dp(a, i, { value: p[i], writable: true, enumerable: true, configurable: true }); I.pathPub = a; }
      return I.pathPub;
    }
    get multiEntry() { return own(this, 'index').X.multi; }
    get unique() { return own(this, 'index').X.unique; }
    get(query) { const I = own(this, 'index'); need(1, arguments.length, 'get'); return getReq(I.H, I.X, this, query, false); }
    getKey(query) { const I = own(this, 'index'); need(1, arguments.length, 'getKey'); return getReq(I.H, I.X, this, query, true); }
    getAll(query = void 0, count) { const I = own(this, 'index'); return getAllReq(I.H, I.X, this, query, count, 0, false); }
    getAllKeys(query = void 0, count) { const I = own(this, 'index'); return getAllReq(I.H, I.X, this, query, count, 1, false); }
    getAllRecords(options = void 0) { const I = own(this, 'index'); return getAllReq(I.H, I.X, this, options, undefined, 3, true); }
    count(query = void 0) { const I = own(this, 'index'); return countReq(I.H, I.X, this, query); }
    openCursor(query = void 0, dir) { const I = own(this, 'index'); return cursorReq(I.H, I.X, this, query, dir, false); }
    openKeyCursor(query = void 0, dir) { const I = own(this, 'index'); return cursorReq(I.H, I.X, this, query, dir, true); }
  }
  function indexHandle(H, X) {
    let I = mget(H.indexes, X);
    if (I === undefined) {
      const pub = new IDBIndex(KEY);
      I = bind(pub, { kind: 'index', pub, H, X, pathPub: null });
      mset(H.indexes, X, I);
    }
    return I.pub;
  }

  // ---- cursores ----
  class IDBCursor {
    constructor(t = void 0) { illegal(t); }
    get source() { return own(this, 'cursor').source; }
    get direction() { return DIRNAMES[own(this, 'cursor').dir]; }
    get key() { const c = own(this, 'cursor'); if (c.key === undefined) return undefined; if (!c.keyPubSet) { c.keyPub = toValue(c.key); c.keyPubSet = true; } return c.keyPub; }
    get primaryKey() { const c = own(this, 'cursor'); if (c.pk === undefined) return undefined; if (!c.pkPubSet) { c.pkPub = toValue(c.pk); c.pkPubSet = true; } return c.pkPub; }
    get request() { return own(this, 'cursor').req.pub; }
    advance(count) {
      const c = own(this, 'cursor');
      need(1, arguments.length, 'advance');
      const n = enforce(count, 4294967295, 'count');
      if (n === 0) throw new TE('A count argument with value 0 (zero) was supplied, must be greater than 0.');
      cursorUsable(c);
      iterate(c, null, null, n);
    }
    continue(key = void 0) {
      const c = own(this, 'cursor');
      cursorUsable(c);
      let k = null;
      if (key !== undefined) {
        k = needKey(key);
        const d = cmp(k, c.key);
        if (c.dir < 2 ? d <= 0 : d >= 0) throw ex('DataError', 'The parameter is less than or equal to this cursor\'s position.');
      }
      iterate(c, k, null, 1);
    }
    continuePrimaryKey(key, primaryKey) {
      const c = own(this, 'cursor');
      need(2, arguments.length, 'continuePrimaryKey');
      const T = c.H.T;
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (c.H.S.deleted || (c.X && c.X.deleted)) throw ex('InvalidStateError', 'The cursor\'s source or effective object store has been deleted.');
      if (!c.X) throw ex('InvalidAccessError', 'The cursor\'s source is not an index.');
      if (c.dir === 1 || c.dir === 3) throw ex('InvalidAccessError', 'The cursor\'s direction is not "next" or "prev".');
      if (!c.gotValue) throw ex('InvalidStateError', 'The cursor is being iterated or has iterated past its end.');
      const k = needKey(key), p = needKey(primaryKey);
      const d = cmp(k, c.key);
      if (c.dir === 0 ? (d < 0 || (d === 0 && cmp(p, c.pk) <= 0)) : (d > 0 || (d === 0 && cmp(p, c.pk) >= 0))) throw ex('DataError', 'The parameters are not past this cursor\'s position.');
      iterate(c, k, p, 1);
    }
    update(value) {
      const c = own(this, 'cursor');
      need(1, arguments.length, 'update');
      const T = c.H.T;
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (T.mode === 'readonly') throw ex('ReadOnlyError', 'The record may not be updated inside a read-only transaction.');
      if (c.H.S.deleted || (c.X && c.X.deleted)) throw ex('InvalidStateError', 'The cursor\'s source or effective object store has been deleted.');
      if (!c.gotValue) throw ex('InvalidStateError', 'The cursor is being iterated or has iterated past its end.');
      if (c.keyOnly) throw ex('InvalidStateError', 'The cursor is a key cursor.');
      return putReq(c.H, value, undefined, false, true, this, c.pk);
    }
    delete() {
      const c = own(this, 'cursor');
      const T = c.H.T;
      if (T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
      if (T.mode === 'readonly') throw ex('ReadOnlyError', 'The record may not be deleted inside a read-only transaction.');
      if (c.H.S.deleted || (c.X && c.X.deleted)) throw ex('InvalidStateError', 'The cursor\'s source or effective object store has been deleted.');
      if (!c.gotValue) throw ex('InvalidStateError', 'The cursor is being iterated or has iterated past its end.');
      if (c.keyOnly) throw ex('InvalidStateError', 'The cursor is a key cursor.');
      return send(c.H, this, [DELETE, 0, 0, c.H.S.id, [c.pk, c.pk, false, false]], () => undefined, true).pub;
    }
  }
  class IDBCursorWithValue extends IDBCursor {
    constructor(t = void 0) { illegal(t); super(t); }
    get value() {
      const c = own(this, 'cursor');
      if (!c.valueSet) { c.valuePub = c.raw === undefined ? undefined : valueOf(c.H.S, [c.key, c.pk, c.raw]); c.valueSet = true; c.raw = undefined; }
      return c.valuePub;
    }
  }
  function cursorUsable(c) {
    if (c.H.T.state !== 'active') throw ex('TransactionInactiveError', 'The transaction is not active.');
    if (c.H.S.deleted || (c.X && c.X.deleted)) throw ex('InvalidStateError', 'The cursor\'s source or effective object store has been deleted.');
    if (!c.gotValue) throw ex('InvalidStateError', 'The cursor is being iterated or has iterated past its end.');
  }
  function cursorReq(H, X, source, query, dir, keyOnly) {
    const d = direction(dir);
    live(H, X);
    const r = toRange(query, true);
    const req = newReq(new IDBRequest(KEY), source, H.T);
    const pub = keyOnly ? new IDBCursor(KEY) : new IDBCursorWithValue(KEY);
    const c = bind(pub, { kind: 'cursor', pub, req, source, H, X, dir: d, keyOnly, range: r, key: undefined, pk: undefined, raw: undefined, gotValue: false, keyPub: undefined, keyPubSet: false, pkPub: undefined, pkPubSet: false, valuePub: undefined, valueSet: false, cache: null, cacheSeq: -1, streak: 0 });
    fetchCursor(c, null, null, null, null, 1, 1);
    return req.pub;
  }
  function setRecord(c, rec) {
    if (rec === undefined) {
      c.key = undefined; c.pk = undefined; c.raw = undefined; c.gotValue = false;
      c.keyPubSet = false; c.pkPubSet = false; c.valueSet = false; c.valuePub = undefined;
      return null;
    }
    c.key = rec[0]; c.pk = rec[1]; c.raw = rec[2]; c.gotValue = true;
    c.keyPubSet = false; c.pkPubSet = false; c.valueSet = false; c.valuePub = undefined;
    return c.pub;
  }
  // Pide al navegador el siguiente registro (y los que vengan detras).
  function fetchCursor(c, pk0, pp0, tk, tp, count, prefetch) {
    const T = c.H.T, req = c.req;
    req.done = false;
    const id = register(req);
    req.ok = list => {
      const recs = list;
      c.cache = recs.length > 1 ? apply(spliceF, recs, [1, recs.length - 1]) : null;
      c.cacheSeq = T.writeSeq;
      const first = recs.length ? recs[0] : undefined;
      later(() => { if (T.state === 'finished') return; req.done = true; req.error = null; req.result = setRecord(c, first); fireSuccess(req); });
    };
    req.fail = (n, m) => failReq(req, n, m);
    pPush(T.pending, req);
    N.send([CURSOR, T.id, id, c.H.S.id, c.X ? c.X.id : -1, c.range, c.dir, c.keyOnly, pk0, pp0, tk, tp, count, prefetch]);
  }
  function iterate(c, tk, tp, count) {
    const T = c.H.T, req = c.req;
    c.gotValue = false;
    // Lectura anticipada: sirve si nada escribio desde entonces y no hay nada por delante.
    if (tk === null && count === 1 && c.cache && c.cache.length > 0 && c.cacheSeq === T.writeSeq && pLen(T.pending) === 0) {
      const rec = c.cache[0];
      apply(spliceF, c.cache, [0, 1]);
      req.done = false;
      pPush(T.pending, req);
      later(() => {
        if (T.state === 'finished') return;
        pRemove(T.pending, req);
        req.done = true; req.error = null; req.result = setRecord(c, rec);
        fireSuccess(req);
      });
      return;
    }
    c.cache = null;
    c.streak++;
    const prefetch = tk === null && count === 1 ? MathMin(4 << MathMin(c.streak, 6), 256) : 1;
    fetchCursor(c, c.key, c.pk, tk, tp, count, prefetch);
  }

  // ---- IDBKeyRange ----
  class IDBKeyRange {
    constructor(t = void 0) { illegal(t); }
    get lower() { const r = own(this, 'range'); return r.lower === undefined ? undefined : toValue(r.lower); }
    get upper() { const r = own(this, 'range'); return r.upper === undefined ? undefined : toValue(r.upper); }
    get lowerOpen() { return own(this, 'range').lowerOpen; }
    get upperOpen() { return own(this, 'range').upperOpen; }
    includes(key) { const r = own(this, 'range'); need(1, arguments.length, 'includes'); return inRange(rangeOf(r), needKey(key)); }
    static only(v) { need(1, arguments.length, 'only'); const k = needKey(v); return makeRange(k, k, false, false); }
    static lowerBound(v, open = void 0) { need(1, arguments.length, 'lowerBound'); return makeRange(needKey(v), undefined, !!open, true); }
    static upperBound(v, open = void 0) { need(1, arguments.length, 'upperBound'); return makeRange(undefined, needKey(v), true, !!open); }
    static bound(l, u, lo = void 0, uo) {
      need(2, arguments.length, 'bound');
      const a = needKey(l), b = needKey(u), c = cmp(a, b);
      if (c > 0 || (c === 0 && (lo || uo))) throw ex('DataError', 'The lower key is greater than the upper key.');
      return makeRange(a, b, !!lo, !!uo);
    }
  }
  function makeRange(lower, upper, lo, uo) {
    const pub = new IDBKeyRange(KEY);
    bind(pub, { kind: 'range', lower, upper, lowerOpen: lo, upperOpen: uo });
    return pub;
  }

  // ---- fabrica ----
  // Como Chrome con las cookies del sitio bloqueadas: la peticion falla, sin llegar al navegador.
  const DENIED = 'The user denied permission to access the database.';
  class IDBFactory {
    constructor(t = void 0) { illegal(t); }
    open(name, version = void 0) {
      own(this, 'factory');
      need(1, arguments.length, 'open');
      name = StringC(name);
      let v = null;
      if (version !== undefined) {
        v = enforce(version, 9007199254740991, 'version');
        if (v === 0) throw new TE('The version provided must not be 0.');
      }
      if (!N.allowed()) throw ex('SecurityError', 'Access to the IndexedDB API is denied in this context.');
      const r = newReq(new IDBOpenDBRequest(KEY), null, null);
      const id = register(r), conn = ++nextConn, tid = ++nextTxn;
      r.ok = meta => { const C = newConn(conn, meta); later(() => { r.done = true; r.result = C.pub; r.error = null; fireSuccess(r); }); };
      r.fail = (n, m) => later(() => { r.done = true; r.result = undefined; r.error = ex(n, m); N.dispatch(r.pub, 'error', 'Event', true, true, nil()); });
      r.upgrade = (old, nv, meta) => {
        const C = newConn(conn, meta);
        C.version = nv;
        const snap = snapshot(C);
        snap.version = old;
        const T = newTxn(C, tid, 'versionchange', nil(), nil());
        T.state = 'inactive';
        T.snap = snap;
        T.openReq = r;
        C.upgradeTxn = T;
        r.txn = T;
        later(() => {
          if (T.state === 'finished') return;
          r.done = true; r.result = C.pub; r.error = null;
          T.state = 'active';
          const f = N.dispatch(r.pub, 'upgradeneeded', 'IDBVersionChangeEvent', false, false, nil(), old, nv);
          soon(() => afterEvent(T, f, false, r));
        });
      };
      if (N.blocked()) { mdel(reqs, id); r.fail('UnknownError', DENIED); }
      else N.send([OPEN, id, name, v, conn, tid]);
      return r.pub;
    }
    deleteDatabase(name) {
      own(this, 'factory');
      need(1, arguments.length, 'deleteDatabase');
      name = StringC(name);
      if (!N.allowed()) throw ex('SecurityError', 'Access to the IndexedDB API is denied in this context.');
      const r = newReq(new IDBOpenDBRequest(KEY), null, null);
      const id = register(r);
      r.ok = old => later(() => { r.done = true; r.result = undefined; r.error = null; N.dispatch(r.pub, 'success', 'IDBVersionChangeEvent', false, false, nil(), old, null); });
      r.fail = (n, m) => later(() => { r.done = true; r.result = undefined; r.error = ex(n, m); N.dispatch(r.pub, 'error', 'Event', true, true, nil()); });
      if (N.blocked()) { mdel(reqs, id); r.fail('UnknownError', DENIED); }
      else N.send([DELETE_DB, id, name]);
      return r.pub;
    }
    databases() {
      try { own(this, 'factory'); } catch (e) { return apply(W['Promise.reject'], PromiseC, [e]); }
      if (!N.allowed()) return apply(W['Promise.reject'], PromiseC, [ex('SecurityError', 'Access to the IndexedDB API is denied in this context.')]);
      if (N.blocked()) return apply(W['Promise.reject'], PromiseC, [ex('UnknownError', DENIED)]);
      let res, rej;
      const p = new PromiseC((a, b) => { res = a; rej = b; });
      const r = { kind: 'req', txn: null, id: 0, ok: null, fail: null };
      const id = register(r);
      r.ok = list => { const out = []; for (let i = 0; i < list.length; i++) dp(out, i, { value: { name: list[i][0], version: list[i][1] }, writable: true, enumerable: true, configurable: true }); later(() => res(out)); };
      r.fail = (n, m) => later(() => rej(ex(n, m)));
      N.send([DATABASES, id]);
      return p;
    }
    cmp(a, b) {
      own(this, 'factory');
      need(2, arguments.length, 'cmp');
      return cmp(needKey(a), needKey(b));
    }
  }

  // ---- respuestas del navegador ----
  function receive(m) {
    switch (m[0]) {
      case R_OK: { const r = take(m[1]); if (r && r.ok) r.ok(m[2]); break; }
      case R_ERROR: { const r = take(m[1]); if (r && r.fail) r.fail(m[2], m[3]); break; }
      case R_OPENED: { const r = take(m[1]); if (r && r.ok) r.ok(m[2]); break; }
      case R_UPGRADE: { const r = take(m[1]); if (r && r.upgrade) r.upgrade(m[2], m[3], m[4]); break; }
      case R_BLOCKED: {
        const r = mget(reqs, m[1]);
        if (r) later(() => N.dispatch(r.pub, 'blocked', 'IDBVersionChangeEvent', false, false, nil(), m[2], m[3]));
        break;
      }
      case R_VERSIONCHANGE: {
        const C = mget(conns, m[1]);
        if (!C) break;
        later(() => {
          if (!C.closePending) N.dispatch(C.pub, 'versionchange', 'IDBVersionChangeEvent', false, false, nil(), m[2], m[3]);
          soon(() => N.send([VC_ACK, C.id]));
        });
        break;
      }
      case R_COMPLETE: {
        const T = mget(txns, m[1]);
        if (!T || T.state === 'finished') break;
        T.state = 'finished';
        endTxn(T);
        if (T.upgrade) T.conn.upgradeTxn = null;
        later(() => {
          const up = nil(); up[0] = T.conn.pub;
          N.dispatch(T.pub, 'complete', 'Event', false, false, up);
          if (T.upgrade && T.openReq) {
            const r = T.openReq, C = T.conn;
            later(() => {
              r.txn = null;
              if (C.closePending) { r.result = undefined; r.error = ex('AbortError', 'The connection was closed before the upgrade finished.'); N.dispatch(r.pub, 'error', 'Event', true, true, nil()); }
              else { r.error = null; N.dispatch(r.pub, 'success', 'Event', false, false, nil()); }
            });
          }
        });
        break;
      }
      case R_ABORTED: { const T = mget(txns, m[1]); if (T) abortTxn(T, ex(m[2], m[3]), true); break; }
      case R_FORCE_CLOSE: {
        const C = mget(conns, m[1]);
        if (!C) break;
        C.closePending = true;
        const live = mvalues(C.txns);
        for (let i = 0; i < live.length; i++) abortTxn(live[i], ex('AbortError', 'The connection was closed.'), true);
        mdel(conns, C.id);
        later(() => N.dispatch(C.pub, 'close', 'Event', false, false, nil()));
        break;
      }
    }
  }

  const factory = new IDBFactory(KEY);
  bind(factory, { kind: 'factory' });
  finish(IDBRequest, 'IDBRequest');
  finish(IDBOpenDBRequest, 'IDBOpenDBRequest');
  finish(IDBTransaction, 'IDBTransaction');
  finish(IDBDatabase, 'IDBDatabase');
  finish(IDBObjectStore, 'IDBObjectStore');
  finish(IDBIndex, 'IDBIndex');
  finish(IDBCursor, 'IDBCursor');
  finish(IDBCursorWithValue, 'IDBCursorWithValue');
  finish(IDBKeyRange, 'IDBKeyRange');
  // Sus constructores de rangos son estaticos de la interfaz: tambien se enumeran.
  for (const k of ['only', 'lowerBound', 'upperBound', 'bound']) {
    const d = gopd(IDBKeyRange, k);
    d.enumerable = true;
    dp(IDBKeyRange, k, d);
  }
  finish(IDBRecord, 'IDBRecord');
  finish(IDBFactory, 'IDBFactory');
  dp(g, 'indexedDB', { get() { return factory; }, enumerable: true, configurable: true });
  // Conexiones abiertas o peticiones en curso: la pagina no se puede congelar.
  const mSize = W['Map.size'], sz = m => apply(mSize, m, []);
  const busy = () => sz(conns) > 0 || sz(reqs) > 0 || sz(txns) > 0 || qHead < Q.length;
  return { receive, step, cleanup, busy };
})
