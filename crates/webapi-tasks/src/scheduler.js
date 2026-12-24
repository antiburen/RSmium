// `scheduler.postTask` y `scheduler.yield`, `TaskController`, `TaskSignal` y
// `TaskPriorityChangeEvent` (Prioritized Task Scheduling), sobre las tres colas del bucle de
// eventos que dan las primitivas de `lib.rs` (N): antes que las demas tareas, como ellas y
// despues de todas.
(N, W, ran, classOf) => {
  'use strict';
  const g = globalThis, apply = W['Reflect.apply'];
  const dp = (o, k, d) => W['Object.defineProperty'](o, k, W['Object.setPrototypeOf'](d, null));
  const setProto = W['Object.setPrototypeOf'], TE = W.TypeError, DOMEx = W.DOMException, PromiseC = W.Promise, StringC = W.String, NumberC = W.Number;
  const pReject = W['Promise.reject'], splice = W['Array.splice'], trunc = W['Math.trunc'];
  const WM = W.WeakMap, wmGet = W['WeakMap.get'], wmSet = W['WeakMap.set'];
  const AbortControllerC = classOf('AbortController'), AbortSignalC = classOf('AbortSignal'), EventC = classOf('Event');
  const addEL = W['EventTarget.addEventListener'], removeEL = W['EventTarget.removeEventListener'];
  const toStringTag = W.Symbol.toStringTag, iteratorKey = W.Symbol.iterator;

  // Las listas internas no tienen prototipo: la pagina no puede verlas ni meterse en ellas.
  const nil = () => setProto([], null);
  const put = (list, v) => dp(list, list.length, { value: v, writable: true, enumerable: true, configurable: true });
  const fail = (op, on, why) => new TE("Failed to execute '" + op + "' on '" + on + "': " + why);
  const unmade = (name, why) => new TE("Failed to construct '" + name + "': " + why);

  const PRIORITIES = setProto(['user-blocking', 'user-visible', 'background'], null);
  const rankOf = (priority, continuation) => (priority === 'user-blocking' ? 0 : priority === 'user-visible' ? 2 : 4) + (continuation ? 0 : 1);
  const priorityFrom = (value, prefix) => {
    const s = StringC(value);
    for (let i = 0; i < PRIORITIES.length; i++) if (PRIORITIES[i] === s) return s;
    throw new TE(prefix + "The provided value '" + s + "' is not a valid enum value of type TaskPriority.");
  };

  // ---- colas ----

  // Por rango: 0 continuaciones `user-blocking`, 1 `user-blocking`, 2 continuaciones
  // `user-visible`, 3 `user-visible`, 4 continuaciones `background`, 5 `background`. Los tres
  // primeros van antes que las demas tareas, el 3 como ellas y los otros despues.
  const queues = nil();
  for (let i = 0; i < 6; i++) put(queues, nil());
  let sequence = 0;
  // La tarea del planificador en marcha, de la que hereda `yield()`: vale mientras no acabe la
  // tarea del bucle (con sus microtareas).
  let current = null;

  const insert = item => {
    const queue = queues[item.rank];
    let i = queue.length;
    while (i > 0 && queue[i - 1].seq > item.seq) i--;
    apply(splice, queue, [i, 0, item]);
  };
  const remove = item => {
    const queue = queues[item.rank];
    for (let i = 0; i < queue.length; i++) {
      if (queue[i] === item) {
        apply(splice, queue, [i, 1]);
        return true;
      }
    }
    return false;
  };
  const start = item => {
    apply(splice, queues[item.rank], [0, 1]);
    if (item.wait !== null) drop(item.wait.items, item);
    current = { __proto__: null, task: N.task(), priority: item.priority, source: item.source, signal: item.signal };
    item.run();
  };
  const drop = (list, value) => {
    for (let i = 0; i < list.length; i++) {
      if (list[i] === value) {
        apply(splice, list, [i, 1]);
        return;
      }
    }
  };
  // Cada entrada de una cola tiene su tarea en el bucle; las que sobran (abortadas o que
  // cambiaron de prioridad) no hacen nada.
  const first = () => {
    for (let r = 0; r < 3; r++) if (queues[r].length !== 0) return start(queues[r][0]);
  };
  // Una tarea corriente no adelanta a las que entraron despues que ella.
  const normal = seq => {
    if (queues[3].length !== 0 && queues[3][0].seq <= seq) start(queues[3][0]);
  };
  const last = () => {
    for (let r = 4; r < 6; r++) if (queues[r].length !== 0) return start(queues[r][0]);
  };
  const schedule = item => {
    insert(item);
    if (item.rank < 3) N.queue(0, first, item.seq);
    else if (item.rank === 3) N.queue(1, normal, sequence);
    else N.queue(2, last, item.seq);
  };

  // ---- senales ----

  // De cada `TaskSignal`: su prioridad, las que la siguen y las entradas que la usan.
  const signals = new WM();
  // De cada senal de la que depende alguna entrada: esas entradas.
  const waits = new WM();
  const info = s => (s !== null && (typeof s === 'object' || typeof s === 'function') ? apply(wmGet, signals, [s]) : undefined);
  const isSignal = s => s !== null && typeof s === 'object' && N.isSignal(s);
  const brand = s => {
    const x = info(s);
    if (x === undefined) throw new TE('Illegal invocation');
    return x;
  };
  const waitOf = signal => {
    let w = apply(wmGet, waits, [signal]);
    if (w === undefined) {
      w = { __proto__: null, items: nil() };
      apply(wmSet, waits, [signal, w]);
      N.onAbort(signal, reason => {
        const items = w.items;
        w.items = nil();
        for (let i = 0; i < items.length; i++) {
          items[i].dead = true;
          remove(items[i]);
          items[i].reject(reason);
        }
      });
    }
    return w;
  };
  // Las entradas en cola que siguen la prioridad de `source` pasan a la suya de ahora.
  const move = (source, priority) => {
    const moved = nil();
    for (let r = 0; r < 6; r++) {
      const queue = queues[r];
      for (let i = queue.length - 1; i >= 0; i--) {
        if (queue[i].source === source) {
          put(moved, queue[i]);
          apply(splice, queue, [i, 1]);
        }
      }
    }
    for (let i = moved.length - 1; i >= 0; i--) {
      const item = moved[i];
      item.priority = priority;
      item.rank = rankOf(priority, item.continuation);
      schedule(item);
    }
  };
  const change = (signal, x, priority) => {
    if (x.changing) throw new DOMEx("Failed to execute 'setPriority' on 'TaskController': Cannot change priority when a prioritychange event is in progress.", 'NotAllowedError');
    if (x.priority === priority) return;
    const previous = x.priority;
    x.changing = true;
    try {
      x.priority = priority;
      move(x, priority);
      // Creado en Rust, no con el constructor: la pagina no puede cambiar lo que devuelve `super()`.
      const event = N.event();
      setProto(event, TaskPriorityChangeEvent.prototype);
      apply(wmSet, previousOf, [event, previous]);
      N.fire(signal, event);
      for (let i = 0; i < x.followers.length; i++) change(x.followers[i].signal, x.followers[i], priority);
    } finally {
      x.changing = false;
    }
  };
  const taskSignal = (signal, priority) => {
    setProto(signal, TaskSignal.prototype);
    const x = { __proto__: null, signal, priority, changing: false, followers: nil(), handler: null, listener: null };
    apply(wmSet, signals, [signal, x]);
    return x;
  };

  class TaskPriorityChangeEvent extends EventC {
    constructor(type, priorityChangeEventInitDict) {
      if (arguments.length < 2) throw unmade('TaskPriorityChangeEvent', '2 arguments required, but only ' + arguments.length + ' present.');
      const init = priorityChangeEventInitDict;
      const prefix = "Failed to construct 'TaskPriorityChangeEvent': ";
      if (init === null || (typeof init !== 'object' && typeof init !== 'function')) throw new TE(prefix + "Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': Required member is undefined.");
      super(type, init);
      const value = init.previousPriority;
      if (value === undefined) throw new TE(prefix + "Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': Required member is undefined.");
      apply(wmSet, previousOf, [this, priorityFrom(value, prefix + "Failed to read the 'previousPriority' property from 'TaskPriorityChangeEventInit': ")]);
    }
    get previousPriority() {
      const p = apply(wmGet, previousOf, [this]);
      if (p === undefined) throw new TE('Illegal invocation');
      return p;
    }
  }
  const previousOf = new WM();

  class TaskSignal extends AbortSignalC {
    constructor() { throw unmade('TaskSignal', 'Illegal constructor'); }
    static any(signalList) {
      const prefix = "Failed to execute 'any' on 'TaskSignal': ";
      if (arguments.length < 1) throw new TE(prefix + '1 argument required, but only 0 present.');
      if (signalList === null || (typeof signalList !== 'object' && typeof signalList !== 'function') || typeof signalList[iteratorKey] !== 'function') throw new TE(prefix + 'The provided value cannot be converted to a sequence.');
      const list = nil();
      for (const s of signalList) {
        if (!isSignal(s)) throw new TE(prefix + "Failed to convert value to 'AbortSignal'.");
        put(list, s);
      }
      const init = arguments.length > 1 ? arguments[1] : undefined;
      const wanted = init === undefined || init === null ? undefined : init.priority;
      const source = info(wanted);
      const priority = source !== undefined ? source.priority : wanted === undefined ? 'user-visible' : priorityFrom(wanted, prefix + "Failed to read the 'priority' property from 'TaskSignalAnyInit': ");
      const signal = N.signal();
      const x = taskSignal(signal, priority);
      if (source !== undefined) put(source.followers, x);
      for (let i = 0; i < list.length; i++) N.depend(list[i], signal);
      return signal;
    }
    get priority() { return brand(this).priority; }
    get onprioritychange() { return brand(this).handler; }
    set onprioritychange(value) {
      const x = brand(this);
      x.handler = value !== null && (typeof value === 'object' || typeof value === 'function') ? value : null;
      if (x.handler !== null && x.listener === null) {
        const signal = this;
        x.listener = event => {
          if (typeof x.handler === 'function') apply(x.handler, signal, [event]);
        };
        apply(addEL, signal, ['prioritychange', x.listener]);
      } else if (x.handler === null && x.listener !== null) {
        apply(removeEL, this, ['prioritychange', x.listener]);
        x.listener = null;
      }
    }
  }

  const controllers = new WM();
  class TaskController extends AbortControllerC {
    constructor(init = undefined) {
      const prefix = "Failed to construct 'TaskController': ";
      if (init !== undefined && init !== null && typeof init !== 'object' && typeof init !== 'function') throw new TE(prefix + "The provided value is not of type 'TaskControllerInit'.");
      const value = init === undefined || init === null ? undefined : init.priority;
      const priority = value === undefined ? 'user-visible' : priorityFrom(value, prefix + "Failed to read the 'priority' property from 'TaskControllerInit': ");
      super();
      const signal = N.signalOf(this);
      taskSignal(signal, priority);
      apply(wmSet, controllers, [this, signal]);
    }
    setPriority(priority) {
      const signal = apply(wmGet, controllers, [this]);
      if (signal === undefined) throw new TE('Illegal invocation');
      if (arguments.length < 1) throw fail('setPriority', 'TaskController', '1 argument required, but only 0 present.');
      change(signal, info(signal), priorityFrom(priority, "Failed to execute 'setPriority' on 'TaskController': "));
    }
  }

  // ---- el planificador ----

  const made = new WM();
  const scheduled = that => {
    if (that === null || typeof that !== 'object' || apply(wmGet, made, [that]) !== true) throw new TE('Illegal invocation');
  };
  // Una entrada: `priority` es la de ahora y `source`, la senal cuya prioridad sigue (o nada).
  const entry = (priority, continuation, source, signal) => {
    const item = { __proto__: null, seq: 0, priority, rank: rankOf(priority, continuation), continuation, source, signal, wait: null, dead: false, run: null, reject: null };
    return item;
  };
  const enqueue = item => {
    if (item.dead) return;
    // La prioridad pudo cambiar mientras esperaba su plazo.
    if (item.source !== null) {
      item.priority = item.source.priority;
      item.rank = rankOf(item.priority, item.continuation);
    }
    item.seq = ++sequence;
    schedule(item);
  };
  const watch = item => {
    if (item.signal === null) return;
    item.wait = waitOf(item.signal);
    put(item.wait.items, item);
  };
  const promised = (item, work) => new PromiseC((resolve, reject) => {
    item.reject = reject;
    item.run = () => {
      try {
        resolve(work === null ? undefined : work());
      } catch (error) {
        reject(error);
      }
    };
  });
  const rejected = error => apply(pReject, PromiseC, [error]);

  const post = (callback, options) => {
    const prefix = "Failed to execute 'postTask' on 'Scheduler': ";
    const read = name => prefix + "Failed to read the '" + name + "' property from 'SchedulerPostTaskOptions': ";
    if (typeof callback !== 'function') throw new TE(prefix + "parameter 1 is not of type 'Function'.");
    if (options !== undefined && options !== null && typeof options !== 'object' && typeof options !== 'function') throw new TE(prefix + "The provided value is not of type 'SchedulerPostTaskOptions'.");
    let delay = 0, priority, signal = null;
    if (options !== undefined && options !== null) {
      const d = options.delay;
      if (d !== undefined) {
        delay = NumberC(d);
        delay = delay === delay ? trunc(delay) : delay;
        if (!(delay >= 0 && delay <= 9007199254740991)) throw new TE(read('delay') + "Value is outside the 'unsigned long long' value range.");
      }
      const p = options.priority;
      if (p !== undefined) priority = priorityFrom(p, read('priority'));
      const s = options.signal;
      if (s !== undefined) {
        if (!isSignal(s)) throw new TE(read('signal') + "Failed to convert value to 'AbortSignal'.");
        signal = s;
      }
    }
    if (signal !== null && N.aborted(signal)) return rejected(N.reason(signal));
    const source = priority === undefined && signal !== null ? info(signal) : undefined;
    const item = entry(priority !== undefined ? priority : source !== undefined ? source.priority : 'user-visible', false, source === undefined ? null : source, signal);
    const promise = promised(item, () => apply(callback, undefined, []));
    watch(item);
    if (delay > 0) N.delay(delay, () => enqueue(item));
    else enqueue(item);
    return promise;
  };

  // La clase `Scheduler` es del navegador; estos son los cuerpos de sus metodos.
  const methods = {
    postTask(callback, options = undefined) {
      try {
        scheduled(this);
        if (arguments.length < 1) throw fail('postTask', 'Scheduler', '1 argument required, but only 0 present.');
        return post(callback, options);
      } catch (error) {
        return rejected(error);
      }
    },
    yield() {
      try {
        scheduled(this);
      } catch (error) {
        return rejected(fail('yield', 'Scheduler', 'Illegal invocation'));
      }
      const from = current !== null && current.task === N.task() ? current : null;
      const signal = from === null ? null : from.signal;
      if (signal !== null && N.aborted(signal)) return rejected(N.reason(signal));
      const source = from === null ? null : from.source;
      const item = entry(source !== null ? source.priority : from === null ? 'user-visible' : from.priority, true, source, signal);
      const promise = promised(item, null);
      watch(item);
      enqueue(item);
      return promise;
    },
  };

  const tag = (C, name) => dp(C.prototype, toStringTag, { value: name, configurable: true });
  tag(TaskController, 'TaskController');
  tag(TaskSignal, 'TaskSignal');
  tag(TaskPriorityChangeEvent, 'TaskPriorityChangeEvent');
  apply(wmSet, made, [N.scheduler(), true]);
  const classes = { __proto__: null, TaskController, TaskSignal, TaskPriorityChangeEvent };
  ran('scheduler', classes);
  return { __proto__: null, TaskController, TaskSignal, TaskPriorityChangeEvent, postTask: methods.postTask, yield: methods.yield };
}
