// BroadcastChannel y Web Locks sobre las primitivas de `lib.rs` (N). Lo compartido vive en el
// proceso navegador; aqui estan los objetos, las comprobaciones sincronas del estandar y las
// promesas. Devuelve lo que `lib.rs` llama al llegar novedades.
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
(function (N, W) {
  'use strict';
  const g = globalThis, O = W.Object, dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null)), gopd = W['Object.getOwnPropertyDescriptor'], apply = W['Reflect.apply'], create = W['Object.create'], ownKeys = W['Reflect.ownKeys'];
  const TE = W.TypeError, DOMEx = W.DOMException, PromiseC = W.Promise, StringC = W.String;
  const pResolve = W['Promise.resolve'], pReject = W['Promise.reject'];
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mDel = W['Map.delete'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const ET = W.EventTarget, addEL = W['EventTarget.addEventListener'], removeEL = W['EventTarget.removeEventListener'];
  const abortedG = W['AbortSignal.aborted'], reasonG = W['AbortSignal.reason'];
  const tagSym = W.Symbol.toStringTag;
  const mget = (m, k) => apply(mGet, m, [k]), mset = (m, k, v) => apply(mSet, m, [k, v]), mdel = (m, k) => apply(mDel, m, [k]);
  const ex = (name, msg) => new DOMEx(msg, name);
  const resolved = v => apply(pResolve, PromiseC, [v]);
  const rejected = e => apply(pReject, PromiseC, [e]);
  // Array propio, sin pasar por setters que la pagina ponga en Array.prototype.
  const list = items => { const a = []; for (let i = 0; i < items.length; i++) dp(a, i, { value: items[i], writable: true, enumerable: true, configurable: true }); return a; };

  const D = new WM();
  const own = (o, kind) => { const x = o !== null && (typeof o === 'object' || typeof o === 'function') ? apply(wmGet, D, [o]) : undefined; if (x === undefined || x.kind !== kind) throw new TE('Illegal invocation'); return x; };
  const bind = (pub, x) => { W['Object.setPrototypeOf'](x, null); apply(wmSet, D, [pub, x]); return x; };

  // Canales abiertos, peticiones de locks y consultas: mientras haya alguno, el documento no
  // se congela.
  const chans = new MapC(), reqs = new MapC(), queries = new MapC();
  let open = 0, pending = 0, nextCh = 1, nextReq = 1;
  const upd = () => N.busy(open > 0 || pending > 0);

  // ---- BroadcastChannel ----

  class BroadcastChannel extends ET {
    constructor(name) {
      if (arguments.length < 1) throw new TE("Failed to construct 'BroadcastChannel': 1 argument required, but only 0 present.");
      const n = StringC(name);
      super();
      const x = bind(this, { kind: 'bc', name: n, id: 0, closed: false, h: { message: null, messageerror: null }, w: { message: null, messageerror: null } });
      // Sin canal con el navegador, con demasiados abiertos o con un nombre demasiado largo, el
      // canal existe pero no oye nada.
      if (open < 1000 && (N.env() & 1) !== 0) {
        const id = nextCh++;
        if (N.open(id, n)) {
          x.id = id;
          mset(chans, id, this);
          open++;
          upd();
        }
      }
    }
    get name() { return own(this, 'bc').name; }
    postMessage(message) {
      const x = own(this, 'bc');
      if (arguments.length < 1) throw new TE("Failed to execute 'postMessage' on 'BroadcastChannel': 1 argument required, but only 0 present.");
      if (x.closed) throw ex('InvalidStateError', "Failed to execute 'postMessage' on 'BroadcastChannel': Channel is closed");
      const b = N.ser(message);
      if (x.id !== 0) N.post(x.id, b);
    }
    close() {
      const x = own(this, 'bc');
      if (x.closed) return;
      x.closed = true;
      if (x.id !== 0) {
        N.close(x.id);
        mdel(chans, x.id);
        x.id = 0;
        open--;
        upd();
      }
    }
  }
  const HANDLED = ['message', 'messageerror'];
  for (let i = 0; i < HANDLED.length; i++) {
    const t = HANDLED[i];
    dp(BroadcastChannel.prototype, 'on' + t, {
      get() { return own(this, 'bc').h[t]; },
      set(v) {
        const x = own(this, 'bc');
        x.h[t] = typeof v === 'function' || (typeof v === 'object' && v !== null) ? v : null;
        if (x.h[t] !== null && x.w[t] === null) {
          const self = this;
          x.w[t] = function (e) { const h = x.h[t]; if (typeof h === 'function') return apply(h, self, [e]); };
          apply(addEL, this, [t, x.w[t]]);
        }
      },
      enumerable: true,
      configurable: true,
    });
  }
  dp(BroadcastChannel.prototype, tagSym, { value: 'BroadcastChannel', configurable: true });

  // ---- Web Locks ----

  class Lock {
    constructor() { throw new TE('Illegal constructor'); }
    get name() { return own(this, 'lock').name; }
    get mode() { return own(this, 'lock').mode; }
  }
  dp(Lock.prototype, tagSym, { value: 'Lock', configurable: true });
  const newLock = (name, mode) => { const l = create(Lock.prototype); bind(l, { kind: 'lock', name, mode }); return l; };

  const fail = (what, msg) => "Failed to execute '" + what + "' on 'LockManager': " + msg;
  const isSignal = s => { if (abortedG === undefined) return false; try { apply(abortedG, s, []); return true; } catch (e) { return false; } };
  // El documento puede usar la API: no es opaco y tiene canal con el navegador.
  function usable(what) {
    const e = N.env();
    if ((e & 2) !== 0) throw ex('SecurityError', fail(what, 'Access to the Locks API is denied in this context.'));
    if ((e & 1) === 0) throw ex('InvalidStateError', fail(what, 'The document is not fully active.'));
  }
  function forget(r) {
    if (mget(reqs, r.id) === r) {
      mdel(reqs, r.id);
      pending--;
      upd();
    }
  }

  // Con las cookies y datos del sitio bloqueados tampoco hay locks, como en Chrome (el navegador
  // los niega igual).
  function allowed() {
    if (N.blocked()) throw ex('SecurityError', 'The request was denied.');
  }

  class LockManager {
    constructor() { throw new TE('Illegal constructor'); }
    request(name, options, callback = void 0) {
      try { own(this, 'lm'); } catch (e) { return rejected(e); }
      const argc = arguments.length;
      return new PromiseC((resolve, reject) => {
        if (argc < 2) throw new TE(fail('request', '2 arguments required, but only ' + argc + ' present.'));
        let opts = options, cb = callback;
        if (argc === 2) { cb = options; opts = undefined; }
        const n = StringC(name);
        let mode = 'exclusive', ifAvailable = false, steal = false, signal;
        if (opts !== undefined && opts !== null) {
          if (typeof opts !== 'object' && typeof opts !== 'function') throw new TE(fail('request', "The provided value is not of type 'LockOptions'."));
          // Miembros del diccionario en orden alfabetico, como los lee WebIDL.
          ifAvailable = !!opts.ifAvailable;
          const m = opts.mode;
          if (m !== undefined) {
            mode = StringC(m);
            if (mode !== 'exclusive' && mode !== 'shared') throw new TE(fail('request', "Failed to read the 'mode' property from 'LockOptions': The provided value '" + mode + "' is not a valid enum value of type LockMode."));
          }
          const s = opts.signal;
          if (s !== undefined) {
            if (!isSignal(s)) throw new TE(fail('request', "Failed to read the 'signal' property from 'LockOptions': Failed to convert value to 'AbortSignal'."));
            signal = s;
          }
          steal = !!opts.steal;
        }
        if (typeof cb !== 'function') throw new TE(fail('request', "The callback provided as parameter 2 is not a function."));
        usable('request');
        if (n.length > 0 && n[0] === '-') throw ex('NotSupportedError', fail('request', "Names cannot start with '-'."));
        if (steal && ifAvailable) throw ex('NotSupportedError', fail('request', "The 'steal' and 'ifAvailable' options cannot be used together."));
        if (steal && mode !== 'exclusive') throw ex('NotSupportedError', fail('request', "The 'steal' option may only be used with 'exclusive' locks."));
        if (signal !== undefined && (steal || ifAvailable)) throw ex('NotSupportedError', fail('request', "The 'signal' option cannot be used with 'steal' or 'ifAvailable'."));
        if (signal !== undefined && apply(abortedG, signal, [])) throw apply(reasonG, signal, []);
        allowed();
        const id = nextReq;
        if (!N.request(id, n, mode === 'exclusive', ifAvailable, steal)) throw ex('NotSupportedError', fail('request', 'The lock name is too long.'));
        nextReq++;
        // Estado: 0 pendiente, 1 concedido (el callback corre), 2 terminado.
        const r = { id, name: n, mode, cb, resolve, reject, state: 0, signal, onAbort: null };
        mset(reqs, id, r);
        pending++;
        upd();
        if (signal !== undefined) {
          r.onAbort = () => {
            if (r.state !== 0) return;
            r.state = 2;
            N.release(id);
            forget(r);
            reject(apply(reasonG, signal, []));
          };
          apply(addEL, signal, ['abort', r.onAbort, { once: true }]);
        }
      });
    }
    query() {
      try { own(this, 'lm'); } catch (e) { return rejected(e); }
      return new PromiseC((resolve, reject) => {
        usable('query');
        allowed();
        const id = nextReq++;
        mset(queries, id, { resolve, reject });
        pending++;
        upd();
        N.query(id);
      });
    }
  }
  dp(LockManager.prototype, tagSym, { value: 'LockManager', configurable: true });
  const locks = create(LockManager.prototype);
  bind(locks, { kind: 'lm' });

  // Concedido (`lock`) o no disponible (`null`): corre el callback; su resultado decide la
  // promesa de `request()` y, al asentarse, se suelta el lock.
  function granted(id, held) {
    const r = mget(reqs, id);
    if (r === undefined || r.state !== 0) {
      // Retirada mientras llegaba la concesion.
      if (held) N.release(id);
      return;
    }
    if (r.signal !== undefined) apply(removeEL, r.signal, ['abort', r.onAbort]);
    r.state = 1;
    let p;
    try {
      p = resolved(apply(r.cb, undefined, [held ? newLock(r.name, r.mode) : null]));
    } catch (e) {
      p = rejected(e);
    }
    const done = () => {
      if (r.state === 1 && held) N.release(id);
      r.state = 2;
      forget(r);
    };
    // Con `await`, que no pregunta a la pagina por `Symbol.species` ni llama a su `then`.
    (async () => {
      let v;
      try { v = await p; } catch (e) { done(); r.reject(e); return; }
      done();
      r.resolve(v);
    })();
  }

  // Los accesores perezosos de `lib.rs` pasan a ser las propiedades de siempre (solo donde los
  // hay: fuera de un contexto seguro no existen las de Web Locks).
  const P = W['Object.getPrototypeOf'](g);
  // Sin iteradores ni lecturas heredadas: la pagina ya ha podido cambiar los prototipos.
  const put = (o, k, v) => { const d = gopd(o, k); if (d !== undefined && gopd(d, 'get') !== undefined) dp(o, k, { value: v, writable: true, configurable: true }); };
  if (P !== null) {
    put(P, 'BroadcastChannel', BroadcastChannel);
    put(P, 'LockManager', LockManager);
    put(P, 'Lock', Lock);
  }
  put(g, 'BroadcastChannel', BroadcastChannel);
  put(g, 'LockManager', LockManager);
  put(g, 'Lock', Lock);
  const NAVIGATORS = ['Navigator', 'WorkerNavigator'];
  for (let i = 0; i < NAVIGATORS.length; i++) {
    const C = g[NAVIGATORS[i]];
    if (typeof C === 'function' && gopd(C.prototype, 'locks') !== undefined) dp(C.prototype, 'locks', gopd({ get locks() { return locks; } }, 'locks'));
  }

  // Los miembros de una interfaz se enumeran (WebIDL), y los de una clase de JavaScript no.
  for (const C of [BroadcastChannel, Lock, LockManager]) {
    const p = C.prototype, keys = ownKeys(p);
    for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      if (k === 'constructor' || typeof k !== 'string') continue;
      const d = gopd(p, k);
      d.enumerable = true;
      dp(p, k, d);
    }
  }
  return {
    BroadcastChannel,
    LockManager,
    Lock,
    locks,
    chan(id) { return mget(chans, id); },
    // 1 concedida, 2 no disponible, 3 robada, 4 fallida (demasiadas en el proceso).
    lock(kind, id) {
      if (kind === 1 || kind === 2) return granted(id, kind === 1);
      const q = mget(queries, id);
      if (q !== undefined) {
        mdel(queries, id);
        pending--;
        upd();
        q.reject(ex('UnknownError', fail('query', 'Too many lock requests.')));
        return;
      }
      const r = mget(reqs, id);
      if (r === undefined || r.state === 2) return;
      if (r.signal !== undefined && r.state === 0) apply(removeEL, r.signal, ['abort', r.onAbort]);
      r.state = 2;
      forget(r);
      if (kind === 3) r.reject(ex('AbortError', 'The lock was stolen by another request.'));
      else r.reject(ex('UnknownError', fail('request', 'Too many lock requests.')));
    },
    snapshot(id, held, waiting) {
      const q = mget(queries, id);
      if (q === undefined) return;
      mdel(queries, id);
      pending--;
      upd();
      const conv = a => {
        const out = { __proto__: null, length: a.length };
        for (let i = 0; i < a.length; i++) out[i] = { name: a[i][0], mode: a[i][1] ? 'exclusive' : 'shared', clientId: a[i][2] };
        return list(out);
      };
      q.resolve({ held: conv(held), pending: conv(waiting) });
    },
  };
});
