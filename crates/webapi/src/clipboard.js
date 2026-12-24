// `navigator.clipboard` y `ClipboardItem`, como en Chrome, con `text/plain`, `text/html` e
// `image/png`. Aqui estan los objetos, los errores y el saneado del HTML; lo que se puede hacer y
// el portapapeles los deciden `clipboard.rs` y, por encima, el proceso navegador (`N`). Las
// primitivas se capturan antes de que corra ningun script de la pagina.
(function (N, later, ran) {
  'use strict';
  const g = globalThis, O = Object, rawDefine = O.defineProperty, gopd = O.getOwnPropertyDescriptor, apply = Reflect.apply;
  const construct = Reflect.construct, namesOf = O.getOwnPropertyNames;
  const P = Promise, TE = TypeError, DOMEx = g.DOMException, BlobC = g.Blob, U8 = Uint8Array, EventTargetC = g.EventTarget, NavigatorC = g.Navigator, Sym = Symbol;
  const then = P.prototype.then, ownKeys = O.keys, freeze = O.freeze, setProto = O.setPrototypeOf;
  // Parte corre cuando ya ha corrido la pagina: ningun descriptor hereda lo que ella ponga en
  // `Object.prototype`.
  const dp = (o, k, d) => rawDefine(o, k, setProto(d, null));
  const qsa = g.Document.prototype.querySelectorAll;
  const rootOf = gopd(g.Document.prototype, 'documentElement').get, outer = gopd(g.Element.prototype, 'outerHTML').get;
  const listLength = gopd(g.NodeList.prototype, 'length').get;
  const localName = gopd(g.Element.prototype, 'localName').get, attrNames = g.Element.prototype.getAttributeNames;
  const getAttr = g.Element.prototype.getAttribute, removeAttr = g.Element.prototype.removeAttribute, detach = g.Element.prototype.remove;
  const blobText = BlobC.prototype.text, blobBuffer = BlobC.prototype.arrayBuffer, blobType = gopd(BlobC.prototype, 'type').get;
  const MapC = Map, mGet = MapC.prototype.get, mSet = MapC.prototype.set, mDelete = MapC.prototype.delete, mSize = gopd(MapC.prototype, 'size').get;
  const WM = WeakMap, wmGet = WM.prototype.get, wmSet = WM.prototype.set;
  const exec = RegExp.prototype.exec, lower = String.prototype.toLowerCase, startsWith = String.prototype.startsWith;
  const SUPPORTED = ['text/plain', 'text/html', 'image/png'];
  const supported = t => t === 'text/plain' || t === 'text/html' || t === 'image/png';
  const MIME = /^(web )?[!#$%&'*+\-.^_`|~0-9A-Za-z]+\/[!#$%&'*+\-.^_`|~0-9A-Za-z]+([ \t]*;.*)?$/;
  // Elementos que se quitan del HTML que se escribe o se lee.
  const BAD = O.assign(O.create(null), { script: 1, noscript: 1, object: 1, embed: 1, applet: 1, frame: 1, frameset: 1, iframe: 1, base: 1, link: 1, template: 1, xmp: 1, plaintext: 1, noembed: 1, noframes: 1, portal: 1, foreignobject: 1 });
  const URL_ATTRS = O.assign(O.create(null), { href: 1, src: 1, action: 1, formaction: 1, 'xlink:href': 1, data: 1, background: 1, poster: 1 });
  const MAX_PENDING = 64;

  // Las promesas internas (nunca salen a la pagina) llevan `then` y `constructor` propios, y las
  // listas internas no tienen prototipo: ni al escucharlas ni al cumplir otra con ellas se consulta
  // nada que la pagina pueda cambiar.
  const NONE = { __proto__: null, value: undefined }, THEN = { __proto__: null, value: then };
  const sealed = p => { dp(p, 'constructor', NONE); dp(p, 'then', THEN); return p; };
  // La secuencia que entrega la pagina se recorre con su iterador, como en la plataforma: en estos
  // guiones un array corriente se recorre con el de fabrica.
  const sequence = v => { const f = v[Sym.iterator]; return { __proto__: null, [Sym.iterator]: () => apply(f, v, []) }; };
  const run = f => new P((resolve, reject) => { try { resolve(f()); } catch (e) { reject(e); } });
  const map = (p, f, r) => sealed(apply(then, sealed(p), [f, r]));
  const nil = () => setProto([], null);
  // Como `Promise.all`, sin recorrer nada con el iterador ni los metodos de la pagina.
  const all = values => sealed(new P((resolve, reject) => {
    const out = nil();
    let left = values.length;
    for (let i = 0; i < values.length; i++) map(values[i], v => { out[i] = v; if (--left === 0) resolve(out); }, reject);
  }));
  const fail = (method, message, name) => new DOMEx(`Failed to execute '${method}' on 'Clipboard': ${message}`, name || 'NotAllowedError');

  // Peticiones al navegador sin contestar.
  const pending = new MapC();
  let next = 1;
  const ask = (method, start) => sealed(new P((resolve, reject) => {
    if (apply(mSize, pending, []) >= MAX_PENDING) return reject(fail(method, 'Too many requests are pending.'));
    const id = next++;
    apply(mSet, pending, [id, { method, resolve, reject }]);
    if (!start(id)) {
      apply(mDelete, pending, [id]);
      reject(fail(method, 'The data could not be written.', 'DataError'));
    }
  }));
  // 0: hecho; 1: el usuario no lo permite; 2: no se admite; 3: sin el foco; 4: fallo.
  const reply = (id, status, text, html, png) => {
    const p = apply(mGet, pending, [id]);
    if (p === undefined) return;
    apply(mDelete, pending, [id]);
    if (status === 0) return p.resolve({ __proto__: null, 0: text, 1: html, 2: png });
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

  // Los blancos y controles que un navegador quita de una URL (sin expresiones regulares: su
  // `replace` pasa por metodos que la pagina puede cambiar).
  const squeeze = v => {
    let out = '';
    for (let i = 0; i < v.length; i++) if (v[i] > ' ') out += v[i];
    return out;
  };

  // Sin scripts, manejadores ni URL `javascript:`. Se repite hasta que volver a analizar el
  // resultado no lo cambia (mXSS); si no se estabiliza, no queda nada.
  const sanitizeOnce = html => {
    const doc = N.parse(html);
    const list = apply(qsa, doc, ['*']);
    for (let i = apply(listLength, list, []) - 1; i >= 0; i--) {
      const el = list[i];
      if (BAD[apply(lower, apply(localName, el, []), [])]) { apply(detach, el, []); continue; }
      const names = apply(attrNames, el, []);
      for (let j = 0; j < names.length; j++) {
        const name = apply(lower, names[j], []);
        if (apply(startsWith, name, ['on']) || name === 'srcdoc'
          || (URL_ATTRS[name] && apply(startsWith, apply(lower, squeeze(apply(getAttr, el, [names[j]])), []), ['javascript:']))) {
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

  // Las clases y el objeto, al primer uso de cualquiera de ellos.
  let brand;
  const build = () => {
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
        const data = new MapC(), types = [];
        for (let i = 0; i < keys.length; i++) {
          const type = keys[i];
          if (apply(exec, MIME, [type]) === null) throw new TE(`${prefix}Invalid MIME type: ${type}`);
          const value = sealed(new P(resolve => resolve(items[type])));
          // Un rechazo se ve al pedir el dato.
          map(value, undefined, () => {});
          apply(mSet, data, [type, value]);
          dp(types, i, { __proto__: null, value: type, writable: true, enumerable: true, configurable: true });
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
            if (apply(exec, MIME, [key]) === null) throw new TE(`Failed to execute 'getType' on 'ClipboardItem': Invalid MIME type: ${key}`);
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
        return sealed(apply(blobText, value, []));
      }
      if (type === 'image/png') throw fail('write', 'Type image/png requires a Blob.', 'DataError');
      return `${value}`;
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
          const items = [...sequence(data)];
          for (let i = 0; i < items.length; i++) {
            if (apply(wmGet, ITEMS, [items[i]]) === undefined) throw new TE(prefix + "Failed to convert value to 'ClipboardItem'.");
          }
          check(true, 'write');
          if (items.length === 0) return undefined;
          if (items.length > 1) throw fail('write', 'Support for multiple ClipboardItems is not implemented.');
          const x = itemOf(items[0]);
          const values = nil();
          for (let i = 0; i < x.types.length; i++) {
            const type = x.types[i];
            if (!supported(type)) throw fail('write', `Type ${type} not supported on write.`);
            values[i] = map(apply(mGet, x.data, [type]), v => payload(type, v), () => { throw fail('write', 'Promise for the ClipboardItem data was rejected.'); });
          }
          return map(all(values), ready => {
            const out = [undefined, undefined, undefined];
            for (let i = 0; i < x.types.length; i++) out[x.types[i] === 'text/plain' ? 0 : x.types[i] === 'text/html' ? 1 : 2] = ready[i];
            // El HTML se sanea aqui, ya en la llamada: lo que haya pasado por las promesas (que la
            // pagina puede alterar) no llega sin sanear.
            return map(ask('write', id => N.write(id, out[0], out[1] === undefined ? undefined : sanitize(`${out[1]}`), out[2])), () => undefined);
          });
        });
      }
    }
    const clipboard = construct(EventTargetC, [], Clipboard);
    brand = o => { if (o !== clipboard) throw new TE('Illegal invocation'); };
    const made = [['Clipboard', Clipboard], ['ClipboardItem', ClipboardItem]];
    for (let i = 0; i < made.length; i++) {
      const name = made[i][0], C = made[i][1];
      dp(C.prototype, Sym.toStringTag, { value: name, configurable: true });
      const keys = namesOf(C.prototype);
      for (let j = 0; j < keys.length; j++) {
        if (keys[j] !== 'constructor') dp(C.prototype, keys[j], { enumerable: true });
      }
    }
    const classes = { __proto__: null, Clipboard, ClipboardItem };
    ran('clipboard', classes);
    return { __proto__: null, classes, clipboard };
  };
  let built;
  const loaded = () => built || (built = build());
  later(g, 'Clipboard', () => loaded().classes.Clipboard);
  later(g, 'ClipboardItem', () => loaded().classes.ClipboardItem);
  const get = gopd({ get clipboard() { if (!(this instanceof NavigatorC)) throw new TE('Illegal invocation'); return loaded().clipboard; } }, 'clipboard').get;
  dp(g.Navigator.prototype, 'clipboard', { get, enumerable: true, configurable: true });
  return reply;
})
