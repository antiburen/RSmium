// `document.execCommand` y `queryCommand*`, con las ordenes de Chrome que mas usan los editores,
// sobre los campos de texto y los `contenteditable`. El portapapeles y los eventos de confianza
// van por `editing.rs` (`N`). Lo que no esta aqui se declara como no admitido (ver
// docs/estado/webapi.md). Se carga la primera vez que un documento usa una de esas funciones.
//
// Corre en un realm propio, que la pagina no alcanza: sus `Array`, `String`, `Object`, iteradores
// y literales son los de fabrica. Del DOM solo usa las funciones de `W` (`originals.rs`), y no lee
// ni escribe propiedades de los objetos de la pagina por su nombre.
(function (N, W) {
  'use strict';
  const O = Object, apply = Reflect.apply;
  const M = (C, name) => { const f = W[C + '.' + name]; return (o, ...a) => apply(f, o, a); };
  const G = (C, name) => { const f = W[C + '.' + name]; return o => apply(f, o, []); };
  const doc = W.document;
  const getSelection = M('Document', 'getSelection');
  const createElement = M('Document', 'createElement'), createText = M('Document', 'createTextNode'), createRange = M('Document', 'createRange');
  // `doc.body` puede ser un `<img name=body>` de la pagina.
  const bodyOf = G('Document', 'body'), rootOf = G('Document', 'documentElement');
  const isConnected = G('Node', 'isConnected'), nodeType = G('Node', 'nodeType'), parentNode = G('Node', 'parentNode'), firstChild = G('Node', 'firstChild'), lastChild = G('Node', 'lastChild');
  const nextSibling = G('Node', 'nextSibling'), previousSibling = G('Node', 'previousSibling'), childNodes = G('Node', 'childNodes');
  const listLength = G('NodeList', 'length');
  const insertBefore = M('Node', 'insertBefore'), appendChild = M('Node', 'appendChild'), removeChild = M('Node', 'removeChild');
  const cloneNode = M('Node', 'cloneNode'), contains = M('Node', 'contains');
  const localName = G('Element', 'localName'), getAttr = M('Element', 'getAttribute'), setAttr = M('Element', 'setAttribute'), removeAttr = M('Element', 'removeAttribute');
  const isEditable = G('HTMLElement', 'isContentEditable'), inlineStyle = G('HTMLElement', 'style');
  // Una declaracion de estilo, sin sus propiedades por nombre (la pagina las puede redefinir).
  const getProperty = M('CSSStyleDeclaration', 'getPropertyValue'), setProperty = M('CSSStyleDeclaration', 'setProperty');
  class Css {
    constructor(style) { this.style = style; }
  }
  for (const name of ['backgroundColor', 'color', 'display', 'fontFamily', 'fontSize', 'fontStyle', 'fontWeight', 'textAlign', 'textDecorationLine', 'verticalAlign', 'whiteSpace']) {
    let css = '';
    for (const c of name) css += c >= 'A' && c <= 'Z' ? '-' + c.toLowerCase() : c;
    O.defineProperty(Css.prototype, name, { get() { return getProperty(this.style, css); }, set(value) { setProperty(this.style, css, value); } });
  }
  const styleOf = el => new Css(inlineStyle(el));
  const computedStyle = W.getComputedStyle, computed = el => new Css(apply(computedStyle, W.window, [el]));
  const textData = G('CharacterData', 'data'), insertData = M('CharacterData', 'insertData'), deleteData = M('CharacterData', 'deleteData'), splitText = M('Text', 'splitText');
  const rangeCount = G('Selection', 'rangeCount'), removeAllRanges = M('Selection', 'removeAllRanges');
  const setBaseAndExtent = M('Selection', 'setBaseAndExtent'), selectionText = M('Selection', 'toString');
  // El de verdad: el de `Selection` esconde a los scripts lo que hay dentro de una sombra.
  const getRangeAt = (s, i) => apply(N.getRangeAt, s, [i]);
  const startC = G('Range', 'startContainer'), startO = G('Range', 'startOffset'), endC = G('Range', 'endContainer'), endO = G('Range', 'endOffset');
  const collapsed = G('Range', 'collapsed'), commonAncestor = G('Range', 'commonAncestorContainer'), deleteContents = M('Range', 'deleteContents');
  const extractContents = M('Range', 'extractContents'), setStart = M('Range', 'setStart'), setEnd = M('Range', 'setEnd'), intersects = M('Range', 'intersectsNode');
  const templateContent = G('HTMLTemplateElement', 'content'), setHTML = W['Element.innerHTML='];
  const cloneContents = M('Range', 'cloneContents'), replaceData = M('CharacterData', 'replaceData'), attributeNames = M('Element', 'getAttributeNames');
  const setData = W['CharacterData.data='], StaticRange = W.StaticRange, Observer = W.MutationObserver;
  const observe = M('MutationObserver', 'observe'), takeRecords = M('MutationObserver', 'takeRecords'), disconnect = M('MutationObserver', 'disconnect');
  const record_ = name => G('MutationRecord', name), rType = record_('type'), rTarget = record_('target'), rAdded = record_('addedNodes');
  const rRemoved = record_('removedNodes'), rNext = record_('nextSibling'), rName = record_('attributeName'), rOld = record_('oldValue');
  const field = C => ({
    value: G(C, 'value'), start: G(C, 'selectionStart'), end: G(C, 'selectionEnd'), setRange: M(C, 'setRangeText'),
    setSelection: M(C, 'setSelectionRange'), select: M(C, 'select'), disabled: G(C, 'disabled'), readOnly: G(C, 'readOnly'), maxLength: G(C, 'maxLength'),
  });
  const INPUT = field('HTMLInputElement'), AREA = field('HTMLTextAreaElement'), inputType = G('HTMLInputElement', 'type');
  const HTML_NS = 'http://www.w3.org/1999/xhtml';

  const set = words => { const o = O.create(null); for (const w of words.split(' ')) o[w] = 1; return o; };
  const BLOCK = set('address article aside blockquote body center dd details dialog dir div dl dt fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 header hgroup hr li main menu nav ol p pre section summary table tbody td tfoot th thead tr ul');
  const FORMAT_BLOCKS = set('address article aside blockquote center dd div dl dt footer h1 h2 h3 h4 h5 h6 header hgroup main nav p pre section');
  const PLAIN = set('b i u s strike strong em font sup sub small big code mark tt span');
  const ATOMIC = set('br img hr input video audio canvas iframe select textarea button object embed svg');
  const INLINE = {
    __proto__: null,
    bold: { tag: 'b', tags: set('b strong'), css: ['fontWeight', 'bold'], off: 'normal', on: s => +s.fontWeight >= 600 || s.fontWeight === 'bold', type: 'formatBold' },
    italic: { tag: 'i', tags: set('i em'), css: ['fontStyle', 'italic'], off: 'normal', on: s => s.fontStyle === 'italic', type: 'formatItalic' },
    underline: { tag: 'u', tags: set('u'), css: ['textDecorationLine', 'underline'], line: 'underline', type: 'formatUnderline' },
    strikethrough: { tag: 'strike', tags: set('strike s del'), css: ['textDecorationLine', 'line-through'], line: 'line-through', type: 'formatStrikeThrough' },
    superscript: { tag: 'sup', tags: set('sup'), css: ['verticalAlign', 'super'], on: s => s.verticalAlign === 'super', type: 'formatSuperscript' },
    subscript: { tag: 'sub', tags: set('sub'), css: ['verticalAlign', 'sub'], on: s => s.verticalAlign === 'sub', type: 'formatSubscript' },
  };
  const JUSTIFY = { __proto__: null, justifyleft: ['left', 'formatJustifyLeft'], justifycenter: ['center', 'formatJustifyCenter'], justifyright: ['right', 'formatJustifyRight'], justifyfull: ['justify', 'formatJustifyFull'] };
  const LISTS = { __proto__: null, insertorderedlist: ['ol', 'insertOrderedList'], insertunorderedlist: ['ul', 'insertUnorderedList'] };
  const SIZES = ['x-small', 'small', 'medium', 'large', 'x-large', 'xx-large', 'xxx-large'];

  let styleWithCSS = false, separator = 'div', running = false;

  const isElement = n => n !== null && nodeType(n) === 1;
  const isText = n => n !== null && nodeType(n) === 3;
  const nameOf = n => (isElement(n) ? localName(n) : '');
  const isBlock = n => BLOCK[nameOf(n)] === 1;
  const count = n => listLength(childNodes(n));
  const childAt = (n, i) => (i >= 0 && i < count(n) ? childNodes(n)[i] : undefined);
  const nodes = l => { const out = [], size = listLength(l); for (let i = 0; i < size; i++) out[i] = l[i]; return out; };
  const list = n => nodes(childNodes(n));
  const indexOf = n => { let i = 0; for (let x = previousSibling(n); x !== null; x = previousSibling(x)) i++; return i; };
  const length = n => (isText(n) ? textData(n).length : count(n));
  const remove = n => { const p = parentNode(n); if (p !== null) removeChild(p, n); };
  const insertAfter = (n, ref) => insertBefore(parentNode(ref), n, nextSibling(ref));
  const moveChildren = (from, to) => { while (firstChild(from) !== null) appendChild(to, firstChild(from)); };
  const unwrap = el => { const p = parentNode(el); while (firstChild(el) !== null) insertBefore(p, firstChild(el), el); removeChild(p, el); };
  const wrap = (n, el) => { insertBefore(parentNode(n), el, n); appendChild(el, n); return el; };
  const make = name => createElement(doc, name);
  const rename = (el, name) => {
    const out = make(name);
    for (const a of ['style', 'class', 'dir', 'align']) { const v = getAttr(el, a); if (v !== null) setAttr(out, a, v); }
    moveChildren(el, out);
    insertBefore(parentNode(el), out, el);
    remove(el);
    return out;
  };
  // Nada que se vea: sin texto ni elementos sueltos.
  const isBlank = n => {
    if (isText(n)) return textData(n) === '';
    if (ATOMIC[nameOf(n)]) return false;
    for (let c = firstChild(n); c !== null; c = nextSibling(c)) if (!isBlank(c)) return false;
    return true;
  };
  const placeholder = el => { if (isBlank(el)) appendChild(el, make('br')); };

  // ---- seleccion ----
  const selection = () => getSelection(doc);
  const current = () => { const s = selection(); return s !== null && rangeCount(s) > 0 ? getRangeAt(s, 0) : null; };
  const select = (an, ao, fn, fo) => setBaseAndExtent(selection(), an, ao, fn === undefined ? an : fn, fo === undefined ? ao : fo);
  const caretAfter = n => (isText(n) ? select(n, textData(n).length) : select(parentNode(n), indexOf(n) + 1));
  const hostOf = node => {
    let el = isElement(node) ? node : parentNode(node);
    if (!isElement(el) || !isEditable(el)) return null;
    for (let p = parentNode(el); isElement(p) && isEditable(p) && localName(el) !== 'body'; p = parentNode(p)) el = p;
    return el;
  };
  const textField = () => {
    // El de verdad, tambien dentro de una sombra (`activeElement` daria su anfitrion).
    const a = N.focused();
    if (a === null) return null;
    const name = nameOf(a);
    if (name === 'textarea') return { el: a, f: AREA, multi: true };
    if (name === 'input') {
      const t = inputType(a);
      if (t === 'text' || t === 'search' || t === 'url' || t === 'tel' || t === 'password') return { el: a, f: INPUT, multi: false, secret: t === 'password' };
    }
    return null;
  };
  // Donde actua una orden: el campo de texto con el foco o la seleccion dentro de un editable.
  const context = () => {
    const t = textField();
    if (t !== null) return { field: t, host: t.el, editable: !t.f.disabled(t.el) && !t.f.readOnly(t.el) };
    const range = current();
    const host = range === null ? null : hostOf(commonAncestor(range));
    return { field: null, range, host, editable: host !== null };
  };
  const notify = (host, type, data) => N.input(host, type, data === undefined ? null : data);

  // Nodos de texto dentro de la seleccion; los de los extremos se parten.
  const textsIn = (range, host) => {
    let sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    if (isText(en) && eo < textData(en).length && eo > 0) splitText(en, eo);
    if (isText(sn) && so > 0 && so < textData(sn).length) {
      const rest = splitText(sn, so);
      if (en === sn) { en = rest; eo -= so; }
      sn = rest; so = 0;
    }
    const r = createRange(doc);
    setStart(r, sn, so);
    setEnd(r, en, eo);
    const out = [];
    const walk = n => {
      if (!intersects(r, n)) return;
      if (isText(n)) {
        const skip = textData(n) === '' || (n === sn && so >= textData(n).length) || (n === en && eo === 0);
        if (!skip) out[out.length] = n;
        return;
      }
      for (const c of list(n)) walk(c);
    };
    walk(host);
    return out;
  };
  const selectTexts = t => { if (t.length > 0) select(t[0], 0, t[t.length - 1], textData(t[t.length - 1]).length); };
  // Texto de la seleccion, con saltos de linea en `<br>` y entre bloques, para copiar.
  const copyText = () => {
    const range = current();
    if (range === null || collapsed(range)) return '';
    let out = '';
    const br = () => { if (out !== '' && out[out.length - 1] !== '\n') out += '\n'; };
    const walk = n => {
      if (!intersects(range, n)) return;
      if (isText(n)) {
        const d = textData(n);
        out += d.slice(n === startC(range) ? startO(range) : 0, n === endC(range) ? endO(range) : d.length);
        return;
      }
      if (!isElement(n)) return;
      const name = localName(n);
      if (name === 'br') { out += '\n'; return; }
      if (name === 'script' || name === 'style') return;
      const s = computed(n);
      if (s.display === 'none' || s.userSelect === 'none') return;
      const block = BLOCK[name] === 1;
      if (block) br();
      for (const c of list(n)) walk(c);
      if (block) br();
    };
    const root = commonAncestor(range);
    if (isText(root)) return selectionText(selection());
    walk(root);
    return out.replace(/\n$/, '');
  };

  // ---- bloques ----
  const blockOf = (n, host) => {
    for (let x = n; x !== null && x !== host; x = parentNode(x)) if (isBlock(x)) return x;
    return null;
  };
  // Los hermanos en linea seguidos alrededor de `n`, hijo de `parent` (un `<br>` los termina).
  const run = (n, parent) => {
    let top = n;
    while (parentNode(top) !== parent) top = parentNode(top);
    let a = top, b = top;
    while (previousSibling(a) !== null && !isBlock(previousSibling(a)) && nameOf(previousSibling(a)) !== 'br') a = previousSibling(a);
    while (nameOf(b) !== 'br' && nextSibling(b) !== null && !isBlock(nextSibling(b))) b = nextSibling(b);
    const out = [a];
    while (a !== b) { a = nextSibling(a); out[out.length] = a; }
    return out;
  };
  const wrapRun = (nodes, name) => {
    const el = make(name);
    insertBefore(parentNode(nodes[0]), el, nodes[0]);
    for (const n of nodes) appendChild(el, n);
    const last = lastChild(el);
    if (nameOf(last) === 'br' && previousSibling(last) !== null) remove(last);
    return el;
  };
  // Los bloques que toca la seleccion; lo que no esta en ninguno se envuelve en uno de `name`.
  const blocks = (range, host, name) => {
    const sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    const points = [];
    const walk = n => {
      if (!intersects(range, n)) return;
      if (isText(n) || ATOMIC[nameOf(n)]) { points[points.length] = n; return; }
      for (const c of list(n)) walk(c);
    };
    if (collapsed(range)) {
      let at = sn;
      if (!isText(sn) && count(sn) > 0) at = childAt(sn, so < count(sn) ? so : so - 1);
      points[0] = at;
    } else {
      walk(host);
    }
    const out = [];
    for (const p of points) {
      if (p === host) continue;
      let b = blockOf(p, host);
      if (b === null) b = name === null ? null : wrapRun(run(p, host), name);
      if (b !== null && out.indexOf(b) < 0) out[out.length] = b;
    }
    // Los movimientos conservan los nodos de los extremos: se vuelve a seleccionar lo mismo.
    if (contains(host, sn) && contains(host, en)) select(sn, Math.min(so, length(sn)), en, Math.min(eo, length(en)));
    return out;
  };

  // ---- borrar e insertar ----
  // Nada de la linea queda por delante del punto.
  const nothingBefore = (node, offset, host) => {
    let p = isText(node) ? parentNode(node) : node, x = null;
    if (isText(node)) {
      if (offset > 0) return false;
      x = previousSibling(node);
    } else if (offset > 0) {
      x = childAt(node, offset - 1);
    }
    for (;;) {
      for (; x !== null; x = previousSibling(x)) {
        if (isBlock(x) || nameOf(x) === 'br') return true;
        if (!isText(x) || textData(x) !== '') return false;
      }
      if (p === host || isBlock(p)) return true;
      x = previousSibling(p);
      p = parentNode(p);
    }
  };
  const deleteSelection = (range, host) => {
    if (collapsed(range)) return;
    const a = blockOf(startC(range), host), b = blockOf(endC(range), host);
    const sn = startC(range), so = startO(range);
    deleteContents(range);
    let node = startC(range), offset = startO(range);
    // Los movimientos cambian el numero de hijos: el punto se recuerda por el nodo que le sigue.
    const next = !isText(node) && offset < count(node) ? childAt(node, offset) : null;
    if (a !== b && a !== null && b !== null && contains(host, a) && contains(host, b) && !contains(a, b) && !contains(b, a)) {
      // De un bloque sin nada no se arrastra el `<br>` que le daba altura.
      if (count(b) === 1 && nameOf(firstChild(b)) === 'br') remove(firstChild(b));
      moveChildren(b, a);
      removeEmptied(b, host, a);
      if (contains(a, sn)) { select(sn, Math.min(so, length(sn))); return; }
    } else if (a === null && b !== null && contains(host, b) && !isBlank(b) && nothingBefore(node, offset, host)) {
      // Si de la linea de antes no queda nada y el bloque de detras aun tiene algo, se queda
      // como esta.
      node = b;
      offset = 0;
    } else if (a === null && b !== null && contains(host, b)) {
      if (count(b) === 1 && nameOf(firstChild(b)) === 'br') remove(firstChild(b));
      if (node === b) { node = parentNode(b); offset = indexOf(b); }
      unwrap(b);
    } else if (b === null && a !== null && contains(host, a)) {
      const br = lastChild(a);
      if (br !== null && nameOf(br) === 'br') remove(br);
      for (let x = nextSibling(a); x !== null && !isBlock(x); x = nextSibling(a)) {
        appendChild(a, x);
        if (nameOf(x) === 'br') { remove(x); break; }
      }
    }
    if (next !== null && parentNode(next) === node) offset = indexOf(next);
    select(node, Math.min(offset, length(node)));
  };
  const insertNodes = nodes => {
    let range = current();
    const node = startC(range), offset = startO(range);
    let parent = node, ref = null;
    if (isText(node)) {
      parent = parentNode(node);
      ref = offset === 0 ? node : offset >= textData(node).length ? nextSibling(node) : splitText(node, offset);
    } else {
      ref = offset < count(node) ? childAt(node, offset) : null;
    }
    for (const n of nodes) insertBefore(parent, n, ref);
    if (nodes.length > 0) caretAfter(nodes[nodes.length - 1]);
  };
  const insertPlain = text => {
    const range = current();
    let node = startC(range), offset = startO(range);
    if (!isText(node)) {
      const kids = list(node);
      const before = offset > 0 ? kids[offset - 1] : null, at = offset < kids.length ? kids[offset] : null;
      if (before !== null && isText(before)) { node = before; offset = textData(before).length; }
      else if (at !== null && isText(at)) { node = at; offset = 0; }
      else {
        const t = createText(doc, text);
        insertBefore(node, t, at);
        // El `<br>` que solo daba altura a una linea vacia sobra.
        if (nameOf(at) === 'br' && before === null && nextSibling(at) === null && !(computed(node).display === 'inline' && hostOf(node) === node)) remove(at);
        select(t, text.length);
        return;
      }
    }
    insertData(node, offset, text);
    select(node, offset + text.length);
  };
  const lineBreak = () => {
    const br = make('br');
    insertNodes([br]);
    const p = parentNode(br);
    const next = nextSibling(br);
    // Al final de un bloque hace falta otro para que se vea la linea nueva.
    if (next === null || (isText(next) && textData(next) === '')) {
      appendChild(p, make('br'));
      select(p, indexOf(br) + 1);
    } else if (isText(next)) {
      lineStart(next);
      select(next, 0);
    }
  };
  // Partir un texto por su final deja nodos vacios, que no se quedan.
  const dropEmptyTexts = el => { for (const c of list(el)) if (isText(c) && textData(c) === '') remove(c); };
  const paragraph = host => {
    split(host);
    // Como Chrome, los espacios de los dos lados del corte se escriben para que se vean.
    const r = current();
    if (r === null || isText(startC(r))) return;
    const block = startC(r), before = previousSibling(block);
    const first = edgeText(block, false), last = before === null ? null : edgeText(before, true);
    // Partiendo al principio de la linea, lo que sigue no cambia.
    if (first && before !== null && !isBlank(before) && !(count(before) === 1 && nameOf(firstChild(before)) === 'br')) lineStart(first);
    if (last) lineEnd(last);
    // El cursor, dentro del texto con el que empieza la linea nueva.
    if (first) select(first, 0);
  };
  const split = host => {
    let range = current();
    let block = blockOf(startC(range), host);
    const node = startC(range), offset = startO(range);
    if (block !== null && nameOf(block) === 'li' && isBlank(block)) {
      // Intro en un elemento vacio de una lista: la lista termina.
      const ul = parentNode(block), after = make(separator);
      const rest = [];
      for (let x = nextSibling(block); x !== null; x = nextSibling(x)) rest[rest.length] = x;
      appendChild(after, make('br'));
      insertAfter(after, ul);
      if (rest.length > 0) {
        const more = cloneNode(ul, false);
        for (const x of rest) appendChild(more, x);
        insertAfter(more, after);
      }
      remove(block);
      if (firstChild(ul) === null) remove(ul);
      select(after, 0);
      return;
    }
    const r = createRange(doc);
    setStart(r, node, offset);
    if (block === null) {
      if (lineEmpty(host, host, true)) {
        let ref = node;
        if (node === host) ref = offset < count(host) ? childAt(host, offset) : null;
        else while (parentNode(ref) !== host) ref = parentNode(ref);
        const first = make(separator);
        appendChild(first, make('br'));
        insertBefore(host, first, ref);
        if (ref === null) {
          const second = make(separator);
          appendChild(second, make('br'));
          appendChild(host, second);
          select(second, 0);
        } else if (node === host) select(host, offset + 1);
        else select(node, offset);
        return;
      }
      // Texto suelto en el editable: lo que sigue al cursor pasa a un bloque nuevo.
      const el = make(separator);
      if (node === host) {
        const at = offset < count(host) ? childAt(host, offset) : null;
        const moved = [];
        for (let x = at; x !== null && !isBlock(x); x = nextSibling(x)) moved[moved.length] = x;
        insertBefore(host, el, at);
        for (const x of moved) appendChild(el, x);
      } else {
        const nodes = run(node, host), last = nodes[nodes.length - 1];
        setEnd(r, host, indexOf(last) + 1);
        const rest = extractContents(r);
        const br = lastChild(rest);
        if (br !== null && nameOf(br) === 'br') remove(br);
        appendChild(el, rest);
        let ref = node;
        while (parentNode(ref) !== host) ref = parentNode(ref);
        insertAfter(el, ref);
      }
      dropEmptyTexts(el);
      placeholder(el);
      select(el, 0);
      return;
    }
    setEnd(r, block, count(block));
    const tail = extractContents(r);
    const name = localName(block);
    const next = /^h[1-6]$/.test(name) && isBlank(tail) ? make(separator) : cloneNode(block, false);
    removeAttr(next, 'id');
    appendChild(next, tail);
    insertAfter(next, block);
    dropEmptyTexts(block);
    dropEmptyTexts(next);
    placeholder(block);
    placeholder(next);
    select(next, 0);
  };
  // El nodo anterior (o siguiente) en el orden del documento, sin salir de `host`.
  const step = (n, host, back) => {
    for (let x = n; x !== host; x = parentNode(x)) {
      let s = back ? previousSibling(x) : nextSibling(x);
      if (s === null) continue;
      while (!ATOMIC[nameOf(s)] && (back ? lastChild(s) : firstChild(s)) !== null) s = back ? lastChild(s) : firstChild(s);
      return s;
    }
    return null;
  };
  const CELL = set('caption table tbody td tfoot th thead tr');
  const blockGap = n => {
    const beside = s => s === null || isBlock(s);
    return /^[ \t\r\n]*$/.test(textData(n)) && !preserves(n) && beside(previousSibling(n)) && beside(nextSibling(n));
  };
  // El primer (o, `back`, el ultimo) texto con algo de `n`; `false` si antes hay algo que se ve.
  const edgeText = (n, back) => {
    if (isText(n)) return textData(n) === '' ? null : n;
    if (ATOMIC[nameOf(n)]) return false;
    for (let c = back ? lastChild(n) : firstChild(n); c !== null; c = back ? previousSibling(c) : nextSibling(c)) {
      const t = edgeText(c, back);
      if (t !== null) return t;
    }
    return null;
  };
  // Los blancos que dejan de verse al quedar `n` en medio de una linea.
  const trimEdge = (n, back) => {
    for (let t = edgeText(n, back), k = 0; t && !preserves(t) && k < 64; t = edgeText(n, back), k++) {
      const d = textData(t);
      let i = 0;
      while (i < d.length && ' \t\r\n'.indexOf(d[back ? d.length - 1 - i : i]) >= 0) i++;
      if (i === 0) return;
      deleteData(t, back ? d.length - i : 0, i);
      if (i < d.length) return;
      remove(t);
    }
  };
  // Quita `el` y lo que solo lo contenia a el, sin llevarse a `keep`.
  const removeEmptied = (el, host, keep) => {
    let p = parentNode(el);
    remove(el);
    while (p !== null && p !== host && !contains(p, keep) && isBlank(p) && CELL[nameOf(p)] !== 1) {
      const up = parentNode(p);
      remove(p);
      p = up;
    }
  };
  // Junta el final de `first` con el principio de `second`; `null`, texto suelto junto al otro.
  const join = (first, second, host) => {
    if (first !== null && second !== null && count(second) === 1 && nameOf(firstChild(second)) === 'br') {
      removeEmptied(second, host, first);
      // El `<br>` que tras un texto no se ve se va; el que da una linea vacia se queda, con el
      // cursor delante.
      const br = lastChild(first), text = br !== null && nameOf(br) === 'br' ? previousSibling(br) : null;
      if (text !== null && isText(text)) remove(br);
      const t = edgeText(first, true);
      if (t) select(t, textData(t).length);
      else select(first, count(first) - (lastChild(first) !== null && nameOf(lastChild(first)) === 'br' ? 1 : 0));
      return true;
    }
    if (first !== null) {
      const br = lastChild(first);
      if (br !== null && nameOf(br) === 'br') remove(br);
      trimEdge(first, true);
    }
    if (second !== null) trimEdge(second, false);
    // Lo ultimo de delante, donde queda el cursor.
    let before = first !== null ? lastChild(first) : previousSibling(second);
    while (before !== null && isElement(before) && !ATOMIC[nameOf(before)] && lastChild(before) !== null) before = lastChild(before);
    let at = null;
    if (first === null) {
      at = previousSibling(second);
      unwrap(second);
    } else if (second !== null) {
      at = count(first);
      moveChildren(second, first);
      removeEmptied(second, host, first);
    } else {
      at = count(first);
      for (let x = nextSibling(first); x !== null && !isBlock(x); x = nextSibling(first)) {
        appendChild(first, x);
        if (nameOf(x) === 'br') { remove(x); break; }
      }
    }
    const after = before === null && first !== null ? edgeText(first, false) : null;
    if (before !== null && isText(before)) select(before, textData(before).length);
    else if (after) select(after, 0);
    else if (first !== null) select(first, Math.min(at, count(first)));
    return true;
  };
  // Borra un caracter o un elemento suelto antes (`back`) o despues del cursor.
  const deleteOne = (host, back) => {
    const range = current();
    let node = startC(range), offset = startO(range);
    if (isText(node)) {
      const d = textData(node);
      if (back ? offset > 0 : offset < d.length) {
        const at = back ? offset - 1 : offset;
        const low = c => c >= 0xdc00 && c <= 0xdfff, high = c => c >= 0xd800 && c <= 0xdbff;
        let from = at, n = 1;
        if (back && low(d.charCodeAt(at)) && at > 0 && high(d.charCodeAt(at - 1))) { from = at - 1; n = 2; }
        if (!back && high(d.charCodeAt(at)) && low(d.charCodeAt(at + 1))) n = 2;
        deleteData(node, from, n);
        select(node, from);
        const b = blockOf(node, host);
        if (b !== null) placeholder(b);
        return true;
      }
    }
    let other;
    if (!isText(node) && (back ? offset > 0 : offset < count(node))) {
      other = childAt(node, back ? offset - 1 : offset);
      while (!ATOMIC[nameOf(other)] && (back ? lastChild(other) : firstChild(other)) !== null) other = back ? lastChild(other) : firstChild(other);
    } else {
      other = step(node, host, back);
    }
    // Los blancos entre bloques, que no se ven, se saltan y se van al juntarlos.
    const gaps = [];
    while (other !== null && isText(other) && (textData(other) === '' || blockGap(other))) {
      if (textData(other) !== '') gaps[gaps.length] = other;
      other = step(other, host, back);
    }
    if (other === null) return false;
    const here = blockOf(node, host), there = blockOf(other, host);
    // Suprimiendo al final de un bloque, el salto suelto que le sigue se va solo.
    if (!back && here !== null && there === null && nameOf(other) === 'br') { remove(other); return true; }
    // Una regla se borra sola: los bloques de sus lados se quedan como estan.
    if (here !== there && nameOf(other) !== 'hr') {
      // Las celdas de una tabla no se juntan.
      if (CELL[nameOf(here)] === 1 || CELL[nameOf(there)] === 1) return false;
      for (let i = 0; i < gaps.length; i++) remove(gaps[i]);
      return join(back ? there : here, back ? here : there, host);
    }
    if (ATOMIC[nameOf(other)]) {
      const p = parentNode(other), i = indexOf(other), before = previousSibling(other);
      remove(other);
      if (before !== null && isText(before)) select(before, textData(before).length);
      else if (back && isText(node) && offset === 0) select(node, 0);
      else select(p, i);
      return true;
    }
    if (!isText(other)) return false;
    select(other, back ? textData(other).length : 0);
    return deleteOne(host, back);
  };

  // ---- formato ----
  // El valor de una propiedad del atributo `style`, con los pesos en su palabra.
  const styleValue = (el, prop) => { const v = styleOf(el) ? styleOf(el)[prop] : ''; return v === '700' ? 'bold' : v === '400' ? 'normal' : v; };
  // Por las etiquetas hasta el editable y, si no, por el estilo calculado (el de las lineas de
  // texto no se hereda: se mira cada ancestro).
  const styled = (node, host, spec) => {
    for (let el = parentNode(node); isElement(el); el = parentNode(el)) {
      if (el === host) break;
      const value = styleValue(el, spec.css[0]);
      if (value === spec.off) return false;
      if (spec.tags[localName(el)] || value === spec.css[1]) return true;
    }
    if (spec.line === undefined) return spec.on(computed(parentNode(node)));
    for (let el = parentNode(node); isElement(el); el = parentNode(el)) {
      if (String(computed(el).textDecorationLine).indexOf(spec.line) >= 0) return true;
    }
    return false;
  };
  // Saca de `fmt` los nodos `chosen`: los demas conservan su formato en copias de `fmt`.
  const lift = (fmt, chosen) => {
    const holds = n => chosen.some(t => contains(n, t));
    const push = n => {
      if (!holds(n)) wrap(n, cloneNode(fmt, false));
      else if (!isText(n)) for (const c of list(n)) push(c);
    };
    for (const c of list(fmt)) push(c);
    unwrap(fmt);
  };
  // El ancestro de `n` por debajo de `host` que cumple `test`.
  const above = (n, host, test) => {
    for (let el = parentNode(n); el !== null && el !== host && isElement(el); el = parentNode(el)) if (test(el)) return el;
    return null;
  };
  const strip = (texts, host, test) => {
    for (const t of texts) {
      for (let el = above(t, host, test), k = 0; el !== null && k < 64; el = above(t, host, test), k++) lift(el, texts);
    }
  };
  // Envuelve los textos en `el()`; los hermanos seguidos comparten envoltorio.
  const surround = (texts, el) => {
    let last = null;
    for (const t of texts) {
      if (last !== null && previousSibling(t) === last) appendChild(last, t);
      else last = wrap(t, el());
    }
  };
  const toggle = (spec, range, host) => {
    const texts = textsIn(range, host);
    if (texts.length === 0) return false;
    if (texts.every(t => styled(t, host, spec))) {
      const prop = spec.css[0];
      strip(texts, host, el => spec.tags[localName(el)] === 1);
      for (const t of texts) {
        for (let el = parentNode(t); el !== host; el = parentNode(el)) {
          if (styleValue(el, prop) === spec.css[1]) styleOf(el)[prop] = '';
        }
      }
      // Si el formato viene de fuera (un titulo, el propio editable), se anula.
      if (spec.off !== undefined) surround(texts.filter(t => styled(t, host, spec)), () => { const span = make('span'); styleOf(span)[prop] = spec.off; return span; });
    } else {
      surround(texts.filter(t => !styled(t, host, spec)), () => {
        if (!styleWithCSS) return make(spec.tag);
        const span = make('span');
        styleOf(span)[spec.css[0]] = spec.css[1];
        return span;
      });
    }
    selectTexts(texts);
    return true;
  };
  const colorize = (command, value, range, host) => {
    const texts = textsIn(range, host);
    if (texts.length === 0) return false;
    const css = command === 'forecolor' ? 'color' : command === 'fontname' ? 'fontFamily' : command === 'fontsize' ? 'fontSize' : 'backgroundColor';
    const attr = command === 'forecolor' ? 'color' : command === 'fontname' ? 'face' : command === 'fontsize' ? 'size' : null;
    let size = 0;
    if (command === 'fontsize') {
      const m = /^\s*([+-]?)(\d+)/.exec(value);
      if (m === null) return false;
      size = m[1] === '+' ? 3 + +m[2] : m[1] === '-' ? 3 - +m[2] : +m[2];
      size = Math.max(1, Math.min(7, size));
    }
    surround(texts, () => {
      if (styleWithCSS || attr === null) {
        const span = make('span');
        styleOf(span)[css] = command === 'fontsize' ? SIZES[size - 1] : value;
        return span;
      }
      const font = make('font');
      setAttr(font, attr, command === 'fontsize' ? String(size) : value);
      return font;
    });
    selectTexts(texts);
    return true;
  };
  const anchorOf = (n, host) => (nameOf(n) === 'a' ? n : above(n, host, el => localName(el) === 'a'));
  const link = (url, range, host) => {
    if (url === '') return false;
    if (collapsed(range)) {
      const a = make('a');
      setAttr(a, 'href', url);
      appendChild(a, createText(doc, url));
      insertNodes([a]);
      return true;
    }
    const texts = textsIn(range, host);
    if (texts.length === 0) return false;
    strip(texts, host, el => localName(el) === 'a');
    surround(texts, () => { const a = make('a'); setAttr(a, 'href', url); return a; });
    selectTexts(texts);
    return true;
  };
  const unlink = (range, host) => {
    const found = [];
    const walk = n => {
      if (!intersects(range, n)) return;
      if (nameOf(n) === 'a') found[found.length] = n;
      for (const c of list(n)) walk(c);
    };
    walk(host);
    const inside = anchorOf(startC(range), host);
    if (inside !== null && found.indexOf(inside) < 0) found[found.length] = inside;
    if (found.length === 0) return false;
    const sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    for (const a of found) unwrap(a);
    if (isText(sn) && isText(en)) select(sn, so, en, eo);
    return true;
  };
  const formatBlock = (value, range, host) => {
    const name = value.replace(/^<|>$/g, '').toLowerCase();
    if (!FORMAT_BLOCKS[name]) return false;
    const sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    for (const b of blocks(range, host, name)) {
      if (localName(b) !== name && localName(b) !== 'li') rename(b, name);
    }
    if (contains(host, sn) && contains(host, en)) select(sn, Math.min(so, length(sn)), en, Math.min(eo, length(en)));
    return true;
  };
  const toggleList = (name, range, host) => {
    const sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    const found = blocks(range, host, 'div');
    if (found.length === 0) return false;
    if (found.every(b => localName(b) === 'li' && nameOf(parentNode(b)) === name)) {
      for (const li of found) {
        const holder = parentNode(li), out = make(separator);
        moveChildren(li, out);
        const rest = [];
        for (let x = nextSibling(li); x !== null; x = nextSibling(x)) rest[rest.length] = x;
        insertAfter(out, holder);
        if (rest.length > 0) {
          const more = cloneNode(holder, false);
          for (const x of rest) appendChild(more, x);
          insertAfter(more, out);
        }
        remove(li);
        if (firstChild(holder) === null) remove(holder);
      }
    } else {
      let holder = null;
      for (const b of found) {
        if (localName(b) === 'li') {
          if (nameOf(parentNode(b)) !== name) rename(parentNode(b), name);
          continue;
        }
        const li = make('li');
        moveChildren(b, li);
        if (holder === null || previousSibling(b) !== holder) {
          holder = make(name);
          insertBefore(parentNode(b), holder, b);
        }
        appendChild(holder, li);
        remove(b);
      }
    }
    if (contains(host, sn) && contains(host, en)) select(sn, Math.min(so, length(sn)), en, Math.min(eo, length(en)));
    return true;
  };

  // ---- sangria ----
  const QUOTE_STYLE = 'margin: 0 0 0 40px; border: none; padding: 0px;';
  const isList = n => { const name = nameOf(n); return name === 'ul' || name === 'ol'; };
  // El elemento llamado `name` que rodea a `n` dentro de `host`.
  const around = (n, host, name) => {
    for (let x = n; x !== null && x !== host; x = parentNode(x)) if (nameOf(x) === name) return x;
    return null;
  };
  // Los parrafos que toca la seleccion: un `li`, un bloque o una tanda de texto en linea.
  const paragraphs = (range, host) => {
    const points = [];
    const walk = n => {
      if (!intersects(range, n)) return;
      if (isText(n) || ATOMIC[nameOf(n)]) { points[points.length] = n; return; }
      for (const c of list(n)) walk(c);
    };
    if (collapsed(range)) {
      let at = startC(range);
      const o = startO(range);
      // Un cursor entre dos bloques no esta en ningun parrafo.
      if (!isText(at) && o > 0 && o < count(at) && isBlock(childAt(at, o - 1)) && isBlock(childAt(at, o))) return [];
      if (!isText(at) && count(at) > 0) at = childAt(at, o < count(at) ? o : o - 1);
      points[0] = at;
    } else {
      walk(host);
    }
    const out = [];
    for (const p of points) {
      if (p === host) continue;
      const li = around(p, host, 'li'), b = blockOf(p, host);
      let unit;
      if (li !== null) unit = [li];
      else if (b === null) unit = run(p, host);
      else if (nameOf(b) === 'blockquote' && b !== p) unit = run(p, b);
      else unit = [b];
      if (!out.some(u => u[0] === unit[0])) out[out.length] = unit;
    }
    return out;
  };
  const indentItem = li => {
    const holder = parentNode(li);
    if (!isList(holder)) return;
    const name = localName(holder);
    let sub = previousSibling(li);
    if (nameOf(sub) !== name) {
      sub = make(name);
      insertBefore(holder, sub, li);
    }
    appendChild(sub, li);
    const after = nextSibling(sub);
    if (nameOf(after) === name) { moveChildren(after, sub); remove(after); }
  };
  const indentBlocks = (range, host) => {
    if (firstChild(host) === null) {
      const quote = make('blockquote');
      setAttr(quote, 'style', QUOTE_STYLE);
      appendChild(quote, make('br'));
      appendChild(host, quote);
      select(quote, 0);
      return;
    }
    let quote = null;
    for (const unit of paragraphs(range, host)) {
      if (nameOf(unit[0]) === 'li') { indentItem(unit[0]); continue; }
      if (quote === null || previousSibling(unit[0]) !== quote) {
        quote = make('blockquote');
        setAttr(quote, 'style', QUOTE_STYLE);
        insertBefore(parentNode(unit[0]), quote, unit[0]);
      }
      for (const n of unit) appendChild(quote, n);
      // El `<br>` que cerraba la linea sobra dentro del bloque.
      const br = lastChild(quote);
      if (nameOf(br) === 'br' && previousSibling(br) !== null) remove(br);
    }
  };
  // Saca `nodes` (hijos seguidos de `holder`) fuera de el; lo de detras queda en una copia.
  const lifted = (holder, nodes) => {
    const rest = [];
    for (let x = nextSibling(nodes[nodes.length - 1]); x !== null; x = nextSibling(x)) rest[rest.length] = x;
    let at = holder;
    for (const n of nodes) { insertAfter(n, at); at = n; }
    if (rest.length > 0) {
      const more = cloneNode(holder, false);
      for (const x of rest) appendChild(more, x);
      insertAfter(more, at);
    }
    if (firstChild(holder) === null) remove(holder);
  };
  // El contenido de `el` pasa a su sitio, seguido de un `<br>` si detras hay algo en la linea.
  const dissolve = (el, host) => {
    const last = lastChild(el);
    let follows = false;
    for (let x = el; x !== host && !follows; x = parentNode(x)) follows = nextSibling(x) !== null;
    if (follows && nameOf(last) !== 'br') appendChild(el, make('br'));
    unwrap(el);
  };
  const outdentBlocks = (range, host) => {
    for (const unit of paragraphs(range, host)) {
      const first = unit[0];
      if (nameOf(first) === 'li') {
        const holder = parentNode(first);
        if (!isList(holder)) continue;
        const nested = isList(parentNode(holder));
        lifted(holder, unit);
        if (!nested) dissolve(first, host);
        continue;
      }
      const quote = around(parentNode(first), host, 'blockquote');
      if (quote === null) continue;
      let top = first;
      while (parentNode(top) !== quote) top = parentNode(top);
      const nodes = top === first ? unit : [top];
      lifted(quote, nodes);
      if (nodes.length === 1 && (nameOf(top) === 'p' || nameOf(top) === 'div')) dissolve(top, host);
      else if (!isBlock(nodes[nodes.length - 1])) {
        const end = nodes[nodes.length - 1];
        if (nameOf(end) !== 'br' && nextSibling(end) !== null) insertAfter(make('br'), end);
      }
    }
  };
  const indentation = (deeper, range, host) => {
    const sn = startC(range), so = startO(range), en = endC(range), eo = endO(range);
    if (deeper) indentBlocks(range, host);
    else outdentBlocks(range, host);
    if (sn !== host && contains(host, sn) && contains(host, en)) select(sn, Math.min(so, length(sn)), en, Math.min(eo, length(en)));
    return true;
  };

  // ---- ordenes ----
  const SUPPORTED = set('backcolor bold copy createlink cut defaultparagraphseparator delete fontname fontsize forecolor formatblock forwarddelete hilitecolor indent inserthorizontalrule inserthtml insertimage insertlinebreak insertorderedlist insertparagraph inserttext insertunorderedlist italic justifycenter justifyfull justifyleft justifyright outdent redo removeformat selectall strikethrough stylewithcss subscript superscript underline undo unlink unselect usecss');
  // Las que tambien actuan sobre un campo de texto.
  const IN_FIELDS = set('copy cut delete forwarddelete insertlinebreak insertparagraph inserttext selectall unselect');
  const ANYWHERE = set('copy cut selectall unselect stylewithcss usecss defaultparagraphseparator');

  // Las de formato, que un editable `plaintext-only` no admite.
  const RICH = set('backcolor bold createlink fontname fontsize forecolor formatblock hilitecolor indent insertorderedlist insertunorderedlist italic justifycenter justifyfull justifyleft justifyright outdent removeformat strikethrough subscript superscript underline unlink');

  const clipboard = cut => {
    if (!N.canCopy()) return false;
    const c = context();
    let text, target;
    if (c.field !== null) {
      const { el, f, secret } = c.field;
      text = secret ? '' : f.value(el).slice(f.start(el), f.end(el));
      target = el;
    } else {
      text = copyText();
      const r = current();
      target = r === null ? N.focused() : isElement(startC(r)) ? startC(r) : parentNode(startC(r));
    }
    const prevented = N.clipboard(cut ? 'cut' : 'copy', target, text);
    if (cut && !prevented && c.editable && text !== '') {
      if (c.field !== null) edit(c.field, '', c.field.f.start(c.field.el), c.field.f.end(c.field.el), 'deleteByCut');
      else { deleteSelection(current(), c.host); notify(c.host, 'deleteByCut'); }
    }
    return true;
  };
  const edit = ({ el, f }, text, from, to, type, data) => {
    f.setRange(el, text, from, to, 'end');
    notify(el, type, data);
  };
  const inField = (command, value, c) => {
    const { el, f, multi } = c.field;
    const from = f.start(el), to = f.end(el);
    if (command === 'selectall') { f.select(el); return true; }
    if (command === 'unselect') { f.setSelection(el, to, to); return true; }
    if (!c.editable) return false;
    if (command === 'inserttext' || command === 'insertlinebreak' || command === 'insertparagraph') {
      if (command !== 'inserttext' && !multi) return false;
      let text = command === 'inserttext' ? (multi ? value.replace(/\r\n?/g, '\n') : value.replace(/[\r\n]+/g, ' ')) : '\n';
      const max = f.maxLength(el);
      if (max >= 0) text = text.slice(0, Math.max(0, max - (f.value(el).length - (to - from))));
      const lines = command !== 'inserttext';
      edit(c.field, text, from, to, lines ? 'insertLineBreak' : 'insertText', lines ? undefined : text);
      return true;
    }
    const back = command === 'delete';
    let a = from, b = to;
    if (a === b) {
      const v = f.value(el), pair = i => /[\ud800-\udbff][\udc00-\udfff]/.test(v.slice(i, i + 2));
      if (back && a > 0) a -= a > 1 && pair(a - 2) ? 2 : 1;
      else if (!back && b < v.length) b += pair(b) ? 2 : 1;
      else return true;
    }
    edit(c.field, '', a, b, back ? 'deleteContentBackward' : 'deleteContentForward');
    return true;
  };
  const FORGETS = set('delete forwarddelete formatblock indent inserthorizontalrule inserthtml insertimage insertorderedlist insertunorderedlist justifycenter justifyfull justifyleft justifyright');
  const inDocument = (command, value, c) => {
    const { host, range } = c;
    if (command === 'selectall') {
      const root = host !== null ? host : bodyOf(doc) !== null ? bodyOf(doc) : rootOf(doc);
      select(root, 0, root, count(root));
      return true;
    }
    if (command === 'unselect') { removeAllRanges(selection()); return true; }
    if (host === null || (RICH[command] === 1 && plainOf(startC(range), host))) return false;
    let type, data, done = true;
    const atCaret = collapsed(range);
    const spec = INLINE[command];
    if (spec !== undefined) {
      if (collapsed(range)) { setPending(command, range, host); return true; }
      done = toggle(spec, range, host);
      type = spec.type;
    } else if (JUSTIFY[command] !== undefined) {
      for (const b of blocks(range, host, 'div')) styleOf(b).textAlign = JUSTIFY[command][0];
      type = JUSTIFY[command][1];
    } else if (LISTS[command] !== undefined) {
      done = toggleList(LISTS[command][0], range, host);
      type = LISTS[command][1];
    } else {
      switch (command) {
        case 'inserttext': {
          const placed = collapsed(range);
          deleteSelection(range, host);
          insertLines(value, host, false, placed);
          type = 'insertText'; data = value;
          break;
        }
        case 'inserthtml': {
          deleteSelection(range, host);
          const t = make('template');
          apply(setHTML, t, [value]);
          insertNodes(list(templateContent(t)));
          type = 'insertFromPaste';
          break;
        }
        case 'insertimage': {
          if (value === '') return false;
          deleteSelection(range, host);
          const img = make('img');
          setAttr(img, 'src', value);
          insertNodes([img]);
          type = '';
          break;
        }
        case 'inserthorizontalrule':
          deleteSelection(range, host);
          insertNodes([make('hr')]);
          type = 'insertHorizontalRule';
          break;
        case 'insertlinebreak':
          deleteSelection(range, host);
          carrying(lineBreak);
          type = 'insertLineBreak';
          break;
        case 'insertparagraph':
          deleteSelection(range, host);
          carrying(() => paragraph(host));
          type = 'insertParagraph';
          break;
        case 'delete':
        case 'forwarddelete': {
          const back = command === 'delete';
          type = back ? 'deleteContentBackward' : 'deleteContentForward';
          if (!remove_(type, host, null)) return true;
          break;
        }
        case 'createlink': done = link(value, range, host); type = 'insertLink'; break;
        case 'unlink': done = unlink(range, host); type = ''; break;
        case 'removeformat': {
          const texts = textsIn(range, host);
          strip(texts, host, el => PLAIN[localName(el)] === 1);
          selectTexts(texts);
          type = 'formatRemove';
          break;
        }
        case 'formatblock': done = formatBlock(value, range, host); type = ''; break;
        case 'indent':
        case 'outdent': {
          const deeper = command === 'indent';
          done = indentation(deeper, range, host);
          type = deeper ? 'formatIndent' : 'formatOutdent';
          break;
        }
        case 'forecolor':
        case 'backcolor':
        case 'hilitecolor':
        case 'fontname':
        case 'fontsize':
          done = !collapsed(range) && colorize(command, value, range, host);
          type = command === 'forecolor' ? 'formatFontColor' : command === 'fontname' ? 'formatFontName' : command === 'fontsize' ? '' : 'formatBackColor';
          break;
        default: return false;
      }
    }
    // Las demas ordenes que cambian algo lo olvidan; no lo que queda del texto borrado.
    if (done && atCaret && FORGETS[command] === 1) pending = null;
    if (done) notify(host, type, data);
    return done;
  };

  const perform = (command, value) => {
    if (command === 'stylewithcss') { styleWithCSS = value !== 'false'; return true; }
    if (command === 'usecss') { styleWithCSS = value === 'false'; return true; }
    if (command === 'defaultparagraphseparator') {
      const v = value.toLowerCase();
      if (v !== 'p' && v !== 'div') return false;
      separator = v;
      return true;
    }
    if (command === 'copy' || command === 'cut') return clipboard(command === 'cut');
    if (command === 'undo' || command === 'redo') return history(command === 'undo', false);
    const c = context();
    if (c.field !== null) return IN_FIELDS[command] === 1 && inField(command, value, c);
    if (c.host === null || command === 'selectall' || command === 'unselect') return inDocument(command, value, c);
    return record(c.host, command, () => inDocument(command, value, c));
  };

  const enabled = command => {
    if (SUPPORTED[command] !== 1) return false;
    if (command === 'copy' || command === 'cut') return N.canCopy();
    if (command === 'undo' || command === 'redo') return (command === 'undo' ? undoStack : redoStack).length > 0;
    const c = context();
    if (ANYWHERE[command] === 1) return true;
    if (c.field !== null) return c.editable && IN_FIELDS[command] === 1;
    return c.editable && !(RICH[command] === 1 && c.host !== null && plainOf(null, c.host));
  };
  // Los textos (o el del cursor) cuyo formato decide `state` y `value`.
  const probe = c => {
    const r = c.range;
    if (r === null || c.host === null) return null;
    let n = startC(r);
    if (!collapsed(r) && isText(n) && startO(r) >= textData(n).length) n = step(n, c.host, false) || n;
    else if (!isText(n) && count(n) > startO(r)) n = childAt(n, startO(r));
    while (!isText(n) && firstChild(n) !== null) n = firstChild(n);
    return n;
  };
  const state = command => {
    const c = context();
    if (command === 'stylewithcss') return styleWithCSS;
    if (c.field !== null) return false;
    const marks = c.range === null ? null : pendingAt(c.range);
    if (marks !== null && marks[command] !== undefined) return marks[command];
    const n = probe(c);
    if (n === null || n === c.host) return false;
    const spec = INLINE[command];
    if (spec !== undefined) return styled(n, c.host, spec);
    if (LISTS[command] !== undefined) {
      const li = above(n, c.host, el => localName(el) === 'li');
      return li !== null && nameOf(parentNode(li)) === LISTS[command][0];
    }
    if (JUSTIFY[command] !== undefined) {
      const b = blockOf(n, c.host) || c.host;
      const align = computed(b).textAlign, want = JUSTIFY[command][0];
      return align === want || (want === 'left' && align === 'start');
    }
    return false;
  };
  const query = command => {
    if (command === 'defaultparagraphseparator') return separator;
    if (SUPPORTED[command] !== 1) return '';
    if (INLINE[command] !== undefined || LISTS[command] !== undefined || JUSTIFY[command] !== undefined) return String(state(command));
    const c = context();
    const n = c.field === null ? probe(c) : null;
    if (n === null || n === c.host) return '';
    const el = isElement(n) ? n : parentNode(n);
    if (command === 'formatblock') {
      const b = above(n, c.host, x => FORMAT_BLOCKS[localName(x)] === 1);
      return b === null ? '' : localName(b);
    }
    const s = computed(el);
    if (command === 'forecolor') return s.color;
    if (command === 'fontname') return s.fontFamily;
    if (command === 'backcolor' || command === 'hilitecolor') {
      for (let x = el; isElement(x); x = parentNode(x)) {
        const bg = computed(x).backgroundColor;
        if (bg !== 'rgba(0, 0, 0, 0)' && bg !== 'transparent') return bg;
      }
      return 'rgba(0, 0, 0, 0)';
    }
    if (command === 'fontsize') {
      const px = parseFloat(s.fontSize), sizes = [10, 13, 16, 18, 24, 32, 48];
      let best = 0;
      for (let i = 1; i < sizes.length; i++) if (Math.abs(sizes[i] - px) < Math.abs(sizes[best] - px)) best = i;
      return String(best + 1);
    }
    return '';
  };

  // ---- deshacer ----
  // Lo que cambio cada orden, anotado con un observador, para aplicarlo al reves.
  const undoStack = [], redoStack = [];
  const MAX_STEPS = 100, MAX_CHANGES = 10000;
  const snapshot = () => { const r = current(); return r === null ? null : [startC(r), startO(r), endC(r), endO(r)]; };
  const samePoints = (a, b) => a !== null && b !== null && a[0] === b[0] && a[1] === b[1] && a[2] === b[2] && a[3] === b[3];
  const restore = at => { if (at !== null && isConnected(at[0]) && isConnected(at[2])) select(at[0], Math.min(at[1], length(at[0])), at[2], Math.min(at[3], length(at[2]))); };
  const changesOf = records => {
    const out = [];
    for (let i = 0; i < records.length && i < MAX_CHANGES; i++) {
      const r = records[i], type = rType(r), t = rTarget(r);
      if (type === 'childList') out[out.length] = { type, t, added: nodes(rAdded(r)), removed: nodes(rRemoved(r)), next: rNext(r) };
      else out[out.length] = { type, t, name: type === 'attributes' ? rName(r) : null, old: rOld(r), now: null };
    }
    // El valor nuevo de cada cambio es el anterior del siguiente en el mismo sitio.
    for (let i = 0; i < out.length; i++) {
      const c = out[i];
      if (c.type === 'childList') continue;
      let j = i + 1;
      while (j < out.length && !(out[j].type === c.type && out[j].t === c.t && out[j].name === c.name)) j++;
      c.now = j < out.length ? out[j].old : c.type === 'attributes' ? getAttr(c.t, c.name) : textData(c.t);
    }
    return out;
  };
  const push = step => {
    const last = undoStack.length > 0 ? undoStack[undoStack.length - 1] : null;
    // Lo que se escribe o se borra seguido se deshace junto, y cada composicion entera.
    const joins = last !== null && last.host === step.host && last.kind === step.kind &&
      (step.kind.indexOf('compose') === 0 || ((step.kind === 'insertText' || step.kind === 'delete') && samePoints(last.after, step.before)));
    if (joins && last.changes.length < MAX_CHANGES) {
      for (const c of step.changes) last.changes[last.changes.length] = c;
      last.after = step.after;
    } else {
      undoStack[undoStack.length] = step;
      if (undoStack.length > MAX_STEPS) apply(Array.prototype.shift, undoStack, []);
    }
    redoStack.length = 0;
  };
  const record = (host, kind, f) => {
    const before = snapshot(), observer = new Observer(() => {});
    observe(observer, host, { subtree: true, childList: true, attributes: true, attributeOldValue: true, characterData: true, characterDataOldValue: true });
    try {
      return f();
    } finally {
      const changes = changesOf(takeRecords(observer));
      disconnect(observer);
      if (changes.length > 0) push({ host, kind, before, after: snapshot(), changes });
    }
  };
  const replay = (changes, forward) => {
    for (let k = 0; k < changes.length; k++) {
      const c = changes[forward ? k : changes.length - 1 - k];
      if (c.type === 'childList') {
        for (const x of forward ? c.removed : c.added) if (parentNode(x) === c.t) removeChild(c.t, x);
        const ref = c.next !== null && parentNode(c.next) === c.t ? c.next : null;
        for (const x of forward ? c.added : c.removed) insertBefore(c.t, x, ref);
      } else if (c.type === 'characterData') {
        apply(setData, c.t, [forward ? c.now : c.old]);
      } else {
        const v = forward ? c.now : c.old;
        if (v === null) removeAttr(c.t, c.name); else setAttr(c.t, c.name, v);
      }
    }
  };
  // `user`: lo pidio el usuario, con su `beforeinput`.
  const history = (undo, user) => {
    const from = undo ? undoStack : redoStack, to = undo ? redoStack : undoStack;
    while (from.length > 0 && !isConnected(from[from.length - 1].host)) from.length--;
    if (from.length === 0) return false;
    const step = from[from.length - 1], type = undo ? 'historyUndo' : 'historyRedo';
    if (user && !N.before(step.host, type, null, true, [], null)) return true;
    if (from[from.length - 1] !== step) return true;
    from.length--;
    replay(step.changes, !undo);
    restore(undo ? step.before : step.after);
    to[to.length] = step;
    notify(step.host, type);
    return true;
  };

  // ---- lo que escribe el usuario ----
  const FORMATS = { __proto__: null, formatBold: 'bold', formatItalic: 'italic', formatUnderline: 'underline' };
  // Como Chrome, manda el host: un `plaintext-only` dentro de un editable con formato lo admite,
  // y en `designMode` (el host es el `<body>`) tambien.
  const plainOf = (node, host) => {
    const v = getAttr(host, 'contenteditable');
    return v !== null && v.toLowerCase() === 'plaintext-only';
  };
  const preserves = node => { const w = computed(isElement(node) ? node : parentNode(node)).whiteSpace; return w === 'pre' || w === 'pre-wrap' || w === 'break-spaces'; };
  // Nada visible en la linea a un lado de `node`, sin salir de su bloque.
  const atLineEdge = (node, host, back) => {
    for (let x = node; x !== host; x = parentNode(x)) {
      for (let s = back ? previousSibling(x) : nextSibling(x); s !== null; s = back ? previousSibling(s) : nextSibling(s)) {
        if (nameOf(s) === 'br' || isBlock(s)) return true;
        if (!isBlank(s)) return false;
      }
      if (isBlock(parentNode(x))) break;
    }
    return true;
  };
  // Nada entre el cursor y el principio (`back`) o el final de su linea.
  const lineEmpty = (host, block, back) => {
    const at = current();
    if (at === null) return false;
    const r = createRange(doc);
    if (back) { setStart(r, block, 0); setEnd(r, startC(at), startO(at)); }
    else { setEnd(r, block, length(block)); setStart(r, startC(at), startO(at)); }
    let found = null;
    // La ultima (o primera) cosa visible: un salto cierra la linea.
    const walk = n => {
      if (found !== null) return;
      if (isText(n)) {
        const d = textData(n);
        if (d !== '') found = back && d[d.length - 1] === '\n' && preserves(block);
        return;
      }
      const name = nameOf(n);
      if (name === 'br') { found = back; return; }
      if (ATOMIC[name]) { found = false; return; }
      const kids = list(n);
      for (let i = 0; i < kids.length; i++) walk(kids[back ? kids.length - 1 - i : i]);
      if (found === null && BLOCK[name] === 1) found = true;
    };
    walk(cloneContents(r));
    return found === null ? true : found;
  };
  const isSpace = c => c === ' ' || c === '\u00a0';
  // El texto que precede (`back`) o sigue a `n` en su linea, entrando en los elementos en linea y
  // saliendo de ellos; `null` si antes hay un salto, un bloque o algo que se ve.
  // `kept`: tambien el texto que conserva los blancos.
  const inlineNeighbour = (n, host, back, kept) => {
    for (let x = n; ;) {
      let s = back ? previousSibling(x) : nextSibling(x);
      if (s === null) {
        x = parentNode(x);
        if (x === null || x === host || isBlock(x)) return null;
        continue;
      }
      while (isElement(s)) {
        if (nameOf(s) === 'br' || ATOMIC[nameOf(s)] || isBlock(s) || getAttr(s, 'contenteditable') === 'false') return null;
        const kids = list(s);
        if (kids.length === 0) break;
        s = kids[back ? kids.length - 1 : 0];
      }
      if (isText(s) && textData(s) !== '') return !kept && preserves(s) ? null : s;
      x = s;
    }
  };
  // Los espacios seguidos alrededor de `offset` se escriben para que se vean: se alternan con
  // espacios de no separacion, que tambien van al principio y al final de su texto, haya lo que
  // haya al lado. Cada texto va por separado, como en Chrome.
  const rebalance = (node, offset, hidden) => {
    if (!isText(node) || preserves(node)) return;
    const d = textData(node);
    let a = Math.min(offset, d.length), b = a;
    while (a > 0 && isSpace(d[a - 1])) a--;
    while (b < d.length && isSpace(d[b])) b++;
    if (a === b) return;
    // Los que ya no se veian antes de borrar se dejan como estan.
    if (hidden !== null && hidden.node === node && (a === 0 && b <= hidden.head || b === d.length && b - a <= hidden.tail)) return;
    const first = a === 0, last = b === d.length;
    let out = '';
    for (let i = a; i < b; i++) out += (i - a) % 2 === 0 ? '\u00a0' : ' ';
    if (b - a === 1 && !first && !last) out = ' ';
    else {
      if (first) out = '\u00a0' + out.slice(1);
      if (last) out = out.slice(0, -1) + '\u00a0';
    }
    if (out === d.slice(a, b)) return;
    const at = snapshot();
    replaceData(node, a, b - a, out);
    restore(at);
  };
  const rebalanceCaret = (before, hidden = null) => {
    const r = current();
    if (r === null || !collapsed(r)) return;
    const node = startC(r), offset = startO(r);
    if (before > 0 && offset >= before) rebalance(node, offset - before, hidden);
    rebalance(node, offset, hidden);
  };
  // Al partir una linea, varios espacios seguidos junto al corte quedan en uno, que se vea.
  const lineStart = t => {
    const d = textData(t);
    // Un espacio de no separacion ya se ve: se queda como esta.
    if (d[0] !== ' ' || preserves(t)) return;
    let n = 0;
    while (n < d.length && d[n] === ' ') n++;
    if (n > 1) deleteData(t, 0, n - 1);
    rebalance(t, 0, null);
  };
  const lineEnd = t => {
    const d = textData(t);
    if (d[d.length - 1] !== ' ' || preserves(t)) return;
    let n = 0;
    while (n < d.length && d[d.length - 1 - n] === ' ') n++;
    if (n > 1) deleteData(t, d.length - n, n - 1);
    rebalance(t, textData(t).length, null);
  };
  // Los espacios normales que empiezan o acaban la linea, que no se ven, en el texto del cursor.
  const hiddenSpaces = host => {
    const r = current();
    if (r === null || !isText(startC(r))) return null;
    const node = startC(r), d = textData(node);
    let head = 0, tail = 0;
    while (head < d.length && d[head] === ' ') head++;
    while (tail < d.length && d[d.length - 1 - tail] === ' ') tail++;
    if (head > 0 && !atLineEdge(node, host, true)) head = 0;
    if (tail > 0 && !atLineEdge(node, host, false)) tail = 0;
    return head + tail > 0 ? { __proto__: null, node, head, tail } : null;
  };
  const blockHere = host => { const r = current(); const b = blockOf(startC(r), host); return b === null ? host : b; };
  // Una linea vacia al final de su bloque necesita un `<br>` para verse.
  const ensureLine = host => {
    const r = current();
    if (r === null || !collapsed(r)) return;
    const block = blockHere(host);
    if (block === host && computed(host).display === 'inline') return;
    if (!lineEmpty(host, block, true) || !lineEmpty(host, block, false)) return;
    let node = startC(r), offset = startO(r);
    const br = make('br');
    if (isText(node)) {
      const p = parentNode(node);
      insertBefore(p, br, offset === 0 ? node : offset >= textData(node).length ? nextSibling(node) : splitText(node, offset));
    } else {
      const kids = list(node);
      if (offset < kids.length && nameOf(kids[offset]) === 'br') return;
      insertBefore(node, br, offset < kids.length ? kids[offset] : null);
    }
    select(parentNode(br), indexOf(br));
  };
  // Tras borrar: fuera los elementos en linea que quedan vacios y el cursor, tras el texto anterior.
  const prune = (n, host) => {
    while (n !== null && n !== host && !isBlock(n) && isConnected(n) && isBlank(n) && parentNode(n) !== null) {
      const p = parentNode(n);
      remove(n);
      n = p;
    }
  };
  const tidy = host => {
    const r = current();
    if (r === null || !collapsed(r)) return;
    let n = startC(r), o = startO(r);
    while (n !== host && !isBlock(n) && isBlank(n) && parentNode(n) !== null) {
      const p = parentNode(n), i = indexOf(n);
      remove(n);
      n = p; o = i;
    }
    if (!isText(n)) {
      let t = o > 0 ? childAt(n, o - 1) : null;
      while (t !== null && isElement(t) && !ATOMIC[nameOf(t)] && !isBlock(t) && getAttr(t, 'contenteditable') !== 'false') t = lastChild(t);
      if (t !== null && isText(t)) { n = t; o = textData(t).length; }
    }
    select(n, o);
    // El editable sin nada se queda con un `<br>`.
    const only = count(host) === 1 ? firstChild(host) : null;
    if (only !== null && nameOf(only) === 'div' && attributeNames(only).length === 0 && count(only) <= 1 && (firstChild(only) === null || nameOf(firstChild(only)) === 'br')) {
      remove(only);
      appendChild(host, make('br'));
      select(host, 0);
    }
  };

  // El formato pedido con el cursor, hasta que se escriba o el cursor se vaya.
  let pending = null;
  const pendingAt = r => (pending !== null && collapsed(r) && startC(r) === pending.node && startO(r) === pending.offset ? pending.marks : null);
  const marksAt = (node, host) => {
    const out = { __proto__: null };
    for (const k of ['bold', 'italic', 'underline', 'strikethrough']) out[k] = isText(node) && styled(node, host, INLINE[k]);
    return out;
  };
  const setPending = (command, range, host) => {
    const marks = pendingAt(range) || { __proto__: null };
    const n = startC(range);
    const now = marks[command] !== undefined ? marks[command] : styled(isText(n) ? n : firstChild(n) || n, host, INLINE[command]);
    marks[command] = !now;
    // Superindice y subindice no van juntos.
    if (!now && command === 'superscript') marks.subscript = false;
    if (!now && command === 'subscript') marks.superscript = false;
    pending = { node: startC(range), offset: startO(range), marks };
  };
  // Los elementos en linea que dan estilo a `node`, de dentro afuera: al borrar su texto, lo
  // siguiente que se escribe va en una copia de ellos, como en Chrome.
  const shellsAt = (node, host) => {
    const out = [];
    for (let x = node === undefined ? null : parentNode(node); x !== null && x !== host && !isBlock(x); x = parentNode(x)) {
      const name = nameOf(x);
      if (name === 'sub' || name === 'sup' || name === 'font' || (name !== 'a' && getAttr(x, 'style') !== null && !tabSpan(x))) out[out.length] = x;
    }
    return out;
  };
  const shell = el => {
    const out = make(nameOf(el));
    for (const a of attributeNames(el)) setAttr(out, a, getAttr(el, a));
    return out;
  };
  // Como en Chrome, al partir la linea el formato pedido pasa a la nueva.
  const carrying = split => {
    const r = current(), marks = r === null ? null : pendingAt(r);
    split();
    const now = current();
    pending = marks && now !== null && collapsed(now) ? { node: startC(now), offset: startO(now), marks } : null;
  };
  // Lo que solo daba altura a la linea vacia del cursor: un `<br>` o un `\n` al final.
  const fillerAt = r => {
    const n = startC(r), o = startO(r);
    let next = isText(n) ? (o < textData(n).length ? n : nextSibling(n)) : o < count(n) ? childAt(n, o) : null;
    while (next !== null && isText(next) && textData(next) === '') next = nextSibling(next);
    if (next === null || nextSibling(next) !== null) return null;
    if (nameOf(next) === 'br') return next;
    return isText(next) && textData(next).slice(next === n ? o : 0) === '\n' && preserves(next) ? next : null;
  };
  // Como Chrome, un tabulador va en su propio `<span>`, que conserva los blancos.
  const TAB_STYLE = 'white-space:pre';
  const tabSpan = n => nameOf(n) === 'span' && getAttr(n, 'style') === TAB_STYLE && count(n) === 1 && isText(firstChild(n)) && /^\t+$/.test(textData(firstChild(n)));
  const insertTab = text => {
    const node = startC(current());
    if (isText(node) && tabSpan(parentNode(node))) { insertPlain(text); return; }
    const span = make('span');
    setAttr(span, 'style', TAB_STYLE);
    appendChild(span, createText(doc, text));
    insertNodes([span]);
    select(firstChild(span), text.length);
  };
  // Detras de `node`, dentro de `el`, no queda nada que se vea.
  const endsIn = (el, node) => {
    for (let x = node; x !== el; x = parentNode(x)) {
      for (let s = nextSibling(x); s !== null; s = nextSibling(s)) if (!isBlank(s)) return false;
    }
    return true;
  };
  // Donde escribe Chrome con el cursor puesto en el borde de un elemento en linea: en el texto de
  // antes, pero nunca al final de un enlace; y lo que no es tabulador, fuera del suyo.
  const settle = (host, tab) => {
    const r = current();
    if (r === null || !collapsed(r)) return;
    let node = startC(r), offset = startO(r);
    if (!isText(node)) {
      const at = childAt(node, offset), before = childAt(node, offset - 1);
      if (at === undefined || !isText(at) || before === undefined || isText(before)) return;
      node = at;
      offset = 0;
    }
    const linkOf = n => above(n, host, el => localName(el) === 'a' && getAttr(el, 'href') !== null);
    if (offset === 0) {
      const prev = inlineNeighbour(node, host, true, true);
      const link = prev === null ? null : linkOf(prev);
      // Unos blancos que no se ven, al principio de la linea, no son donde escribir.
      const unseen = prev !== null && /^[ \t\r\n]*$/.test(textData(prev)) && !preserves(prev) && atLineEdge(prev, host, true);
      if (prev !== null && !unseen && !tabSpan(parentNode(prev)) && (link === null || contains(link, node))) {
        node = prev;
        offset = textData(prev).length;
        select(node, offset);
      }
    }
    if (offset !== textData(node).length) return;
    const out = !tab && tabSpan(parentNode(node)) ? parentNode(node) : linkOf(node);
    if (out !== null && endsIn(out, node)) select(parentNode(out), indexOf(out) + 1);
  };
  // `placed`: el cursor estaba puesto ahi, no quedo de borrar la seleccion.
  const typeText = (text, host, placed) => {
    const marks = pendingAt(current()), shells = marks === null ? null : pending.shells;
    pending = null;
    const tab = /^\t+$/.test(text) && !plainOf(startC(current()), host);
    if (placed) settle(host, tab);
    // En una linea vacia sobra lo que solo le daba altura; el salto del final de un editable en
    // linea se conserva.
    const block = blockHere(host);
    const filler = !(block === host && computed(host).display === 'inline') && lineEmpty(host, block, true) ? fillerAt(current()) : null;
    const inside = filler !== null && filler === startC(current());
    if (tab) insertTab(text); else insertPlain(text);
    let r = current();
    const node = startC(r), end = startO(r);
    if (filler !== null && parentNode(filler) !== null) {
      if (inside) deleteData(filler, end, 1); else remove(filler);
      restore([node, end, node, end]);
    }
    if (marks !== null && isText(node) && end >= text.length) {
      // Lo escrito, a su propio nodo dentro de las copias de lo que se borro.
      if (shells !== undefined && shells.length > 0) {
        if (end < textData(node).length) splitText(node, end);
        const typed = end > text.length ? splitText(node, end - text.length) : node;
        let top = typed;
        for (let i = 0; i < shells.length; i++) top = wrap(top, shells[i]);
        select(typed, 0, typed, text.length);
      } else select(node, end - text.length, node, end);
      for (const k in marks) {
        r = current();
        const t = isText(startC(r)) ? startC(r) : firstChild(startC(r));
        if (t !== null && styled(t, host, INLINE[k]) !== marks[k]) toggle(INLINE[k], r, host);
      }
      r = current();
      select(endC(r), endO(r));
    }
    rebalanceCaret(text.length);
  };
  const newline = host => {
    pending = null;
    insertPlain('\n');
    if (lineEmpty(host, blockHere(host), false)) {
      const r = current(), node = startC(r), offset = startO(r);
      const ref = isText(node) ? (offset >= textData(node).length ? nextSibling(node) : splitText(node, offset)) : childAt(node, offset) || null;
      insertBefore(isText(node) ? parentNode(node) : node, createText(doc, '\n'), ref);
      select(node, offset);
    }
  };
  // Lo que se pega no trae nada que se ejecute.
  const DROPPED = set('script style iframe frame frameset object embed applet link meta base title noscript template form svg math');
  const clean = n => {
    for (const c of list(n)) {
      if (isText(c)) continue;
      if (!isElement(c) || DROPPED[localName(c)]) { remove(c); continue; }
      const names = attributeNames(c);
      for (let i = 0; i < names.length; i++) {
        const a = names[i];
        const value = String(getAttr(c, a)).replace(/[\u0000-\u0020]/g, '').toLowerCase();
        if (a.toLowerCase().indexOf('on') === 0 || /^(javascript|vbscript|data:text\/html)/.test(value) || a === 'srcdoc') removeAttr(c, a);
      }
      clean(c);
    }
  };
  const insertLines = (text, host, plain, placed) => {
    if (plain) { insertPlain(text.replace(/\r\n?/g, '\n')); return; }
    const lines = text.replace(/\r\n?/g, '\n').split('\n');
    for (let i = 0; i < lines.length && i < 10000; i++) {
      if (i > 0) paragraph(host);
      if (lines[i] !== '') typeText(lines[i], host, placed && i === 0);
    }
  };
  const remove_ = (type, host, target) => {
    const back = type.indexOf('Backward') > 0 || type === 'deleteByCut';
    if (target !== null) select(target[0], target[1], target[2], target[3]);
    let r = current();
    const hidden = hiddenSpaces(host);
    if (collapsed(r)) {
      if (!deleteOne(host, back)) return false;
      tidy(host);
    } else {
      // Como Chrome, lo siguiente se escribe con el formato de lo borrado. Sin partir el texto si
      // no hace falta: los espacios de sus lados se miran juntos.
      const sn = startC(r);
      const text = isText(sn) && startO(r) < textData(sn).length ? sn : textsIn(r, host)[0];
      const was = text === undefined ? null : marksAt(text, host), around = shellsAt(text, host);
      const parent = text === undefined ? null : parentNode(text);
      const end = endC(current()), start = startC(current());
      deleteSelection(current(), host);
      prune(end, host);
      prune(start, host);
      tidy(host);
      ensureLine(host);
      // Si de lo que daba el estilo queda algo, se escribe con lo que haya en el cursor.
      const kept = parent !== null && parent !== host && !isBlock(parent) && isConnected(parent);
      if (was !== null && !kept) {
        r = current();
        const is = marksAt(startC(r), host), marks = { __proto__: null };
        let any = false;
        for (const k in was) if (was[k] !== is[k]) { marks[k] = was[k]; any = true; }
        const shells = [];
        for (let i = 0; i < around.length; i++) if (!isConnected(around[i])) shells[shells.length] = shell(around[i]);
        pending = any || shells.length > 0 ? { node: startC(r), offset: startO(r), marks, shells } : null;
      }
    }
    // Con el cursor al final de un texto y un espacio al principio del siguiente, es ese el que se
    // escribe para que se vea; el de delante, si lo hay, se queda como esta.
    r = current();
    const node = startC(r);
    if (isText(node) && startO(r) === textData(node).length) {
      const next = inlineNeighbour(node, host, false);
      if (next !== null) {
        const d = textData(node), head = textData(next)[0], space = head === ' ' || head === '\u00a0';
        if (space) rebalance(next, 0, null);
        // El espacio del final sigue viendose: ya es de no separacion, con otro detras, o seguido
        // de texto.
        if (d[d.length - 1] === '\u00a0' || (d[d.length - 1] === ' ' && (space || d[d.length - 2] !== ' '))) return true;
      }
    }
    rebalanceCaret(0, hidden);
    return true;
  };
  // Un cambio pedido por el usuario: `beforeinput`, la accion si no lo cancelan e `input`.
  const user = (type, data, html, target) => {
    composing = null;
    if (type === 'historyUndo' || type === 'historyRedo') return history(type === 'historyUndo', true);
    let r = current();
    if (r === null) return false;
    let host = hostOf(commonAncestor(r));
    if (host === null) return false;
    const plain = plainOf(startC(r), host);
    if (plain) {
      if (FORMATS[type] !== undefined) return false;
      if (type === 'insertParagraph') type = 'insertLineBreak';
    }
    const was = snapshot(), at = target === null ? was : target;
    const transfer = type === 'insertFromPaste' ? N.transfer(data === null ? undefined : data, plain || html === null ? undefined : html) : null;
    const value = type === 'insertText' ? data : null;
    const ranges = plain ? [] : [new StaticRange({ startContainer: at[0], startOffset: at[1], endContainer: at[2], endOffset: at[3] })];
    if (!N.before(host, type, value, true, ranges, transfer)) return true;
    // Un oyente pudo mover la seleccion o cambiar el documento.
    r = current();
    if (r === null) return true;
    host = hostOf(commonAncestor(r));
    if (host === null) return true;
    const moved = !samePoints(was, snapshot());
    const deleting = type.indexOf('delete') === 0;
    const done = record(host, deleting ? 'delete' : type, () => {
      if (FORMATS[type] !== undefined) {
        if (collapsed(r)) { setPending(FORMATS[type], r, host); return false; }
        return toggle(INLINE[FORMATS[type]], r, host);
      }
      if (deleting) return remove_(type, host, moved ? null : at);
      const placed = collapsed(r);
      deleteSelection(r, host);
      switch (type) {
        case 'insertText': typeText(data, host, placed); break;
        case 'insertParagraph': carrying(() => paragraph(host)); break;
        case 'insertLineBreak': carrying(() => { if (plain || preserves(startC(current()))) newline(host); else lineBreak(); }); break;
        case 'insertFromPaste':
          if (!plain && html !== null) {
            const t = make('template');
            apply(setHTML, t, [html]);
            const content = templateContent(t);
            clean(content);
            insertNodes(list(content));
          } else if (data !== null) insertLines(data, host, plain, placed);
          break;
        default: return false;
      }
      return true;
    });
    if (done) N.input(host, type, value, false, transfer);
    return true;
  };

  // ---- composicion con IME ----
  let composing = null, compositions = 0;
  const compose = (text, done) => {
    if (composing !== null && composing.node !== null && !isConnected(composing.node)) composing = null;
    let r = current();
    if (composing === null) {
      if (r === null || text === '') return;
      const host = hostOf(commonAncestor(r));
      if (host === null) return;
      pending = null;
      composing = { host, node: null, start: 0, len: 0, kind: 'compose' + (++compositions) };
      N.composition(host, 'compositionstart', collapsed(r) ? '' : selectionText(selection()));
    }
    const c = composing, host = c.host;
    const held = () => c.node !== null && c.start + c.len <= length(c.node);
    if (held()) select(c.node, c.start, c.node, c.start + c.len);
    N.composition(host, 'compositionupdate', text);
    r = current();
    if (r === null || composing !== c) return;
    const plain = plainOf(startC(r), host);
    const ranges = plain ? [] : [new StaticRange({ startContainer: startC(r), startOffset: startO(r), endContainer: endC(r), endOffset: endO(r) })];
    N.before(host, 'insertCompositionText', text, false, ranges, null);
    r = current();
    if (r === null || composing !== c) return;
    record(host, c.kind, () => {
      if (held()) {
        replaceData(c.node, c.start, c.len, text);
        select(c.node, c.start + text.length);
      } else {
        deleteSelection(r, host);
        insertPlain(text);
        const at = current();
        c.node = startC(at);
        c.start = startO(at) - text.length;
      }
      c.len = text.length;
      if (done) rebalanceCaret(text.length);
    });
    N.input(host, 'insertCompositionText', text === '' ? null : text, true, null);
    if (done) {
      composing = null;
      N.composition(host, 'compositionend', text);
    }
  };

  const lower = c => c.toLowerCase();
  return {
    exec: (command, value) => {
      // Como Chrome, una orden lanzada desde los oyentes de otra no se ejecuta.
      if (running) return false;
      running = true;
      try { return SUPPORTED[lower(command)] === 1 && perform(lower(command), value); } finally { running = false; }
    },
    supported: command => SUPPORTED[lower(command)] === 1,
    enabled: command => enabled(lower(command)),
    state: command => SUPPORTED[lower(command)] === 1 && state(lower(command)),
    value: command => query(lower(command)),
    user,
    compose,
  };
})
