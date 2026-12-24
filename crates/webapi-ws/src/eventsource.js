// EventSource (Server-Sent Events) sobre `fetch` con cuerpo en streaming. Vale en ventanas y
// workers: no necesita nada del integrador mas alla de `fetch`. La conexion se pide en modo
// `cors`, sin cache, con `Last-Event-ID` si ya se recibio algun identificador, y se
// restablece sola tras `retry` milisegundos cuando el servidor la corta.
(lazy, ran, refused) => {
  'use strict';
  const g = globalThis, P = Promise, apply = Reflect.apply, construct = Reflect.construct, dp = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor;
  // Todo lo que se llama despues de que la pagina haya corrido se toma ahora.
  const call = f => (o, ...a) => apply(f, o, a), read = (C, k) => call(gopd(C.prototype, k).get);
  const Str = String, TE = TypeError, WM = WeakMap, toInt = parseInt, encode = encodeURIComponent, decodeEscapes = unescape;
  const split = call(Str.prototype.split), trim = call(Str.prototype.trim), lower = call(Str.prototype.toLowerCase), codeAt = call(Str.prototype.charCodeAt);
  const slice = call(Str.prototype.slice), find = call(Str.prototype.indexOf), endsWith = call(Str.prototype.endsWith), exec = call(RegExp.prototype.exec);
  const getState = call(WeakMap.prototype.get), setState = call(WeakMap.prototype.set);
  const href = read(g.URL, 'href'), protocolOf = read(g.URL, 'protocol');
  const signalOf = read(g.AbortController, 'signal'), abort = call(g.AbortController.prototype.abort), decode = call(g.TextDecoder.prototype.decode);
  const statusOf = read(g.Response, 'status'), headersOf = read(g.Response, 'headers'), bodyOf = read(g.Response, 'body');
  const header = call(g.Headers.prototype.get);
  // Para esperar una promesa sin que se consulte `Promise.prototype.constructor` de la pagina.
  const plain = p => dp(p, 'constructor', { __proto__: null, value: P });
  const ET = g.EventTarget, addListener = ET.prototype.addEventListener;
  const doFetch = g.fetch, URLc = g.URL, AC = g.AbortController, TD = g.TextDecoder, DE = g.DOMException;
  const setT = g.setTimeout, clearT = g.clearTimeout;
  const gopn = Object.getOwnPropertyDescriptor, setProto = Object.setPrototypeOf, toStringTag = Symbol.toStringTag;
  // El cuerpo se lee con un enganche de los flujos: tomar aqui sus metodos cargaria su modulo.
  const nativeFire = g.__rsm_fire, nativeResolve = g.__rsm_resolve, nativeReader = g.__rsm_reader, nativeStops = g.__rsm_stops;
  const nativeSource = g.__rsm_source, nativeOpen = g.__rsm_open;
  delete g.__rsm_source;
  delete g.__rsm_open;
  delete g.__rsm_stops;
  delete g.__rsm_reader;
  delete g.__rsm_fire;
  delete g.__rsm_resolve;
  // Cabecera con los bytes UTF-8 del texto, como la lleva Last-Event-ID.
  const utf8Header = s => decodeEscapes(encode(s));
  const CONNECTING = 0, OPEN = 1, CLOSED = 2;
  // Valor de `retry` hasta que el servidor diga otro.
  const DEFAULT_RETRY = 3000;
  // Una linea o un evento mas largos que esto cortan la conexion definitivamente.
  const MAX_PENDING = 16 << 20;
  // La clase, al primer uso.
  let built;
  const build = () => {
    const ST = new WM();
    const st = o => { const s = getState(ST, o); if (!s) throw new TE('Illegal invocation'); return s; };
    const essence = v => lower(trim(split(Str(v === null ? '' : v), ';')[0]));

    const fire = (es, s, type) => { try { nativeFire(es, 'event', type); } catch (e) { /* los oyentes no rompen la conexion */ } };

    const fail = (es, s) => {
      if (s.ready === CLOSED) return;
      s.ready = CLOSED;
      if (s.ac) { try { abort(s.ac); } catch (e) {} }
      if (s.timer !== null) { clearT(s.timer); s.timer = null; }
      fire(es, s, 'error');
    };

    const reestablish = (es, s) => {
      if (s.ready === CLOSED) return;
      s.ready = CONNECTING;
      fire(es, s, 'error');
      if (s.ready === CLOSED) return;
      s.timer = setT(() => { s.timer = null; connect(es, s); }, s.retry);
    };

    const dispatchEvent = (es, s) => {
      s.lastId = s.idBuf;
      if (s.data === '') { s.type = ''; return; }
      const data = endsWith(s.data, '\n') ? slice(s.data, 0, -1) : s.data;
      const type = s.type === '' ? 'message' : s.type;
      s.data = '';
      s.type = '';
      if (s.ready === CLOSED) return;
      try { nativeFire(es, 'message', type, data, s.lastId); } catch (e) { /* los oyentes no rompen la conexion */ }
    };

    const line = (es, s, l) => {
      if (l === '') { dispatchEvent(es, s); return; }
      if (codeAt(l, 0) === 58) return;
      let name = l, value = '';
      const i = find(l, ':');
      if (i >= 0) {
        name = slice(l, 0, i);
        value = slice(l, i + 1);
        if (codeAt(value, 0) === 32) value = slice(value, 1);
      }
      switch (name) {
        case 'event': s.type = value; break;
        case 'data': s.data += value + '\n'; break;
        case 'id': if (find(value, '\0') < 0) s.idBuf = value; break;
        case 'retry': if (value !== '' && exec(/^[0-9]+$/, value) !== null) { const n = toInt(value, 10); if (n <= 2147483647) s.retry = n; } break;
        default: break;
      }
    };

    // Texto que llega por trozos: las lineas acaban en CR, LF o CRLF (que puede partirse).
    const feed = (es, s, text) => {
      let buf = s.buf + text, start = 0;
      if (s.skipLF) {
        if (codeAt(buf, 0) === 10) start = 1;
        s.skipLF = false;
      }
      for (let i = start; i < buf.length; i++) {
        const c = codeAt(buf, i);
        if (c !== 10 && c !== 13) continue;
        line(es, s, slice(buf, start, i));
        if (s.ready === CLOSED) return;
        if (c === 13) {
          if (i + 1 < buf.length) { if (codeAt(buf, i + 1) === 10) i++; } else s.skipLF = true;
        }
        start = i + 1;
      }
      s.buf = slice(buf, start);
      if (s.buf.length > MAX_PENDING || s.data.length > MAX_PENDING) fail(es, s);
    };

    const pump = async (es, s, ac, resp) => {
      const next = nativeReader(bodyOf(resp));
      const dec = new TD('utf-8');
      for (;;) {
        let r;
        try { r = await next(); } catch (e) { break; }
        if (s.ac !== ac || s.ready === CLOSED) return;
        if (r.done) break;
        feed(es, s, decode(dec, r.value, { __proto__: null, stream: true }));
        if (s.ready === CLOSED) return;
      }
      if (s.ac !== ac || s.ready === CLOSED) return;
      if (nativeStops() !== s.stops) fail(es, s);
      else reestablish(es, s);
    };

    const connect = (es, s) => {
      if (s.ready === CLOSED) return;
      const ac = new AC();
      s.ac = ac;
      s.stops = nativeStops();
      s.buf = ''; s.data = ''; s.type = ''; s.idBuf = s.lastId; s.skipLF = false;
      const headers = { __proto__: null, 'Accept': 'text/event-stream' };
      if (s.lastId !== '') headers['Last-Event-ID'] = utf8Header(s.lastId);
      let p;
      try {
        p = doFetch(s.url, { __proto__: null, method: 'GET', headers, mode: 'cors', credentials: s.creds ? 'include' : 'same-origin', cache: 'no-store', redirect: 'follow', signal: signalOf(ac) });
      } catch (e) { fail(es, s); return; }
      answer(es, s, ac, p);
    };

    // Con `await` y no con `then`: la pagina no recibe las funciones que lo siguen.
    const answer = async (es, s, ac, p) => {
      let resp;
      try { resp = await plain(p); } catch (e) {
        if (s.ac !== ac || s.ready === CLOSED) return;
        // Negada por la CSP (`connect-src`) o parada con `window.stop()`: no se reintenta.
        if ((e && e.message === refused) || nativeStops() !== s.stops) { fail(es, s); return; }
        reestablish(es, s);
        return;
      }
      if (s.ac !== ac || s.ready === CLOSED) return;
      if (statusOf(resp) !== 200 || essence(header(headersOf(resp), 'content-type')) !== 'text/event-stream' || !bodyOf(resp)) {
        // Un fallo de red se reintenta; una respuesta que no es un flujo de eventos, no.
        fail(es, s);
        return;
      }
      // El origen de los eventos es el de la URL final, tras las redirecciones: lo lee Rust de la
      // respuesta, y sin una venida de la red no se abre.
      let opened = false;
      try { opened = nativeOpen(es, resp); } catch (e) { /* no es una respuesta */ }
      if (!opened) { fail(es, s); return; }
      s.ready = OPEN;
      fire(es, s, 'open');
      if (s.ready === CLOSED) return;
      pump(es, s, ac, resp);
    };

    class EventSource extends ET {
      constructor(url, init) {
        if (arguments.length < 1) throw new TE("Failed to construct 'EventSource': 1 argument required, but only 0 present.");
        // Sin `super()`: la pagina puede cambiar el prototipo de la clase y elegir que objeto
        // devuelve, y ese recibiria eventos de confianza.
        const es = construct(ET, [], new.target);
        let creds = false;
        if (init !== undefined && init !== null) {
          if (typeof init !== 'object' && typeof init !== 'function') throw new TE("Failed to construct 'EventSource': The provided value is not of type 'EventSourceInit'.");
          creds = !!init.withCredentials;
        }
        // Con la codificacion del documento en la consulta ("encoding-parse a URL").
        const resolved = nativeResolve(Str(url));
        let u;
        try { u = new URLc(resolved === null ? Str(url) : resolved); } catch (e) { throw new DE("Failed to construct 'EventSource': Cannot parse URL '" + Str(url) + "'.", 'SyntaxError'); }
        const scheme = protocolOf(u);
        const s = { url: href(u), creds, ready: CONNECTING, retry: DEFAULT_RETRY, lastId: '', idBuf: '', ac: null, stops: 0, timer: null, buf: '', data: '', type: '', skipLF: false, handlers: { __proto__: null, open: null, message: null, error: null }, wired: { __proto__: null } };
        setState(ST, es, s);
        nativeSource(es);
        // Solo http(s), data y blob se piden; lo demas es un error de red, sin reintentos.
        if (scheme !== 'http:' && scheme !== 'https:' && scheme !== 'data:' && scheme !== 'blob:') {
          s.timer = setT(() => { s.timer = null; fail(es, s); }, 0);
        } else {
          connect(es, s);
        }
        return es;
      }
      get url() { return st(this).url; }
      get withCredentials() { return st(this).creds; }
      get readyState() { return st(this).ready; }
      close() {
        const s = st(this);
        s.ready = CLOSED;
        if (s.ac) { try { abort(s.ac); } catch (e) {} }
        if (s.timer !== null) { clearT(s.timer); s.timer = null; }
      }
    }

    const HANDLERS = ['open', 'message', 'error'];
    for (let i = 0; i < HANDLERS.length; i++) {
      const name = HANDLERS[i];
      dp(EventSource.prototype, 'on' + name, {
        __proto__: null,
        enumerable: true, configurable: true,
        get() { return st(this).handlers[name]; },
        set(v) {
          const s = st(this);
          const h = (typeof v === 'function' || (typeof v === 'object' && v !== null)) ? v : null;
          s.handlers[name] = h;
          if (h !== null && !s.wired[name]) {
            s.wired[name] = true;
            apply(addListener, this, [name, function (ev) {
              const cur = s.handlers[name];
              if (typeof cur === 'function') apply(cur, this, [ev]);
            }]);
          }
        },
      });
    }
    const CONSTANTS = ['CONNECTING', 'OPEN', 'CLOSED'];
    for (let i = 0; i < CONSTANTS.length; i++) {
      const d = { __proto__: null, value: i, enumerable: true, writable: false, configurable: false };
      dp(EventSource, CONSTANTS[i], d);
      dp(EventSource.prototype, CONSTANTS[i], d);
    }
    const MEMBERS = ['url', 'withCredentials', 'readyState', 'close'];
    for (let i = 0; i < MEMBERS.length; i++) {
      const d = setProto(gopn(EventSource.prototype, MEMBERS[i]), null);
      d.enumerable = true;
      dp(EventSource.prototype, MEMBERS[i], d);
    }
    dp(EventSource.prototype, toStringTag, { __proto__: null, value: 'EventSource', configurable: true });
    ran('eventsource', { __proto__: null, EventSource });
    return EventSource;
  };
  lazy(g, 'EventSource', () => built || (built = build()));
}
