// WritableStream, TransformStream, TextDecoderStream y TextEncoderStream, y `pipeTo`,
// `pipeThrough` y `tee` de ReadableStream, sobre el ReadableStream basico de `data.rs`.
// Contrapresion minima: cada escritura espera a la anterior y `ready` no espera a nada.
(() => {
  'use strict';
  const g = globalThis, P = Promise, apply = Reflect.apply, TE = TypeError;
  const def = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: false });
  const tag = (C, name) => Object.defineProperty(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
  const RS = g.ReadableStream, RSp = RS.prototype, RDp = g.ReadableStreamDefaultReader.prototype;
  const getReader = RSp.getReader, lockedGet = Object.getOwnPropertyDescriptor(RSp, 'locked').get;
  const rRead = RDp.read, rRelease = RDp.releaseLock, rCancel = RDp.cancel;
  const RC = g.ReadableStreamDefaultController.prototype;
  const rcEnqueue = RC.enqueue, rcClose = RC.close, rcError = RC.error, rcSize = Object.getOwnPropertyDescriptor(RC, 'desiredSize').get;
  const quiet = p => { p.then(undefined, () => {}); return p; };
  const method = (o, k) => {
    const f = o[k];
    if (f === undefined || f === null) return undefined;
    if (typeof f !== 'function') throw new TE(`'${k}' is not a function`);
    return f;
  };
  const invoke = (o, k, args) => { const f = method(o, k); return f ? apply(f, o, args) : undefined; };
  const later = (o, k, args) => { try { return P.resolve(invoke(o, k, args)); } catch (e) { return P.reject(e); } };
  const deferred = () => { let res, rej; const p = new P((a, b) => { res = a; rej = b; }); quiet(p); return { p, res, rej }; };

  // ---- WritableStream ----
  const WS = new WeakMap(), WW = new WeakMap(), WC = new WeakMap();
  const ws = o => { const s = WS.get(o); if (!s) throw new TE('Illegal invocation'); return s; };
  const fail = (s, e) => {
    if (s.state === 'errored' || s.state === 'closed') return;
    s.state = 'errored';
    s.error = e;
    if (s.signal) s.signal.abort(e);
    if (s.writer) { s.writer.closed.rej(e); s.writer.ready = quiet(P.reject(e)); }
  };
  const write = (s, chunk) => {
    if (s.state === 'errored') return P.reject(s.error);
    if (s.state !== 'writable' || s.closing) return P.reject(new TE('Cannot write to a closing or closed stream'));
    s.pending++;
    const p = s.chain.then(() => { if (s.state === 'errored') throw s.error; return later(s.sink, 'write', [chunk, s.ctl]); });
    s.chain = p.then(() => { s.pending--; }, e => { s.pending--; fail(s, e); });
    return p.then(() => undefined);
  };
  const close = s => {
    if (s.state !== 'writable' || s.closing) return P.reject(new TE('Cannot close a closing, closed or errored stream'));
    s.closing = true;
    const p = s.chain.then(() => { if (s.state === 'errored') throw s.error; return later(s.sink, 'close', []); }).then(
      () => { if (s.state !== 'errored') { s.state = 'closed'; if (s.writer) s.writer.closed.res(); } },
      e => { fail(s, e); throw e; },
    );
    s.chain = quiet(p);
    return p;
  };
  const abort = (s, r) => {
    if (s.state === 'closed' || s.state === 'errored') return P.resolve();
    fail(s, r);
    return later(s.sink, 'abort', [r]).then(() => undefined);
  };
  class WritableStreamDefaultController {
    constructor() { throw new TE('Illegal constructor'); }
    error(e) { const s = WC.get(this); if (!s) throw new TE('Illegal invocation'); if (s.state === 'writable') fail(s, e); }
    get signal() { const s = WC.get(this); if (!s) throw new TE('Illegal invocation'); return s.signal ? s.signal.signal : undefined; }
  }
  class WritableStream {
    constructor(sink = undefined, strategy = undefined) {
      if (sink !== undefined && sink !== null && typeof sink !== 'object' && typeof sink !== 'function') throw new TE("Failed to construct 'WritableStream': parameter 1 is not an object.");
      sink = sink == null ? {} : sink;
      if (sink.type !== undefined) throw new RangeError('Invalid type is specified');
      void strategy;
      const ctl = Object.create(WritableStreamDefaultController.prototype);
      const s = { state: 'writable', sink, ctl, chain: null, writer: null, error: undefined, pending: 0, closing: false, signal: typeof g.AbortController === 'function' ? new g.AbortController() : null };
      WS.set(this, s);
      WC.set(ctl, s);
      const start = invoke(sink, 'start', [ctl]);
      s.chain = P.resolve(start).then(() => {}, e => { fail(s, e); });
    }
    get locked() { return ws(this).writer !== null; }
    getWriter() { return new WritableStreamDefaultWriter(this); }
    abort(r) { let s; try { s = ws(this); } catch (e) { return P.reject(e); } if (s.writer) return P.reject(new TE('Cannot abort a locked stream')); return abort(s, r); }
    close() { let s; try { s = ws(this); } catch (e) { return P.reject(e); } if (s.writer) return P.reject(new TE('Cannot close a locked stream')); return close(s); }
  }
  const ww = o => { const w = WW.get(o); if (!w) throw new TE('Illegal invocation'); return w; };
  const own = (o, f) => { let w; try { w = ww(o); } catch (e) { return P.reject(e); } if (!w.s) return P.reject(new TE('This writer has been released')); return f(w.s); };
  class WritableStreamDefaultWriter {
    constructor(stream) {
      const s = ws(stream);
      if (s.writer) throw new TE("Failed to construct 'WritableStreamDefaultWriter': Cannot create writer when WritableStream is locked");
      const w = { s, closed: deferred(), ready: P.resolve() };
      if (s.state === 'closed') w.closed.res();
      if (s.state === 'errored') { w.closed.rej(s.error); w.ready = quiet(P.reject(s.error)); }
      WW.set(this, w);
      s.writer = w;
    }
    get closed() { return ww(this).closed.p; }
    get ready() { return ww(this).ready; }
    get desiredSize() {
      const w = ww(this);
      if (!w.s) throw new TE('This writer has been released');
      return w.s.state === 'errored' ? null : w.s.state === 'closed' ? 0 : 1 - w.s.pending;
    }
    write(chunk) { return own(this, s => write(s, chunk)); }
    close() { return own(this, close); }
    abort(r) { return own(this, s => abort(s, r)); }
    releaseLock() {
      const w = ww(this);
      if (!w.s) return;
      const e = new TE('This writer has been released');
      w.closed.rej(e);
      w.closed = deferred();
      w.closed.rej(e);
      w.s.writer = null;
      w.s = null;
    }
  }

  // ---- TransformStream ----
  const TS = new WeakMap(), TC = new WeakMap();
  const ts = o => { const t = TS.get(o); if (!t) throw new TE('Illegal invocation'); return t; };
  const tc = o => { const t = TC.get(o); if (!t) throw new TE('Illegal invocation'); return t; };
  const terminate = (t, e) => { t.done = true; fail(WS.get(t.writable), e); };
  class TransformStreamDefaultController {
    constructor() { throw new TE('Illegal constructor'); }
    enqueue(chunk) { const t = tc(this); if (t.done) throw new TE('Cannot enqueue to a terminated stream'); apply(rcEnqueue, t.rc, [chunk]); }
    error(e) { const t = tc(this); if (!t.done) apply(rcError, t.rc, [e]); terminate(t, e); }
    terminate() { const t = tc(this); if (!t.done) apply(rcClose, t.rc, []); terminate(t, new TE('The transform stream has been terminated')); }
    get desiredSize() { const t = tc(this); return t.done ? 0 : apply(rcSize, t.rc, []); }
  }
  class TransformStream {
    constructor(transformer = undefined, ws = undefined, rs = undefined) {
      const tr = transformer == null ? {} : transformer;
      if (tr.readableType !== undefined) throw new RangeError('Invalid readableType specified');
      if (tr.writableType !== undefined) throw new RangeError('Invalid writableType specified');
      void ws; void rs;
      const ctl = Object.create(TransformStreamDefaultController.prototype);
      const t = { rc: null, readable: null, writable: null, done: false };
      t.readable = new RS({
        start(c) { t.rc = c; },
        cancel(r) { if (!t.done) terminate(t, r); return later(tr, 'cancel', [r]); },
      });
      t.writable = new WritableStream({
        start: () => invoke(tr, 'start', [ctl]),
        write: chunk => {
          if (t.done) throw new TE('The transform stream has been terminated');
          return method(tr, 'transform') ? invoke(tr, 'transform', [chunk, ctl]) : apply(rcEnqueue, t.rc, [chunk]);
        },
        close: () => later(tr, 'flush', [ctl]).then(
          () => { if (!t.done) { t.done = true; apply(rcClose, t.rc, []); } },
          e => { if (!t.done) { t.done = true; apply(rcError, t.rc, [e]); } throw e; },
        ),
        abort: r => { if (!t.done) { t.done = true; apply(rcError, t.rc, [r]); } },
      });
      TS.set(this, t);
      TC.set(ctl, t);
    }
    get readable() { return ts(this).readable; }
    get writable() { return ts(this).writable; }
  }

  // ---- Tuberias ----
  function pipeTo(dest, options = undefined) {
    let s;
    try {
      if (!(this instanceof RS)) throw new TE('Illegal invocation');
      s = WS.get(dest);
      if (!s) throw new TE("Failed to execute 'pipeTo' on 'ReadableStream': parameter 1 is not of type 'WritableStream'.");
      if (apply(lockedGet, this, [])) throw new TE("Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe a locked stream");
      if (s.writer) throw new TE("Failed to execute 'pipeTo' on 'ReadableStream': Cannot pipe to a locked stream");
    } catch (e) {
      return P.reject(e);
    }
    const o = options == null ? {} : options;
    const preventClose = !!o.preventClose, preventAbort = !!o.preventAbort, preventCancel = !!o.preventCancel, signal = o.signal;
    const reader = apply(getReader, this, []);
    const writer = new WritableStreamDefaultWriter(dest);
    return new P((resolve, reject) => {
      let over = false;
      const finish = (e, bad) => {
        if (over) return;
        over = true;
        try { apply(rRelease, reader, []); } catch { /* ya liberado */ }
        writer.releaseLock();
        if (bad) reject(e); else resolve();
      };
      if (signal) {
        const stop = () => {
          const r = signal.reason;
          const all = [];
          if (!preventAbort) all.push(abort(s, r));
          if (!preventCancel) all.push(apply(rCancel, reader, [r]));
          P.all(all).then(() => finish(r, true), e => finish(e, true));
        };
        if (signal.aborted) { stop(); return; }
        signal.addEventListener('abort', stop, { once: true });
      }
      const step = () => {
        if (over) return;
        apply(rRead, reader, []).then(
          x => {
            if (over) return;
            if (x.done) {
              if (preventClose) finish();
              else close(s).then(() => finish(), e => finish(e, true));
              return;
            }
            write(s, x.value).then(step, e => {
              if (!preventCancel) quiet(apply(rCancel, reader, [e]));
              finish(e, true);
            });
          },
          e => {
            if (!preventAbort) quiet(abort(s, e));
            finish(e, true);
          },
        );
      };
      step();
    });
  }
  def(RSp, 'pipeTo', pipeTo);
  def(RSp, 'pipeThrough', function pipeThrough(transform, options = undefined) {
    if (!(this instanceof RS)) throw new TE('Illegal invocation');
    const { writable, readable } = transform == null ? {} : transform;
    if (!WS.has(writable)) throw new TE("Failed to execute 'pipeThrough' on 'ReadableStream': Failed to read the 'writable' property from 'ReadableWritablePair'.");
    if (!(readable instanceof RS)) throw new TE("Failed to execute 'pipeThrough' on 'ReadableStream': Failed to read the 'readable' property from 'ReadableWritablePair'.");
    if (apply(lockedGet, this, [])) throw new TE("Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe a locked stream");
    if (WS.get(writable).writer) throw new TE("Failed to execute 'pipeThrough' on 'ReadableStream': Cannot pipe to a locked stream");
    quiet(apply(pipeTo, this, [writable, options]));
    return readable;
  });
  def(RSp, 'tee', function tee() {
    if (!(this instanceof RS)) throw new TE('Illegal invocation');
    const reader = apply(getReader, this, []);
    const c = [null, null], gone = [false, false], reasons = [undefined, undefined];
    let reading = false, ended = false;
    const live = i => !gone[i] && !ended;
    const pull = () => {
      if (reading || ended) return;
      reading = true;
      apply(rRead, reader, []).then(
        x => {
          reading = false;
          if (x.done) {
            ended = true;
            for (let i = 0; i < 2; i++) if (!gone[i]) apply(rcClose, c[i], []);
            return;
          }
          for (let i = 0; i < 2; i++) if (live(i)) apply(rcEnqueue, c[i], [x.value]);
          if ([0, 1].some(i => live(i) && apply(rcSize, c[i], []) > 0)) pull();
        },
        e => {
          ended = true;
          for (let i = 0; i < 2; i++) if (!gone[i]) apply(rcError, c[i], [e]);
        },
      );
    };
    const branch = i => new RS({
      start(ctl) { c[i] = ctl; },
      pull,
      cancel(r) {
        gone[i] = true;
        reasons[i] = r;
        if (gone[0] && gone[1] && !ended) { ended = true; return apply(rCancel, reader, [reasons]); }
        return undefined;
      },
    });
    return [branch(0), branch(1)];
  });

  // ---- Texto ----
  const TX = new WeakMap();
  const tx = o => { const x = TX.get(o); if (!x) throw new TE('Illegal invocation'); return x; };
  class TextDecoderStream {
    constructor(label = 'utf-8', options = undefined) {
      const dec = new g.TextDecoder(label, options);
      const t = new TransformStream({
        transform(chunk, c) {
          // `AllowSharedBufferSource`: tambien un SharedArrayBuffer. Lo demas lo rechaza `decode`,
          // que solo da por buena la ausencia de datos.
          if (chunk === undefined) throw new TE('The provided value is not of type \'(ArrayBuffer or ArrayBufferView)\'');
          const s = dec.decode(chunk, { stream: true });
          if (s) c.enqueue(s);
        },
        flush(c) { const s = dec.decode(); if (s) c.enqueue(s); },
      });
      TX.set(this, { dec, t });
    }
    get encoding() { return tx(this).dec.encoding; }
    get fatal() { return tx(this).dec.fatal; }
    get ignoreBOM() { return tx(this).dec.ignoreBOM; }
    get readable() { return tx(this).t.readable; }
    get writable() { return tx(this).t.writable; }
  }
  class TextEncoderStream {
    constructor() {
      const enc = new g.TextEncoder();
      let held = '';
      const t = new TransformStream({
        transform(chunk, c) {
          let s = held + String(chunk);
          held = '';
          const last = s.charCodeAt(s.length - 1);
          if (last >= 0xd800 && last <= 0xdbff) { held = s.slice(-1); s = s.slice(0, -1); }
          if (s) c.enqueue(enc.encode(s));
        },
        flush(c) { if (held) c.enqueue(enc.encode(held)); },
      });
      TX.set(this, { t });
    }
    get encoding() { tx(this); return 'utf-8'; }
    get readable() { return tx(this).t.readable; }
    get writable() { return tx(this).t.writable; }
  }

  const all = { WritableStream, WritableStreamDefaultWriter, WritableStreamDefaultController, TransformStream, TransformStreamDefaultController, TextDecoderStream, TextEncoderStream };
  for (const k in all) { tag(all[k], k); def(g, k, all[k]); }

  // Para el cuerpo de `Response` cuando la pagina ya tomo su flujo (`body`) sin leerlo:
  // `clone()` lo bifurca y `text()`, `json()`... lo leen entero.
  const tee = RSp.tee, U8 = Uint8Array, u8set = U8.prototype.set;
  const readAll = async s => {
    const r = apply(getReader, s, []), parts = [];
    let n = 0;
    for (;;) {
      const x = await apply(rRead, r, []);
      if (x.done) break;
      const v = x.value;
      parts[parts.length] = new U8(v.buffer, v.byteOffset, v.byteLength);
      n += v.byteLength;
    }
    apply(rRelease, r, []);
    const out = new U8(n);
    let o = 0;
    for (let i = 0; i < parts.length; i++) { apply(u8set, out, [parts[i], o]); o += parts[i].length; }
    return out;
  };
  let Resp = null;
  return {
    tee: s => apply(tee, s, []),
    // Para Cache Storage (`read_boxed`): los bytes en una caja sin prototipo.
    boxStream: async s => ({ __proto__: null, v: (await readAll(s)).buffer }),
    consumeStream: (s, m, headers) => {
      Resp = Resp || g.Response;
      const f = Resp.prototype[m];
      return readAll(s).then(b => apply(f, new Resp(b, { headers }), []));
    },
  };
})();
