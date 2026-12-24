// Navigation API sobre el historial que lleva el nucleo (`rsm_webapi_core::history`). Se evalua
// al primer uso de `navigation` o de sus interfaces; `N` son las funciones del anfitrion y `W`
// las primitivas tomadas antes de que corriera la pagina.
(function (N, W) {
'use strict';
const { apply, construct, defineProperty, setPrototypeOf, gopd, ownKeys, TypeError: TE } = W;
const token = { __proto__: null };
const brand = () => new TE('Illegal invocation');
const domError = (message, name) => new W.DOMException(message, name);
const PUSH = 0, REPLACE = 1, RELOAD = 2, TRAVERSE = 3;
const KINDS = ['push', 'replace', 'reload', 'traverse'];
const BEHAVIORS = ['after-transition', 'manual'];

function deferred() {
  let resolve, reject;
  const promise = new W.Promise((a, b) => { resolve = a; reject = b; });
  return { __proto__: null, promise, resolve, reject };
}
// `then` sin preguntar a la pagina: lo hace el motor, sin mirar `constructor` ni `Symbol.species`.
const then = N.react;
const silence = p => then(p, undefined, () => {});
// Listas internas sin prototipo: ni un setter ni un iterador de `Array.prototype` las ve.
const list_ = () => setPrototypeOf([], null);
const resolved = v => { const d = deferred(); d.resolve(v); return d.promise; };
const microtask = f => then(resolved(), f);
const rejected = e => { const d = deferred(); d.reject(e); silence(d.promise); return d.promise; };
const bothRejected = e => ({ committed: rejected(e), finished: rejected(e) });

// Lo que una llamada a `navigate`, `reload` o `traverseTo` devuelve y como se cumple.
function tracker(info) {
  const committed = deferred(), finished = deferred();
  silence(committed.promise);
  silence(finished.promise);
  return { __proto__: null, info, committed, finished, result: () => ({ committed: committed.promise, finished: finished.promise }) };
}

function dictionary(v, what) {
  if (v === undefined || v === null) return { __proto__: null };
  if (typeof v !== 'object' && typeof v !== 'function') throw new TE(`${what}The provided value is not of type 'dictionary'.`);
  return v;
}
function enumeration(v, list, type, what) {
  const s = `${v}`;
  for (let i = 0; i < list.length; i++) if (list[i] === s) return s;
  throw new TE(`${what}The provided value '${s}' is not a valid enum value of type ${type}.`);
}
function needs(args, n, what) {
  if (args < n) throw new TE(`${what}${n} argument${n > 1 ? 's' : ''} required, but only ${args} present.`);
}

// Atributos `on...` sobre `addEventListener`: conservan su sitio entre los oyentes.
const handlerStore = new W.WeakMap();
function handlers(C, names, owns) {
  for (let i = 0; i < names.length; i++) {
    const name = names[i], key = 'on' + name;
    // Un literal para que las funciones se llamen `get onx` y `set onx`.
    const own = {
      __proto__: null,
      get [key]() { if (!owns(this)) throw brand(); const h = apply(W.wmGet, handlerStore, [this]); const f = h && h[name]; return f === undefined ? null : f; },
      set [key](f) {
        if (!owns(this)) throw brand();
        let h = apply(W.wmGet, handlerStore, [this]);
        if (!h) { h = { __proto__: null }; apply(W.wmSet, handlerStore, [this, h]); }
        const first = !(name in h);
        h[name] = typeof f === 'function' || (f !== null && typeof f === 'object') ? f : null;
        if (first) {
          apply(W.listen, this, [name, function (e) {
            const fn = h[name];
            if (typeof fn === 'function' && apply(fn, this, [e]) === false) apply(W.preventDefault, e, []);
          }]);
        }
      },
    };
    const d = setPrototypeOf(gopd(own, key), null);
    defineProperty(C.prototype, key, d);
  }
}

// Forma de interfaz WebIDL: miembros enumerables y `Symbol.toStringTag`.
function idl(C, name) {
  const proto = C.prototype, keys = ownKeys(proto);
  for (let i = 0; i < keys.length; i++) {
    const k = keys[i];
    if (k === 'constructor' || typeof k !== 'string') continue;
    const d = setPrototypeOf(gopd(proto, k), null);
    d.enumerable = true;
    defineProperty(proto, k, d);
  }
  defineProperty(proto, W.toStringTag, { __proto__: null, value: name, configurable: true });
}

// Copia de las entradas, al dia con la del nucleo.
let version = 0;
let list = list_();
let current = -1;
let activation = null;
const known = new W.Map();
const idOf = (key, id) => `${key} ${id}`;
const disabled = () => N.disabled();

// Los datos de cada objeto van aparte y sus interfaces se crean con `construct` sobre la base
// original: la pagina puede cambiar de que hereda una clase, y con ello lo que daria `super()`.
const slots = new W.WeakMap();
const slot = o => (o !== null && typeof o === 'object' ? apply(W.wmGet, slots, [o]) : undefined);
const make = (C, Base, args, data) => {
  const o = construct(Base, args, C);
  apply(W.wmSet, slots, [o, data]);
  return o;
};
const data = (o, C) => {
  const d = slot(o);
  if (d === undefined || d.of !== C) throw brand();
  return d;
};
const entryData = o => { const d = slot(o); return d !== undefined && d.of === 'entry' ? d : null; };

class NavigationHistoryEntry extends W.EventTarget {
  constructor() { throw new TE('Illegal constructor'); }
  get url() { return data(this, 'entry').url; }
  get key() { return data(this, 'entry').key; }
  get id() { return data(this, 'entry').id; }
  get index() {
    const d = data(this, 'entry');
    sync();
    for (let i = 0; i < list.length; i++) if (entryData(list[i]) === d) return i;
    return -1;
  }
  get sameDocument() { const d = data(this, 'entry'); sync(); return d.sameDocument; }
  getState() {
    const d = data(this, 'entry');
    sync();
    return d.state === undefined ? undefined : N.deserialize(d.state);
  }
}
const newEntry = a => make(NavigationHistoryEntry, W.EventTarget, list_(), { __proto__: null, of: 'entry', key: a[0], id: a[1], url: a[2], sameDocument: a[3], state: a[4] });
handlers(NavigationHistoryEntry, ['dispose'], e => entryData(e) !== null);
idl(NavigationHistoryEntry, 'NavigationHistoryEntry');

function entryFrom(a) {
  const k = idOf(a[0], a[1]);
  let e = apply(W.mapGet, known, [k]);
  if (e) {
    const d = entryData(e);
    d.url = a[2]; d.sameDocument = a[3]; d.state = a[4];
  } else {
    e = newEntry(a);
    apply(W.mapSet, known, [k, e]);
  }
  return e;
}

// Devuelve las entradas que dejan de existir.
function sync() {
  const v = N.version();
  if (v === version) return list_();
  version = v;
  const snapshot = N.snapshot(), at = snapshot[0], items = snapshot[1];
  const next = list_();
  if (!disabled()) for (let i = 0; i < items.length; i++) next[i] = entryFrom(items[i]);
  const gone = list_();
  for (let i = 0; i < list.length; i++) {
    let kept = false;
    for (let j = 0; j < next.length; j++) if (next[j] === list[i]) { kept = true; break; }
    if (!kept) {
      const d = entryData(list[i]);
      apply(W.mapDelete, known, [idOf(d.key, d.id)]);
      gone[gone.length] = list[i];
    }
  }
  list = next;
  current = next.length ? at : -1;
  if (activation === null && current >= 0) {
    const a = N.activation();
    if (a !== undefined) {
      const entry = a[0], from = a[1], kind = a[2];
      activation = new NavigationActivation(token, {
        __proto__: null,
        entry: entryFrom(entry),
        from: from === null ? null : apply(W.mapGet, known, [idOf(from[0], from[1])]) || newEntry(from),
        navigationType: KINDS[kind] || 'push',
      });
    }
  }
  return gone;
}
const byKey = key => { for (let i = 0; i < list.length; i++) if (entryData(list[i]).key === key) return list[i]; return null; };
const currentEntry = () => (current < 0 ? null : list[current]);

class NavigationActivation {
  #d;
  constructor(...args) { if (args.length < 2 || args[0] !== token) throw new TE('Illegal constructor'); this.#d = args[1]; }
  get from() { return this.#d.from; }
  get entry() { return this.#d.entry; }
  get navigationType() { return this.#d.navigationType; }
}
idl(NavigationActivation, 'NavigationActivation');

class NavigationTransition {
  #d;
  constructor(...args) { if (args.length < 2 || args[0] !== token) throw new TE('Illegal constructor'); this.#d = args[1]; }
  get navigationType() { return this.#d.navigationType; }
  get from() { return this.#d.from; }
  get to() { return this.#d.to; }
  get committed() { return this.#d.committed; }
  get finished() { return this.#d.finished; }
}
idl(NavigationTransition, 'NavigationTransition');

let destinationData;
class NavigationDestination {
  #d;
  constructor(...args) { if (args.length < 2 || args[0] !== token) throw new TE('Illegal constructor'); this.#d = args[1]; }
  static { destinationData = v => (v !== null && typeof v === 'object' && #d in v ? v.#d : null); }
  get url() { return this.#d.url; }
  get key() { return this.#d.key; }
  get id() { return this.#d.id; }
  get index() { return this.#d.index; }
  get sameDocument() { return this.#d.sameDocument; }
  getState() { const s = this.#d.state; return s === undefined ? undefined : N.deserialize(s); }
}
idl(NavigationDestination, 'NavigationDestination');

// La navegacion en curso.
let ongoing = null;
// La navegacion a otro documento ya anunciada: solo para abandonarla con `stop()`.
let crossing = null;
let transition = null;
// Recorridos pedidos por `traverseTo` que el navegador aun no ha contestado, por clave.
const pending = new W.Map();

// Lo que lee el constructor de `NavigateEvent` de su diccionario.
function navigateData(i) {
  const what = "Failed to construct 'NavigateEvent': ";
  const destination = i.destination, signal = i.signal;
  if (destinationData(destination) === null) throw new TE(`${what}Failed to read the 'destination' property from 'NavigateEventInit': Required member is undefined.`);
  if (signal === undefined || signal === null) throw new TE(`${what}Failed to read the 'signal' property from 'NavigateEventInit': Required member is undefined.`);
  const type_ = i.navigationType;
  return {
    __proto__: null, of: 'navigate',
    // La navegacion en curso, solo en los eventos del navegador.
    o: null,
    navigationType: type_ === undefined ? 'push' : enumeration(type_, KINDS, 'NavigationType', what),
    destination, signal,
    canIntercept: !!i.canIntercept,
    userInitiated: !!i.userInitiated,
    hashChange: !!i.hashChange,
    formData: i.formData === undefined ? null : i.formData,
    downloadRequest: i.downloadRequest === undefined || i.downloadRequest === null ? null : `${i.downloadRequest}`,
    info: i.info,
    hasUAVisualTransition: !!i.hasUAVisualTransition,
    sourceElement: i.sourceElement === undefined ? null : i.sourceElement,
  };
}

class NavigateEvent extends W.Event {
  constructor(type, init) {
    needs(arguments.length, 2, "Failed to construct 'NavigateEvent': ");
    const i = dictionary(init, "Failed to construct 'NavigateEvent': ");
    super(type, init);
    apply(W.wmSet, slots, [this, navigateData(i)]);
  }
  get navigationType() { return data(this, 'navigate').navigationType; }
  get destination() { return data(this, 'navigate').destination; }
  get canIntercept() { return data(this, 'navigate').canIntercept; }
  get userInitiated() { return data(this, 'navigate').userInitiated; }
  get hashChange() { return data(this, 'navigate').hashChange; }
  get signal() { return data(this, 'navigate').signal; }
  get formData() { return data(this, 'navigate').formData; }
  get downloadRequest() { return data(this, 'navigate').downloadRequest; }
  get info() { return data(this, 'navigate').info; }
  get hasUAVisualTransition() { return data(this, 'navigate').hasUAVisualTransition; }
  get sourceElement() { return data(this, 'navigate').sourceElement; }
  intercept(options = undefined) {
    const what = "Failed to execute 'intercept' on 'NavigateEvent': ";
    const d = data(this, 'navigate');
    const i = dictionary(options, what);
    const handler = i.handler;
    if (handler !== undefined && typeof handler !== 'function') throw new TE(`${what}Failed to read the 'handler' property from 'NavigationInterceptOptions': The given value is not a function.`);
    const focus = i.focusReset === undefined ? undefined : enumeration(i.focusReset, BEHAVIORS, 'NavigationFocusReset', what);
    const precommit = i.precommitHandler;
    if (precommit !== undefined && typeof precommit !== 'function') throw new TE(`${what}Failed to read the 'precommitHandler' property from 'NavigationInterceptOptions': The given value is not a function.`);
    const scroll = i.scroll === undefined ? undefined : enumeration(i.scroll, BEHAVIORS, 'NavigationScrollBehavior', what);
    const o = d.o;
    if (o === null) throw domError(`${what}May not be called on an untrusted event.`, 'SecurityError');
    if (apply(W.defaultPrevented, this, [])) throw domError(`${what}May not be called if the event has been canceled.`, 'InvalidStateError');
    if (!d.canIntercept) throw domError(`${what}A navigation with URL '${d.destination.url}' cannot be intercepted by in a window with origin '${N.origin()}' and URL '${N.url()}'.`, 'SecurityError');
    if (!o.dispatching) throw domError(`${what}intercept() may only be called while the navigate event is being dispatched.`, 'InvalidStateError');
    if (precommit !== undefined && !o.cancelable) throw domError(`${what}intercept() may only be called with a precommitHandler when the navigate event is cancelable.`, 'InvalidStateError');
    o.intercepted = true;
    if (precommit !== undefined) o.precommit[o.precommit.length] = precommit;
    if (handler !== undefined) o.handlers[o.handlers.length] = handler;
    if (focus !== undefined) o.focusReset = focus;
    if (scroll !== undefined) o.scroll = scroll;
  }
  scroll() {
    const what = "Failed to execute 'scroll' on 'NavigateEvent': ";
    const o = data(this, 'navigate').o;
    if (o === null) throw domError(`${what}May not be called on an untrusted event.`, 'SecurityError');
    if (o.intercepted && !o.committed && ongoing === o) throw domError(`${what}scroll() may not be called before commit.`, 'InvalidStateError');
    if (!o.intercepted || !o.committed || ongoing !== o) throw domError(`${what}scroll() may only be called after transition has committed.`, 'InvalidStateError');
    if (o.scrolled) throw domError(`${what}already called.`, 'InvalidStateError');
    o.scrolled = true;
    N.scroll(o.kind);
  }
}
idl(NavigateEvent, 'NavigateEvent');

// Lo que recibe un `precommitHandler`: cambiar el destino o anadir manejadores antes del cambio.
class NavigationPrecommitController {
  #o;
  constructor(...args) { if (args.length < 2 || args[0] !== token) throw new TE('Illegal constructor'); this.#o = args[1]; }
  redirect(url, options = undefined) {
    const o = this.#o;
    const what = "Failed to execute 'redirect' on 'NavigationPrecommitController': ";
    needs(arguments.length, 1, what);
    const given = `${url}`;
    const d = dictionary(options, what);
    const history = d.history === undefined ? 'auto' : enumeration(d.history, ['auto', 'push', 'replace'], 'NavigationHistoryBehavior', what);
    const info = d.info, state = d.state;
    uncommitted(o, what);
    if (o.kind !== PUSH && o.kind !== REPLACE) throw domError(`${what}redirect() may only be used on push and replace navigations.`, 'InvalidStateError');
    const target = N.resolve(given);
    if (target === null) throw domError(`${what}Invalid URL '${given}'.`, 'SyntaxError');
    if (!N.rewritable(target)) throw domError(`${what}Cannot redirect to '${target}' in a document with origin '${N.origin()}' and URL '${N.url()}'.`, 'SecurityError');
    const to = destinationData(o.destination);
    if (state !== undefined) {
      to.state = N.serialize(state, what);
      // Solo lo pedido por la Navigation API guarda estado en la entrada.
      if (o.api !== null) o.state = to.state;
    }
    to.url = target;
    if (info !== undefined) o.data.info = info;
    if (history !== 'auto') {
      o.kind = history === 'push' ? PUSH : REPLACE;
      o.data.navigationType = history;
      o.transition.data.navigationType = history;
    }
  }
  addHandler(handler) {
    const o = this.#o;
    const what = "Failed to execute 'addHandler' on 'NavigationPrecommitController': ";
    needs(arguments.length, 1, what);
    if (typeof handler !== 'function') throw new TE(`${what}parameter 1 is not of type 'Function'.`);
    uncommitted(o, what);
    o.handlers[o.handlers.length] = handler;
  }
}
idl(NavigationPrecommitController, 'NavigationPrecommitController');
function uncommitted(o, what) {
  if (o.committed || ongoing !== o) throw domError(`${what}navigation has already committed.`, 'InvalidStateError');
}

class NavigationCurrentEntryChangeEvent extends W.Event {
  constructor(type, init) {
    const what = "Failed to construct 'NavigationCurrentEntryChangeEvent': ";
    needs(arguments.length, 2, what);
    const i = dictionary(init, what);
    super(type, init);
    const from = i.from;
    if (entryData(from) === null) throw new TE(`${what}Failed to read the 'from' property from 'NavigationCurrentEntryChangeEventInit': Required member is undefined.`);
    const t = i.navigationType;
    apply(W.wmSet, slots, [this, { __proto__: null, of: 'change', from, navigationType: t === undefined || t === null ? null : enumeration(t, KINDS, 'NavigationType', what) }]);
  }
  get navigationType() { return data(this, 'change').navigationType; }
  get from() { return data(this, 'change').from; }
}
// Los eventos de la navegacion los crea Rust, ya de confianza; aqui se les pone la clase y sus datos.
const trusted = (C, type, cancelable, data) => {
  const event = N.event(type, cancelable);
  setPrototypeOf(event, C.prototype);
  apply(W.wmSet, slots, [event, data]);
  return event;
};
const changeEvent = (from, navigationType) =>
  trusted(NavigationCurrentEntryChangeEvent, 'currententrychange', false, { __proto__: null, of: 'change', from, navigationType });
idl(NavigationCurrentEntryChangeEvent, 'NavigationCurrentEntryChangeEvent');

let navigation = null;
const owns = v => v === navigation;

const send = (target, event) => N.dispatch(target, event);

// `own`: el error lo pone el navegador (la navegacion se abandona), no la pagina.
function fireError(error, own) {
  const at = N.describe(error, own);
  send(navigation, N.errorEvent(error, at[0], at[1], at[2], at[3]));
}

function endTransition(o, error) {
  const t = o.transition;
  if (t === null) return;
  if (transition === t.object) transition = null;
  if (error === undefined) t.finished.resolve();
  else {
    if (!o.committed) t.committed.reject(error);
    t.finished.reject(error);
  }
}

// La navegacion en curso se abandona (otra la sustituye, `preventDefault` o un fallo).
// `replaced`: lo abandona otro recorrido, que ya movio la pestana.
function abort(o, error, own, replaced) {
  if (ongoing === o) ongoing = null;
  // Aun repartiendose, el evento queda cancelado; despues, `defaultPrevented` no cambia.
  if (o.dispatching) apply(W.preventDefault, o.event, []);
  o.dispatching = false;
  apply(W.abort, o.controller, [error]);
  // Un recorrido sin hacer: la pestana vuelve donde estaba.
  if (!replaced && o.kind === TRAVERSE && !o.committed && o.precommit.length > 0) N.cancelTraverse(destinationData(o.destination).key);
  fireError(error, own);
  if (o.api !== null) {
    if (!o.committed) o.api.committed.reject(error);
    o.api.finished.reject(error);
  }
  endTransition(o, error);
}

const aborted = () => domError('Navigation was aborted', 'AbortError');

// La que esta en curso: la anunciada o la pedida a otro documento (de un recorrido ya pedido no
// se vuelve).
const unfinished = () => (ongoing !== null ? ongoing : crossing !== null && crossing.kind !== TRAVERSE ? crossing : null);

// `window.stop()` y el boton de parar: se abandona lo que haya en curso, tambien un recorrido
// aplazado, como en Chrome.
function stop() {
  const o = unfinished();
  crossing = null;
  if (o !== null) abort(o, aborted(), true);
}

function success(o) {
  if (ongoing !== o) return;
  if (o.intercepted) {
    if (o.focusReset !== 'manual') N.resetFocus(o.focus);
    if (o.scroll !== 'manual' && !o.scrolled) N.scroll(o.kind);
  }
  ongoing = null;
  send(navigation, N.event('navigatesuccess', false));
  if (o.api !== null) o.api.finished.resolve(o.entry);
  endTransition(o);
}

// Llama a los manejadores y sigue con `done` cuando todos cumplen; el primero que falla
// abandona la navegacion.
function settle(o, functions, self, args, done) {
  const results = list_();
  for (let i = 0; i < functions.length; i++) {
    let r;
    try {
      r = apply(functions[i], self, args);
      // Una promesa ya terminada se usa tal cual: envolverla gasta dos vueltas y el fallo llega tarde.
      if (!N.settled(r)) r = resolved(r);
    } catch (e) { r = rejected(e); }
    results[i] = r;
  }
  if (results.length === 0) { microtask(done); return; }
  let left = results.length, failed = false;
  for (let i = 0; i < results.length; i++) {
    then(results[i], () => { if (--left === 0 && !failed) done(); }, e => {
      if (failed || ongoing !== o) return;
      failed = true;
      abort(o, e, false);
    });
  }
}

// Los manejadores de `intercept()`, ya hecho el cambio.
const run = o => settle(o, o.handlers, navigation, [], () => success(o));

// El cambio que esperaba a los `precommitHandler`.
function release(o) {
  if (ongoing !== o) return;
  const to = destinationData(o.destination);
  const h = o.held;
  if (o.kind === TRAVERSE) N.traversed(to.url, h.index);
  else N.commit(o.kind, to.url, o.state, false, h !== null && h.popstate, h === null ? undefined : h.value, h === null ? undefined : h.bytes);
}

// `navigate`: devuelve 0 (sigue), 1 (cancelada) o 2 (interceptada).
function announce(p) {
  if (disabled()) return 0;
  sync();
  // Otra navegacion abandona la anunciada, tambien la que va a otro documento. Esa sigue su curso
  // si la nueva no sale de este: quien la cancela o no es el navegador.
  const previous = unfinished();
  crossing = null;
  if (previous !== null) abort(previous, aborted(), true, p.kind === TRAVERSE);
  let api = p.api || null;
  if (p.kind === TRAVERSE && api === null && p.key !== '') {
    api = apply(W.mapGet, pending, [p.key]) || null;
  }
  if (p.kind === TRAVERSE) apply(W.mapDelete, pending, [p.key]);
  const target = p.key === '' ? null : byKey(p.key);
  let index = -1;
  if (target !== null) for (let i = 0; i < list.length; i++) if (list[i] === target) index = i;
  const destination = new NavigationDestination(token, {
    __proto__: null,
    url: p.url,
    key: p.key,
    id: target === null ? '' : entryData(target).id,
    index,
    sameDocument: p.sameDocument,
    state: p.state,
  });
  const controller = new W.AbortController();
  let formData = null;
  if (p.form !== null) {
    formData = new W.FormData();
    for (let i = 0; i < p.form.length; i++) apply(W.append, formData, [p.form[i][0], p.form[i][1]]);
  }
  const init = {
    __proto__: null,
    cancelable: p.cancelable,
    navigationType: KINDS[p.kind],
    destination,
    signal: apply(W.ctlSignal, controller, []),
    canIntercept: p.canIntercept,
    userInitiated: p.userInitiated,
    hashChange: p.hashChange,
    formData,
    info: api === null ? undefined : api.info,
    sourceElement: p.source,
  };
  const eventData = navigateData(init);
  const event = trusted(NavigateEvent, 'navigate', p.cancelable, eventData);
  const o = {
    __proto__: null,
    api, controller, event, destination,
    data: eventData,
    cancelable: p.cancelable,
    precommit: list_(),
    // Con `precommitHandler`: el estado de la entrada nueva y lo que falta para hacer el cambio.
    state: p.state,
    held: p.held,
    kind: p.kind,
    from: currentEntry(),
    entry: null,
    handlers: list_(),
    focusReset: undefined,
    scroll: undefined,
    focus: N.focus(),
    dispatching: true,
    intercepted: false,
    committed: false,
    scrolled: false,
    transition: null,
  };
  eventData.o = o;
  ongoing = o;
  const allowed = send(navigation, event);
  o.dispatching = false;
  // Otra navegacion pedida por un oyente: esta ya se abandono.
  if (ongoing !== o) return 1;
  if (!allowed) {
    abort(o, aborted(), true);
    return 1;
  }
  if (o.intercepted) {
    const committed = deferred(), finished = deferred();
    silence(committed.promise);
    silence(finished.promise);
    const data = {
      __proto__: null,
      navigationType: KINDS[o.kind],
      from: o.from,
      to: destination,
      committed: committed.promise,
      finished: finished.promise,
    };
    const object = new NavigationTransition(token, data);
    o.transition = { __proto__: null, object, data, committed, finished };
    transition = object;
    if (o.precommit.length === 0) return 2;
    // Nada cambia hasta que cumplan.
    settle(o, o.precommit, event, [new NavigationPrecommitController(token, o)], () => release(o));
    return ongoing === o ? 3 : 1;
  }
  // A otro documento: este no vera como acaba.
  if (!p.sameDocument) {
    ongoing = null;
    crossing = o;
  }
  return 0;
}

// La entrada actual cambio (`kind`); verdadero si el cambio es el de una navegacion interceptada.
function changed(kind) {
  const before = currentEntry();
  const gone = sync();
  if (disabled() || current < 0) return;
  const now = currentEntry();
  const o = ongoing !== null && !ongoing.committed ? ongoing : null;
  if (o !== null) {
    o.committed = true;
    o.entry = now;
  }
  if (before !== null) send(navigation, changeEvent(before, KINDS[kind]));
  for (let i = 0; i < gone.length; i++) send(gone[i], N.event('dispose', false));
  if (o === null) return;
  if (ongoing !== o) return o.intercepted;
  if (o.api !== null) o.api.committed.resolve(now);
  if (o.transition !== null) o.transition.committed.resolve();
  if (o.intercepted) run(o);
  else microtask(() => success(o));
  return o.intercepted;
}

function stateOf(options, what) {
  const state = options.state;
  return state === undefined ? undefined : N.serialize(state, what);
}

class Navigation extends W.EventTarget {
  constructor() { throw new TE('Illegal constructor'); }
  entries() {
    if (!owns(this)) throw brand();
    sync();
    const out = [];
    for (let i = 0; i < list.length; i++) defineProperty(out, i, { __proto__: null, value: list[i], writable: true, enumerable: true, configurable: true });
    return out;
  }
  get currentEntry() { if (!owns(this)) throw brand(); sync(); return currentEntry(); }
  get transition() { if (!owns(this)) throw brand(); return transition; }
  get activation() { if (!owns(this)) throw brand(); sync(); return disabled() ? null : activation; }
  get canGoBack() { if (!owns(this)) throw brand(); sync(); return current > 0; }
  get canGoForward() { if (!owns(this)) throw brand(); sync(); return current >= 0 && current < list.length - 1; }
  updateCurrentEntry(options) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'updateCurrentEntry' on 'Navigation': ";
    needs(arguments.length, 1, what);
    const o = dictionary(options, what);
    const state = o.state;
    if (state === undefined) throw new TE(`${what}Failed to read the 'state' property from 'NavigationUpdateCurrentEntryOptions': Required member is undefined.`);
    sync();
    if (current < 0) throw domError(`${what}Current entry is null.`, 'InvalidStateError');
    N.setState(N.serialize(state, what));
    sync();
    send(this, changeEvent(currentEntry(), null));
  }
  navigate(url, options = undefined) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'navigate' on 'Navigation': ";
    needs(arguments.length, 1, what);
    const o = dictionary(options, what);
    const info = o.info;
    const history = o.history === undefined ? 'auto' : enumeration(o.history, ['auto', 'push', 'replace'], 'NavigationHistoryBehavior', what);
    const target = N.resolve(`${url}`);
    if (target === null) return bothRejected(domError(`Invalid URL '${url}'.`, 'SyntaxError'));
    if (N.scheme(target) === 'javascript') return bothRejected(domError(`${what}javascript: URLs are not supported.`, 'NotSupportedError'));
    let state;
    try { state = stateOf(o, what); } catch (e) { return bothRejected(e); }
    sync();
    const here = N.url();
    const replace = history === 'replace' || (history === 'auto' && (target === here || !N.loaded()));
    const fragment = N.sameButFragment(target, here);
    const api = tracker(info);
    const kind = replace ? REPLACE : PUSH;
    const decided = announce({
      __proto__: null, api, kind, url: target, key: '', state,
      sameDocument: fragment, hashChange: fragment && target !== here, userInitiated: false, cancelable: true,
      canIntercept: N.rewritable(target), source: null, form: null, held: null,
    });
    if (decided === 2) N.commit(kind, target, state, false);
    else if (decided === 0) {
      if (fragment) N.commit(kind, target, state, true);
      else N.cross(target, replace, state);
    }
    return api.result();
  }
  reload(options = undefined) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'reload' on 'Navigation': ";
    const o = dictionary(options, what);
    const info = o.info;
    let state;
    try { state = stateOf(o, what); } catch (e) { return bothRejected(e); }
    sync();
    const here = N.url();
    const entry = currentEntry();
    const kept = state !== undefined ? state : entry === null ? undefined : entryData(entry).state;
    const api = tracker(info);
    const decided = announce({
      __proto__: null, api, kind: RELOAD, url: here, key: '', state: kept,
      sameDocument: false, hashChange: false, userInitiated: false, cancelable: true,
      canIntercept: N.rewritable(here), source: null, form: null, held: null,
    });
    if (decided === 2) N.commit(RELOAD, here, kept, false);
    else if (decided === 0) N.reload(state);
    return api.result();
  }
  traverseTo(key, options = undefined) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'traverseTo' on 'Navigation': ";
    needs(arguments.length, 1, what);
    const k = `${key}`;
    return traverse(k, dictionary(options, what).info, what);
  }
  back(options = undefined) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'back' on 'Navigation': ";
    const info = dictionary(options, what).info;
    sync();
    if (current <= 0) return bothRejected(domError('Cannot go back', 'InvalidStateError'));
    return traverse(entryData(list[current - 1]).key, info, what);
  }
  forward(options = undefined) {
    if (!owns(this)) throw brand();
    const what = "Failed to execute 'forward' on 'Navigation': ";
    const info = dictionary(options, what).info;
    sync();
    if (current < 0 || current >= list.length - 1) return bothRejected(domError('Cannot go forward', 'InvalidStateError'));
    return traverse(entryData(list[current + 1]).key, info, what);
  }
}
handlers(Navigation, ['navigate', 'navigatesuccess', 'navigateerror', 'currententrychange'], owns);
idl(Navigation, 'Navigation');

function traverse(key, info, what) {
  sync();
  const e = current < 0 ? null : byKey(key);
  if (e === null) return bothRejected(domError('Invalid key', 'InvalidStateError'));
  if (e === currentEntry()) return { committed: resolved(e), finished: resolved(e) };
  const before = apply(W.mapGet, pending, [key]);
  if (before) return before.result();
  const api = tracker(info);
  const d = entryData(e);
  apply(W.mapSet, pending, [key, api]);
  if (!d.sameDocument) {
    announce({
      __proto__: null, api: null, kind: TRAVERSE, url: d.url, key, state: d.state,
      sameDocument: false, hashChange: false, userInitiated: false, cancelable: false,
      canIntercept: false, source: null, form: null, held: null,
    });
    apply(W.mapSet, pending, [key, api]);
  }
  N.traverse(key);
  return api.result();
}

navigation = construct(W.EventTarget, list_(), Navigation);

return {
  __proto__: null,
  navigation,
  classes: {
    __proto__: null, Navigation, NavigationActivation, NavigationCurrentEntryChangeEvent,
    NavigationDestination, NavigationHistoryEntry, NavigationPrecommitController, NavigationTransition, NavigateEvent,
  },
  // El recorrido que la pagina cancelo ya no se espera.
  announce(kind, url, sameDocument, hashChange, userInitiated, cancelable, canIntercept, key, state, source, form, index, popstate, value, bytes) {
    const held = { __proto__: null, index, popstate, value, bytes };
    return announce({ __proto__: null, api: null, kind, url, key, state, sameDocument, hashChange, userInitiated, cancelable, canIntercept, source, form, held });
  },
  changed,
  stop,
};
})
