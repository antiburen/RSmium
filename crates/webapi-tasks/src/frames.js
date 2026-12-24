// `requestAnimationFrame` de un worker dedicado: los callbacks de cada fotograma (a 60 por
// segundo, contados desde el origen de tiempos) reciben su instante; lo que se pide durante un
// fotograma va al siguiente.
(N, W) => {
  'use strict';
  const g = globalThis, apply = W['Reflect.apply'], dp = W['Object.defineProperty'], TE = W.TypeError;
  const FRAME = 1000 / 60, MAX = 4096;
  let waiting = [], running = null, scheduled = false, last = 0;
  const here = that => { if (that !== undefined && that !== null && that !== g) throw new TE('Illegal invocation'); };
  const fail = (op, why) => new TE("Failed to execute '" + op + "' on 'DedicatedWorkerGlobalScope': " + why);
  const put = (list, v) => dp(list, list.length, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true });
  const schedule = () => {
    if (scheduled || waiting.length === 0) return;
    scheduled = true;
    const now = N.now();
    let due = (W['Math.trunc'](now / FRAME) + 1) * FRAME;
    if (due <= last) due += FRAME;
    N.delay(due - now, run);
  };
  const run = () => {
    scheduled = false;
    const time = N.now();
    last = time;
    running = waiting;
    waiting = [];
    let next = 0;
    // Una tarea por fotograma: un callback que lanza no quita los demas.
    for (; next < running.length; next++) {
      const e = running[next];
      if (e.f === null) continue;
      try { apply(e.f, undefined, [time]); } catch (error) { N.report(error); }
    }
    running = null;
    schedule();
  };
  const drop = (list, id) => {
    for (let i = 0; i < list.length; i++) if (list[i].id === id) list[i].f = null;
  };
  let ids = 0;
  const api = {
    __proto__: null,
    requestAnimationFrame: ({ requestAnimationFrame(callback) {
      here(this);
      if (arguments.length < 1) throw fail('requestAnimationFrame', '1 argument required, but only 0 present.');
      if (typeof callback !== 'function') throw fail('requestAnimationFrame', "parameter 1 is not of type 'Function'.");
      if (waiting.length >= MAX) return 0;
      const id = ++ids;
      put(waiting, { __proto__: null, id, f: callback });
      schedule();
      return id;
    } }).requestAnimationFrame,
    cancelAnimationFrame: ({ cancelAnimationFrame(handle) {
      here(this);
      if (arguments.length < 1) throw fail('cancelAnimationFrame', '1 argument required, but only 0 present.');
      const id = handle >>> 0;
      drop(waiting, id);
      if (running !== null) drop(running, id);
    } }).cancelAnimationFrame,
  };
  return api;
}
