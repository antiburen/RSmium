// `navigator.clipboard` y `ClipboardItem`, como en Chrome, con `text/plain`, `text/html` e
// `image/png`. Aqui estan los objetos, los errores y el saneado del HTML; lo que se puede hacer y
// el portapapeles los deciden `clipboard.rs` y, por encima, el proceso navegador (`N`). Las
// primitivas se capturan antes de que corra ningun script de la pagina.
(function (N) {
  'use strict';
  const g = globalThis, O = Object, dp = O.defineProperty, gopd = O.getOwnPropertyDescriptor, apply = Reflect.apply;
  const P = Promise, TE = TypeError, DOMEx = g.DOMException, BlobC = g.Blob, U8 = Uint8Array, DP = g.DOMParser, EventTargetC = g.EventTarget, NavigatorC = g.Navigator, Sym = Symbol;
  const then = P.prototype.then, all = P.all.bind(P), ownKeys = O.keys, freeze = O.freeze;
  const parse = DP.prototype.parseFromString, qsa = g.Document.prototype.querySelectorAll;
  const rootOf = gopd(g.Document.prototype, 'documentElement').get, outer = gopd(g.Element.prototype, 'outerHTML').get;
  const localName = gopd(g.Element.prototype, 'localName').get, attrNames = g.Element.prototype.getAttributeNames;
  const getAttr = g.Element.prototype.getAttribute, removeAttr = g.Element.prototype.removeAttribute, detach = g.Element.prototype.remove;
  const blobText = BlobC.prototype.text, blobBuffer = BlobC.prototype.arrayBuffer, blobType = gopd(BlobC.prototype, 'type').get;
  const M = new Map(), mGet = M.get, mSet = M.set, mDelete = M.delete;
  const WM = WeakMap, wmGet = WM.prototype.get, wmSet = WM.prototype.set;
  const test = RegExp.prototype.test, lower = String.prototype.toLowerCase, startsWith = String.prototype.startsWith, replace = String.prototype.replace;
  const SUPPORTED = ['text/plain', 'text/html', 'image/png'];
  const supported = t => t === 'text/plain' || t === 'text/html' || t === 'image/png';
  const MIME = /^(web )?[!#$%&'*+\-.^_`|~0-9A-Za-z]+\/[!#$%&'*+\-.^_`|~0-9A-Za-z]+([ \t]*;.*)?$/;
  // Elementos que se quitan del HTML que se escribe o se lee.
  const BAD = O.assign(O.create(null), { script: 1, noscript: 1, object: 1, embed: 1, applet: 1, frame: 1, frameset: 1, iframe: 1, base: 1, link: 1, template: 1, xmp: 1, plaintext: 1, noembed: 1, noframes: 1, portal: 1, foreignobject: 1 });
  const URL_ATTRS = O.assign(O.create(null), { href: 1, src: 1, action: 1, formaction: 1, 'xlink:href': 1, data: 1, background: 1, poster: 1 });
  const MAX_PENDING = 64;

  const run = f => new P((resolve, reject) => { try { resolve(f()); } catch (e) { reject(e); } });
  const map = (p, f, r) => apply(then, p, [f, r]);
  const fail = (method, message, name) => new DOMEx(`Failed to execute '${method}' on 'Clipboard': ${message}`, name || 'NotAllowedError');

  // Peticiones al navegador sin contestar.
  const pending = new Map();
  let next = 1;
  const ask = (method, start) => new P((resolve, reject) => {
    if (pending.size >= MAX_PENDING) return reject(fail(method, 'Too many requests are pending.'));
    const id = next++;
    apply(mSet, pending, [id, { method, resolve, reject }]);
    if (!start(id)) {
      apply(mDelete, pending, [id]);
      reject(fail(method, 'The data could not be written.', 'DataError'));
    }
  });
  // 0: hecho; 1: el usuario no lo permite; 2: no se admite; 3: sin el foco; 4: fallo.
  const reply = (id, status, text, html, png) => {
    const p = apply(mGet, pending, [id]);
    if (p === undefined) return;
    apply(mDelete, pending, [id]);
    if (status === 0) return p.resolve([text, html, png]);
    const read = p.method === 'read' || p.method === 'readText';
    const message = status === 3 ? 'Document is not focused.' : status === 4 ? 'The clipboard could not be accessed.' : `${read ? 'Read' : 'Write'} permission denied.`;
    p.reject(fail(p.method, message));
  };

  // Lo que impide la operacion antes de preguntar al navegador, con los mensajes de Chrome.
  const check = (write, method) => {
    const code = N.check(write);
    if (code === 1) throw fail(method, 'The Clipboard API has been blocked because of a permissions policy applied to the current document. See https://crbug.com/414348233 for more details.');
    if (code === 2) throw fail(method, 'Document is not focused.');
    if (code === 3) throw fail(method, 'Write permission denied.');
  };

  // Sin scripts, manejadores ni URL `javascript:`. Se repite hasta que volver a analizar el
  // resultado no lo cambia (mXSS); si no se estabiliza, no queda nada.
  const sanitizeOnce = html => {
    const doc = apply(parse, new DP(), [html, 'text/html']);
    const list = apply(qsa, doc, ['*']);
    for (let i = list.length - 1; i >= 0; i--) {
      const el = list[i];
      if (BAD[apply(lower, apply(localName, el, []), [])]) { apply(detach, el, []); continue; }
      const names = apply(attrNames, el, []);
      for (let j = 0; j < names.length; j++) {
        const name = apply(lower, names[j], []);
        if (apply(startsWith, name, ['on']) || name === 'srcdoc'
          || (URL_ATTRS[name] && apply(startsWith, apply(lower, apply(replace, apply(getAttr, el, [names[j]]), [/[\x00-\x20]+/g, '']), []), ['javascript:']))) {
          apply(removeAttr, el, [names[j]]);
        }
      }
    }
    const root = apply(rootOf, doc, []);
    return root === null ? '' : apply(outer, root, []);
  };
  const sanitize = html => {
    let out = sanitizeOnce(html);
    for (let i = 0; i < 4; i++) {
      const again = sanitizeOnce(out);
      if (again === out) return out;
      out = again;
    }
    return '';
  };

  const ITEMS = new WM();
  const itemOf = o => {
    const x = o !== null && typeof o === 'object' ? apply(wmGet, ITEMS, [o]) : undefined;
    if (x === undefined) throw new TE('Illegal invocation');
    return x;
  };

  class ClipboardItem {
    constructor(items) {
      const prefix = "Failed to construct 'ClipboardItem': ";
      if (arguments.length < 1) throw new TE(prefix + '1 argument required, but only 0 present.');
      if (items === null || typeof items !== 'object') throw new TE(prefix + "The provided value is not of type 'record'.");
      const options = arguments.length > 1 ? arguments[1] : undefined;
      let style = options === undefined || options === null ? undefined : options.presentationStyle;
      style = style === undefined ? 'unspecified' : `${style}`;
      if (style !== 'unspecified' && style !== 'inline' && style !== 'attachment') {
        throw new TE(`${prefix}Failed to read the 'presentationStyle' property from 'ClipboardItemOptions': The provided value '${style}' is not a valid enum value of type PresentationStyle.`);
      }
      const keys = ownKeys(items);
      if (keys.length === 0) throw new TE(prefix + 'Empty dictionary argument');
      const data = new Map(), types = [];
      for (let i = 0; i < keys.length; i++) {
        const type = keys[i];
        if (!apply(test, MIME, [type])) throw new TE(`${prefix}Invalid MIME type: ${type}`);
        const value = new P(resolve => resolve(items[type]));
        // Un rechazo se ve al pedir el dato.
        map(value, undefined, () => {});
        apply(mSet, data, [type, value]);
        types[types.length] = type;
      }
      apply(wmSet, ITEMS, [this, { types: freeze(types), data, style }]);
    }
    get types() { return itemOf(this).types; }
    get presentationStyle() { return itemOf(this).style; }
    getType(type) {
      return run(() => {
        const x = itemOf(this);
        const key = `${type}`;
        const value = apply(mGet, x.data, [key]);
        if (value === undefined) {
          if (!apply(test, MIME, [key])) throw new TE(`Failed to execute 'getType' on 'ClipboardItem': Invalid MIME type: ${key}`);
          throw new DOMEx("Failed to execute 'getType' on 'ClipboardItem': The type was not found", 'NotFoundError');
        }
        return map(value, v => (v instanceof BlobC ? v : new BlobC([`${v}`], { type: key })));
      });
    }
    static supports(type) {
      if (arguments.length < 1) throw new TE("Failed to execute 'supports' on 'ClipboardItem': 1 argument required, but only 0 present.");
      return supported(`${type}`);
    }
  }

  // El dato de un tipo, listo para escribir: texto, HTML saneado o los bytes del PNG.
  const payload = (type, value) => {
    if (value instanceof BlobC) {
      const own = apply(blobType, value, []);
      if (own !== '' && own !== type) throw fail('write', `Type ${type} does not match the blob type ${own}`);
      if (type === 'image/png') return map(apply(blobBuffer, value, []), b => new U8(b));
      return map(apply(blobText, value, []), t => (type === 'text/html' ? sanitize(t) : t));
    }
    if (type === 'image/png') throw fail('write', 'Type image/png requires a Blob.', 'DataError');
    const s = `${value}`;
    return type === 'text/html' ? sanitize(s) : s;
  };

  class Clipboard extends EventTargetC {
    constructor() { throw new TE('Illegal constructor'); }
    readText() {
      return run(() => {
        brand(this);
        check(false, 'readText');
        return map(ask('readText', id => N.read(id, false)), r => r[0] === undefined ? '' : r[0]);
      });
    }
    read() {
      return run(() => {
        brand(this);
        check(false, 'read');
        return map(ask('read', id => N.read(id, true)), r => {
          const items = { __proto__: null };
          if (r[0] !== undefined) items['text/plain'] = new BlobC([r[0]], { type: 'text/plain' });
          if (r[1] !== undefined) items['text/html'] = new BlobC([sanitize(r[1])], { type: 'text/html' });
          if (r[2] !== undefined) items['image/png'] = new BlobC([r[2]], { type: 'image/png' });
          return ownKeys(items).length === 0 ? [] : [new ClipboardItem(items)];
        });
      });
    }
    writeText(data) {
      const argc = arguments.length;
      return run(() => {
        brand(this);
        if (argc < 1) throw new TE("Failed to execute 'writeText' on 'Clipboard': 1 argument required, but only 0 present.");
        const text = `${data}`;
        check(true, 'writeText');
        return map(ask('writeText', id => N.write(id, text, undefined, undefined)), () => undefined);
      });
    }
    write(data) {
      const argc = arguments.length;
      return run(() => {
        brand(this);
        const prefix = "Failed to execute 'write' on 'Clipboard': ";
        if (argc < 1) throw new TE(prefix + '1 argument required, but only 0 present.');
        if (data === null || typeof data !== 'object' || typeof data[Sym.iterator] !== 'function') throw new TE(prefix + 'The provided value cannot be converted to a sequence.');
        const items = [...data];
        for (let i = 0; i < items.length; i++) {
          if (apply(wmGet, ITEMS, [items[i]]) === undefined) throw new TE(prefix + "Failed to convert value to 'ClipboardItem'.");
        }
        check(true, 'write');
        if (items.length === 0) return undefined;
        if (items.length > 1) throw fail('write', 'Support for multiple ClipboardItems is not implemented.');
        const x = itemOf(items[0]);
        const values = [];
        for (let i = 0; i < x.types.length; i++) {
          const type = x.types[i];
          if (!supported(type)) throw fail('write', `Type ${type} not supported on write.`);
          values[i] = map(apply(mGet, x.data, [type]), v => payload(type, v), () => { throw fail('write', 'Promise for the ClipboardItem data was rejected.'); });
        }
        return map(all(values), ready => {
          const out = [undefined, undefined, undefined];
          for (let i = 0; i < x.types.length; i++) out[SUPPORTED.indexOf(x.types[i])] = ready[i];
          return map(ask('write', id => N.write(id, out[0], out[1], out[2])), () => undefined);
        });
      });
    }
  }
  const clipboard = Reflect.construct(EventTargetC, [], Clipboard);
  const brand = o => { if (o !== clipboard) throw new TE('Illegal invocation'); };

  for (const [name, C] of [['Clipboard', Clipboard], ['ClipboardItem', ClipboardItem]]) {
    dp(C.prototype, Symbol.toStringTag, { value: name, configurable: true });
    for (const key of O.getOwnPropertyNames(C.prototype)) {
      if (key !== 'constructor') dp(C.prototype, key, { enumerable: true });
    }
    dp(g, name, { value: C, writable: true, configurable: true });
  }
  const get = gopd({ get clipboard() { if (!(this instanceof NavigatorC)) throw new TE('Illegal invocation'); return clipboard; } }, 'clipboard').get;
  dp(g.Navigator.prototype, 'clipboard', { get, enumerable: true, configurable: true });
  return reply;
})
