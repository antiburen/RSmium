// EventSource (Server-Sent Events) sobre `fetch` con cuerpo en streaming. Vale en ventanas y
// workers: no necesita nada del integrador mas alla de `fetch`. La conexion se pide en modo
// `cors`, sin cache, con `Last-Event-ID` si ya se recibio algun identificador, y se
// restablece sola tras `retry` milisegundos cuando el servidor la corta.
(() => {
  'use strict';
  const g = globalThis, P = Promise, apply = Reflect.apply, then = P.prototype.then;
  const ET = g.EventTarget, addListener = ET.prototype.addEventListener;
  const doFetch = g.fetch, URLc = g.URL, AC = g.AbortController, TD = g.TextDecoder, DE = g.DOMException;
  const setT = g.setTimeout, clearT = g.clearTimeout;
  const nativeFire = g.__rsm_fire, nativeResolve = g.__rsm_resolve;
  delete g.__rsm_fire;
  delete g.__rsm_resolve;
  // Cabecera con los bytes UTF-8 del texto, como la lleva Last-Event-ID.
  const utf8Header = s => unescape(encodeURIComponent(s));
  const CONNECTING = 0, OPEN = 1, CLOSED = 2;
  // Valor de `retry` hasta que el servidor diga otro.
  const DEFAULT_RETRY = 3000;
  // Una linea o un evento mas largos que esto cortan la conexion definitivamente.
  const MAX_PENDING = 16 << 20;
  const ST = new WeakMap();
  const st = o => { const s = ST.get(o); if (!s) throw new TypeError('Illegal invocation'); return s; };
  const essence = v => String(v === null ? '' : v).split(';')[0].trim().toLowerCase();

  const fire = (es, s, type) => { try { nativeFire(es, 'event', type); } catch (e) { /* los oyentes no rompen la conexion */ } };

  const fail = (es, s) => {
    if (s.ready === CLOSED) return;
    s.ready = CLOSED;
    if (s.ac) { try { s.ac.abort(); } catch (e) {} }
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
    const data = s.data.endsWith('\n') ? s.data.slice(0, -1) : s.data;
    const type = s.type === '' ? 'message' : s.type;
    s.data = '';
    s.type = '';
    if (s.ready === CLOSED) return;
    try { nativeFire(es, 'message', type, data, s.origin, s.lastId); } catch (e) { /* los oyentes no rompen la conexion */ }
  };

  const line = (es, s, l) => {
    if (l === '') { dispatchEvent(es, s); return; }
    if (l.charCodeAt(0) === 58) return;
    let name = l, value = '';
    const i = l.indexOf(':');
    if (i >= 0) {
      name = l.slice(0, i);
      value = l.slice(i + 1);
      if (value.charCodeAt(0) === 32) value = value.slice(1);
    }
    switch (name) {
      case 'event': s.type = value; break;
      case 'data': s.data += value + '\n'; break;
      case 'id': if (value.indexOf('\0') < 0) s.idBuf = value; break;
      case 'retry': if (value !== '' && /^[0-9]+$/.test(value)) { const n = parseInt(value, 10); if (n <= 2147483647) s.retry = n; } break;
      default: break;
    }
  };

  // Texto que llega por trozos: las lineas acaban en CR, LF o CRLF (que puede partirse).
  const feed = (es, s, text) => {
    let buf = s.buf + text, start = 0;
    if (s.skipLF) {
      if (buf.charCodeAt(0) === 10) start = 1;
      s.skipLF = false;
    }
    for (let i = start; i < buf.length; i++) {
      const c = buf.charCodeAt(i);
      if (c !== 10 && c !== 13) continue;
      line(es, s, buf.slice(start, i));
      if (s.ready === CLOSED) return;
      if (c === 13) {
        if (i + 1 < buf.length) { if (buf.charCodeAt(i + 1) === 10) i++; } else s.skipLF = true;
      }
      start = i + 1;
    }
    s.buf = buf.slice(start);
    if (s.buf.length > MAX_PENDING || s.data.length > MAX_PENDING) fail(es, s);
  };

  const pump = async (es, s, ac, resp) => {
    const reader = resp.body.getReader();
    // Al cortar la conexion la promesa closed se rechaza: nadie la espera.
    try { apply(then, reader.closed, [undefined, () => {}]); } catch (e) { /* sin closed */ }
    const dec = new TD('utf-8');
    for (;;) {
      let r;
      try { r = await reader.read(); } catch (e) { break; }
      if (s.ac !== ac || s.ready === CLOSED) return;
      if (r.done) break;
      feed(es, s, dec.decode(r.value, { stream: true }));
      if (s.ready === CLOSED) return;
    }
    if (s.ac !== ac || s.ready === CLOSED) return;
    reestablish(es, s);
  };

  const connect = (es, s) => {
    if (s.ready === CLOSED) return;
    const ac = new AC();
    s.ac = ac;
    s.buf = ''; s.data = ''; s.type = ''; s.idBuf = s.lastId; s.skipLF = false;
    const headers = { __proto__: null, 'Accept': 'text/event-stream' };
    if (s.lastId !== '') headers['Last-Event-ID'] = utf8Header(s.lastId);
    let p;
    try {
      p = doFetch(s.url, { __proto__: null, method: 'GET', headers, mode: 'cors', credentials: s.creds ? 'include' : 'same-origin', cache: 'no-store', redirect: 'follow', signal: ac.signal });
    } catch (e) { fail(es, s); return; }
    // Con el `then` de fabrica: la pagina no recibe estas funciones.
    apply(then, p, [resp => {
      if (s.ac !== ac || s.ready === CLOSED) return;
      if (resp.status !== 200 || essence(resp.headers.get('content-type')) !== 'text/event-stream' || !resp.body) {
        // Un fallo de red se reintenta; una respuesta que no es un flujo de eventos, no.
        fail(es, s);
        return;
      }
      // El origen de los eventos es el de la URL final, tras las redirecciones.
      if (typeof resp.url === 'string' && resp.url !== '') { try { s.origin = new URLc(resp.url).origin; } catch (e) { /* se queda el de la URL pedida */ } }
      s.ready = OPEN;
      fire(es, s, 'open');
      if (s.ready === CLOSED) return;
      pump(es, s, ac, resp);
    }, (e) => {
      if (s.ac !== ac || s.ready === CLOSED) return;
      // Negada por la CSP (`connect-src`): no se reintenta.
      if (e && e.message === '__RSM_CSP_FETCH_ERROR__') { fail(es, s); return; }
      reestablish(es, s);
    }]);
  };

  class EventSource extends ET {
    constructor(url, init) {
      if (arguments.length < 1) throw new TypeError("Failed to construct 'EventSource': 1 argument required, but only 0 present.");
      super();
      let creds = false;
      if (init !== undefined && init !== null) {
        if (typeof init !== 'object' && typeof init !== 'function') throw new TypeError("Failed to construct 'EventSource': The provided value is not of type 'EventSourceInit'.");
        creds = !!init.withCredentials;
      }
      // Con la codificacion del documento en la consulta ("encoding-parse a URL").
      const href = nativeResolve(String(url));
      let u;
      try { u = new URLc(href === null ? String(url) : href); } catch (e) { throw new DE("Failed to construct 'EventSource': Cannot parse URL '" + String(url) + "'.", 'SyntaxError'); }
      const s = { url: u.href, origin: u.origin, creds, ready: CONNECTING, retry: DEFAULT_RETRY, lastId: '', idBuf: '', ac: null, timer: null, buf: '', data: '', type: '', skipLF: false, handlers: { __proto__: null, open: null, message: null, error: null }, wired: { __proto__: null } };
      ST.set(this, s);
      // Solo http(s), data y blob se piden; lo demas es un error de red, sin reintentos.
      if (u.protocol !== 'http:' && u.protocol !== 'https:' && u.protocol !== 'data:' && u.protocol !== 'blob:') {
        s.timer = setT(() => { s.timer = null; fail(this, s); }, 0);
      } else {
        connect(this, s);
      }
    }
    get url() { return st(this).url; }
    get withCredentials() { return st(this).creds; }
    get readyState() { return st(this).ready; }
    close() {
      const s = st(this);
      s.ready = CLOSED;
      if (s.ac) { try { s.ac.abort(); } catch (e) {} }
      if (s.timer !== null) { clearT(s.timer); s.timer = null; }
    }
  }

  for (const name of ['open', 'message', 'error']) {
    Object.defineProperty(EventSource.prototype, 'on' + name, {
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
  for (const [k, v] of [['CONNECTING', CONNECTING], ['OPEN', OPEN], ['CLOSED', CLOSED]]) {
    const d = { value: v, enumerable: true, writable: false, configurable: false };
    Object.defineProperty(EventSource, k, d);
    Object.defineProperty(EventSource.prototype, k, d);
  }
  for (const k of ['url', 'withCredentials', 'readyState', 'close']) {
    const d = Object.getOwnPropertyDescriptor(EventSource.prototype, k);
    d.enumerable = true;
    Object.defineProperty(EventSource.prototype, k, d);
  }
  Object.defineProperty(EventSource.prototype, Symbol.toStringTag, { value: 'EventSource', configurable: true });
  Object.defineProperty(g, 'EventSource', { value: EventSource, writable: true, configurable: true, enumerable: false });
})();
