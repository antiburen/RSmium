// Streams Standard: ReadableStream (tambien de bytes, con lectores BYOB), WritableStream,
// TransformStream, las estrategias de colas y los flujos de texto y de compresion. Las funciones
// llevan los nombres de los algoritmos de la norma. `native` son las pocas cosas que solo puede
// hacer el anfitrion.
((native, I) => {
  'use strict';
  // Las primitivas son las que habia antes de la pagina (`intrinsics.rs`): este modulo se carga despues.
  const { Promise, TypeError, RangeError, Symbol, Uint8Array, ArrayBuffer, DataView, ctors } = I;
  // `WeakMap` y `WeakSet` con los metodos de entonces como propios: la pagina no ve las marcas.
  const brand = (C, methods) => {
    class B extends C {}
    for (const k in methods) I.defineProperty(B.prototype, k, { __proto__: null, value: methods[k] });
    return B;
  };
  const WeakMap = brand(I.WeakMap, { __proto__: null, get: I.wmGet, set: I.wmSet, has: I.wmHas });
  const WeakSet = brand(I.WeakSet, { __proto__: null, add: I.wsAdd, has: I.wsHas });
  const Object = { __proto__: null, create: I.create, defineProperty: I.defineProperty, getOwnPropertyDescriptor: I.getOwnPropertyDescriptor, getPrototypeOf: I.getPrototypeOf, setPrototypeOf: I.setPrototypeOf };
  const Math = { __proto__: null, min: I.min, max: I.max, trunc: I.trunc };
  const Number = { __proto__: null, isNaN: I.isNaN, isFinite: I.isFinite, MAX_SAFE_INTEGER: I.maxSafe };
  Object.setPrototypeOf(ctors, null);
  const g = globalThis, P = Promise, apply = I.apply, TE = TypeError, RE = RangeError;
  const then = I.then, define = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor, proto = Object.getPrototypeOf;
  const create = Object.create, ownKeys = I.ownKeys, symAsync = Symbol.asyncIterator;
  const U8 = Uint8Array, AB = ArrayBuffer, DV = DataView;
  const { reflectDefine, charCodeAt, slice, textDecode, textEncode, decoderEncoding, decoderFatal, decoderIgnoreBom, register } = I;
  const { MessageChannel: Channel, port1, port2, portPost, portClose, setOnMessage, eventData } = I;
  const { Response: Resp, resText, resArrayBuffer, resJson, resBlob, resBytes, resFormData } = I;

  // Listas internas sin prototipo: ni un setter ni un iterador que ponga la pagina en
  // `Array.prototype` o en `Object.prototype` ve lo que se guarda en ellas.
  const list = () => Object.setPrototypeOf([], null);
  const { taTag, taBuffer, taOffset, taBytes, taSet, dvBuffer, dvOffset, dvBytes, abBytes } = I;
  const { AbortController: AbortCtl, abortCtl, ctlSignal, sigAborted, sigReason, listen, unlisten } = I;
  const { TextDecoder: Decoder, TextEncoder: Encoder, FinalizationRegistry: Finalization } = I;

  // ---- Promesas ----
  const noop = () => {};
  const NONE = { __proto__: null, value: undefined, configurable: true };
  const THEN = { __proto__: null, value: then, configurable: true };
  // `then` sin preguntar a la pagina: con un `constructor` propio mientras dura la llamada no se
  // consultan `Promise.prototype` ni `Symbol.species` (las promesas visibles quedan como estaban).
  const upon = (p, ok, bad) => {
    if (gopd(p, 'constructor') !== undefined || !reflectDefine(p, 'constructor', NONE)) return apply(then, p, [ok, bad]);
    const out = apply(then, p, [ok, bad]);
    delete p.constructor;
    return out;
  };
  // Para una promesa que la pagina no ve y con la que se cumple otra: tampoco se le pide su `then`.
  const sealed = p => { define(p, 'constructor', NONE); define(p, 'then', THEN); return p; };
  const resolved = v => new P(r => r(v));
  const rejected = e => new P((_, r) => r(e));
  const handled = p => { upon(p, undefined, noop); return p; };
  const call = (f, self, args) => new P(r => r(apply(f, self, args)));
  const deferred = () => {
    let res, rej;
    const d = { promise: null, pending: true, resolve: v => { d.pending = false; res(v); }, reject: e => { d.pending = false; rej(e); } };
    d.promise = new P((a, b) => { res = a; rej = b; });
    return d;
  };
  const done = v => ({ promise: resolved(v), pending: false, resolve: noop, reject: noop });
  const failed = e => ({ promise: handled(rejected(e)), pending: false, resolve: noop, reject: noop });
  const microtask = f => { upon(resolved(undefined), f); };

  // ---- Conversiones de WebIDL ----
  const isObject = o => o !== null && (typeof o === 'object' || typeof o === 'function');
  const dict = (o, what) => {
    // Sin prototipo: un miembro que no se da no se lee de `Object.prototype`.
    if (o === undefined || o === null) return { __proto__: null };
    if (!isObject(o)) throw new TE(`${what} is not an object`);
    return o;
  };
  const callback = (o, k) => {
    const f = o[k];
    if (f !== undefined && typeof f !== 'function') throw new TE(`The '${k}' property is not a function`);
    return f;
  };
  const enforce = v => {
    const n = +v;
    if (!Number.isFinite(n)) throw new TE('Value is not a finite number');
    const i = Math.trunc(n);
    if (i < 0 || i > Number.MAX_SAFE_INTEGER) throw new TE('Value is outside the range of unsigned long long');
    return i;
  };
  const strategy = o => {
    const s = dict(o, 'The strategy');
    const hwm = s.highWaterMark;
    const mark = hwm === undefined ? undefined : +hwm;
    return { mark, size: callback(s, 'size') };
  };
  const highWaterMark = (s, fallback) => {
    if (s.mark === undefined) return fallback;
    if (Number.isNaN(s.mark) || s.mark < 0) throw new RE('A queuing strategy\'s highWaterMark property must be a nonnegative, non-NaN number');
    return s.mark;
  };
  const sizeOf = s => (s.size === undefined ? () => 1 : chunk => apply(s.size, undefined, [chunk]));

  // ---- Vistas y buferes ----
  const viewOf = v => {
    if (!isObject(v)) return null;
    let name;
    try { name = apply(taTag, v, []); } catch { name = undefined; }
    if (name !== undefined) return { name, Ctor: ctors[name], buffer: apply(taBuffer, v, []), offset: apply(taOffset, v, []), length: apply(taBytes, v, []), size: ctors[name].BYTES_PER_ELEMENT };
    let buffer;
    try { buffer = apply(dvBuffer, v, []); } catch { return null; }
    const detached = native.isDetached(buffer);
    return { name: 'DataView', Ctor: DV, buffer, offset: detached ? 0 : apply(dvOffset, v, []), length: detached ? 0 : apply(dvBytes, v, []), size: 1 };
  };
  const bufferLength = b => apply(abBytes, b, []);
  // TransferArrayBuffer: los bytes pasan a un bufer nuevo y el viejo queda separado.
  const transfer = b => native.transfer(b);
  const clone = (buffer, offset, length) => {
    const out = new AB(length);
    apply(taSet, new U8(out), [new U8(buffer, offset, length)]);
    return out;
  };

  // ---- Colas ----
  class Queue {
    constructor() { this.items = list(); this.head = 0; this.total = 0; }
    get length() { return this.items.length - this.head; }
    push(value) { this.items[this.items.length] = value; }
    peek() { return this.items[this.head]; }
    shift() {
      const v = this.items[this.head];
      this.items[this.head] = undefined;
      this.head++;
      if (this.head === this.items.length) { this.items.length = 0; this.head = 0; }
      else if (this.head > 64 && this.head * 2 > this.items.length) {
        const n = this.items.length - this.head;
        for (let i = 0; i < n; i++) this.items[i] = this.items[this.head + i];
        this.items.length = n;
        this.head = 0;
      }
      return v;
    }
    reset() { this.items.length = 0; this.head = 0; this.total = 0; }
  }
  Object.setPrototypeOf(Queue.prototype, null);
  const enqueueWithSize = (queue, value, size) => {
    if (typeof size !== 'number' || !(size >= 0) || size === Infinity) throw new RE('The return value of a queuing strategy\'s size function must be a finite, non-NaN, non-negative number');
    queue.push({ value, size });
    queue.total += size;
  };
  const dequeueValue = queue => {
    const pair = queue.shift();
    queue.total = Math.max(0, queue.total - pair.size);
    return pair.value;
  };

  // ---- Marcas ----
  const RS = new WeakMap(), DR = new WeakMap(), BR = new WeakMap(), DC = new WeakMap(), BC = new WeakMap(), RQ = new WeakMap();
  const WS = new WeakMap(), WW = new WeakMap(), WC = new WeakMap(), TS = new WeakMap(), TC = new WeakMap(), IT = new WeakMap();
  const slots = (map, o) => {
    const s = map.get(o);
    if (s === undefined) throw new TE('Illegal invocation');
    return s;
  };

  // ======== ReadableStream ========
  const newStream = () => ({ obj: null, state: 'readable', reader: undefined, error: undefined, disturbed: false, controller: null });
  const isLocked = s => s.reader !== undefined;
  const hasDefaultReader = s => s.reader !== undefined && s.reader.byob === false;
  const hasByobReader = s => s.reader !== undefined && s.reader.byob === true;
  const readRequests = s => (hasDefaultReader(s) ? s.reader.requests.length : 0);
  const intoRequests = s => (hasByobReader(s) ? s.reader.requests.length : 0);

  const readerInit = (r, s) => {
    r.stream = s;
    s.reader = r;
    r.closed = s.state === 'readable' ? deferred() : s.state === 'closed' ? done(undefined) : failed(s.error);
  };
  const acquireDefault = (s, obj = create(ReadableStreamDefaultReader.prototype), what = 'Failed to execute \'getReader\' on \'ReadableStream\': ') => {
    if (isLocked(s)) throw new TE(`${what}ReadableStreamDefaultReader constructor can only accept readable streams that are not yet locked to a reader`);
    const r = { obj, byob: false, stream: undefined, closed: null, requests: new Queue() };
    readerInit(r, s);
    DR.set(obj, r);
    return r;
  };
  const acquireByob = (s, obj = create(ReadableStreamBYOBReader.prototype), what = 'Failed to execute \'getReader\' on \'ReadableStream\': ') => {
    if (isLocked(s)) throw new TE(`${what}ReadableStreamBYOBReader constructor can only accept readable streams that are not yet locked to a reader`);
    if (!s.controller.bytes) throw new TE(`${what}Cannot use a BYOB reader with a non-byte stream`);
    const r = { obj, byob: true, stream: undefined, closed: null, requests: new Queue() };
    readerInit(r, s);
    BR.set(obj, r);
    return r;
  };
  const errorRequests = (r, e) => {
    const q = r.requests;
    r.requests = new Queue();
    while (q.length > 0) q.shift().error(e);
  };
  const releaseReader = r => {
    const s = r.stream;
    const e = new TE('This readable stream reader has been released and cannot be used to monitor the stream\'s closedness');
    if (s.state === 'readable') r.closed.reject(e);
    else r.closed = failed(e);
    handled(r.closed.promise);
    s.controller.releaseSteps();
    s.reader = undefined;
    r.stream = undefined;
    errorRequests(r, new TE('Releasing the reader cancels the pending read'));
  };
  const closeStream = s => {
    s.state = 'closed';
    const r = s.reader;
    if (r === undefined) return;
    r.closed.resolve(undefined);
    if (!r.byob) {
      const q = r.requests;
      r.requests = new Queue();
      while (q.length > 0) q.shift().close();
    }
  };
  const errorStream = (s, e) => {
    s.state = 'errored';
    s.error = e;
    const r = s.reader;
    if (r === undefined) return;
    r.closed.reject(e);
    handled(r.closed.promise);
    errorRequests(r, e);
  };
  const cancelStream = (s, reason) => {
    s.disturbed = true;
    if (s.state === 'closed') return resolved(undefined);
    if (s.state === 'errored') return rejected(s.error);
    closeStream(s);
    const r = s.reader;
    if (r !== undefined && r.byob) {
      const q = r.requests;
      r.requests = new Queue();
      while (q.length > 0) q.shift().close(undefined);
    }
    return upon(s.controller.cancelSteps(reason), noop);
  };
  const readerRead = (r, request) => {
    const s = r.stream;
    s.disturbed = true;
    if (s.state === 'closed') request.close();
    else if (s.state === 'errored') request.error(s.error);
    else s.controller.pullSteps(request);
  };
  const fulfillRead = (s, chunk, isDone) => {
    const request = s.reader.requests.shift();
    if (isDone) request.close();
    else request.chunk(chunk);
  };
  const fulfillInto = (s, chunk, isDone) => {
    const request = s.reader.requests.shift();
    if (isDone) request.close(chunk);
    else request.chunk(chunk);
  };

  // ---- Controlador corriente ----
  const callPull = c => {
    if (!c.shouldPull()) return;
    if (c.pulling) { c.pullAgain = true; return; }
    c.pulling = true;
    upon(c.pull(), () => {
      c.pulling = false;
      if (c.pullAgain) { c.pullAgain = false; callPull(c); }
    }, e => c.fail(e));
  };
  class DefaultController {
    constructor(s, obj) {
      this.bytes = false;
      this.s = s;
      this.obj = obj;
      this.queue = new Queue();
      this.started = false;
      this.closeRequested = false;
      this.pullAgain = false;
      this.pulling = false;
      this.hwm = 1;
      this.size = null;
      this.pull = null;
      this.cancel = null;
    }
    canCloseOrEnqueue() { return !this.closeRequested && this.s.state === 'readable'; }
    desiredSize() { return this.s.state === 'errored' ? null : this.s.state === 'closed' ? 0 : this.hwm - this.queue.total; }
    shouldPull() {
      if (!this.canCloseOrEnqueue() || !this.started) return false;
      return (isLocked(this.s) && readRequests(this.s) > 0) || this.desiredSize() > 0;
    }
    clear() { this.pull = null; this.cancel = null; this.size = null; }
    close() {
      if (!this.canCloseOrEnqueue()) return;
      this.closeRequested = true;
      if (this.queue.length === 0) { this.clear(); closeStream(this.s); }
    }
    enqueue(chunk) {
      if (!this.canCloseOrEnqueue()) return;
      if (isLocked(this.s) && readRequests(this.s) > 0) fulfillRead(this.s, chunk, false);
      else {
        try {
          enqueueWithSize(this.queue, chunk, this.size(chunk));
        } catch (e) {
          this.fail(e);
          throw e;
        }
      }
      callPull(this);
    }
    fail(e) {
      if (this.s.state !== 'readable') return;
      this.queue.reset();
      this.clear();
      errorStream(this.s, e);
    }
    pullSteps(request) {
      if (this.queue.length > 0) {
        const chunk = dequeueValue(this.queue);
        if (this.closeRequested && this.queue.length === 0) { this.clear(); closeStream(this.s); }
        else callPull(this);
        request.chunk(chunk);
      } else {
        this.s.reader.requests.push(request);
        callPull(this);
      }
    }
    cancelSteps(reason) {
      this.queue.reset();
      const result = this.cancel(reason);
      this.clear();
      return result;
    }
    releaseSteps() {}
  }
  Object.setPrototypeOf(DefaultController.prototype, null);
  const startController = (c, start) => {
    c.s.controller = c;
    const result = start();
    upon(resolved(result), () => { c.started = true; callPull(c); }, e => c.fail(e));
  };
  const setUpDefault = (s, start, pull, cancel, hwm, size) => {
    const obj = create(ReadableStreamDefaultController.prototype);
    const c = new DefaultController(s, obj);
    DC.set(obj, c);
    c.pull = pull;
    c.cancel = cancel;
    c.hwm = hwm;
    c.size = size;
    startController(c, start === null ? noop : () => start(obj));
  };
  // CreateReadableStream, para los flujos que crea la propia norma.
  const createReadable = (start, pull, cancel, hwm = 1, size = () => 1) => {
    const obj = create(ReadableStream.prototype);
    const s = newStream();
    s.obj = obj;
    RS.set(obj, s);
    setUpDefault(s, start, pull, cancel, hwm, size);
    return s;
  };

  // ---- Controlador de bytes ----
  class ByteController {
    constructor(s, obj) {
      this.bytes = true;
      this.s = s;
      this.obj = obj;
      this.queue = new Queue();
      this.started = false;
      this.closeRequested = false;
      this.pullAgain = false;
      this.pulling = false;
      this.hwm = 0;
      this.pull = null;
      this.cancel = null;
      this.auto = undefined;
      this.byobRequest = null;
      this.pending = list();
      // En un flujo del anfitrion cuya descarga sigue: ver `hostPaced`.
      this.meter = null;
    }
    // Lo que ya ha salido de la cola hacia quien lee.
    report() { const m = this.meter; if (m !== null) m.taken(m.id, m.fed - this.queue.total); }
    desiredSize() { return this.s.state === 'errored' ? null : this.s.state === 'closed' ? 0 : this.hwm - this.queue.total; }
    shouldPull() {
      if (this.s.state !== 'readable' || this.closeRequested || !this.started) return false;
      if (readRequests(this.s) > 0 || intoRequests(this.s) > 0) return true;
      return this.desiredSize() > 0;
    }
    clear() { this.pull = null; this.cancel = null; }
    fail(e) {
      if (this.s.state !== 'readable') return;
      this.clearPending();
      this.queue.reset();
      this.clear();
      errorStream(this.s, e);
    }
    invalidate() {
      if (this.byobRequest === null) return;
      const q = RQ.get(this.byobRequest);
      q.controller = undefined;
      q.view = null;
      this.byobRequest = null;
    }
    clearPending() { this.invalidate(); this.pending = list(); }
    request() {
      if (this.byobRequest === null && this.pending.length > 0) {
        const d = this.pending[0];
        const obj = create(ReadableStreamBYOBRequest.prototype);
        RQ.set(obj, { controller: this, view: new U8(d.buffer, d.offset + d.filled, d.length - d.filled) });
        this.byobRequest = obj;
      }
      return this.byobRequest;
    }
    shiftPending() { const d = this.pending[0]; for (let i = 1; i < this.pending.length; i++) this.pending[i - 1] = this.pending[i]; this.pending.length--; return d; }
    push(buffer, offset, length) { this.queue.push({ buffer, offset, length }); this.queue.total += length; }
    pushCloned(buffer, offset, length) {
      let copy;
      try { copy = clone(buffer, offset, length); } catch (e) { this.fail(e); throw e; }
      this.push(copy, 0, length);
    }
    pushDetached(d) {
      if (d.filled > 0) this.pushCloned(d.buffer, d.offset, d.filled);
      this.shiftPending();
    }
    fillFromQueue(d) {
      const queue = this.queue;
      const most = Math.min(queue.total, d.length - d.filled), maxFilled = d.filled + most;
      let remaining = most, ready = false;
      const aligned = maxFilled - (maxFilled % d.size);
      if (aligned >= d.minimum) { remaining = aligned - d.filled; ready = true; }
      while (remaining > 0) {
        const head = queue.peek();
        const n = Math.min(remaining, head.length);
        apply(taSet, new U8(d.buffer, d.offset + d.filled, n), [new U8(head.buffer, head.offset, n)]);
        if (head.length === n) queue.shift();
        else { head.offset += n; head.length -= n; }
        queue.total -= n;
        d.filled += n;
        remaining -= n;
      }
      this.report();
      return ready;
    }
    fillFromPending() {
      const filled = list();
      while (this.pending.length > 0 && this.queue.total > 0) {
        const d = this.pending[0];
        if (this.fillFromQueue(d)) { this.shiftPending(); filled[filled.length] = d; }
        else break;
      }
      return filled;
    }
    drain() {
      if (this.queue.total === 0 && this.closeRequested) { this.clear(); closeStream(this.s); }
      else callPull(this);
    }
    readFromQueue(request) {
      const e = this.queue.shift();
      this.queue.total -= e.length;
      this.report();
      this.drain();
      request.chunk(new U8(e.buffer, e.offset, e.length));
    }
    serveReaders() {
      const r = this.s.reader;
      while (r.requests.length > 0) {
        if (this.queue.total === 0) return;
        this.readFromQueue(r.requests.shift());
      }
    }
    pullInto(view, minimum, request) {
      const size = view.size;
      let buffer;
      try { buffer = transfer(view.buffer); } catch (e) { request.error(e); return; }
      const d = { buffer, bufferLength: bufferLength(buffer), offset: view.offset, length: view.length, filled: 0, minimum: minimum * size, size, Ctor: view.Ctor, reader: 'byob' };
      if (this.pending.length > 0) {
        this.pending[this.pending.length] = d;
        this.s.reader.requests.push(request);
        return;
      }
      if (this.s.state === 'closed') { request.close(new d.Ctor(d.buffer, d.offset, 0)); return; }
      if (this.queue.total > 0) {
        if (this.fillFromQueue(d)) {
          const out = convert(d);
          this.drain();
          request.chunk(out);
          return;
        }
        if (this.closeRequested) {
          const e = new TE('Cannot close a readable byte stream with a partially filled view');
          this.fail(e);
          request.error(e);
          return;
        }
      }
      this.pending[this.pending.length] = d;
      this.s.reader.requests.push(request);
      callPull(this);
    }
    close() {
      if (this.closeRequested || this.s.state !== 'readable') return;
      if (this.queue.total > 0) { this.closeRequested = true; return; }
      if (this.pending.length > 0) {
        const d = this.pending[0];
        if (d.filled % d.size !== 0) {
          const e = new TE('Cannot close a readable byte stream with a partially filled view');
          this.fail(e);
          throw e;
        }
      }
      this.clear();
      closeStream(this.s);
    }
    enqueue(chunk) {
      const s = this.s;
      if (this.closeRequested || s.state !== 'readable') return;
      const { buffer, offset, length } = chunk;
      if (native.isDetached(buffer)) throw new TE('Cannot enqueue a chunk with a detached buffer');
      const moved = transfer(buffer);
      if (this.pending.length > 0) {
        const d = this.pending[0];
        if (native.isDetached(d.buffer)) throw new TE('The BYOB request\'s buffer has been detached');
        this.invalidate();
        d.buffer = transfer(d.buffer);
        if (d.reader === 'none') this.pushDetached(d);
      }
      if (hasDefaultReader(s)) {
        this.serveReaders();
        if (readRequests(s) === 0) this.push(moved, offset, length);
        else {
          if (this.pending.length > 0) this.shiftPending();
          fulfillRead(s, new U8(moved, offset, length), false);
        }
      } else if (hasByobReader(s)) {
        this.push(moved, offset, length);
        const filled = this.fillFromPending();
        for (let i = 0; i < filled.length; i++) commit(s, filled[i]);
      } else this.push(moved, offset, length);
      callPull(this);
    }
    respond(written) {
      const d = this.pending[0];
      if (this.s.state === 'closed') {
        if (written !== 0) throw new TE('bytesWritten must be 0 when calling respond() on a closed stream');
      } else {
        if (written === 0) throw new TE('bytesWritten must be greater than 0 when calling respond() on a readable stream');
        if (d.filled + written > d.length) throw new RE('bytesWritten out of range');
      }
      d.buffer = transfer(d.buffer);
      this.respondWith(written);
    }
    respondWithNewView(view) {
      const d = this.pending[0];
      if (this.s.state === 'closed') {
        if (view.length !== 0) throw new TE('The view\'s length must be 0 when calling respondWithNewView() on a closed stream');
      } else if (view.length === 0) throw new TE('The view\'s length must be greater than 0 when calling respondWithNewView() on a readable stream');
      if (d.offset + d.filled !== view.offset) throw new RE('The region specified by view does not match byobRequest');
      if (d.bufferLength !== bufferLength(view.buffer)) throw new RE('The buffer of view has different capacity than byobRequest');
      if (d.filled + view.length > d.length) throw new RE('The region specified by view is larger than byobRequest');
      const n = view.length;
      d.buffer = transfer(view.buffer);
      this.respondWith(n);
    }
    respondWith(written) {
      const d = this.pending[0];
      this.invalidate();
      const s = this.s;
      if (s.state === 'closed') {
        if (d.reader === 'none') this.shiftPending();
        if (hasByobReader(s)) {
          const filled = list();
          while (filled.length < intoRequests(s)) filled[filled.length] = this.shiftPending();
          for (let i = 0; i < filled.length; i++) commit(s, filled[i]);
        }
      } else {
        d.filled += written;
        if (d.reader === 'none') {
          this.pushDetached(d);
          const filled = this.fillFromPending();
          for (let i = 0; i < filled.length; i++) commit(s, filled[i]);
        } else if (d.filled >= d.minimum) {
          this.shiftPending();
          const rest = d.filled % d.size;
          if (rest > 0) this.pushCloned(d.buffer, d.offset + d.filled - rest, rest);
          d.filled -= rest;
          const filled = this.fillFromPending();
          commit(s, d);
          for (let i = 0; i < filled.length; i++) commit(s, filled[i]);
        }
      }
      callPull(this);
    }
    pullSteps(request) {
      if (this.queue.total > 0) { this.readFromQueue(request); return; }
      if (this.auto !== undefined) {
        let buffer;
        try { buffer = new AB(this.auto); } catch (e) { request.error(e); return; }
        this.pending[this.pending.length] = { buffer, bufferLength: this.auto, offset: 0, length: this.auto, filled: 0, minimum: 1, size: 1, Ctor: U8, reader: 'default' };
      }
      this.s.reader.requests.push(request);
      callPull(this);
    }
    cancelSteps(reason) {
      this.clearPending();
      this.queue.reset();
      const result = this.cancel(reason);
      this.clear();
      return result;
    }
    releaseSteps() {
      if (this.pending.length > 0) {
        const d = this.pending[0];
        d.reader = 'none';
        const only = list();
        only[0] = d;
        this.pending = only;
      }
    }
  }
  // Sin `Object.prototype` detras: un setter que la pagina ponga alli (`size`, `highWaterMark`...)
  // no ve los campos internos.
  Object.setPrototypeOf(ByteController.prototype, null);
  const convert = d => new d.Ctor(transfer(d.buffer), d.offset, d.filled / d.size);
  const commit = (s, d) => {
    const isDone = s.state === 'closed';
    const view = convert(d);
    if (d.reader === 'default') fulfillRead(s, view, isDone);
    else fulfillInto(s, view, isDone);
  };
  const setUpByte = (s, start, pull, cancel, hwm, auto) => {
    const obj = create(ReadableByteStreamController.prototype);
    const c = new ByteController(s, obj);
    BC.set(obj, c);
    c.pull = pull;
    c.cancel = cancel;
    c.hwm = hwm;
    c.auto = auto;
    startController(c, start === null ? noop : () => start(obj));
  };
  const createByteReadable = (pull, cancel) => {
    const obj = create(ReadableStream.prototype);
    const s = newStream();
    s.obj = obj;
    RS.set(obj, s);
    setUpByte(s, null, pull, cancel, 0, undefined);
    return s;
  };

  // ---- tee ----
  const teeDefault = s => {
    let reader = acquireDefault(s), reading = false, again = false, c1 = false, c2 = false, r1, r2, b1, b2;
    const cancelled = deferred();
    const pull = () => {
      if (reading) { again = true; return resolved(undefined); }
      reading = true;
      readerRead(reader, {
        chunk: chunk => microtask(() => {
          again = false;
          if (!c1) b1.controller.enqueue(chunk);
          if (!c2) b2.controller.enqueue(chunk);
          reading = false;
          if (again) pull();
        }),
        close: () => {
          reading = false;
          if (!c1) b1.controller.close();
          if (!c2) b2.controller.close();
          if (!c1 || !c2) cancelled.resolve(undefined);
        },
        error: () => { reading = false; },
      });
      return resolved(undefined);
    };
    const cancel1 = reason => {
      c1 = true;
      r1 = reason;
      if (c2) cancelled.resolve(sealed(cancelStream(s, [r1, r2])));
      return cancelled.promise;
    };
    const cancel2 = reason => {
      c2 = true;
      r2 = reason;
      if (c1) cancelled.resolve(sealed(cancelStream(s, [r1, r2])));
      return cancelled.promise;
    };
    b1 = createReadable(null, pull, cancel1);
    b2 = createReadable(null, pull, cancel2);
    upon(reader.closed.promise, undefined, e => {
      b1.controller.fail(e);
      b2.controller.fail(e);
      if (!c1 || !c2) cancelled.resolve(undefined);
    });
    return [b1.obj, b2.obj];
  };
  const teeBytes = s => {
    let reader = acquireDefault(s), reading = false, again1 = false, again2 = false, c1 = false, c2 = false, r1, r2, b1, b2;
    const cancelled = deferred();
    const forward = own => upon(own.closed.promise, undefined, e => {
      if (own !== reader) return;
      b1.controller.fail(e);
      b2.controller.fail(e);
      if (!c1 || !c2) cancelled.resolve(undefined);
    });
    const cloneBoth = chunk => {
      try {
        const v = viewOf(chunk);
        return new U8(clone(v.buffer, v.offset, v.length));
      } catch (e) {
        b1.controller.fail(e);
        b2.controller.fail(e);
        cancelled.resolve(sealed(cancelStream(s, e)));
        return null;
      }
    };
    const next = () => {
      reading = false;
      if (again1) pull1();
      else if (again2) pull2();
    };
    const fromDefault = () => {
      if (reader.byob) {
        releaseReader(reader);
        reader = acquireDefault(s);
        forward(reader);
      }
      readerRead(reader, {
        chunk: chunk => microtask(() => {
          again1 = false;
          again2 = false;
          let second = chunk;
          if (!c1 && !c2) {
            second = cloneBoth(chunk);
            if (second === null) return;
          }
          if (!c1) b1.controller.enqueue(viewOf(chunk));
          if (!c2) b2.controller.enqueue(viewOf(second));
          next();
        }),
        close: () => {
          reading = false;
          if (!c1) b1.controller.close();
          if (!c2) b2.controller.close();
          if (b1.controller.pending.length > 0) b1.controller.respond(0);
          if (b2.controller.pending.length > 0) b2.controller.respond(0);
          if (!c1 || !c2) cancelled.resolve(undefined);
        },
        error: () => { reading = false; },
      });
    };
    const fromByob = (view, second) => {
      if (!reader.byob) {
        releaseReader(reader);
        reader = acquireByob(s);
        forward(reader);
      }
      const byob = second ? b2 : b1, other = second ? b1 : b2;
      reader.stream.disturbed = true;
      const request = {
        chunk: chunk => microtask(() => {
          again1 = false;
          again2 = false;
          const byobGone = second ? c2 : c1, otherGone = second ? c1 : c2;
          if (!otherGone) {
            const copy = cloneBoth(chunk);
            if (copy === null) return;
            if (!byobGone) byob.controller.respondWithNewView(viewOf(chunk));
            other.controller.enqueue(viewOf(copy));
          } else if (!byobGone) byob.controller.respondWithNewView(viewOf(chunk));
          next();
        }),
        close: chunk => {
          reading = false;
          const byobGone = second ? c2 : c1, otherGone = second ? c1 : c2;
          if (!byobGone) byob.controller.close();
          if (!otherGone) other.controller.close();
          if (chunk !== undefined) {
            if (!byobGone) byob.controller.respondWithNewView(viewOf(chunk));
            if (!otherGone && other.controller.pending.length > 0) other.controller.respond(0);
          }
          if (!c1 || !c2) cancelled.resolve(undefined);
        },
        error: () => { reading = false; },
      };
      byobRead(reader, viewOf(view), 1, request);
    };
    const pullBranch = second => {
      if (reading) {
        if (second) again2 = true;
        else again1 = true;
        return resolved(undefined);
      }
      reading = true;
      const request = (second ? b2 : b1).controller.request();
      if (request === null) fromDefault();
      else fromByob(RQ.get(request).view, second);
      return resolved(undefined);
    };
    const pull1 = () => pullBranch(false), pull2 = () => pullBranch(true);
    const cancel1 = reason => {
      c1 = true;
      r1 = reason;
      if (c2) cancelled.resolve(sealed(cancelStream(s, [r1, r2])));
      return cancelled.promise;
    };
    const cancel2 = reason => {
      c2 = true;
      r2 = reason;
      if (c1) cancelled.resolve(sealed(cancelStream(s, [r1, r2])));
      return cancelled.promise;
    };
    b1 = createByteReadable(pull1, cancel1);
    b2 = createByteReadable(pull2, cancel2);
    forward(reader);
    return [b1.obj, b2.obj];
  };
  const tee = s => (s.controller.bytes ? teeBytes(s) : teeDefault(s));
  const byobRead = (r, view, minimum, request) => {
    const s = r.stream;
    s.disturbed = true;
    if (s.state === 'errored') request.error(s.error);
    else s.controller.pullInto(view, minimum, request);
  };

  // ---- pipeTo ----
  const pipe = (source, dest, preventClose, preventAbort, preventCancel, signal) => {
    const reader = acquireDefault(source);
    const writer = acquireWriter(dest);
    source.disturbed = true;
    let shuttingDown = false, currentWrite = resolved(undefined);
    const result = deferred();
    const writesDone = () => {
      const old = currentWrite;
      return upon(old, () => (old !== currentWrite ? sealed(writesDone()) : undefined));
    };
    const finalize = (isError, error) => {
      releaseWriter(writer);
      releaseReader(reader);
      if (signal !== undefined) apply(unlisten, signal, ['abort', aborted]);
      if (isError) result.reject(error);
      else result.resolve(undefined);
    };
    const shutdown = (action, isError, error) => {
      if (shuttingDown) return;
      shuttingDown = true;
      const rest = () => {
        if (action === null) finalize(isError, error);
        else upon(action(), () => finalize(isError, error), e => finalize(true, e));
      };
      if (dest.state === 'writable' && !closeQueued(dest)) upon(writesDone(), rest);
      else rest();
    };
    const aborted = () => {
      const error = apply(sigReason, signal, []);
      shutdown(() => {
        const actions = list();
        if (!preventAbort) actions[actions.length] = () => (dest.state === 'writable' ? abortStream(dest, error) : resolved(undefined));
        if (!preventCancel) actions[actions.length] = () => (source.state === 'readable' ? cancelStream(source, error) : resolved(undefined));
        const all = deferred();
        let left = actions.length;
        if (left === 0) all.resolve(undefined);
        for (let i = 0; i < actions.length; i++) upon(actions[i](), () => { if (--left === 0) all.resolve(undefined); }, e => all.reject(e));
        return all.promise;
      }, true, error);
    };
    if (signal !== undefined) {
      if (apply(sigAborted, signal, [])) { aborted(); return result.promise; }
      apply(listen, signal, ['abort', aborted]);
    }
    const read = () => sealed(new P((ok, bad) => {
        readerRead(reader, {
          // Una microtarea despues: `enqueue` no llama a `write` en su misma pila.
          chunk: chunk => microtask(() => {
            currentWrite = upon(writerWrite(writer, chunk), undefined, noop);
            ok(false);
          }),
          close: () => ok(true),
          error: bad,
        });
      }));
    // Como Chrome, sin contrapresion se lee en el acto.
    const step = () => {
      if (shuttingDown) return sealed(resolved(true));
      return dest.state === 'writable' && !dest.backpressure ? read() : upon(writer.ready.promise, read);
    };
    const loop = () => new P((ok, bad) => {
      const next = end => {
        if (end) ok(undefined);
        else upon(step(), next, bad);
      };
      next(false);
    });
    const onError = (stream, promise, action) => {
      if (stream.state === 'errored') action(stream.error);
      else upon(promise, undefined, action);
    };
    onError(source, reader.closed.promise, e => shutdown(preventAbort ? null : () => abortStream(dest, e), true, e));
    onError(dest, writer.closed.promise, e => shutdown(preventCancel ? null : () => cancelStream(source, e), true, e));
    const sourceClosed = () => shutdown(preventClose ? null : () => closeWithPropagation(writer), false, undefined);
    if (source.state === 'closed') sourceClosed();
    else upon(reader.closed.promise, sourceClosed, noop);
    if (closeQueued(dest) || dest.state === 'closed') {
      const e = new TE('the destination writable stream closed before all data could be piped to it');
      shutdown(preventCancel ? null : () => cancelStream(source, e), true, e);
    }
    handled(loop());
    return result.promise;
  };
  const pipeOptions = o => {
    const d = dict(o, 'The options');
    const preventAbort = !!d.preventAbort, preventCancel = !!d.preventCancel, preventClose = !!d.preventClose;
    const signal = d.signal;
    if (signal !== undefined) apply(sigAborted, signal, []);
    return { preventAbort, preventCancel, preventClose, signal };
  };

  // ---- Iterador asincrono ----
  const AsyncIteratorPrototype = proto(proto(async function* () {}).prototype);
  const iteratorNext = it => {
    if (it.finished) return resolved({ value: undefined, done: true });
    const out = deferred();
    const r = it.reader;
    readerRead(r, {
      chunk: value => out.resolve({ value, done: false }),
      close: () => { releaseReader(r); out.resolve({ value: undefined, done: true }); },
      error: e => { releaseReader(r); out.reject(e); },
    });
    return upon(out.promise, result => {
      it.ongoing = null;
      if (result.done) it.finished = true;
      return result;
    }, e => {
      it.ongoing = null;
      it.finished = true;
      throw e;
    });
  };
  const iteratorReturn = (it, value) => {
    if (it.finished) return resolved({ value, done: true });
    it.finished = true;
    const r = it.reader;
    if (!it.preventCancel) {
      const out = cancelStream(r.stream, value);
      releaseReader(r);
      return out;
    }
    releaseReader(r);
    return resolved(undefined);
  };
  const ReadableStreamAsyncIteratorPrototype = create(AsyncIteratorPrototype, {
    next: {
      __proto__: null,
      value: { next() {
        const it = IT.get(this);
        if (it === undefined) return rejected(new TE('Illegal invocation'));
        const step = () => iteratorNext(it);
        it.ongoing = it.ongoing ? upon(it.ongoing, step, step) : step();
        return it.ongoing;
      } }.next,
      writable: true, enumerable: true, configurable: true,
    },
    return: {
      __proto__: null,
      value: { return(value) {
        const it = IT.get(this);
        if (it === undefined) return rejected(new TE('Illegal invocation'));
        const step = () => iteratorReturn(it, value);
        it.ongoing = it.ongoing ? upon(it.ongoing, step, step) : step();
        return upon(it.ongoing, () => ({ value, done: true }));
      } }.return,
      writable: true, enumerable: true, configurable: true,
    },
    [Symbol.toStringTag]: { __proto__: null, value: 'ReadableStreamAsyncIterator', configurable: true },
  });

  // Sin `ReadableStream.from`: Chrome 159 no lo tiene.
  // Las operaciones que devuelven promesa rechazan en vez de lanzar.
  const promised = f => { try { return f(); } catch (e) { return rejected(e); } };

  class ReadableStream {
    constructor(underlyingSource = undefined, queuingStrategy = undefined) {
      if (underlyingSource !== undefined && !isObject(underlyingSource)) throw new TE('Failed to construct \'ReadableStream\': The underlying source is not an object');
      const st = strategy(queuingStrategy);
      const source = underlyingSource === undefined ? null : underlyingSource;
      const d = dict(source, 'The underlying source');
      let auto = d.autoAllocateChunkSize;
      if (auto !== undefined) auto = enforce(auto);
      const cancel = callback(d, 'cancel'), pull = callback(d, 'pull'), start = callback(d, 'start');
      let type = d.type;
      if (type !== undefined) {
        type = `${type}`;
        if (type !== 'bytes') throw new TE(`Failed to construct 'ReadableStream': Invalid type is specified`);
      }
      const s = newStream();
      s.obj = this;
      RS.set(this, s);
      const startAlg = start === undefined ? null : c => apply(start, source, [c]);
      let ctl;
      const pullAlg = pull === undefined ? () => resolved(undefined) : () => call(pull, source, [ctl]);
      const cancelAlg = cancel === undefined ? () => resolved(undefined) : reason => call(cancel, source, [reason]);
      if (type === 'bytes') {
        if (st.size !== undefined) throw new RE('Failed to construct \'ReadableStream\': The strategy for a byte stream cannot have a size function');
        const hwm = highWaterMark(st, 0);
        if (auto === 0) throw new TE('Failed to construct \'ReadableStream\': autoAllocateChunkSize cannot be 0');
        setUpByte(s, startAlg && (c => startAlg(ctl = c)), pullAlg, cancelAlg, hwm, auto);
        ctl = s.controller.obj;
      } else {
        const size = sizeOf(st), hwm = highWaterMark(st, 1);
        setUpDefault(s, startAlg && (c => startAlg(ctl = c)), pullAlg, cancelAlg, hwm, size);
        ctl = s.controller.obj;
      }
    }
    get locked() { return isLocked(slots(RS, this)); }
    cancel(reason = undefined) {
      return promised(() => {
        const s = slots(RS, this);
        if (isLocked(s)) return rejected(new TE('Cannot cancel a locked stream'));
        return cancelStream(s, reason);
      });
    }
    getReader(options = undefined) {
      const s = slots(RS, this);
      let mode = dict(options, 'The options').mode;
      if (mode === undefined) return acquireDefault(s).obj;
      mode = `${mode}`;
      if (mode !== 'byob') throw new TE(`Failed to execute 'getReader' on 'ReadableStream': The provided value '${mode}' is not a valid enum value of type ReadableStreamReaderMode.`);
      return acquireByob(s).obj;
    }
    pipeThrough(transform, options = undefined) {
      const s = slots(RS, this);
      if (!isObject(transform)) throw new TE('Failed to execute \'pipeThrough\' on \'ReadableStream\': The transform is not an object');
      const readable = transform.readable;
      if (!RS.has(readable)) throw new TE('Failed to execute \'pipeThrough\' on \'ReadableStream\': readable is not a ReadableStream');
      const writable = transform.writable;
      const dest = WS.get(writable);
      if (dest === undefined) throw new TE('Failed to execute \'pipeThrough\' on \'ReadableStream\': writable is not a WritableStream');
      const o = pipeOptions(options);
      if (isLocked(s)) throw new TE('Failed to execute \'pipeThrough\' on \'ReadableStream\': Cannot pipe a locked stream');
      if (dest.writer !== undefined) throw new TE('Failed to execute \'pipeThrough\' on \'ReadableStream\': Cannot pipe to a locked stream');
      handled(pipe(s, dest, o.preventClose, o.preventAbort, o.preventCancel, o.signal));
      return readable;
    }
    pipeTo(destination, options = undefined) {
      return promised(() => {
        const s = slots(RS, this);
        const dest = WS.get(destination);
        if (dest === undefined) return rejected(new TE('Failed to execute \'pipeTo\' on \'ReadableStream\': parameter 1 is not of type \'WritableStream\'.'));
        const o = pipeOptions(options);
        if (isLocked(s)) return rejected(new TE('Failed to execute \'pipeTo\' on \'ReadableStream\': Cannot pipe a locked stream'));
        if (dest.writer !== undefined) return rejected(new TE('Failed to execute \'pipeTo\' on \'ReadableStream\': Cannot pipe to a locked stream'));
        return pipe(s, dest, o.preventClose, o.preventAbort, o.preventCancel, o.signal);
      });
    }
    tee() { return tee(slots(RS, this)); }
    values(options = undefined) {
      const s = slots(RS, this);
      const preventCancel = !!dict(options, 'The options').preventCancel;
      const out = create(ReadableStreamAsyncIteratorPrototype);
      IT.set(out, { reader: acquireDefault(s), preventCancel, ongoing: null, finished: false });
      return out;
    }
  }

  const releasedError = () => new TE('This readable stream reader has been released and cannot be used to read');
  class ReadableStreamDefaultReader {
    constructor(stream) {
      const s = RS.get(stream);
      if (s === undefined) throw new TE('Failed to construct \'ReadableStreamDefaultReader\': parameter 1 is not of type \'ReadableStream\'.');
      acquireDefault(s, this, 'Failed to construct \'ReadableStreamDefaultReader\': ');
    }
    get closed() { const r = DR.get(this); return r === undefined ? rejected(new TE('Illegal invocation')) : r.closed.promise; }
    cancel(reason = undefined) {
      return promised(() => {
        const r = slots(DR, this);
        return r.stream === undefined ? rejected(releasedError()) : cancelStream(r.stream, reason);
      });
    }
    read() {
      return promised(() => {
        const r = slots(DR, this);
        if (r.stream === undefined) return rejected(releasedError());
        const out = deferred();
        readerRead(r, {
          chunk: value => out.resolve({ value, done: false }),
          close: () => out.resolve({ value: undefined, done: true }),
          error: out.reject,
        });
        return out.promise;
      });
    }
    releaseLock() {
      const r = slots(DR, this);
      if (r.stream !== undefined) releaseReader(r);
    }
  }
  class ReadableStreamBYOBReader {
    constructor(stream) {
      const s = RS.get(stream);
      if (s === undefined) throw new TE('Failed to construct \'ReadableStreamBYOBReader\': parameter 1 is not of type \'ReadableStream\'.');
      acquireByob(s, this, 'Failed to construct \'ReadableStreamBYOBReader\': ');
    }
    get closed() { const r = BR.get(this); return r === undefined ? rejected(new TE('Illegal invocation')) : r.closed.promise; }
    cancel(reason = undefined) {
      return promised(() => {
        const r = slots(BR, this);
        return r.stream === undefined ? rejected(releasedError()) : cancelStream(r.stream, reason);
      });
    }
    read(view, options = undefined) {
      return promised(() => {
        const r = slots(BR, this);
        const v = viewOf(view);
        if (v === null) return rejected(new TE('Failed to execute \'read\' on \'ReadableStreamBYOBReader\': parameter 1 is not of type \'ArrayBufferView\'.'));
        let min = dict(options, 'The options').min;
        min = min === undefined ? 1 : enforce(min);
        const fail = (E, m) => rejected(new E(`Failed to execute 'read' on 'ReadableStreamBYOBReader': ${m}`));
        if (v.length === 0) return fail(TE, 'This readable stream reader cannot be used to read as the view has byteLength equal to 0');
        if (bufferLength(v.buffer) === 0) return fail(TE, 'This readable stream reader cannot be used to read as the viewed array buffer has byteLength equal to 0');
        if (native.isDetached(v.buffer)) return fail(TE, 'The viewed array buffer is detached');
        if (min === 0) return fail(TE, 'options.min must be greater than 0');
        if (min > v.length / v.size) return fail(RE, 'options.min exceeds the length of the view');
        if (r.stream === undefined) return rejected(releasedError());
        const out = deferred();
        byobRead(r, v, min, {
          chunk: value => out.resolve({ value, done: false }),
          close: value => out.resolve({ value, done: true }),
          error: out.reject,
        });
        return out.promise;
      });
    }
    releaseLock() {
      const r = slots(BR, this);
      if (r.stream !== undefined) releaseReader(r);
    }
  }

  const illegal = name => { throw new TE(`Failed to construct '${name}': Illegal constructor`); };
  const closable = (c, what) => {
    if (!c.canCloseOrEnqueue()) throw new TE(`Failed to execute '${what}' on 'ReadableStreamDefaultController': Cannot ${what} a readable stream that is not readable or has already been requested to be closed`);
  };
  class ReadableStreamDefaultController {
    constructor() { illegal('ReadableStreamDefaultController'); }
    get desiredSize() { return slots(DC, this).desiredSize(); }
    close() { const c = slots(DC, this); closable(c, 'close'); c.close(); }
    enqueue(chunk = undefined) { const c = slots(DC, this); closable(c, 'enqueue'); c.enqueue(chunk); }
    error(e = undefined) { slots(DC, this).fail(e); }
  }
  class ReadableByteStreamController {
    constructor() { illegal('ReadableByteStreamController'); }
    get byobRequest() { return slots(BC, this).request(); }
    get desiredSize() { return slots(BC, this).desiredSize(); }
    close() {
      const c = slots(BC, this);
      if (c.closeRequested || c.s.state !== 'readable') throw new TE('Failed to execute \'close\' on \'ReadableByteStreamController\': The stream is not in a state that permits close');
      c.close();
    }
    enqueue(chunk) {
      const c = slots(BC, this);
      const v = viewOf(chunk);
      const fail = m => new TE(`Failed to execute 'enqueue' on 'ReadableByteStreamController': ${m}`);
      if (v === null) throw fail('parameter 1 is not of type \'ArrayBufferView\'.');
      if (v.length === 0) throw fail('chunk is empty');
      if (bufferLength(v.buffer) === 0) throw fail('chunk\'s buffer is empty');
      if (c.closeRequested || c.s.state !== 'readable') throw fail('The stream is not in a state that permits enqueue');
      c.enqueue(v);
    }
    error(e = undefined) { slots(BC, this).fail(e); }
  }
  class ReadableStreamBYOBRequest {
    constructor() { illegal('ReadableStreamBYOBRequest'); }
    get view() { return slots(RQ, this).view; }
    respond(bytesWritten) {
      const q = slots(RQ, this);
      const n = enforce(bytesWritten);
      if (q.controller === undefined) throw new TE('Failed to execute \'respond\' on \'ReadableStreamBYOBRequest\': This BYOB request has been invalidated');
      if (native.isDetached(apply(taBuffer, q.view, []))) throw new TE('Failed to execute \'respond\' on \'ReadableStreamBYOBRequest\': The view\'s buffer is detached');
      q.controller.respond(n);
    }
    respondWithNewView(view) {
      const q = slots(RQ, this);
      const v = viewOf(view);
      if (v === null) throw new TE('Failed to execute \'respondWithNewView\' on \'ReadableStreamBYOBRequest\': parameter 1 is not of type \'ArrayBufferView\'.');
      if (q.controller === undefined) throw new TE('Failed to execute \'respondWithNewView\' on \'ReadableStreamBYOBRequest\': This BYOB request has been invalidated');
      if (native.isDetached(v.buffer)) throw new TE('Failed to execute \'respondWithNewView\' on \'ReadableStreamBYOBRequest\': The view\'s buffer is detached');
      q.controller.respondWithNewView(v);
    }
  }

  // ======== WritableStream ========
  const CLOSE = Symbol('close');
  const newWritable = () => ({
    obj: null, state: 'writable', error: undefined, writer: undefined, controller: null, writes: new Queue(),
    inFlightWrite: undefined, closeRequest: undefined, inFlightClose: undefined, abort: undefined, backpressure: false,
  });
  const closeQueued = s => s.closeRequest !== undefined || s.inFlightClose !== undefined;
  const inFlight = s => s.inFlightWrite !== undefined || s.inFlightClose !== undefined;
  const abortStream = (s, reason) => {
    if (s.state === 'closed' || s.state === 'errored') return resolved(undefined);
    apply(abortCtl, s.controller.abortController, [reason]);
    const state = s.state;
    if (state === 'closed' || state === 'errored') return resolved(undefined);
    if (s.abort !== undefined) return s.abort.done.promise;
    let wasErroring = false;
    if (state === 'erroring') { wasErroring = true; reason = undefined; }
    const d = deferred();
    s.abort = { done: d, reason, wasErroring };
    if (!wasErroring) startErroring(s, reason);
    return d.promise;
  };
  const closeWritable = s => {
    if (s.state === 'closed' || s.state === 'errored') return rejected(new TE('The stream is not in a state that permits close'));
    const d = deferred();
    s.closeRequest = d;
    if (s.writer !== undefined && s.backpressure && s.state === 'writable') s.writer.ready.resolve(undefined);
    s.controller.queue.push({ value: CLOSE, size: 0 });
    advance(s.controller);
    return d.promise;
  };
  const dealWithRejection = (s, e) => {
    if (s.state === 'writable') startErroring(s, e);
    else finishErroring(s);
  };
  const startErroring = (s, reason) => {
    s.state = 'erroring';
    s.error = reason;
    if (s.writer !== undefined) ensureReadyRejected(s.writer, reason);
    if (!inFlight(s) && s.controller.started) finishErroring(s);
  };
  const rejectCloseAndClosed = s => {
    if (s.closeRequest !== undefined) {
      s.closeRequest.reject(s.error);
      s.closeRequest = undefined;
    }
    if (s.writer !== undefined) {
      s.writer.closed.reject(s.error);
      handled(s.writer.closed.promise);
    }
  };
  const finishErroring = s => {
    s.state = 'errored';
    s.controller.queue.reset();
    const writes = s.writes;
    s.writes = new Queue();
    while (writes.length > 0) writes.shift().reject(s.error);
    if (s.abort === undefined) { rejectCloseAndClosed(s); return; }
    const request = s.abort;
    s.abort = undefined;
    if (request.wasErroring) {
      request.done.reject(s.error);
      rejectCloseAndClosed(s);
      return;
    }
    const c = s.controller;
    const result = c.abort(request.reason);
    c.clear();
    upon(result, () => { request.done.resolve(undefined); rejectCloseAndClosed(s); }, e => { request.done.reject(e); rejectCloseAndClosed(s); });
  };
  const updateBackpressure = (s, backpressure) => {
    const w = s.writer;
    if (w !== undefined && backpressure !== s.backpressure) {
      if (backpressure) w.ready = deferred();
      else w.ready.resolve(undefined);
    }
    s.backpressure = backpressure;
  };
  const advance = c => {
    const s = c.s;
    if (!c.started || s.inFlightWrite !== undefined) return;
    if (s.state === 'erroring') { finishErroring(s); return; }
    if (c.queue.length === 0) return;
    const { value } = c.queue.peek();
    if (value === CLOSE) {
      s.inFlightClose = s.closeRequest;
      s.closeRequest = undefined;
      dequeueValue(c.queue);
      const result = c.close();
      c.clear();
      upon(result, () => {
        s.inFlightClose.resolve(undefined);
        s.inFlightClose = undefined;
        if (s.state === 'erroring') {
          s.error = undefined;
          if (s.abort !== undefined) {
            s.abort.done.resolve(undefined);
            s.abort = undefined;
          }
        }
        s.state = 'closed';
        if (s.writer !== undefined) s.writer.closed.resolve(undefined);
      }, e => {
        s.inFlightClose.reject(e);
        s.inFlightClose = undefined;
        if (s.abort !== undefined) {
          s.abort.done.reject(e);
          s.abort = undefined;
        }
        dealWithRejection(s, e);
      });
    } else {
      s.inFlightWrite = s.writes.shift();
      upon(c.write(value), () => {
        s.inFlightWrite.resolve(undefined);
        s.inFlightWrite = undefined;
        const state = s.state;
        dequeueValue(c.queue);
        if (!closeQueued(s) && state === 'writable') updateBackpressure(s, c.desiredSize() <= 0);
        advance(c);
      }, e => {
        if (s.state === 'writable') c.clear();
        s.inFlightWrite.reject(e);
        s.inFlightWrite = undefined;
        dealWithRejection(s, e);
      });
    }
  };
  class WritableController {
    constructor(s, obj) {
      this.s = s;
      this.obj = obj;
      this.queue = new Queue();
      this.abortController = new AbortCtl();
      this.started = false;
      this.hwm = 1;
      this.size = null;
      this.write = null;
      this.close = null;
      this.abort = null;
    }
    clear() { this.write = null; this.close = null; this.abort = null; this.size = null; }
    desiredSize() { return this.hwm - this.queue.total; }
    error(e) { this.clear(); startErroring(this.s, e); }
    errorIfNeeded(e) { if (this.s.state === 'writable') this.error(e); }
    chunkSize(chunk) {
      if (this.size === null) return 1;
      try { return this.size(chunk); } catch (e) { this.errorIfNeeded(e); return 1; }
    }
    put(chunk, size) {
      try { enqueueWithSize(this.queue, chunk, size); } catch (e) { this.errorIfNeeded(e); return; }
      const s = this.s;
      if (!closeQueued(s) && s.state === 'writable') updateBackpressure(s, this.desiredSize() <= 0);
      advance(this);
    }
  }
  Object.setPrototypeOf(WritableController.prototype, null);
  const setUpWritable = (s, start, write, close, abort, hwm, size) => {
    const obj = create(WritableStreamDefaultController.prototype);
    const c = new WritableController(s, obj);
    WC.set(obj, c);
    s.controller = c;
    c.write = write;
    c.close = close;
    c.abort = abort;
    c.hwm = hwm;
    c.size = size;
    updateBackpressure(s, c.desiredSize() <= 0);
    const result = start(obj);
    upon(resolved(result), () => { c.started = true; advance(c); }, e => { c.started = true; dealWithRejection(s, e); });
  };

  const acquireWriter = (s, obj = create(WritableStreamDefaultWriter.prototype)) => {
    if (s.writer !== undefined) throw new TE('This stream has already been locked for exclusive writing by another writer');
    const w = { obj, stream: s, ready: null, closed: null };
    s.writer = w;
    WW.set(obj, w);
    if (s.state === 'writable') {
      w.ready = !closeQueued(s) && s.backpressure ? deferred() : done(undefined);
      w.closed = deferred();
    } else if (s.state === 'erroring') {
      w.ready = failed(s.error);
      w.closed = deferred();
    } else if (s.state === 'closed') {
      w.ready = done(undefined);
      w.closed = done(undefined);
    } else {
      w.ready = failed(s.error);
      w.closed = failed(s.error);
    }
    return w;
  };
  const ensureReadyRejected = (w, e) => {
    if (w.ready.pending) { w.ready.reject(e); handled(w.ready.promise); }
    else w.ready = failed(e);
  };
  const ensureClosedRejected = (w, e) => {
    if (w.closed.pending) { w.closed.reject(e); handled(w.closed.promise); }
    else w.closed = failed(e);
  };
  const releaseWriter = w => {
    const s = w.stream;
    const e = new TE('Writer was released and can no longer be used to monitor the stream\'s closedness');
    ensureReadyRejected(w, e);
    ensureClosedRejected(w, e);
    s.writer = undefined;
    w.stream = undefined;
  };
  const closeWithPropagation = w => {
    const s = w.stream;
    if (closeQueued(s) || s.state === 'closed') return resolved(undefined);
    if (s.state === 'errored') return rejected(s.error);
    return closeWritable(s);
  };
  const writerWrite = (w, chunk) => {
    const s = w.stream, c = s.controller;
    const size = c.chunkSize(chunk);
    if (s !== w.stream) return rejected(new TE('The writer is released'));
    if (s.state === 'errored') return rejected(s.error);
    if (closeQueued(s) || s.state === 'closed') return rejected(new TE('Cannot write to a closing or closed stream'));
    if (s.state === 'erroring') return rejected(s.error);
    const d = deferred();
    s.writes.push(d);
    c.put(chunk, size);
    return d.promise;
  };
  const createWritable = (start, write, close, abort, hwm, size) => {
    const obj = create(WritableStream.prototype);
    const s = newWritable();
    s.obj = obj;
    WS.set(obj, s);
    setUpWritable(s, start, write, close, abort, hwm, size);
    return s;
  };

  class WritableStream {
    constructor(underlyingSink = undefined, queuingStrategy = undefined) {
      if (underlyingSink !== undefined && !isObject(underlyingSink)) throw new TE('Failed to construct \'WritableStream\': The underlying sink is not an object');
      const st = strategy(queuingStrategy);
      const sink = underlyingSink === undefined ? null : underlyingSink;
      const d = dict(sink, 'The underlying sink');
      const abort = callback(d, 'abort'), close = callback(d, 'close'), start = callback(d, 'start'), type = d.type, write = callback(d, 'write');
      if (type !== undefined) throw new RE('Failed to construct \'WritableStream\': Invalid type is specified');
      const size = sizeOf(st), hwm = highWaterMark(st, 1);
      const s = newWritable();
      s.obj = this;
      WS.set(this, s);
      setUpWritable(
        s,
        start === undefined ? noop : c => apply(start, sink, [c]),
        write === undefined ? () => resolved(undefined) : chunk => call(write, sink, [chunk, s.controller.obj]),
        close === undefined ? () => resolved(undefined) : () => call(close, sink, []),
        abort === undefined ? () => resolved(undefined) : reason => call(abort, sink, [reason]),
        hwm,
        size,
      );
    }
    get locked() { return slots(WS, this).writer !== undefined; }
    abort(reason = undefined) {
      return promised(() => {
        const s = slots(WS, this);
        return s.writer !== undefined ? rejected(new TE('Cannot abort a locked stream')) : abortStream(s, reason);
      });
    }
    close() {
      return promised(() => {
        const s = slots(WS, this);
        if (s.writer !== undefined) return rejected(new TE('Cannot close a locked stream'));
        if (closeQueued(s)) return rejected(new TE('Cannot close an already-closing stream'));
        return closeWritable(s);
      });
    }
    getWriter() { return acquireWriter(slots(WS, this)).obj; }
  }
  const gone = what => rejected(new TE(`Failed to execute '${what}' on 'WritableStreamDefaultWriter': This writer has been released`));
  class WritableStreamDefaultWriter {
    constructor(stream) {
      const s = WS.get(stream);
      if (s === undefined) throw new TE('Failed to construct \'WritableStreamDefaultWriter\': parameter 1 is not of type \'WritableStream\'.');
      acquireWriter(s, this);
    }
    get closed() { const w = WW.get(this); return w === undefined ? rejected(new TE('Illegal invocation')) : w.closed.promise; }
    get desiredSize() {
      const w = slots(WW, this);
      if (w.stream === undefined) throw new TE('This writer has been released');
      const s = w.stream;
      return s.state === 'errored' || s.state === 'erroring' ? null : s.state === 'closed' ? 0 : s.controller.desiredSize();
    }
    get ready() { const w = WW.get(this); return w === undefined ? rejected(new TE('Illegal invocation')) : w.ready.promise; }
    abort(reason = undefined) {
      return promised(() => {
        const w = slots(WW, this);
        return w.stream === undefined ? gone('abort') : abortStream(w.stream, reason);
      });
    }
    close() {
      return promised(() => {
        const w = slots(WW, this);
        if (w.stream === undefined) return gone('close');
        if (closeQueued(w.stream)) return rejected(new TE('Cannot close an already-closing stream'));
        return closeWritable(w.stream);
      });
    }
    releaseLock() {
      const w = slots(WW, this);
      if (w.stream !== undefined) releaseWriter(w);
    }
    write(chunk = undefined) {
      return promised(() => {
        const w = slots(WW, this);
        return w.stream === undefined ? gone('write') : writerWrite(w, chunk);
      });
    }
  }
  class WritableStreamDefaultController {
    constructor() { illegal('WritableStreamDefaultController'); }
    get signal() { return apply(ctlSignal, slots(WC, this).abortController, []); }
    error(e = undefined) {
      const c = slots(WC, this);
      if (c.s.state === 'writable') c.error(e);
    }
  }

  // ======== TransformStream ========
  const setBackpressure = (t, backpressure) => {
    if (t.change !== undefined) t.change.resolve(undefined);
    t.change = deferred();
    t.backpressure = backpressure;
  };
  const unblockWrite = t => { if (t.backpressure) setBackpressure(t, false); };
  const errorWritableSide = (t, e) => {
    t.controller.clear();
    t.writable.controller.errorIfNeeded(e);
    unblockWrite(t);
  };
  const errorTransform = (t, e) => {
    t.readable.controller.fail(e);
    errorWritableSide(t, e);
  };
  const performTransform = (c, chunk) => upon(c.transform(chunk), undefined, e => {
    errorTransform(c.t, e);
    throw e;
  });
  const transformEnqueue = (c, chunk) => {
    const t = c.t, rc = t.readable.controller;
    if (!rc.canCloseOrEnqueue()) throw new TE('Failed to execute \'enqueue\' on \'TransformStreamDefaultController\': Readable side is not in a state that permits enqueue');
    try {
      rc.enqueue(chunk);
    } catch (e) {
      errorWritableSide(t, e);
      throw t.readable.error;
    }
    const backpressure = !rc.shouldPull();
    if (backpressure !== t.backpressure) setBackpressure(t, true);
  };
  // Escritura, cierre y cancelacion comparten el final: `finish` solo se crea una vez.
  const finishWith = (c, run, ok, bad) => {
    if (c.finish !== undefined) return c.finish.promise;
    const finish = c.finish = deferred();
    const result = run();
    c.clear();
    upon(result, () => ok(finish), e => bad(finish, e));
    return finish.promise;
  };
  const newTransform = (obj, startPromise, writableHwm, writableSize, readableHwm, readableSize, controller) => {
    const t = { obj, readable: null, writable: null, backpressure: undefined, change: undefined, controller: null };
    TS.set(obj, t);
    const cobj = create(TransformStreamDefaultController.prototype);
    const c = { t, obj: cobj, transform: controller.transform, flush: controller.flush, cancel: controller.cancel, finish: undefined, clear() { this.transform = null; this.flush = null; this.cancel = null; } };
    t.controller = c;
    TC.set(cobj, c);
    const start = () => startPromise;
    const write = chunk => {
      if (!t.backpressure) return performTransform(c, chunk);
      return upon(t.change.promise, () => {
        if (t.writable.state === 'erroring') throw t.writable.error;
        return sealed(performTransform(c, chunk));
      });
    };
    const close = () => finishWith(c, () => c.flush(cobj), finish => {
      if (t.readable.state === 'errored') finish.reject(t.readable.error);
      else {
        t.readable.controller.close();
        finish.resolve(undefined);
      }
    }, (finish, e) => {
      t.readable.controller.fail(e);
      finish.reject(e);
    });
    const abort = reason => finishWith(c, () => c.cancel(reason), finish => {
      if (t.readable.state === 'errored') finish.reject(t.readable.error);
      else {
        t.readable.controller.fail(reason);
        finish.resolve(undefined);
      }
    }, (finish, e) => {
      t.readable.controller.fail(e);
      finish.reject(e);
    });
    t.writable = createWritable(start, write, close, abort, writableHwm, writableSize);
    const pull = () => {
      setBackpressure(t, false);
      return t.change.promise;
    };
    const cancel = reason => finishWith(c, () => c.cancel(reason), finish => {
      if (t.writable.state === 'errored') finish.reject(t.writable.error);
      else {
        t.writable.controller.errorIfNeeded(reason);
        unblockWrite(t);
        finish.resolve(undefined);
      }
    }, (finish, e) => {
      t.writable.controller.errorIfNeeded(e);
      unblockWrite(t);
      finish.reject(e);
    });
    t.readable = createReadable(start, pull, cancel, readableHwm, readableSize);
    setBackpressure(t, true);
    return t;
  };

  class TransformStream {
    constructor(transformer = undefined, writableStrategy = undefined, readableStrategy = undefined) {
      if (transformer !== undefined && !isObject(transformer)) throw new TE('Failed to construct \'TransformStream\': The transformer is not an object');
      const ws = strategy(writableStrategy), rs = strategy(readableStrategy);
      const source = transformer === undefined ? null : transformer;
      const d = dict(source, 'The transformer');
      const cancel = callback(d, 'cancel'), flush = callback(d, 'flush'), readableType = d.readableType;
      const start = callback(d, 'start'), transform = callback(d, 'transform'), writableType = d.writableType;
      if (readableType !== undefined) throw new RE('Failed to construct \'TransformStream\': Invalid readableType was specified');
      if (writableType !== undefined) throw new RE('Failed to construct \'TransformStream\': Invalid writableType was specified');
      const readableHwm = highWaterMark(rs, 0), readableSize = sizeOf(rs);
      const writableHwm = highWaterMark(ws, 1), writableSize = sizeOf(ws);
      const started = deferred();
      sealed(started.promise);
      let t;
      t = newTransform(this, started.promise, writableHwm, writableSize, readableHwm, readableSize, {
        transform: transform === undefined
          ? chunk => { try { transformEnqueue(t.controller, chunk); } catch (e) { return rejected(e); } return resolved(undefined); }
          : chunk => call(transform, source, [chunk, t.controller.obj]),
        flush: flush === undefined ? () => resolved(undefined) : c => call(flush, source, [c]),
        cancel: cancel === undefined ? () => resolved(undefined) : reason => call(cancel, source, [reason]),
      });
      started.resolve(start === undefined ? undefined : apply(start, source, [t.controller.obj]));
    }
    get readable() { return slots(TS, this).readable.obj; }
    get writable() { return slots(TS, this).writable.obj; }
  }
  class TransformStreamDefaultController {
    constructor() { illegal('TransformStreamDefaultController'); }
    get desiredSize() { return slots(TC, this).t.readable.controller.desiredSize(); }
    enqueue(chunk = undefined) { transformEnqueue(slots(TC, this), chunk); }
    error(reason = undefined) { errorTransform(slots(TC, this).t, reason); }
    terminate() {
      const c = slots(TC, this), t = c.t;
      t.readable.controller.close();
      errorWritableSide(t, new TE('TransformStream terminated'));
    }
  }

  // ---- Estrategias de colas ----
  const QS = new WeakMap();
  const mark = (init, name) => {
    const fail = m => new TE(`Failed to construct '${name}': ${m}`);
    if (!isObject(init)) throw fail('The provided value is not of type \'QueuingStrategyInit\'.');
    const v = init.highWaterMark;
    if (v === undefined) throw fail('Failed to read the \'highWaterMark\' property from \'QueuingStrategyInit\': Required member is undefined.');
    return +v;
  };
  const byteSize = { size(chunk) { return chunk.byteLength; } }.size;
  const countSize = { size() { return 1; } }.size;
  class ByteLengthQueuingStrategy {
    constructor(init) { QS.set(this, { mark: mark(init, 'ByteLengthQueuingStrategy'), size: byteSize }); }
    get highWaterMark() { return slots(QS, this).mark; }
    get size() { return slots(QS, this).size; }
  }
  class CountQueuingStrategy {
    constructor(init) { QS.set(this, { mark: mark(init, 'CountQueuingStrategy'), size: countSize }); }
    get highWaterMark() { return slots(QS, this).mark; }
    get size() { return slots(QS, this).size; }
  }

  // ======== Texto y compresion: parejas sobre un TransformStream ========
  const PAIR = new WeakMap();
  const pair = (o, transformer, extra) => PAIR.set(o, { __proto__: null, t: new TransformStream(transformer), ...extra });
  const side = (o, map) => {
    const x = PAIR.get(o);
    if (x === undefined || !map.has(o)) throw new TE('Illegal invocation');
    return x;
  };
  const DEC = new WeakSet(), ENC = new WeakSet(), COMP = new WeakSet(), DECOMP = new WeakSet();
  class TextDecoderStream {
    constructor(label = 'utf-8', options = undefined) {
      const dec = new Decoder(label, options);
      pair(this, {
        __proto__: null,
        transform(chunk, c) {
          if (chunk === undefined) throw new TE('The provided value is not of type \'(ArrayBuffer or ArrayBufferView)\'');
          const s = apply(textDecode, dec, [chunk, { __proto__: null, stream: true }]);
          if (s) c.enqueue(s);
        },
        flush(c) { const s = apply(textDecode, dec, []); if (s) c.enqueue(s); },
      }, { __proto__: null, dec });
      DEC.add(this);
    }
    get encoding() { return apply(decoderEncoding, side(this, DEC).dec, []); }
    get fatal() { return apply(decoderFatal, side(this, DEC).dec, []); }
    get ignoreBOM() { return apply(decoderIgnoreBom, side(this, DEC).dec, []); }
    get readable() { return side(this, DEC).t.readable; }
    get writable() { return side(this, DEC).t.writable; }
  }
  class TextEncoderStream {
    constructor() {
      const enc = new Encoder();
      let held = '';
      pair(this, {
        __proto__: null,
        transform(chunk, c) {
          let s = held + `${chunk}`;
          held = '';
          const last = apply(charCodeAt, s, [s.length - 1]);
          if (last >= 0xd800 && last <= 0xdbff) { held = apply(slice, s, [-1]); s = apply(slice, s, [0, -1]); }
          if (s) c.enqueue(apply(textEncode, enc, [s]));
        },
        flush(c) { if (held) c.enqueue(apply(textEncode, enc, [held])); },
      });
      ENC.add(this);
    }
    get encoding() { side(this, ENC); return 'utf-8'; }
    get readable() { return side(this, ENC).t.readable; }
    get writable() { return side(this, ENC).t.writable; }
  }
  const forget = Finalization ? new Finalization(id => native.codecFree(id)) : null;
  const compression = (self, format, decompress, set) => {
    const name = decompress ? 'DecompressionStream' : 'CompressionStream';
    const f = `${format}`;
    const id = native.codecNew(f, decompress);
    if (id === 0) throw new TE(`Failed to construct '${name}': Unsupported compression format: '${f}'`);
    const give = (c, out) => { if (bufferLength(out) > 0) c.enqueue(new U8(out)); };
    // El codec vive lo que el transformador (lo tienen los dos extremos), no lo que el objeto de
    // la pagina: con solo `readable` y `writable` a mano sigue sirviendo.
    const transformer = {
      __proto__: null,
      transform(chunk, c) {
        const v = viewOf(chunk);
        let bytes;
        if (v !== null) bytes = [v.buffer, v.offset, v.length];
        else {
          let n;
          try { n = bufferLength(chunk); } catch { throw new TE('The chunk is not a BufferSource'); }
          bytes = [chunk, 0, n];
        }
        // Un bufer compartido lo rechaza `codecPush`.
        give(c, native.codecPush(id, new U8(bytes[0], bytes[1], bytes[2])));
        // Lo que sigue al final del flujo es un error, pero despues de entregar lo bueno.
        if (native.codecTrailing(id)) throw new TE('Junk found after end of compressed data.');
      },
      flush(c) {
        give(c, native.codecFinish(id));
        native.codecFree(id);
      },
      cancel() { native.codecFree(id); },
    };
    pair(self, transformer);
    if (forget) apply(register, forget, [transformer, id]);
    set.add(self);
  };
  class CompressionStream {
    constructor(format) { compression(this, format, false, COMP); }
    get readable() { return side(this, COMP).t.readable; }
    get writable() { return side(this, COMP).t.writable; }
  }
  class DecompressionStream {
    constructor(format) { compression(this, format, true, DECOMP); }
    get readable() { return side(this, DECOMP).t.readable; }
    get writable() { return side(this, DECOMP).t.writable; }
  }

  // ---- Exposicion, como las interfaces de WebIDL ----
  // Esto corre al primer uso, con la pagina ya en marcha: ni los descriptores ni la tabla de clases
  // heredan de `Object.prototype`, donde ella puede haber puesto un `get` o un `then`.
  const classes = {
    __proto__: null,
    ByteLengthQueuingStrategy, CompressionStream, CountQueuingStrategy, DecompressionStream, ReadableByteStreamController,
    ReadableStream, ReadableStreamBYOBReader, ReadableStreamBYOBRequest, ReadableStreamDefaultController,
    ReadableStreamDefaultReader, TextDecoderStream, TextEncoderStream, TransformStream, TransformStreamDefaultController,
    WritableStream, WritableStreamDefaultController, WritableStreamDefaultWriter,
  };
  const enumerable = (o, skip) => {
    const keys = ownKeys(o);
    next: for (let i = 0; i < keys.length; i++) {
      const k = keys[i];
      if (typeof k !== 'string') continue;
      for (let j = 0; j < skip.length; j++) if (skip[j] === k) continue next;
      const d = Object.setPrototypeOf(gopd(o, k), null);
      d.enumerable = true;
      define(o, k, d);
    }
  };
  for (const name in classes) {
    const C = classes[name];
    define(C.prototype, Symbol.toStringTag, { __proto__: null, value: name, configurable: true });
    enumerable(C.prototype, ['constructor']);
    enumerable(C, ['length', 'name', 'prototype']);
    // Si la pagina ya puso otra cosa en ese nombre (o lo borro), se queda.
    const shown = gopd(g, name);
    if (shown !== undefined && Object.setPrototypeOf(shown, null).get !== undefined) define(g, name, { __proto__: null, value: C, writable: true, configurable: true, enumerable: false });
  }
  define(ReadableStream.prototype, symAsync, { __proto__: null, value: ReadableStream.prototype.values, writable: true, configurable: true, enumerable: false });

  // ---- Transferencia: cada extremo del flujo habla con el otro por un `MessagePort` ----
  const channel = () => {
    const c = new Channel(), ends = list();
    ends[0] = apply(port1, c, []);
    ends[1] = apply(port2, c, []);
    return ends;
  };
  const shut = port => apply(portClose, port, []);
  const send = (port, type, value) => { apply(portPost, port, [{ __proto__: null, type, value }]); };
  const listenPort = (port, message, error) => {
    apply(setOnMessage, port, [e => { message(apply(eventData, e, [])); }]);
    // No hay atributo `onmessageerror`: asignarlo llamaria a un setter que la pagina pusiera.
    apply(listen, port, ['messageerror', error]);
  };
  // Si el valor no se puede clonar, el otro lado recibe el fallo.
  const sendOrFail = (port, type, value) => {
    try { send(port, type, value); } catch (e) {
      try { send(port, 'error', e); } catch {}
      throw e;
    }
  };
  // Cierra tras avisar de que este lado cancela o aborta.
  const giveUp = (port, reason) => {
    try { sendOrFail(port, 'error', reason); } catch (e) { return rejected(e); } finally { shut(port); }
    return resolved(undefined);
  };
  const readableFromPort = port => {
    const s = createReadable(noop, () => { send(port, 'pull'); return resolved(undefined); }, reason => giveUp(port, reason), 0);
    const c = s.controller, open = () => s.state === 'readable' && !c.closeRequested;
    listenPort(port, data => {
      if (data.type === 'chunk') { if (open()) c.enqueue(data.value); return; }
      if (data.type === 'close') { if (open()) c.close(); }
      else c.fail(data.value);
      shut(port);
    }, () => { c.fail(new TE('The stream chunk could not be read')); shut(port); });
    return s;
  };
  const writableFromPort = port => {
    let waiting = deferred();
    const release = () => { if (waiting !== undefined) { waiting.resolve(undefined); waiting = undefined; } };
    const write = chunk => {
      waiting = waiting || done(undefined);
      return upon(waiting.promise, () => {
        waiting = deferred();
        try { sendOrFail(port, 'chunk', chunk); } catch (e) { shut(port); throw e; }
      });
    };
    const close = () => { send(port, 'close'); shut(port); return resolved(undefined); };
    const s = createWritable(noop, write, close, reason => giveUp(port, reason), 1, () => 1);
    listenPort(port, data => {
      if (data.type === 'error') s.controller.errorIfNeeded(data.value);
      release();
    }, () => { s.controller.errorIfNeeded(new TE('The stream could not be read')); shut(port); });
    return s;
  };
  const exportReadable = s => {
    const ends = channel();
    handled(pipe(s, writableFromPort(ends[0]), false, false, false, undefined));
    return ends[1];
  };
  const exportWritable = s => {
    const ends = channel();
    handled(pipe(readableFromPort(ends[0]), s, false, false, false, undefined));
    return ends[1];
  };
  // Lo que usa el clonado estructurado. Formas: 1 de lectura, 2 de escritura, 3 de transformacion.
  const transfers = {
    // 0 si no es un flujo; -1 si esta bloqueado.
    kind: v => {
      const r = RS.get(v), w = WS.get(v), t = TS.get(v);
      if (r !== undefined) return isLocked(r) ? -1 : 1;
      if (w !== undefined) return w.writer !== undefined ? -1 : 2;
      if (t !== undefined) return isLocked(t.readable) || t.writable.writer !== undefined ? -1 : 3;
      return 0;
    },
    export: v => {
      const r = RS.get(v), w = WS.get(v);
      if (r !== undefined) return [1, exportReadable(r)];
      if (w !== undefined) return [2, exportWritable(w)];
      const t = TS.get(v);
      return [3, exportReadable(t.readable), exportWritable(t.writable)];
    },
    import: (kind, ports) => {
      if (kind === 1) return readableFromPort(ports[0]).obj;
      if (kind === 2) return writableFromPort(ports[0]).obj;
      const obj = create(TransformStream.prototype);
      TS.set(obj, { obj, readable: readableFromPort(ports[0]), writable: writableFromPort(ports[1]) });
      return obj;
    },
  };

  // ---- Lo que usa el anfitrion (cuerpos de `fetch`, `Response`, `Blob`) ----
  // El flujo entero. La promesa y la caja `{ v }` con la que se cumple no llegan a la pagina:
  // selladas, ni un `then` de `Object.prototype` ni un `constructor` de `Promise.prototype` las ve.
  const readAll = stream => {
    const reader = acquireDefault(slots(RS, stream)), parts = list();
    let n = 0;
    return sealed(new P((ok, bad) => {
      const join = () => {
        releaseReader(reader);
        const out = new U8(n);
        let o = 0;
        for (let i = 0; i < parts.length; i++) {
          apply(taSet, out, [parts[i], o]);
          o += apply(taBytes, parts[i], []);
        }
        ok({ __proto__: null, v: out });
      };
      const chunk = value => {
        const v = viewOf(value);
        if (v === null || v.name !== 'Uint8Array') { bad(new TE('Response body stream chunk is not a Uint8Array')); return; }
        parts[parts.length] = new U8(v.buffer, v.offset, v.length);
        n += v.length;
        // Una microtarea por trozo: con muchos ya en cola no se anidan las llamadas.
        upon(resolved(undefined), step);
      };
      const step = () => {
        try {
          readerRead(reader, { __proto__: null, chunk, close: () => { try { join(); } catch (e) { bad(e); } }, error: bad });
        } catch (e) { bad(e); }
      };
      step();
    }));
  };
  const bodyReaders = { __proto__: null, text: resText, arrayBuffer: resArrayBuffer, json: resJson, blob: resBlob, bytes: resBytes, formData: resFormData };
  return {
    classes,
    streamTransfer: transfers,
    // Un flujo de bytes que alimenta el anfitrion.
    hostStream: () => createByteReadable(() => resolved(undefined), () => resolved(undefined)).obj,
    hostEnqueue: (stream, chunk) => {
      const c = slots(RS, stream).controller;
      // Lo que llega de la red tras cancelarlo la pagina se pierde.
      if (c.closeRequested || c.s.state !== 'readable') return;
      const v = viewOf(chunk), n = v.length;
      if (n === 0) return;
      c.enqueue(v);
      if (c.meter !== null) { c.meter.fed += n; c.report(); }
    },
    // Un flujo del anfitrion cuyo cuerpo aun llega de la peticion `id`: `taken(id, bytes)` cuenta lo que
    // ha salido hacia quien lee (lo que no se lee frena la descarga) y `cancelled(id)` avisa de que ya
    // no se quiere. Nada de esto llega a la pagina.
    hostPaced: (stream, id, taken, cancelled) => {
      const c = slots(RS, stream).controller;
      c.meter = { __proto__: null, id, fed: 0, taken };
      c.cancel = () => { cancelled(id); return resolved(undefined); };
    },
    hostClose: stream => {
      const c = slots(RS, stream).controller;
      if (c.s.state === 'readable' && !c.closeRequested) {
        c.close();
        if (c.s.state === 'closed' && c.pending.length > 0) c.respond(0);
      }
    },
    hostError: (stream, e) => slots(RS, stream).controller.fail(e),
    // 1: con lector; 2: ya se leyo o se cancelo.
    streamState: stream => {
      const s = slots(RS, stream);
      return (isLocked(s) ? 1 : 0) | (s.disturbed ? 2 : 0);
    },
    tee: stream => tee(slots(RS, stream)),
    // Para `EventSource`: una funcion que da el trozo siguiente sin pasar por nada de la pagina.
    hostReader: stream => {
      const reader = acquireDefault(slots(RS, stream));
      return () => sealed(new P((ok, bad) => readerRead(reader, {
        __proto__: null,
        chunk: value => ok({ __proto__: null, done: false, value }),
        close: () => ok({ __proto__: null, done: true }),
        error: bad,
      })));
    },
    // Para Cache Storage (`read_boxed`): los bytes en una caja sin prototipo.
    boxStream: stream => sealed(upon(readAll(stream), box => ({ __proto__: null, v: apply(taBuffer, box.v, []) }))),
    consumeStream: (stream, method, headers) => {
      const f = bodyReaders[method];
      // La del `Response` de dentro solo sirve para cumplir la que ve la pagina.
      return upon(readAll(stream), box => sealed(apply(f, new Resp(box.v, { __proto__: null, headers }), [])));
    },
  };
})
