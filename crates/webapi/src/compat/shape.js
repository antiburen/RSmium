// La forma que Chrome da a lo que ya existe. Corre una vez al crear la ventana o el worker, antes
// de cualquier guion de la pagina.
(function (window, secure) {
  'use strict';
  const g = globalThis, dp = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor, proto = Object.getPrototypeOf, create = Object.create;
  const apply = Reflect.apply, WS = WeakSet, wsAdd = WS.prototype.add, wsHas = WS.prototype.has, E = Error, TE = TypeError, values = [][Symbol.iterator];
  const data = (o, k, value, enumerable) => dp(o, k, { __proto__: null, value, writable: true, enumerable, configurable: true });

  // `console` es un objeto corriente con sus metodos propios, en el orden de Chrome.
  const c = g.console, p = proto(c);
  const logging = ['debug', 'error', 'info', 'log', 'warn', 'dir', 'dirxml', 'table', 'trace', 'group', 'groupCollapsed', 'groupEnd', 'clear', 'count', 'countReset', 'assert'];
  const timing = ['time', 'timeLog', 'timeEnd'];
  const own = [], methods = [];
  for (const list of [logging, timing]) {
    for (let i = 0; i < list.length; i++) {
      const n = list[i], d = gopd(p, n);
      if (d === undefined) continue;
      delete p[n];
      data(c, n, d.value, true);
      methods[own.length] = d.value;
      own[own.length] = n;
    }
  }
  // Sin herramientas de desarrollo no hay grupo aparte: `context` da las mismas operaciones, las de
  // fabrica aunque la pagina haya cambiado las de `console`.
  const tasks = new WS();
  const extra = {
    context(name) {
      const o = {};
      for (let i = 0; i < own.length; i++) data(o, own[i], methods[i], true);
      return o;
    },
    createTask(name = undefined) {
      if (typeof name !== 'string' || name === '') throw new E('First argument must be a non-empty string.');
      const task = {
        run(f) {
          if (!apply(wsHas, tasks, [this])) throw new TE('Illegal invocation');
          if (typeof f !== 'function') throw new E('First argument must be a function.');
          return f();
        },
      };
      apply(wsAdd, tasks, [task]);
      return task;
    },
  };
  data(c, 'context', extra.context, true);
  data(c, 'createTask', extra.createTask, true);
  delete p[Symbol.toStringTag];
  dp(c, Symbol.toStringTag, { __proto__: null, value: 'console', configurable: true });

  // Lo que solo hay en contexto seguro.
  if (!secure) {
    if (g.Crypto) delete g.Crypto.prototype.randomUUID;
    if (g.PointerEvent) delete g.PointerEvent.prototype.getCoalescedEvents;
  }
  if (!window) return;

  // Se recorren como un array, con su mismo iterador.
  for (const n of ['HTMLFormElement', 'HTMLSelectElement', 'HTMLAllCollection', 'CSSKeyframesRule', 'SourceBufferList', 'TouchList']) {
    const C = g[n];
    if (C) data(C.prototype, Symbol.iterator, values, false);
  }
  // Lo que un manejador escrito en un atributo (que mira antes en el elemento, su formulario y el
  // documento) no toma de ellos: asi `onclick="remove()"` llama a la funcion global `remove`.
  const unscopables = [
    ['Element', ['after', 'append', 'before', 'prepend', 'remove', 'replaceChildren', 'replaceWith', 'slot']],
    ['CharacterData', ['after', 'before', 'remove', 'replaceWith']],
    ['DocumentType', ['after', 'before', 'remove', 'replaceWith']],
    ['Document', ['append', 'fullscreen', 'prepend', 'replaceChildren']],
    ['DocumentFragment', ['append', 'prepend', 'replaceChildren']],
  ];
  for (let i = 0; i < unscopables.length; i++) {
    const names = unscopables[i][1], o = create(null);
    for (let j = 0; j < names.length; j++) o[names[j]] = true;
    dp(g[unscopables[i][0]].prototype, Symbol.unscopables, { __proto__: null, value: o, configurable: true });
  }
  for (const n of ['captureEvents', 'releaseEvents', 'webkitRequestAnimationFrame', 'webkitCancelAnimationFrame']) {
    const d = gopd(g, n);
    if (d) data(g, n, d.value, true);
  }
})
