// Tabla «tipo por camino» del clonado estructurado. La ejecutan `clone_table.rs` y, para saber
// que hace Chrome, cualquier pagina servida por HTTP que cargue este archivo y llame a
// `cloneTable()`. Cada casilla es `ok`, el nombre de lo que se lanzo, `sin interfaz` o lo que no
// cuadra en el resultado.

// Cada tipo: `make(W)` crea el valor en la ventana `W` y `same(r, R)` dice que no cuadra en `r`,
// que ha de ser de la ventana (o worker) `R`; nada si todo cuadra.
const TYPES = (function () {
  const of = (r, R, name) => {
    if (typeof R[name] !== 'function') return 'sin ' + name;
    if (r === null || typeof r !== 'object') return 'es ' + String(r);
    if (Object.getPrototypeOf(r) !== R[name].prototype) return 'no es ' + name + ' del destino: ' + Object.prototype.toString.call(r);
  };
  const eq = (got, want, what) => { if (JSON.stringify(got) !== JSON.stringify(want)) return what + '=' + JSON.stringify(got); };
  const first = (...a) => a.find(x => x !== undefined);
  const blob = {
    make: W => new W.Blob(['ho', 'la'], { type: 'text/plain' }),
    same: async (r, R) => first(of(r, R, 'Blob'), eq([r.type, r.size], ['text/plain', 4], 'blob'), eq(await r.text(), 'hola', 'texto')),
  };
  const file = {
    make: W => new W.File(['abc'], 'a.txt', { type: 'text/x', lastModified: 5 }),
    same: async (r, R) => first(of(r, R, 'File'), eq([r.name, r.type, r.lastModified, r.size], ['a.txt', 'text/x', 5, 3], 'file'), eq(await r.text(), 'abc', 'texto')),
  };
  const rect = name => ({
    make: W => new W[name](1, 2, 3, 4),
    same: async (r, R) => first(of(r, R, name), eq([r.x, r.y, r.width, r.height], [1, 2, 3, 4], name)),
  });
  const point = name => ({
    make: W => new W[name](1, 2, 3, 4),
    same: async (r, R) => first(of(r, R, name), eq([r.x, r.y, r.z, r.w], [1, 2, 3, 4], name)),
  });
  const matrix = name => ({
    make: W => new W[name]([1, 2, 3, 4, 5, 6]),
    same: async (r, R) => first(of(r, R, name), eq([r.a, r.b, r.c, r.d, r.e, r.f, r.is2D], [1, 2, 3, 4, 5, 6, true], name)),
  });
  const matrix3d = {
    make: W => new W.DOMMatrix([1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16]),
    same: async (r, R) => first(of(r, R, 'DOMMatrix'), eq([r.m11, r.m23, r.m34, r.m44, r.is2D], [1, 7, 12, 16, false], 'matrix3d')),
  };
  const error = name => ({
    make: W => new W[name]('m'),
    same: async (r, R) => first(of(r, R, name), eq([r.name, r.message, typeof r.stack], [name, 'm', 'string'], name)),
  });
  return {
    Blob: blob,
    File: file,
    FileList: {
      make: W => { const i = W.document.createElement('input'); i.type = 'file'; if (!i.files) throw new TypeError('sin interfaz'); return i.files; },
      same: async (r, R) => first(of(r, R, 'FileList'), eq(r.length, 0, 'length')),
    },
    ImageData: {
      make: W => new W.ImageData(new W.Uint8ClampedArray([1, 2, 3, 255]), 1, 1),
      same: async (r, R) => first(of(r, R, 'ImageData'), eq([r.width, r.height, Array.from(r.data)], [1, 1, [1, 2, 3, 255]], 'pixeles')),
    },
    ImageBitmap: {
      make: W => W.createImageBitmap(new W.ImageData(2, 3)),
      same: async (r, R) => first(of(r, R, 'ImageBitmap'), eq([r.width, r.height], [2, 3], 'medidas')),
    },
    DOMRect: rect('DOMRect'),
    DOMRectReadOnly: rect('DOMRectReadOnly'),
    DOMPoint: point('DOMPoint'),
    DOMPointReadOnly: point('DOMPointReadOnly'),
    DOMQuad: {
      make: W => new W.DOMQuad({ x: 1 }, { x: 2 }, { y: 3 }, { w: 4 }),
      same: async (r, R) => first(of(r, R, 'DOMQuad'), eq([r.p1.x, r.p2.x, r.p3.y, r.p4.w], [1, 2, 3, 4], 'puntos')),
    },
    DOMMatrix: matrix('DOMMatrix'),
    DOMMatrixReadOnly: matrix('DOMMatrixReadOnly'),
    DOMMatrix3D: matrix3d,
    CryptoKey: {
      make: W => W.crypto.subtle.generateKey({ name: 'AES-GCM', length: 128 }, false, ['encrypt']),
      same: async (r, R) => {
        const bad = first(of(r, R, 'CryptoKey'), eq([r.type, r.extractable, r.algorithm.name, Array.from(r.usages)], ['secret', false, 'AES-GCM', ['encrypt']], 'clave'));
        if (bad) return bad;
        try { await R.crypto.subtle.exportKey('raw', r); return 'se exporta'; } catch (e) { if (e.name !== 'InvalidAccessError') return 'exportKey ' + e.name; }
      },
    },
    DOMException: {
      make: W => new W.DOMException('m', 'AbortError'),
      same: async (r, R) => first(of(r, R, 'DOMException'), eq([r.name, r.message, r.code], ['AbortError', 'm', 20], 'excepcion')),
    },
    Error: error('Error'),
    TypeError: error('TypeError'),
    ErrorCause: {
      make: W => new W.Error('m', { cause: new W.RangeError('c') }),
      same: async (r, R) => first(of(r, R, 'Error'), of(r.cause, R, 'RangeError'), eq(r.cause.message, 'c', 'cause')),
    },
    AggregateError: {
      make: W => new W.AggregateError([1], 'm'),
      same: async (r, R) => first(of(r, R, 'Error'), eq([r.name, r.message, 'errors' in r], ['Error', 'm', false], 'agregado')),
    },
    Nested: {
      make: W => { const b = new W.Blob(['x']); return new W.Array(b, new W.Map([['p', new W.DOMPoint(5)]]), b); },
      same: async (r, R) => first(of(r, R, 'Array'), of(r[0], R, 'Blob'), of(r[1], R, 'Map'), of(r[1].get('p'), R, 'DOMPoint'), eq([r[1].get('p').x, r[0] === r[2]], [5, true], 'anidado')),
    },
    // Lo que no se clona.
    Function: { make: W => new W.Function(''), same: async () => 'clonado' },
    Node: { make: W => W.document.createElement('p'), same: async () => 'clonado' },
    Window: { make: W => W, same: async () => 'clonado' },
    Headers: { make: W => new W.Headers(), same: async () => 'clonado' },
    MessagePort: { make: W => new W.MessageChannel().port1, same: async () => 'clonado' },
    WeakMap: { make: W => new W.WeakMap(), same: async () => 'clonado' },
    HeadersInside: { make: W => { const o = new W.Object(); o.h = new W.Headers(); return o; }, same: async () => 'clonado' },
    NodeInside: { make: W => new W.Array(W.document.body), same: async () => 'clonado' },
  };
})();

// El worker que devuelve lo que recibe, despues de mirarlo. Su script es este archivo seguido de
// una llamada a `cloneWorker()`.
function cloneWorker() {
  onmessage = async e => {
    const [name, v] = e.data;
    let bad;
    try { bad = await TYPES[name].same(v, self); } catch (x) { bad = x.name + ' ' + x.message; }
    try { postMessage([bad, v]); } catch (x) { postMessage(['vuelta ' + x.name, null]); }
  };
}

async function cloneTable(workerUrl) {
  const frame = document.createElement('iframe');
  document.body.appendChild(frame);
  const F = frame.contentWindow;

  // El mensaje `v` por `send`; detras va una marca, para no esperar un mensaje que se perdio.
  const receive = (on, send) => new Promise((ok, no) => {
    let got;
    let seen = false;
    on.onmessage = e => {
      if (e.data === 'fin de la casilla') { on.onmessage = on.onmessageerror = null; if (seen) ok(got); else no(new Error('perdido')); }
      else { seen = true; got = e.data; }
    };
    on.onmessageerror = () => no(new Error('messageerror'));
    try { send(); } catch (e) { on.onmessage = on.onmessageerror = null; no(e); }
  });

  const request = r => new Promise((ok, no) => { r.onsuccess = () => ok(r.result); r.onerror = () => no(r.error); });
  const open = indexedDB.open('tabla', 1);
  open.onupgradeneeded = () => open.result.createObjectStore('s');
  const db = await request(open);
  const stored = async v => {
    const t = db.transaction('s', 'readwrite');
    await request(t.objectStore('s').put(v, 'k'));
    return request(db.transaction('s').objectStore('s').get('k'));
  };

  const a = new BroadcastChannel('tabla'), b = new BroadcastChannel('tabla');
  const worker = new Worker(workerUrl);
  let reply = null;
  worker.onmessage = e => reply(e.data);

  // Nombre, ventana que crea el valor, ventana de la que ha de salir el clon, y el camino.
  const PATHS = [
    ['clone', self, self, v => structuredClone(v)],
    ['window', self, self, v => receive(self, () => { postMessage(v, '*'); postMessage('fin de la casilla', '*'); })],
    ['channel', self, self, v => { const c = new MessageChannel(); return receive(c.port2, () => { c.port1.postMessage(v); c.port1.postMessage('fin de la casilla'); }); }],
    ['broadcast', self, self, v => receive(b, () => { a.postMessage(v); a.postMessage('fin de la casilla'); })],
    ['history', self, self, v => { history.replaceState(v, ''); return history.state; }],
    ['idb', self, self, stored],
    ['clone_in_frame', self, F, v => F.structuredClone(v)],
    ['clone_of_frame', F, self, v => structuredClone(v)],
    ['to_frame', self, F, v => receive(F, () => { F.postMessage(v, '*'); F.postMessage('fin de la casilla', '*'); })],
    ['of_frame', F, self, v => receive(self, () => { postMessage(v, '*'); postMessage('fin de la casilla', '*'); })],
    // Un puerto de esta ventana transferido al marco con el valor: la respuesta vuelve por el.
    ['frame_port', self, F, v => {
      const c = new MessageChannel();
      return receive(F, () => { F.postMessage(v, '*', [c.port2]); F.postMessage('fin de la casilla', '*'); });
    }],
    ['channel_of_frame', F, self, v => { const c = new MessageChannel(); return receive(c.port2, () => { c.port1.postMessage(v); c.port1.postMessage('fin de la casilla'); }); }],
    ['history_of_frame', F, self, v => { history.replaceState(v, ''); return history.state; }],
    ['idb_of_frame', F, self, stored],
    ['worker', self, self, null],
  ];

  const out = [];
  for (const name of Object.keys(TYPES)) {
    const type = TYPES[name];
    for (const [path, from, to, go] of PATHS) {
      let result;
      try {
        let v;
        try { v = await type.make(from); } catch (e) { result = 'sin interfaz'; }
        if (result === undefined) {
          let r;
          if (go) r = await go(v);
          else {
            const answer = new Promise(ok => { reply = ok; });
            worker.postMessage([name, v]);
            const [bad, back] = await answer;
            if (bad !== undefined) throw new Error('en el worker: ' + bad);
            r = back;
          }
          result = await type.same(r, to);
          if (result === undefined) result = 'ok';
        }
      } catch (e) {
        result = e.name === 'Error' ? e.message : e.name;
      }
      out.push(name + ' ' + path + ': ' + result);
    }
  }
  return out;
}
