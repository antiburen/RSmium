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
  const TE = W.TypeError, DOMEx = W.DOMException, QuotaEx = W.QuotaExceededError, PromiseC = W.Promise, StringC = W.String;
  const resolveF = W['Promise.resolve'];
  const MapC = W.Map, mGet = W['Map.get'], mSet = W['Map.set'], mDel = W['Map.delete'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const addEL = W['EventTarget.addEventListener'], remEL = W['EventTarget.removeEventListener'];
  const prevDef = W['Event.preventDefault'], ET = W.EventTarget, EventC = W.Event;
  const tagSym = W.Symbol.toStringTag;
  const nil = () => W['Object.setPrototypeOf']([], null);
  const freeze = W['Object.freeze'];
  // Array propio, sin pasar por setters que la pagina ponga en Array.prototype.
  const array = (items, make) => {
    const out = [];
    for (let i = 0; i < items.length; i++) dp(out, i, { value: make(items[i]), writable: true, enumerable: true, configurable: true });
    return out;
  };

  // Codigos de `rsm_sw::op`.
  const REGISTER = 300, GET_REGISTRATION = 301, GET_REGISTRATIONS = 302, UNREGISTER = 303, UPDATE = 304, READY = 305,
    POST = 306, PRELOAD = 307, SKIP_WAITING = 310, EVENT_DONE = 311, CLAIM = 314, MATCH_ALL = 315, CLIENT_GET = 316, CLIENT_POST = 317,
    R_OK = 350, R_ERROR = 351, REG = 360, STATE = 361, UPDATE_FOUND = 362, CONTROLLER = 363, MESSAGE = 364, CONTROLLER_STATE = 365,
    DISPATCH = 371, CREDIT = 372, ABORT = 373, FALLBACK = 319, FAIL = 323;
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
  const ex = (name, msg) => (name === 'TypeError' ? new TE(msg) : name === 'QuotaExceededError' ? new QuotaEx(msg) : new DOMEx(msg, name));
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
  // Uno de los valores de un enumerado de `what`.
  const pick = (v, list, type, what) => {
    const s = StringC(v);
    for (let i = 0; i < list.length; i++) if (list[i] === s) return s;
    throw new TE(`Failed to execute ${what}: The provided value '${s}' is not a valid enum value of type ${type}.`);
  };
  // `[bytes, puertos?]` de `message` para `postMessage`; `options` es la lista de transferencia o
  // `{transfer}`.
  const serialize = (message, options, iface) => {
    let transfer = options;
    if (transfer !== null && typeof transfer === 'object' && !W['Array.isArray'](transfer)) transfer = transfer.transfer;
    const b = N.ser(message, transfer === null ? undefined : transfer);
    if (b === null) throw ex('DataCloneError', `Failed to execute 'postMessage' on '${iface}': The object could not be cloned.`);
    return b;
  };
  const sendWith = (code, to, b) => N.send(b.length > 1 ? [code, to, b[0], b[1]] : [code, to, b[0]]);
  // Lo que corre al poner `onmessage` en el contenedor.
  let startMessages = () => {};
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
          if (fn !== null && type === 'message' && d.kind === 'container') startMessages();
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
    constructor(t = void 0) { illegal(t); super(); }
  }
  getter(ServiceWorker.prototype, 'scriptURL', function scriptURL() { return own(this, 'ver').url; });
  getter(ServiceWorker.prototype, 'state', function state() { return own(this, 'ver').state; });
  handlers(ServiceWorker.prototype, ['statechange', 'error']);
  method(ServiceWorker.prototype, 'postMessage', function postMessage(message) {
    const d = own(this, 'ver');
    need(arguments.length, 'postMessage', 'ServiceWorker');
    sendWith(POST, d.id, serialize(message, arguments.length > 1 ? arguments[1] : undefined, 'ServiceWorker'));
  });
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
    constructor(t = void 0) { illegal(t); super(); }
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

  // `registration.navigationPreload`: se pide al navegador, que lo guarda con el registro.
  class NavigationPreloadManager {
    constructor(t = void 0) { illegal(t); }
  }
  const NP = NavigationPreloadManager.prototype;
  getter(RP, 'navigationPreload', function navigationPreload() {
    const d = own(this, 'reg');
    if (d.preload === undefined) {
      d.preload = new NavigationPreloadManager(KEY);
      bind(d.preload, { kind: 'preload', id: d.id });
    }
    return d.preload;
  });
  const preload = (id, enabled, value, read) => call(req => [PRELOAD, req, id, enabled, value], read);
  method(NP, 'enable', function enable() {
    return run(() => preload(own(this, 'preload').id, true, null, () => undefined));
  });
  method(NP, 'disable', function disable() {
    return run(() => preload(own(this, 'preload').id, false, null, () => undefined));
  });
  method(NP, 'setHeaderValue', function setHeaderValue(value) {
    const got = arguments.length;
    return run(() => {
      const d = own(this, 'preload');
      need(got, 'setHeaderValue', 'NavigationPreloadManager');
      return preload(d.id, null, StringC(value), () => undefined);
    });
  });
  method(NP, 'getState', function getState() {
    return run(() => preload(own(this, 'preload').id, null, null, v => ({ enabled: v[0], headerValue: v[1] })));
  });
  expose('NavigationPreloadManager', NavigationPreloadManager);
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
  const registrations = list => array(list, registration);
  const fire = (target, type) => N.fire(target, type);

  // Lo que llega del navegador sin pedirlo y solo importa a un lado: los eventos del service
  // worker, y el controlador y los mensajes de una ventana.
  let dispatch = null, controlled = null, message = null, stream = null;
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
    } else if (code === STATE || code === CONTROLLER_STATE) {
      // El segundo llega a quien solo tiene el controlador: el estado repetido no avisa dos veces.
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
    } else if ((code === CREDIT || code === ABORT) && stream !== null) {
      stream(m);
    } else if (code === DISPATCH && dispatch !== null) {
      // Entero: leer lo que un evento no lleva preguntaria al prototipo de la pagina.
      dispatch(m);
    } else if (code === CONTROLLER && controlled !== null) {
      controlled(m[1], m[2]);
    } else if (code === MESSAGE && message !== null) {
      message(m[1], m[2], m.length > 3 ? m[3] : null);
    }
  }

  if (start === undefined) {
    // ---- ventana ----
    class ServiceWorkerContainer extends ET {
      constructor(t = void 0) { illegal(t); super(); }
    }
    const CP = ServiceWorkerContainer.prototype;
    const url = s => {
      const u = N.resolve(StringC(s));
      if (u === null) throw new TE('Failed to construct a URL for the service worker.');
      return u;
    };
    const REGISTERING = "'register' on 'ServiceWorkerContainer'";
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
          if (t !== undefined) type = pick(t, ['classic', 'module'], 'WorkerType', REGISTERING);
          const u = options.updateViaCache;
          if (u !== undefined) via = pick(u, VIA, 'ServiceWorkerUpdateViaCache', REGISTERING);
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
    let active = null;
    getter(CP, 'controller', function controller() { own(this, 'container'); return active; });
    method(CP, 'startMessages', { startMessages() { own(this, 'container'); startMessages(); } }.startMessages);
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

    active = version(N.controller());
    // `notify`: cambio por `claim` o por una activacion (lo demas es el estado inicial).
    controlled = (desc, notify) => {
      if (desc === null) active = null;
      else if (notify) {
        active = version(desc);
        fire(container, 'controllerchange');
      } else if (active === null) {
        active = version(desc);
      }
    };
    // Los mensajes esperan a `startMessages`, a `onmessage` o a que se acabe de leer el documento.
    let held = nil();
    startMessages = () => {
      if (held === null) return;
      const waiting = held;
      held = null;
      for (let i = 0; i < waiting.length; i++) N.deliver(container, waiting[i].data, waiting[i].source, waiting[i].ports);
    };
    message = (desc, data, ports) => {
      const source = version(desc);
      if (held === null) N.deliver(container, data, source, ports);
      else held[held.length] = { __proto__: null, data, source, ports };
    };
    if (apply(W['Document.readyState'], W.document, []) !== 'loading') startMessages();
    else apply(addEL, W.document, ['DOMContentLoaded', () => startMessages()]);
  } else {
    // ---- hilo del service worker ----
    class ExtendableEvent extends EventC {
      constructor(type) {
        need(arguments.length, 'ExtendableEvent', 'ExtendableEvent');
        super(type, arguments.length > 1 ? arguments[1] : undefined);
        extend(this);
      }
    }
    // Lo que cada clase pone en su objeto, aparte del constructor: los eventos del navegador los
    // crea Rust (ver `made`).
    const extend = ev => { bind(ev, { kind: 'ext', live: false, pending: 0, dispatching: false, failed: false, done: null }); };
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

    class ExtendableMessageEvent extends ExtendableEvent {
      constructor(type) {
        need(arguments.length, 'ExtendableMessageEvent', 'ExtendableMessageEvent');
        const init = arguments.length > 1 ? arguments[1] : undefined;
        super(type, init);
        messageData(this, init);
      }
    }
    const messageData = (ev, init) => {
      const d = own(ev, 'ext');
      const o = init === undefined || init === null ? { __proto__: null } : init;
      const data = o.data, origin = o.origin, id = o.lastEventId, source = o.source, ports = o.ports;
      d.data = data === undefined ? null : data;
      d.origin = origin === undefined ? '' : StringC(origin);
      d.lastEventId = id === undefined ? '' : StringC(id);
      d.source = source === undefined ? null : source;
      d.ports = freeze(array(ports === undefined ? nil() : ports, p => p));
    };
    const names = ['data', 'origin', 'lastEventId', 'source', 'ports'];
    for (let i = 0; i < names.length; i++) {
      const name = names[i];
      dp(ExtendableMessageEvent.prototype, name, {
        get() {
          const d = own(this, 'ext');
          if (d.ports === undefined) throw new TE('Illegal invocation');
          return d[name];
        },
        enumerable: true, configurable: true,
      });
    }
    expose('ExtendableMessageEvent', ExtendableMessageEvent);

    // ---- peticiones interceptadas ----
    // Por evento: las que el navegador aun espera.
    const answers = new MapC();
    const reqURL = W['Request.url'], respBody = W['Response.body'], stopNow = W['Event.stopImmediatePropagation'];
    // El `fetch` del global, antes de que corra el script: con el se piden las precargas.
    const netFetch = g.fetch;
    const settled = p => { then(p, () => {}, () => {}); return p; };
    // La respuesta quedo dada, o ya no se va a dar: cumple `handled` y deja acabar el evento.
    const finish = (d, ok) => {
      if (d.over) return;
      d.over = true;
      apply(mDel, answers, [d.event]);
      if (ok) d.resolve();
      else d.reject(new TE('The fetch event could not be answered.'));
      later(() => { d.pending--; check(d); });
    };
    const end = (d, ok) => {
      if (d.over) return;
      N.end(d.event, ok);
      finish(d, ok);
    };
    // Manda el cuerpo hasta donde llega el credito; sin el, no se lee mas.
    const pump = d => {
      if (d.over || d.pull === undefined || d.reading) return;
      while (d.chunk !== undefined) {
        if (d.credit === 0) return;
        const sent = N.chunk(d.event, d.chunk, d.from, d.credit);
        d.from += sent;
        d.credit -= sent;
        if (d.from >= d.length) d.chunk = undefined;
        else if (sent === 0) { end(d, false); return; }
      }
      if (d.credit === 0) return;
      d.reading = true;
      then(d.pull(), step => {
        d.reading = false;
        if (d.over) return;
        if (step.done) { end(d, true); return; }
        const n = N.length(step.value);
        if (n < 0) { end(d, false); return; }
        d.chunk = step.value;
        d.from = 0;
        d.length = n;
        pump(d);
      }, () => { d.reading = false; end(d, false); });
    };
    const refuse = d => {
      if (d.over) return;
      N.send([FAIL, d.event]);
      finish(d, false);
    };
    const answer = (d, response) => {
      if (d.over) return;
      let body = null;
      try {
        body = N.respond(d.event, response);
        if (body === true) {
          d.stream = apply(respBody, response, []);
          d.pull = N.reader(d.stream);
        }
      } catch (e) {
        if (body === true) end(d, false);
        else refuse(d);
        return;
      }
      if (body === null) refuse(d);
      else if (body === false) finish(d, true);
      else pump(d);
    };
    stream = m => {
      const d = apply(mGet, answers, [m[1]]);
      if (d === undefined) return;
      if (m[0] === CREDIT) {
        d.credit += m[2];
        pump(d);
        return;
      }
      // `[ABORT, evento]`: quien pidio la dejo, y la senal de la peticion se aborta. Con un valor, la
      // respuesta ya esta decidida y solo sobra el cuerpo. En los dos casos se deja de leer.
      const gone = m.length === 2;
      finish(d, !gone && m[2]);
      if (gone) N.abort(d.request, new DOMEx('The user aborted a request.', 'AbortError'));
      if (d.stream !== undefined) N.cancel(d.stream);
    };

    class FetchEvent extends ExtendableEvent {
      constructor(type, init) {
        if (arguments.length < 2) throw new TE(`Failed to construct 'FetchEvent': 2 arguments required, but only ${arguments.length} present.`);
        super(type, init);
        fetched(this, init);
      }
    }
    const fetched = (ev, init) => {
      const d = own(ev, 'ext');
      const o = init === undefined || init === null ? { __proto__: null } : init;
      const request = o.request;
      try {
        apply(reqURL, request, []);
      } catch (e) {
        throw new TE("Failed to construct 'FetchEvent': Failed to read the 'request' property from 'FetchEventInit': The provided value is not of type 'Request'.");
      }
      const clientId = o.clientId, resulting = o.resultingClientId, replaces = o.replacesClientId;
      d.request = request;
      d.clientId = clientId === undefined ? '' : StringC(clientId);
      d.resultingClientId = resulting === undefined ? '' : StringC(resulting);
      d.replacesClientId = replaces === undefined ? '' : StringC(replaces);
      const preload = o.preloadResponse, handled = o.handled;
      d.preloadResponse = preload === undefined ? apply(resolveF, PromiseC, [undefined]) : preload;
      d.handled = handled === undefined ? settled(new PromiseC((res, rej) => { d.resolve = res; d.reject = rej; })) : handled;
    };
    // Un evento del navegador de la clase `C`: nace en Rust, ya de confianza. Con su constructor, el
    // script elegiria con `super()` que objeto sale marcado.
    const made = (C, type, cancelable) => {
      const ev = N.event(type, cancelable);
      W['Object.setPrototypeOf'](ev, C.prototype);
      extend(ev);
      return ev;
    };
    const fields = ['request', 'clientId', 'resultingClientId', 'replacesClientId', 'preloadResponse', 'handled'];
    for (let i = 0; i < fields.length; i++) {
      const name = fields[i];
      dp(FetchEvent.prototype, name, {
        get() {
          const d = own(this, 'ext');
          if (d.request === undefined) throw new TE('Illegal invocation');
          return d[name];
        },
        enumerable: true, configurable: true,
      });
    }
    method(FetchEvent.prototype, 'respondWith', function respondWith(response) {
      const d = own(this, 'ext');
      if (d.request === undefined) throw new TE('Illegal invocation');
      need(arguments.length, 'respondWith', 'FetchEvent');
      const where = "Failed to execute 'respondWith' on 'FetchEvent': ";
      // Solo mientras el evento del navegador se despacha, y una vez.
      if (d.event === undefined || !d.dispatching) throw ex('InvalidStateError', where + 'The event handler is already finished.');
      if (d.entered) throw ex('InvalidStateError', where + 'The event has already been responded to.');
      d.entered = true;
      apply(stopNow, this, []);
      d.pending++;
      then(apply(resolveF, PromiseC, [response]), r => answer(d, r), () => refuse(d));
    });
    expose('FetchEvent', FetchEvent);

    // ---- clientes ----
    class Client {
      constructor(t = void 0) { illegal(t); }
    }
    class WindowClient extends Client {}
    const read = (proto, name, kind, value) => getter(proto, name, function () {
      const d = own(this, 'client');
      if (kind !== null && d.type !== kind) throw new TE('Illegal invocation');
      return d[value];
    });
    read(Client.prototype, 'url', null, 'url');
    read(Client.prototype, 'id', null, 'id');
    read(Client.prototype, 'type', null, 'type');
    read(Client.prototype, 'frameType', null, 'frame');
    read(WindowClient.prototype, 'visibilityState', 'window', 'visibility');
    read(WindowClient.prototype, 'focused', 'window', 'focused');
    method(Client.prototype, 'postMessage', function postMessage(message) {
      const d = own(this, 'client');
      need(arguments.length, 'postMessage', 'Client');
      sendWith(CLIENT_POST, d.id, serialize(message, arguments.length > 1 ? arguments[1] : undefined, 'Client'));
    });
    // Sin un clic en una notificacion no hay permiso para dar el foco (como en Chrome).
    method(WindowClient.prototype, 'focus', function focus() {
      return run(() => {
        own(this, 'client');
        throw ex('InvalidAccessError', 'Not allowed to focus a window.');
      });
    });
    // `[id, url, tipo, frameType, conFoco, visible]`.
    const client = c => {
      const pub = c[2] === 'window' ? new WindowClient(KEY) : new Client(KEY);
      bind(pub, { kind: 'client', id: c[0], url: c[1], type: c[2], frame: c[3], focused: c[4], visibility: c[5] ? 'visible' : 'hidden' });
      return pub;
    };
    class Clients {
      constructor(t = void 0) { illegal(t); }
    }
    method(Clients.prototype, 'get', function get(id) {
      const got = arguments.length;
      return run(() => {
        own(this, 'clients');
        need(got, 'get', 'Clients');
        const s = StringC(id);
        if (s.length === 0 || s.length > 64) return apply(resolveF, PromiseC, [undefined]);
        return call(req => [CLIENT_GET, req, s], v => (v === undefined ? undefined : client(v)));
      });
    });
    method(Clients.prototype, 'matchAll', function matchAll() {
      const options = arguments.length > 0 ? arguments[0] : undefined;
      return run(() => {
        own(this, 'clients');
        let uncontrolled = false, type = 'window';
        if (options !== undefined && options !== null) {
          if (typeof options !== 'object' && typeof options !== 'function') {
            throw new TE("Failed to execute 'matchAll' on 'Clients': The provided value is not of type 'ClientQueryOptions'.");
          }
          uncontrolled = !!options.includeUncontrolled;
          const t = options.type;
          if (t !== undefined) type = pick(t, ['window', 'worker', 'sharedworker', 'all'], 'ClientType', "'matchAll' on 'Clients'");
        }
        return call(req => [MATCH_ALL, req, uncontrolled, type], list => freeze(array(list, client)));
      });
    });
    method(Clients.prototype, 'claim', function claim() {
      return run(() => {
        own(this, 'clients');
        return call(req => [CLAIM, req], () => undefined);
      });
    });
    method(Clients.prototype, 'openWindow', function openWindow(url) {
      const got = arguments.length;
      return run(() => {
        own(this, 'clients');
        need(got, 'openWindow', 'Clients');
        throw ex('InvalidAccessError', 'Not allowed to open a window.');
      });
    });
    const clients = new Clients(KEY);
    bind(clients, { kind: 'clients' });
    expose('Client', Client);
    expose('WindowClient', WindowClient);
    expose('Clients', Clients);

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
    getter(SP, 'clients', function () { return clients; });
    method(SP, 'skipWaiting', function skipWaiting() {
      return run(() => call(req => [SKIP_WAITING, req], () => undefined));
    });
    handlers(SP, ['install', 'activate', 'fetch', 'message', 'messageerror']);
    expose('ServiceWorkerGlobalScope', ServiceWorkerGlobalScope);
    expose('ServiceWorker', ServiceWorker);
    expose('ServiceWorkerRegistration', ServiceWorkerRegistration);
    reg = registration(start[1]);
    self = version(start[2]);

    dispatch = m => {
      const id = m[1], type = m[2];
      let ev;
      if (type === 'fetch') {
        const init = { __proto__: null, request: m[3], clientId: m[4], resultingClientId: m[5], cancelable: true };
        if (m[6] !== undefined) init.preloadResponse = settled(apply(netFetch, g, [m[6]]));
        ev = made(FetchEvent, 'fetch', true);
        fetched(ev, init);
      } else if (type === 'message') {
        const source = m[3], data = m[4];
        const got = N.de(data, m.length > 5 ? m[5] : null);
        const from = source[0] === 'client' ? client(source[1]) : version(source[1]);
        const init = { __proto__: null, data: got === null ? null : got[0], origin: N.origin(), source: from, ports: got === null ? undefined : got[1] };
        ev = made(ExtendableMessageEvent, got === null ? 'messageerror' : 'message', false);
        messageData(ev, init);
      } else if (type === 'install' || type === 'activate') {
        ev = made(ExtendableEvent, type, false);
      } else {
        return;
      }
      const d = own(ev, 'ext');
      d.live = true;
      d.dispatching = true;
      d.done = ok => { N.send([EVENT_DONE, id, ok]); };
      if (type === 'fetch') {
        d.event = id;
        d.credit = 0;
        apply(mSet, answers, [id, d]);
      }
      const kept = N.dispatch(ev);
      d.dispatching = false;
      if (type === 'fetch' && !d.entered) {
        // Sin `respondWith`: a la red, o error si algun oyente lo cancelo.
        apply(mDel, answers, [id]);
        d.over = true;
        N.send([kept ? FALLBACK : FAIL, id]);
        if (kept) d.resolve();
        else d.reject(new TE('The fetch event was canceled.'));
      }
      later(() => check(d));
    };
  }
  return { __proto__: null, receive };
})
