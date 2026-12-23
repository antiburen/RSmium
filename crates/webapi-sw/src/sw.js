// Service workers: `ServiceWorkerContainer`, `ServiceWorkerRegistration` y `ServiceWorker` en las
// ventanas, y `ServiceWorkerGlobalScope` y `ExtendableEvent` en el hilo de un service worker, sobre
// las primitivas de `sw.rs` (N). El registro vive en el proceso navegador (`rsm-sw`); aqui estan
// los objetos, las promesas y los eventos. Ver `rsm_sw::op` (codigos y forma de los mensajes).
// `W` son las funciones de fabrica (`originals.rs`): se carga cuando la pagina ya ha corrido.
// `start` es el mensaje `START` en el hilo de un service worker y `undefined` en una ventana.
(function (N, W, start) {
  'use strict';
  const g = globalThis, dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null));
  const apply = W['Reflect.apply'];
  const TE = W.TypeError, DOMEx = W.DOMException, PromiseC = W.Promise, StringC = W.String;
  const resolveF = W['Promise.resolve'];
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mDel = W['Map.delete'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const addEL = W['EventTarget.addEventListener'], remEL = W['EventTarget.removeEventListener'];
  const prevDef = W['Event.preventDefault'], ET = W.EventTarget, EventC = W.Event;
  const tagSym = W.Symbol.toStringTag;
  const nil = () => W['Object.setPrototypeOf']([], null);

  // Codigos de `rsm_sw::op`.
  const REGISTER = 300, GET_REGISTRATION = 301, GET_REGISTRATIONS = 302, UNREGISTER = 303, UPDATE = 304, READY = 305,
    SKIP_WAITING = 310, EVENT_DONE = 311, R_OK = 350, R_ERROR = 351, REG = 360, STATE = 361, UPDATE_FOUND = 362,
    DISPATCH = 371;
  const STATES = ['parsed', 'installing', 'installed', 'activating', 'activated', 'redundant'];
  const VIA = ['imports', 'all', 'none'];

  const KEY = {};
  const D = new WM();
  const own = (o, kind) => {
    const x = o !== null && typeof o === 'object' ? apply(wmGet, D, [o]) : undefined;
    if (x === undefined || (kind !== undefined && x.kind !== kind)) throw new TE('Illegal invocation');
    return x;
  };
  const bind = (o, x) => { W['Object.setPrototypeOf'](x, null); apply(wmSet, D, [o, x]); return x; };
  const illegal = t => { if (t !== KEY) throw new TE('Illegal constructor'); };
  const ex = (name, msg) => (name === 'TypeError' ? new TE(msg) : new DOMEx(msg, name));
  const need = (got, where, iface) => {
    if (got < 1) throw new TE(`Failed to execute '${where}' on '${iface}': 1 argument required, but only 0 present.`);
  };
  // `then` sin preguntar a la pagina: lo hace el motor, sin mirar `constructor` ni `Symbol.species`.
  const then = N.react;
  // La promesa que da `f` (o una rechazada con lo que lance). Sin resolver una con otra, que
  // llamaria al `then` de la pagina.
  const run = f => { try { return f(); } catch (e) { return new PromiseC((_, rej) => rej(e)); } };

  // Crea la interfaz `C` como global, con su nombre de clase.
  function expose(name, C) {
    dp(g, name, { value: C, writable: true, configurable: true });
    dp(C.prototype, tagSym, { value: name, configurable: true });
  }
  // Atributos `on...` de los tipos `names`.
  function handlers(proto, names) {
    for (let i = 0; i < names.length; i++) {
      const type = names[i];
      dp(proto, 'on' + type, {
        get() {
          const d = own(this === undefined || this === null ? g : this);
          const s = d.on === undefined ? undefined : apply(mGet, d.on, [type]);
          return s === undefined ? null : s.fn;
        },
        set(v) {
          const t = this === undefined || this === null ? g : this;
          const d = own(t);
          if (d.on === undefined) d.on = new MapC();
          const fn = (typeof v === 'function' || (typeof v === 'object' && v !== null)) ? v : null;
          let s = apply(mGet, d.on, [type]);
          if (s === undefined) {
            if (fn === null) return;
            s = { __proto__: null, fn };
            s.listener = function (ev) {
              if (typeof s.fn === 'function' && apply(s.fn, this, [ev]) === false) apply(prevDef, ev, []);
            };
            apply(mSet, d.on, [type, s]);
            apply(addEL, t, [type, s.listener]);
          } else if (fn === null) {
            apply(mDel, d.on, [type]);
            apply(remEL, t, [type, s.listener]);
          } else {
            s.fn = fn;
          }
        },
        enumerable: true, configurable: true,
      });
    }
  }
  const getter = (proto, name, get) => dp(proto, name, { get, enumerable: true, configurable: true });
  const method = (proto, name, fn) => dp(proto, name, { value: fn, writable: true, enumerable: true, configurable: true });

  // ---- peticiones al navegador ----
  const pending = new MapC();
  let next = 0;
  // Promesa de la respuesta `[R_OK, req, valor]` convertida con `read`; `msg(req)` es el mensaje.
  function call(msg, read) {
    return new PromiseC((res, rej) => {
      next = next >= 0x7FFFFFFF ? 1 : next + 1;
      const req = next;
      N.send(msg(req));
      apply(mSet, pending, [req, { __proto__: null, res, rej, read }]);
    });
  }

  // ---- objetos ----
  const regs = new MapC(), vers = new MapC();
  class ServiceWorker extends ET {
    constructor(t) { illegal(t); super(); }
  }
  getter(ServiceWorker.prototype, 'scriptURL', function scriptURL() { return own(this, 'ver').url; });
  getter(ServiceWorker.prototype, 'state', function state() { return own(this, 'ver').state; });
  handlers(ServiceWorker.prototype, ['statechange', 'error']);
  // `[id, script, estado]` o `null`.
  function version(desc) {
    if (desc === null || desc === undefined) return null;
    let x = apply(mGet, vers, [desc[0]]);
    if (x === undefined) {
      const pub = new ServiceWorker(KEY);
      x = bind(pub, { kind: 'ver', id: desc[0], url: desc[1], state: STATES[desc[2]] });
      x.pub = pub;
      apply(mSet, vers, [desc[0], x]);
    } else {
      x.state = STATES[desc[2]];
    }
    return x.pub;
  }
  class ServiceWorkerRegistration extends ET {
    constructor(t) { illegal(t); super(); }
  }
  const RP = ServiceWorkerRegistration.prototype;
  getter(RP, 'installing', function installing() { return own(this, 'reg').installing; });
  getter(RP, 'waiting', function waiting() { return own(this, 'reg').waiting; });
  getter(RP, 'active', function active() { return own(this, 'reg').active; });
  getter(RP, 'scope', function scope() { return own(this, 'reg').scope; });
  getter(RP, 'updateViaCache', function updateViaCache() { return own(this, 'reg').via; });
  method(RP, 'update', function update() {
    return run(() => {
      const d = own(this, 'reg');
      return call(req => [UPDATE, req, d.id], registration);
    });
  });
  method(RP, 'unregister', function unregister() {
    return run(() => {
      const d = own(this, 'reg');
      return call(req => [UNREGISTER, req, d.scope], v => v === true);
    });
  });
  handlers(RP, ['updatefound']);
  // `[id, scope, updateViaCache, installing, waiting, active]`, o `undefined`.
  function registration(desc) {
    if (desc === undefined || desc === null) return undefined;
    let x = apply(mGet, regs, [desc[0]]);
    if (x === undefined) {
      const pub = new ServiceWorkerRegistration(KEY);
      x = bind(pub, { kind: 'reg', id: desc[0], scope: desc[1] });
      x.pub = pub;
      apply(mSet, regs, [desc[0], x]);
    }
    const had = x.installing !== null && x.installing !== undefined || x.waiting !== null && x.waiting !== undefined || x.active !== null && x.active !== undefined;
    x.via = VIA[desc[2]];
    x.installing = version(desc[3]);
    x.waiting = version(desc[4]);
    x.active = version(desc[5]);
    // Si las tenia y ya no le queda ninguna, no vuelve a saberse de el: queda solo para quien lo
    // tenga. Uno recien creado aun no las tiene (el `registration` del propio service worker).
    if (had && x.installing === null && x.waiting === null && x.active === null) apply(mDel, regs, [desc[0]]);
    return x.pub;
  }
  const registrations = list => {
    const out = [];
    for (let i = 0; i < list.length; i++) dp(out, i, { value: registration(list[i]), writable: true, enumerable: true, configurable: true });
    return out;
  };
  const fire = (target, type) => N.fire(target, new EventC(type));

  // Lo que llega del navegador sin pedirlo, salvo los eventos del service worker.
  let dispatch = null;
  function receive(m) {
    const code = m[0];
    if (code === R_OK || code === R_ERROR) {
      const p = apply(mGet, pending, [m[1]]);
      if (p === undefined) return;
      apply(mDel, pending, [m[1]]);
      if (code === R_ERROR) p.rej(ex(m[2], m[3]));
      else p.res(p.read(m[2]));
    } else if (code === REG) {
      // Solo si ya se conoce: nadie puede estar escuchando uno que no tiene.
      if (m[1] !== undefined && apply(mGet, regs, [m[1][0]]) !== undefined) registration(m[1]);
    } else if (code === STATE) {
      const d = m[1];
      const x = d === null ? undefined : apply(mGet, vers, [d[0]]);
      if (x !== undefined && x.state !== STATES[d[2]]) {
        x.state = STATES[d[2]];
        fire(x.pub, 'statechange');
        // Redundante ya no cambia mas: queda solo para quien la tenga.
        if (x.state === 'redundant') apply(mDel, vers, [d[0]]);
      }
    } else if (code === UPDATE_FOUND) {
      const x = apply(mGet, regs, [m[1]]);
      if (x !== undefined) fire(x.pub, 'updatefound');
    } else if (code === DISPATCH && dispatch !== null) {
      dispatch(m[1], m[2]);
    }
  }

  if (start === undefined) {
    // ---- ventana ----
    class ServiceWorkerContainer extends ET {
      constructor(t) { illegal(t); super(); }
    }
    const CP = ServiceWorkerContainer.prototype;
    const url = s => {
      const u = N.resolve(StringC(s));
      if (u === null) throw new TE('Failed to construct a URL for the service worker.');
      return u;
    };
    const pick = (v, list, what) => {
      const s = StringC(v);
      for (let i = 0; i < list.length; i++) if (list[i] === s) return s;
      throw new TE(`Failed to execute 'register' on 'ServiceWorkerContainer': The provided value '${s}' is not a valid enum value of type ${what}.`);
    };
    method(CP, 'register', function register(scriptURL) {
      const got = arguments.length, options = got > 1 ? arguments[1] : undefined;
      return run(() => {
        own(this, 'container');
        need(got, 'register', 'ServiceWorkerContainer');
        const script = url(scriptURL);
        let scope = null, type = 'classic', via = 'imports';
        if (options !== undefined && options !== null) {
          if (typeof options !== 'object' && typeof options !== 'function') {
            throw new TE("Failed to execute 'register' on 'ServiceWorkerContainer': The provided value is not of type 'RegistrationOptions'.");
          }
          const s = options.scope;
          if (s !== undefined) scope = url(s);
          const t = options.type;
          if (t !== undefined) type = pick(t, ['classic', 'module'], 'WorkerType');
          const u = options.updateViaCache;
          if (u !== undefined) via = pick(u, ['imports', 'all', 'none'], 'ServiceWorkerUpdateViaCache');
        }
        if (!N.workerAllowed(script)) {
          throw ex('SecurityError', `Failed to register a ServiceWorker: The provided scriptURL ('${script}') violates the document's Content Security Policy.`);
        }
        return call(req => [REGISTER, req, script, scope, type, via], registration);
      });
    });
    method(CP, 'getRegistration', function getRegistration() {
      const clientURL = arguments.length > 0 ? arguments[0] : undefined;
      return run(() => {
        own(this, 'container');
        const u = url(clientURL === undefined ? '' : clientURL);
        return call(req => [GET_REGISTRATION, req, u], registration);
      });
    });
    method(CP, 'getRegistrations', function getRegistrations() {
      return run(() => {
        own(this, 'container');
        return call(req => [GET_REGISTRATIONS, req], registrations);
      });
    });
    getter(CP, 'ready', function ready() {
      const d = own(this, 'container');
      if (d.ready === undefined) d.ready = call(req => [READY, req], registration);
      return d.ready;
    });
    getter(CP, 'controller', function controller() { own(this, 'container'); return null; });
    method(CP, 'startMessages', function startMessages() { own(this, 'container'); });
    handlers(CP, ['controllerchange', 'message', 'messageerror']);

    const container = new ServiceWorkerContainer(KEY);
    bind(container, { kind: 'container' });
    expose('ServiceWorker', ServiceWorker);
    expose('ServiceWorkerContainer', ServiceWorkerContainer);
    expose('ServiceWorkerRegistration', ServiceWorkerRegistration);
    const nav = g.navigator, np = W['Object.getPrototypeOf'](nav);
    dp(np, 'serviceWorker', {
      get() {
        if (this !== nav) throw new TE('Illegal invocation');
        if (!N.allowed()) {
          throw ex('SecurityError', "Failed to read the 'serviceWorker' property from 'Navigator': Service worker is disabled because the context is sandboxed and lacks the 'allow-same-origin' flag.");
        }
        return container;
      },
      enumerable: true, configurable: true,
    });
  } else {
    // ---- hilo del service worker ----
    class ExtendableEvent extends EventC {
      constructor(type) {
        need(arguments.length, 'ExtendableEvent', 'ExtendableEvent');
        super(type, arguments.length > 1 ? arguments[1] : undefined);
        bind(this, { kind: 'ext', live: false, pending: 0, dispatching: false, failed: false, done: null });
      }
    }
    // Sin nada pendiente, el evento ha terminado.
    const check = d => {
      if (!d.dispatching && d.pending === 0 && d.done !== null) {
        const f = d.done;
        d.done = null;
        f(!d.failed);
      }
    };
    const later = f => { then(apply(resolveF, PromiseC, [undefined]), f, f); };
    method(ExtendableEvent.prototype, 'waitUntil', function waitUntil(promise) {
      const d = own(this, 'ext');
      need(arguments.length, 'waitUntil', 'ExtendableEvent');
      // Solo los que lanza el navegador se pueden alargar (`live`).
      if (!d.live || (!d.dispatching && d.pending === 0)) {
        throw ex('InvalidStateError', "Failed to execute 'waitUntil' on 'ExtendableEvent': The event handler is already finished and no extend lifetime promises are outstanding.");
      }
      d.pending++;
      const settled = ok => () => {
        // En una microtarea aparte: quien encadene sobre la misma promesa aun puede alargarlo.
        later(() => { if (!ok) d.failed = true; d.pending--; check(d); });
      };
      then(apply(resolveF, PromiseC, [promise]), settled(true), settled(false));
    });
    expose('ExtendableEvent', ExtendableEvent);

    const Base = g.WorkerGlobalScope;
    class ServiceWorkerGlobalScope extends Base {
      constructor() { throw new TE('Illegal constructor'); }
    }
    const SP = ServiceWorkerGlobalScope.prototype;
    W['Object.setPrototypeOf'](g, SP);
    bind(g, { kind: 'global' });
    let reg, self;
    getter(SP, 'registration', function registration() { return reg; });
    getter(SP, 'serviceWorker', function serviceWorker() { return self; });
    method(SP, 'skipWaiting', function skipWaiting() {
      return run(() => call(req => [SKIP_WAITING, req], () => undefined));
    });
    handlers(SP, ['install', 'activate', 'fetch', 'message', 'messageerror']);
    expose('ServiceWorkerGlobalScope', ServiceWorkerGlobalScope);
    expose('ServiceWorker', ServiceWorker);
    expose('ServiceWorkerRegistration', ServiceWorkerRegistration);
    reg = registration(start[1]);
    self = version(start[2]);

    dispatch = (id, type) => {
      if (type !== 'install' && type !== 'activate') return;
      const ev = new ExtendableEvent(type);
      const d = own(ev, 'ext');
      d.live = true;
      d.dispatching = true;
      d.done = ok => { N.send([EVENT_DONE, id, ok]); };
      N.fire(g, ev);
      d.dispatching = false;
      later(() => check(d));
    };
  }
  return { __proto__: null, receive };
})
