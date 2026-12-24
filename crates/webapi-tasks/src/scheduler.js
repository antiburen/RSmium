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
  // primeros van antes que las demas tareas, el 3 como ellas y los otros despues. Cada cola va
  // por orden de entrada y se consume por `head`: ni sacar la primera ni abortar recorren lo que
  // espera. Las abortadas se quedan, muertas, hasta que les toca.
  const fifo = () => ({ __proto__: null, items: nil(), head: 0 });
  const queues = nil();
  for (let i = 0; i < 6; i++) put(queues, fifo());
  let sequence = 0;
  // La tarea del planificador en marcha, de la que hereda `yield()`: vale mientras no acabe la
  // tarea del bucle (con sus microtareas).
  let current = null;

  // Quita la cabeza. Lo ya consumido se suelta en cuanto es la mayor parte de la lista.
  const advance = queue => {
    const items = queue.items;
    items[queue.head++] = null;
    if (queue.head === items.length) {
      items.length = 0;
      queue.head = 0;
    } else if (queue.head > 64 && queue.head * 2 > items.length) {
      const rest = nil();
      for (let i = queue.head; i < items.length; i++) put(rest, items[i]);
      queue.items = rest;
      queue.head = 0;
    }
  };
  // La primera entrada viva de una cola.
  const peek = queue => {
    while (queue.head < queue.items.length) {
      const item = queue.items[queue.head];
      if (!item.dead) return item;
      advance(queue);
    }
    return undefined;
  };
  // Junta en `queue` las entradas de `list`, las dos por orden de entrada.
  const merge = (queue, list) => {
    const old = queue.items, out = nil();
    let i = queue.head, j = 0;
    while (i < old.length || j < list.length) {
      if (j === list.length || (i < old.length && old[i].seq < list[j].seq)) put(out, old[i++]);
      else put(out, list[j++]);
    }
    queue.items = out;
    queue.head = 0;
  };
  const start = item => {
    advance(queues[item.rank]);
    item.dead = true;
    if (item.wait !== null) forget(item.wait);
    current = { __proto__: null, task: N.task(), priority: item.priority, source: item.source, signal: item.signal };
    const run = item.run;
    item.run = item.reject = null;
    run();
  };
  // Cada entrada de una cola tiene su tarea en el bucle; las que sobran (abortadas o que
  // cambiaron de prioridad) no hacen nada.
  const first = () => {
    for (let r = 0; r < 3; r++) {
      const item = peek(queues[r]);
      if (item !== undefined) return start(item);
    }
  };
  // Una tarea corriente no adelanta a las que entraron despues que ella.
  const normal = seq => {
    const item = peek(queues[3]);
    if (item !== undefined && item.seq <= seq) start(item);
  };
  const last = () => {
    for (let r = 4; r < 6; r++) {
      const item = peek(queues[r]);
      if (item !== undefined) return start(item);
    }
  };
  const wake = item => {
    if (item.rank < 3) N.queue(0, first, item.seq);
    else if (item.rank === 3) N.queue(1, normal, sequence);
    else N.queue(2, last, item.seq);
  };
  // Lo que entra lleva el numero mas alto: va al final.
  const schedule = item => {
    put(queues[item.rank].items, item);
    wake(item);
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
      // `gone`: cuantas de `items` ya corrieron.
      w = { __proto__: null, items: nil(), gone: 0 };
      apply(wmSet, waits, [signal, w]);
      N.onAbort(signal, reason => {
        const items = w.items;
        w.items = nil();
        w.gone = 0;
        for (let i = 0; i < items.length; i++) {
          const item = items[i];
          if (item.dead) continue;
          item.dead = true;
          const reject = item.reject;
          item.run = item.reject = null;
          reject(reason);
        }
      });
    }
    return w;
  };
  // Una entrada menos esperando: la lista se rehace cuando mas de la mitad ya corrieron.
  const forget = w => {
    if (++w.gone <= 64 || w.gone * 2 <= w.items.length) return;
    const kept = nil();
    for (let i = 0; i < w.items.length; i++) if (!w.items[i].dead) put(kept, w.items[i]);
    w.items = kept;
    w.gone = 0;
  };
  // Las entradas en cola que siguen la prioridad de `source` pasan a la suya de ahora.
  const move = (source, priority) => {
    const moved = nil();
    for (let r = 0; r < 6; r++) {
      const queue = queues[r], kept = nil(), out = nil();
      for (let i = queue.head; i < queue.items.length; i++) {
        const item = queue.items[i];
        if (!item.dead) put(item.source === source ? out : kept, item);
      }
      put(moved, out);
      queue.items = kept;
      queue.head = 0;
    }
    // Las tareas del bucle se piden de las colas de atras a las de delante.
    for (let r = 5; r >= 0; r--) {
      const list = moved[r];
      if (list.length === 0) continue;
      const rank = rankOf(priority, list[0].continuation);
      for (let i = 0; i < list.length; i++) {
        list[i].priority = priority;
        list[i].rank = rank;
        wake(list[i]);
      }
      merge(queues[rank], list);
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
