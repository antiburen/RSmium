// `Observable`, `Subscriber` y `EventTarget.when` (WICG Observable). Un observable con suscriptores
// los reparte entre todos: su productor corre una vez y se cierra cuando se va el ultimo.
(N, W, ran, classOf) => {
  'use strict';
  const g = globalThis, apply = W['Reflect.apply'], create = W['Object.create'];
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null));
  const setProto = W['Object.setPrototypeOf'], TE = W.TypeError, RE = W.RangeError, PromiseC = W.Promise, NumberC = W.Number;
  const pReject = W['Promise.reject'], then = W['Promise.then'], pResolve = W['Promise.resolve'], splice = W['Array.splice'], trunc = W['Math.trunc'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const EventTargetC = classOf('EventTarget'), addEL = W['EventTarget.addEventListener'];
  const toStringTag = W.Symbol.toStringTag, iteratorKey = W.Symbol.iterator, asyncKey = W.Symbol.asyncIterator;

  const nil = () => setProto([], null);
  const put = (list, v) => dp(list, list.length, { value: v, writable: true, enumerable: true, configurable: true });
  const copy = list => { const out = nil(); for (let i = 0; i < list.length; i++) put(out, list[i]); return out; };
  const drop = (list, value) => {
    for (let i = 0; i < list.length; i++) {
      if (list[i] === value) {
        apply(splice, list, [i, 1]);
        return;
      }
    }
  };
  const isObject = v => v !== null && (typeof v === 'object' || typeof v === 'function');
  const prefix = op => "Failed to execute '" + op + "' on 'Observable': ";
  // Llama a algo de la pagina: lo que lance se informa, no sube.
  const call = (f, self, args) => {
    try {
      apply(f, self, args);
    } catch (error) {
      N.report(error);
    }
  };

  // De cada Observable: como producir (`start(registro)`) y el registro de su productor.
  const observables = new WM();
  // De cada Subscriber: su registro.
  const subscribers = new WM();
  const make = start => {
    const o = create(Observable.prototype);
    apply(wmSet, observables, [o, { __proto__: null, start, current: null }]);
    return o;
  };

  // ---- el suscriptor ----

  const newRecord = () => {
    const s = { __proto__: null, observers: nil(), teardowns: nil(), signal: N.signal(), active: true, face: null };
    s.face = create(Subscriber.prototype);
    apply(wmSet, subscribers, [s.face, s]);
    return s;
  };
  const close = (s, reason) => {
    if (N.aborted(s.signal)) return;
    s.active = false;
    N.abort(s.signal, reason);
    const list = s.teardowns;
    s.teardowns = nil();
    for (let i = list.length - 1; i >= 0; i--) call(list[i], undefined, []);
  };
  const next = (s, value) => {
    if (!s.active) return;
    const list = copy(s.observers);
    for (let i = 0; i < list.length; i++) list[i].next(value);
  };
  const error = (s, value) => {
    if (!s.active) {
      N.report(value);
      return;
    }
    const list = copy(s.observers);
    close(s, value);
    for (let i = 0; i < list.length; i++) list[i].error(value);
  };
  const complete = s => {
    if (!s.active) return;
    const list = copy(s.observers);
    close(s);
    for (let i = 0; i < list.length; i++) list[i].complete();
  };

  // Un observador interno. Sin `error`, lo que falle se informa.
  const observer = (onNext, onError, onComplete) => ({
    __proto__: null,
    next: onNext === null ? () => {} : onNext,
    error: onError === null ? e => N.report(e) : onError,
    complete: onComplete === null ? () => {} : onComplete,
  });

  // Suscribe `inner` a `o`, hasta que aborte `signal` (si la hay).
  const subscribe = (o, inner, signal) => {
    const x = apply(wmGet, observables, [o]);
    const joined = x.current !== null && x.current.active;
    const s = joined ? x.current : newRecord();
    if (!joined) x.current = s;
    put(s.observers, inner);
    if (signal !== null) {
      const leave = reason => {
        if (!s.active) return;
        drop(s.observers, inner);
        if (s.observers.length === 0) close(s, reason);
      };
      if (N.aborted(signal)) {
        if (joined) drop(s.observers, inner);
        else close(s, N.reason(signal));
      } else {
        N.onAbort(signal, leave);
      }
    }
    if (joined) return;
    try {
      x.start(s);
    } catch (e) {
      error(s, e);
    }
  };

  class Subscriber {
    constructor() { throw new TE("Failed to construct 'Subscriber': Illegal constructor"); }
    next(value) {
      const s = subscriberOf(this);
      if (arguments.length < 1) throw new TE("Failed to execute 'next' on 'Subscriber': 1 argument required, but only 0 present.");
      next(s, value);
    }
    error(value) {
      const s = subscriberOf(this);
      if (arguments.length < 1) throw new TE("Failed to execute 'error' on 'Subscriber': 1 argument required, but only 0 present.");
      error(s, value);
    }
    complete() { complete(subscriberOf(this)); }
    addTeardown(teardown) {
      const s = subscriberOf(this);
      if (arguments.length < 1) throw new TE("Failed to execute 'addTeardown' on 'Subscriber': 1 argument required, but only 0 present.");
      if (typeof teardown !== 'function') throw new TE("Failed to execute 'addTeardown' on 'Subscriber': parameter 1 is not of type 'Function'.");
      if (s.active) put(s.teardowns, teardown);
      else call(teardown, undefined, []);
    }
    get active() { return subscriberOf(this).active; }
    get signal() { return subscriberOf(this).signal; }
  }
  const subscriberOf = that => {
    const s = isObject(that) ? apply(wmGet, subscribers, [that]) : undefined;
    if (s === undefined) throw new TE('Illegal invocation');
    return s;
  };

  // ---- de donde salen ----

  const fromIterable = (value, method) => make(s => {
    if (N.aborted(s.signal)) return;
    const it = apply(method, value, []);
    if (!isObject(it)) throw new TE('The iterator is not an object.');
    const step = it.next;
    N.onAbort(s.signal, reason => {
      const stop = it.return;
      if (typeof stop === 'function') call(stop, it, [reason]);
    });
    while (s.active) {
      const result = apply(step, it, []);
      if (!isObject(result)) throw new TE('The iterator result is not an object.');
      if (result.done) return complete(s);
      next(s, result.value);
    }
  });
  const fromAsync = (value, method) => make(s => {
    if (N.aborted(s.signal)) return;
    const it = apply(method, value, []);
    if (!isObject(it)) throw new TE('The async iterator is not an object.');
    const step = it.next;
    N.onAbort(s.signal, reason => {
      const stop = it.return;
      if (typeof stop === 'function') call(stop, it, [reason]);
    });
    const pull = () => {
      if (!s.active) return;
      let pending;
      try {
        pending = apply(pResolve, PromiseC, [apply(step, it, [])]);
      } catch (e) {
        pending = apply(pReject, PromiseC, [e]);
      }
      apply(then, pending, [result => {
        if (!s.active) return;
        try {
          if (!isObject(result)) throw new TE('The iterator result is not an object.');
          if (result.done) return complete(s);
          next(s, result.value);
        } catch (e) {
          return error(s, e);
        }
        pull();
      }, e => error(s, e)]);
    };
    pull();
  });
  // Convierte lo que admite `Observable.from`; `where` encabeza el error.
  const from = (value, where) => {
    if (isObject(value)) {
      if (apply(wmGet, observables, [value]) !== undefined) return value;
      const later = value[asyncKey];
      if (later !== undefined && later !== null) {
        if (typeof later !== 'function') throw new TE(where + '@@asyncIterator must be a callable.');
        return fromAsync(value, later);
      }
      const now = value[iteratorKey];
      if (now !== undefined && now !== null) {
        if (typeof now !== 'function') throw new TE(where + '@@iterator must be a callable.');
        return fromIterable(value, now);
      }
      if (N.isPromise(value)) {
        return make(s => {
          apply(then, value, [v => {
            next(s, v);
            complete(s);
          }, e => error(s, e)]);
        });
      }
    }
    throw new TE(where + 'Cannot convert value to an Observable. Input value must be an Observable, async iterable, iterable, or Promise.');
  };

  // ---- operadores ----

  const sourceOf = (that, op) => {
    if (!isObject(that) || apply(wmGet, observables, [that]) === undefined) throw new TE(op === null ? 'Illegal invocation' : prefix(op) + 'Illegal invocation');
    return that;
  };
  const need = (args, op) => {
    if (args.length < 1) throw new TE(prefix(op) + '1 argument required, but only 0 present.');
  };
  const needFunction = (args, f, op) => {
    need(args, op);
    if (typeof f !== 'function') throw new TE(prefix(op) + "parameter 1 is not of type 'Function'.");
  };
  const count = v => {
    const n = NumberC(v);
    if (!(n === n && n !== Infinity && n !== -Infinity)) return 0;
    // `unsigned long long`: los negativos dan la vuelta.
    const m = trunc(n) % 18446744073709551616;
    return m < 0 ? m + 18446744073709551616 : m;
  };
  // Un observable derivado: `on(registro)` da lo que hace con cada valor de `source`.
  const derived = (source, on) => make(s => {
    const [onNext, onError, onComplete] = on(s);
    subscribe(source, observer(onNext, onError === null ? e => error(s, e) : onError, onComplete === null ? () => complete(s) : onComplete), s.signal);
  });
  // `f(valor, indice)`; si lanza, el derivado falla.
  const guarded = (s, f, then_) => {
    let index = 0;
    return value => {
      let result;
      try {
        result = apply(f, undefined, [value, index++]);
      } catch (e) {
        return error(s, e);
      }
      then_(result, value);
    };
  };

  // ---- los que devuelven una promesa ----

  const promised = (that, op, options, work) => {
    try {
      const source = sourceOf(that, op);
      let signal = null;
      if (options !== undefined && options !== null) {
        if (!isObject(options)) throw new TE(prefix(op) + "The provided value is not of type 'SubscribeOptions'.");
        const given = options.signal;
        if (given !== undefined) {
          if (!isObject(given) || !N.isSignal(given)) throw new TE(prefix(op) + "Failed to read the 'signal' property from 'SubscribeOptions': Failed to convert value to 'AbortSignal'.");
          signal = given;
        }
      }
      return new PromiseC((resolve, reject) => {
        // Dar el resultado antes del final aborta `control`, que da de baja la suscripcion.
        const control = N.signal(), both = N.signal();
        N.depend(control, both);
        if (signal !== null) N.depend(signal, both);
        if (N.aborted(both)) return reject(N.reason(both));
        N.onAbort(both, reason => reject(reason));
        const done = value => {
          resolve(value);
          N.abort(control);
        };
        const failed = e => {
          reject(e);
          N.abort(control, e);
        };
        const [onNext, onComplete] = work(done, reject, failed);
        subscribe(source, observer(onNext, e => reject(e), onComplete), both);
      });
    } catch (e) {
      return apply(pReject, PromiseC, [e]);
    }
  };
  // Los que aplican `f(valor, indice)` a cada uno.
  const visit = (that, op, args, f, options, each, end) => {
    if (args.length < 1 || typeof f !== 'function') {
      try {
        sourceOf(that, op);
        needFunction(args, f, op);
      } catch (e) {
        return apply(pReject, PromiseC, [e]);
      }
    }
    return promised(that, op, options, (done, reject, failed) => {
      let index = 0;
      return [value => {
        let result;
        try {
          result = apply(f, undefined, [value, index++]);
        } catch (e) {
          return failed(e);
        }
        each(result, value, done);
      }, () => done(end)];
    });
  };

  class Observable {
    constructor(subscribe) {
      if (arguments.length < 1) throw new TE("Failed to construct 'Observable': 1 argument required, but only 0 present.");
      if (typeof subscribe !== 'function') throw new TE("Failed to construct 'Observable': parameter 1 is not of type 'Function'.");
      apply(wmSet, observables, [this, { __proto__: null, start: s => apply(subscribe, undefined, [s.face]), current: null }]);
    }
    static from(value) {
      if (arguments.length < 1) throw new TE(prefix('from') + '1 argument required, but only 0 present.');
      return from(value, prefix('from'));
    }
    subscribe(observerOrNext = undefined, options = undefined) {
      const source = sourceOf(this, 'subscribe');
      let onNext = null, onError = null, onComplete = null, signal = null;
      if (typeof observerOrNext === 'function') {
        onNext = observerOrNext;
      } else if (observerOrNext !== undefined && observerOrNext !== null) {
        if (typeof observerOrNext !== 'object') throw new TE(prefix('subscribe') + "The provided value is not of type '(Observer or ObserverCallback)'.");
        const read = name => {
          const f = observerOrNext[name];
          if (f !== undefined && typeof f !== 'function') throw new TE(prefix('subscribe') + "Failed to read the '" + name + "' property from 'Observer': The provided value is not of type 'Function'.");
          return f === undefined ? null : f;
        };
        onComplete = read('complete');
        onError = read('error');
        onNext = read('next');
      }
      if (options !== undefined && options !== null) {
        if (!isObject(options)) throw new TE(prefix('subscribe') + "The provided value is not of type 'SubscribeOptions'.");
        const given = options.signal;
        if (given !== undefined) {
          if (!isObject(given) || !N.isSignal(given)) throw new TE(prefix('subscribe') + "Failed to read the 'signal' property from 'SubscribeOptions': Failed to convert value to 'AbortSignal'.");
          signal = given;
        }
      }
      subscribe(source, observer(
        onNext === null ? null : value => call(onNext, undefined, [value]),
        onError === null ? null : value => call(onError, undefined, [value]),
        onComplete === null ? null : () => call(onComplete, undefined, []),
      ), signal);
    }
    takeUntil(value) {
      const source = sourceOf(this, null);
      need(arguments, 'takeUntil');
      const notifier = from(value, prefix('takeUntil'));
      return make(s => {
        subscribe(notifier, observer(() => complete(s), () => complete(s), null), s.signal);
        if (!s.active) return;
        subscribe(source, observer(v => next(s, v), e => error(s, e), () => complete(s)), s.signal);
      });
    }
    map(mapper) {
      const source = sourceOf(this, null);
      needFunction(arguments, mapper, 'map');
      return derived(source, s => [guarded(s, mapper, result => next(s, result)), null, null]);
    }
    filter(predicate) {
      const source = sourceOf(this, null);
      needFunction(arguments, predicate, 'filter');
      return derived(source, s => [guarded(s, predicate, (keep, value) => { if (keep) next(s, value); }), null, null]);
    }
    take(amount) {
      const source = sourceOf(this, null);
      need(arguments, 'take');
      const wanted = count(amount);
      return make(s => {
        let left = wanted;
        if (left === 0) return complete(s);
        subscribe(source, observer(value => {
          next(s, value);
          if (--left === 0) complete(s);
        }, e => error(s, e), () => complete(s)), s.signal);
      });
    }
    drop(amount) {
      const source = sourceOf(this, null);
      need(arguments, 'drop');
      const wanted = count(amount);
      return derived(source, s => {
        let left = wanted;
        return [value => { if (left > 0) left--; else next(s, value); }, null, null];
      });
    }
    flatMap(mapper) {
      const source = sourceOf(this, null);
      needFunction(arguments, mapper, 'flatMap');
      return make(s => {
        const waiting = nil();
        let running = false, finished = false, index = 0;
        const run = value => {
          let inner;
          try {
            // En `flatMap` y `switchMap` Chrome cuenta desde 1.
            inner = from(apply(mapper, undefined, [value, ++index]), prefix('flatMap'));
          } catch (e) {
            return error(s, e);
          }
          subscribe(inner, observer(v => next(s, v), e => error(s, e), () => {
            if (waiting.length !== 0) {
              const first = waiting[0];
              apply(splice, waiting, [0, 1]);
              run(first);
            } else {
              running = false;
              if (finished) complete(s);
            }
          }), s.signal);
        };
        subscribe(source, observer(value => {
          if (running) {
            put(waiting, value);
          } else {
            running = true;
            run(value);
          }
        }, e => error(s, e), () => {
          finished = true;
          if (!running && waiting.length === 0) complete(s);
        }), s.signal);
      });
    }
    switchMap(mapper) {
      const source = sourceOf(this, null);
      needFunction(arguments, mapper, 'switchMap');
      return make(s => {
        let control = null, finished = false, index = 0;
        subscribe(source, observer(value => {
          if (control !== null) N.abort(control);
          const mine = control = N.signal();
          let inner;
          try {
            inner = from(apply(mapper, undefined, [value, ++index]), prefix('switchMap'));
          } catch (e) {
            return error(s, e);
          }
          const both = N.signal();
          N.depend(mine, both);
          N.depend(s.signal, both);
          subscribe(inner, observer(v => next(s, v), e => error(s, e), () => {
            if (control !== mine) return;
            control = null;
            if (finished) complete(s);
          }), both);
        }, e => error(s, e), () => {
          finished = true;
          if (control === null) complete(s);
        }), s.signal);
      });
    }
    inspect(inspectorOrNext = undefined) {
      const source = sourceOf(this, null);
      let onNext, onError, onComplete, onSubscribe, onAbort;
      if (typeof inspectorOrNext === 'function') {
        onNext = inspectorOrNext;
      } else if (inspectorOrNext !== undefined && inspectorOrNext !== null) {
        if (typeof inspectorOrNext !== 'object') throw new TE(prefix('inspect') + "The provided value is not of type '(ObservableInspector or ObserverCallback)'.");
        const read = name => {
          const f = inspectorOrNext[name];
          if (f !== undefined && typeof f !== 'function') throw new TE(prefix('inspect') + "Failed to read the '" + name + "' property from 'ObservableInspector': The provided value is not of type 'Function'.");
          return f;
        };
        onAbort = read('abort');
        onComplete = read('complete');
        onError = read('error');
        onNext = read('next');
        onSubscribe = read('subscribe');
      }
      return make(s => {
        if (onSubscribe !== undefined) {
          try {
            apply(onSubscribe, undefined, []);
          } catch (e) {
            return error(s, e);
          }
        }
        let watching = onAbort !== undefined;
        if (watching) N.onAbort(s.signal, reason => { if (watching) call(onAbort, undefined, [reason]); });
        const seen = (f, args, after) => {
          if (f !== undefined) {
            try {
              apply(f, undefined, args);
            } catch (e) {
              watching = false;
              return error(s, e);
            }
          }
          after();
        };
        subscribe(source, observer(
          value => seen(onNext, [value], () => next(s, value)),
          e => { watching = false; seen(onError, [e], () => error(s, e)); },
          () => { watching = false; seen(onComplete, [], () => complete(s)); },
        ), s.signal);
      });
    }
    catch(callback) {
      const source = sourceOf(this, null);
      needFunction(arguments, callback, 'catch');
      return derived(source, s => [value => next(s, value), e => {
        let inner;
        try {
          inner = from(apply(callback, undefined, [e]), prefix('catch'));
        } catch (thrown) {
          return error(s, thrown);
        }
        subscribe(inner, observer(v => next(s, v), x => error(s, x), () => complete(s)), s.signal);
      }, null]);
    }
    finally(callback) {
      const source = sourceOf(this, null);
      needFunction(arguments, callback, 'finally');
      return derived(source, s => {
        put(s.teardowns, callback);
        return [value => next(s, value), null, null];
      });
    }
    toArray(options = undefined) {
      return promised(this, 'toArray', options, done => {
        const out = [];
        return [value => put(out, value), () => done(out)];
      });
    }
    forEach(callback, options = undefined) {
      return visit(this, 'forEach', arguments, callback, options, () => {}, undefined);
    }
    every(predicate, options = undefined) {
      return visit(this, 'every', arguments, predicate, options, (r, v, done) => { if (!r) done(false); }, true);
    }
    some(predicate, options = undefined) {
      return visit(this, 'some', arguments, predicate, options, (r, v, done) => { if (r) done(true); }, false);
    }
    find(predicate, options = undefined) {
      return visit(this, 'find', arguments, predicate, options, (r, v, done) => { if (r) done(v); }, undefined);
    }
    first(options = undefined) {
      return promised(this, 'first', options, (done, reject) => [done, () => reject(new RE('No values in Observable'))]);
    }
    last(options = undefined) {
      return promised(this, 'last', options, (done, reject) => {
        let seen = false, held;
        return [value => { seen = true; held = value; }, () => (seen ? done(held) : reject(new RE('No values in Observable')))];
      });
    }
    reduce(reducer, initialValue = undefined, options = undefined) {
      const args = arguments;
      if (args.length < 1 || typeof reducer !== 'function') {
        try {
          sourceOf(this, 'reduce');
          needFunction(args, reducer, 'reduce');
        } catch (e) {
          return apply(pReject, PromiseC, [e]);
        }
      }
      return promised(this, 'reduce', options, (done, reject, failed) => {
        let has = args.length >= 2, held = initialValue, index = 0;
        return [value => {
          if (!has) {
            has = true;
            held = value;
            index++;
            return;
          }
          try {
            held = apply(reducer, undefined, [held, value, index++]);
          } catch (e) {
            failed(e);
          }
        }, () => (has ? done(held) : reject(new TE('Reduce of empty array with no initial value')))];
      });
    }
  }

  const when = ({ when(type, options = undefined) {
    const target = this === undefined || this === null ? g : this;
    // La comprobacion de marca de `addEventListener`, sin anadir nada.
    apply(addEL, target, ['', null]);
    if (arguments.length < 1) throw new TE("Failed to execute 'when' on 'EventTarget': 1 argument required, but only 0 present.");
    const name = `${type}`;
    let capture = false, passive;
    if (options !== undefined && options !== null) {
      if (!isObject(options)) throw new TE("Failed to execute 'when' on 'EventTarget': The provided value is not of type 'ObservableEventListenerOptions'.");
      capture = !!options.capture;
      passive = options.passive === undefined ? undefined : !!options.passive;
    }
    return make(s => {
      if (N.aborted(s.signal)) return;
      const how = { __proto__: null, capture, signal: s.signal };
      if (passive !== undefined) how.passive = passive;
      apply(addEL, target, [name, event => next(s, event), how]);
    });
  } }).when;

  const tag = (C, name) => dp(C.prototype, toStringTag, { value: name, configurable: true });
  tag(Observable, 'Observable');
  tag(Subscriber, 'Subscriber');
  const classes = { __proto__: null, Observable, Subscriber };
  ran('observable', classes);
  return { __proto__: null, Observable, Subscriber, when };
}
