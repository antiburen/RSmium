// Chivatos de las pruebas de los scripts internos: `spy()` envuelve todo lo de fabrica que la
// pagina puede cambiar y llena `Object.prototype` de accesores; `seen` anota lo que se llamo.
var seen = [], on = false, names = { __proto__: null };
const Ap = Reflect.apply, Co = Reflect.construct, dp = Object.defineProperty, gopd = Object.getOwnPropertyDescriptor, keys = Reflect.ownKeys, protoOf = Object.getPrototypeOf;
function note(label) {
  if (!on || names[label]) return;
  on = false;
  names[label] = 1;
  dp(seen, seen.length, { __proto__: null, value: label, writable: true, enumerable: true, configurable: true });
  on = true;
}
function wrap(f, label) {
  const w = function (...a) { note(label); return new.target ? Co(f, a, new.target) : Ap(f, this, a); };
  if (f.prototype !== undefined) w.prototype = f.prototype;
  return w;
}
function trap(o, where, only) {
  const list = only || keys(o);
  for (let i = 0; i < list.length; i++) {
    const k = list[i];
    if (k === 'constructor') continue;
    const d = gopd(o, k);
    if (!d || !d.configurable) continue;
    const label = where + '.' + (typeof k === 'symbol' ? k.description : k);
    if ('value' in d) {
      if (typeof d.value === 'function') dp(o, k, { __proto__: null, value: wrap(d.value, label), writable: d.writable, enumerable: d.enumerable, configurable: true });
    } else {
      dp(o, k, { __proto__: null, get: d.get && wrap(d.get, label), set: d.set && wrap(d.set, label), enumerable: d.enumerable, configurable: true });
    }
  }
}
// `late`: nombres que no se leen aqui, porque leerlos cargaria su guion antes de tiempo.
function spy(late) {
  const iterators = [protoOf([][Symbol.iterator]()), protoOf(''[Symbol.iterator]()), protoOf(new Map().values()), protoOf(new Set().values())];
  const protos = [['Array', Array.prototype], ['String', String.prototype], ['Map', Map.prototype], ['Set', Set.prototype], ['WeakMap', WeakMap.prototype], ['WeakSet', WeakSet.prototype], ['Promise', Promise.prototype], ['RegExp', RegExp.prototype], ['Number', Number.prototype], ['Function', Function.prototype], ['ArrayIterator', iterators[0]], ['StringIterator', iterators[1]], ['MapIterator', iterators[2]], ['SetIterator', iterators[3]]];
  const dom = ('EventTarget Node Element HTMLElement HTMLDivElement HTMLSpanElement HTMLParagraphElement HTMLBRElement HTMLInputElement HTMLTextAreaElement HTMLTemplateElement CharacterData Text Document HTMLDocument DocumentFragment ShadowRoot AbstractRange Range StaticRange Selection NodeList HTMLCollection NamedNodeMap Attr Event UIEvent InputEvent CompositionEvent ClipboardEvent KeyboardEvent DataTransfer DataTransferItemList DataTransferItem MutationObserver MutationRecord CSSStyleDeclaration CSSStyleProperties DOMTokenList File Blob DOMParser ' +
    'Response Headers TextDecoder AbortController AbortSignal URL DOMMatrix DOMMatrixReadOnly DOMPoint DOMPointReadOnly ' +
    'Animation KeyframeEffect EventSource FontFace FontFaceSet SVGElement SVGGraphicsElement SVGSVGElement CSSStyleSheet Performance HTMLImageElement').split(' ');
  const globals = ['Array', 'Object', 'String', 'Number', 'Boolean', 'Symbol', 'Map', 'Set', 'WeakMap', 'WeakSet', 'Promise', 'RegExp', 'Error', 'TypeError', 'DOMException', 'Uint8Array', 'StaticRange', 'MutationObserver', 'DataTransfer', 'Event', 'InputEvent', 'CompositionEvent', 'Range', 'File', 'Blob', 'DOMParser', 'getComputedStyle', 'getSelection', 'queueMicrotask', 'setTimeout', 'structuredClone', 'Float32Array', 'Float64Array', 'Int32Array', 'Uint32Array', 'Uint8ClampedArray', 'TextDecoder', 'URL', 'AbortController', 'DOMMatrix', 'DOMPoint', 'DOMRect', 'Proxy', 'WeakRef', 'encodeURIComponent', 'unescape', 'parseInt', 'parseFloat', 'clearTimeout', 'requestAnimationFrame', 'fetch'];
  const statics = [['Array', Array], ['Object', Object], ['Reflect', Reflect], ['Promise', Promise], ['String', String], ['Number', Number], ['Math', Math], ['JSON', JSON]];
  const present = dom.filter(n => !(late && late.indexOf(n) >= 0) && typeof window[n] === 'function').map(n => [n, window[n].prototype]);
  const polluted = ('then done next type t added removed changes marks host field editable user node offset data html text kind mode list items startContainer startOffset endContainer endOffset subtree childList bubbles cancelable composed detail view ' +
    '0 1 2 3 4 5 6 7 8 value result error name length source key primaryKey direction version oldVersion newVersion durability ports origin lastEventId port message id query readyState ' +
    'transaction db store index get set has delete push keys values entries open send close post request release channel ch n state rate time duration sampleRate numberOfChannels ' +
    'resolve reject promise handlers target onsuccess writable enumerable configurable ' +
    // Trampas de `Proxy` y campos de los estados de los demas scripts internos.
    'defineProperty deleteProperty getOwnPropertyDescriptor ownKeys has apply construct getPrototypeOf setPrototypeOf preventExtensions isExtensible ' +
    'performance setTimeout clearTimeout queueMicrotask requestAnimationFrame document self effect frames timing anim hold start rate paused timer replace notified finished ' +
    'el ro dir base attr read write owner raw args matrix values def url origin creds retry lastId idBuf ac buf signal body headers status flat v w x y z').split(' ');
  for (let i = 0; i < protos.length; i++) trap(protos[i][1], protos[i][0]);
  for (let i = 0; i < present.length; i++) trap(present[i][1], present[i][0]);
  for (let i = 0; i < statics.length; i++) trap(statics[i][1], statics[i][0]);
  trap(window, 'window', late ? globals.filter(n => late.indexOf(n) < 0) : globals);
  for (let i = 0; i < polluted.length; i++) {
    const k = polluted[i];
    if (gopd(Object.prototype, k)) continue;
    dp(Object.prototype, k, { __proto__: null, configurable: true,
      get() { note('Object.prototype.' + k); return undefined; },
      set(v) { note('set Object.prototype.' + k); dp(this, k, { __proto__: null, value: v, writable: true, enumerable: true, configurable: true }); } });
  }
  on = true;
}
