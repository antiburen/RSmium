// `document.execCommand` y `queryCommand*`, con las ordenes de Chrome que mas usan los editores,
// sobre los campos de texto y los `contenteditable`. El portapapeles y los eventos de confianza
// van por `editing.rs` (`N`). Lo que no esta aqui se declara como no admitido (ver
// docs/estado/webapi.md). Se carga la primera vez que un documento usa una de esas funciones.
(function (N) {
  'use strict';
  const g = globalThis, O = Object, apply = Reflect.apply, gopd = O.getOwnPropertyDescriptor;
  // Metodos y lecturas del DOM, fijados al cargar.
  const M = (C, name) => { const f = g[C].prototype[name]; return (o, ...a) => apply(f, o, a); };
  const own = (o, name) => { while (o !== null && gopd(o, name) === undefined) o = O.getPrototypeOf(o); return gopd(o, name); };
  const G = (C, name) => { const f = own(g[C].prototype, name).get; return o => apply(f, o, []); };
  const doc = g.document;
  const getSelection = M('Document', 'getSelection'), activeElement = G('Document', 'activeElement');
  const createElement = M('Document', 'createElement'), createText = M('Document', 'createTextNode'), createRange = M('Document', 'createRange');
  const nodeType = G('Node', 'nodeType'), parentNode = G('Node', 'parentNode'), firstChild = G('Node', 'firstChild'), lastChild = G('Node', 'lastChild');
  const nextSibling = G('Node', 'nextSibling'), previousSibling = G('Node', 'previousSibling'), childNodes = G('Node', 'childNodes');
  const insertBefore = M('Node', 'insertBefore'), appendChild = M('Node', 'appendChild'), removeChild = M('Node', 'removeChild');
  const cloneNode = M('Node', 'cloneNode'), contains = M('Node', 'contains');
  const localName = G('Element', 'localName'), getAttr = M('Element', 'getAttribute'), setAttr = M('Element', 'setAttribute'), removeAttr = M('Element', 'removeAttribute');
  const isEditable = G('HTMLElement', 'isContentEditable'), styleOf = G('HTMLElement', 'style');
  const computedStyle = g.getComputedStyle, computed = el => apply(computedStyle, g, [el]);
  const textData = G('CharacterData', 'data'), insertData = M('CharacterData', 'insertData'), deleteData = M('CharacterData', 'deleteData'), splitText = M('Text', 'splitText');
  const rangeCount = G('Selection', 'rangeCount'), getRangeAt = M('Selection', 'getRangeAt'), removeAllRanges = M('Selection', 'removeAllRanges');
  const setBaseAndExtent = M('Selection', 'setBaseAndExtent'), selectionText = M('Selection', 'toString');
  const startC = G('Range', 'startContainer'), startO = G('Range', 'startOffset'), endC = G('Range', 'endContainer'), endO = G('Range', 'endOffset');
  const collapsed = G('Range', 'collapsed'), commonAncestor = G('Range', 'commonAncestorContainer'), deleteContents = M('Range', 'deleteContents');
  const extractContents = M('Range', 'extractContents'), setStart = M('Range', 'setStart'), setEnd = M('Range', 'setEnd'), intersects = M('Range', 'intersectsNode');
  const templateContent = G('HTMLTemplateElement', 'content'), setHTML = own(g.Element.prototype, 'innerHTML').set;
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
  const list = n => { const c = childNodes(n), out = []; for (let i = 0; i < c.length; i++) out[out.length] = c[i]; return out; };
  const indexOf = n => { let i = 0; for (let x = previousSibling(n); x !== null; x = previousSibling(x)) i++; return i; };
  const length = n => (isText(n) ? textData(n).length : childNodes(n).length);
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
    for (let p = parentNode(el); isElement(p) && isEditable(p); p = parentNode(p)) el = p;
    return el;
  };
  const textField = () => {
    const a = activeElement(doc);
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
      if (!isText(sn) && childNodes(sn).length > 0) at = childNodes(sn)[so < childNodes(sn).length ? so : so - 1];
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
  const deleteSelection = (range, host) => {
    if (collapsed(range)) return;
    const a = blockOf(startC(range), host), b = blockOf(endC(range), host);
    deleteContents(range);
    const node = startC(range), offset = startO(range);
    if (a !== b && a !== null && b !== null && contains(host, a) && contains(host, b) && !contains(a, b) && !contains(b, a)) {
      moveChildren(b, a);
      remove(b);
    }
    select(node, offset);
  };
  const insertNodes = nodes => {
    let range = current();
    const node = startC(range), offset = startO(range);
    let parent = node, ref = null;
    if (isText(node)) {
      parent = parentNode(node);
      ref = offset === 0 ? node : offset >= textData(node).length ? nextSibling(node) : splitText(node, offset);
    } else {
      ref = offset < childNodes(node).length ? childNodes(node)[offset] : null;
    }
    for (const n of nodes) insertBefore(parent, n, ref);
    if (nodes.length > 0) caretAfter(nodes[nodes.length - 1]);
  };
  const insertPlain = text => {
    const range = current();
    let node = startC(range), offset = startO(range);
    if (!isText(node)) {
      const kids = childNodes(node);
      const before = offset > 0 ? kids[offset - 1] : null, at = offset < kids.length ? kids[offset] : null;
      if (before !== null && isText(before)) { node = before; offset = textData(before).length; }
      else if (at !== null && isText(at)) { node = at; offset = 0; }
      else {
        const t = createText(doc, text);
        insertBefore(node, t, at);
        // El `<br>` que solo daba altura a una linea vacia sobra.
        if (nameOf(at) === 'br' && before === null && nextSibling(at) === null) remove(at);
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
    // Al final de un bloque hace falta otro para que se vea la linea nueva.
    if (nextSibling(br) === null || (isText(nextSibling(br)) && textData(nextSibling(br)) === '')) {
      appendChild(p, make('br'));
      select(p, indexOf(br) + 1);
    }
  };
  const paragraph = host => {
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
      // Texto suelto en el editable: lo que sigue al cursor pasa a un bloque nuevo.
      const el = make(separator);
      if (node === host) {
        const at = offset < childNodes(host).length ? childNodes(host)[offset] : null;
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
      placeholder(el);
      select(el, 0);
      return;
    }
    setEnd(r, block, childNodes(block).length);
    const tail = extractContents(r);
    const name = localName(block);
    const next = /^h[1-6]$/.test(name) && isBlank(tail) ? make(separator) : cloneNode(block, false);
    removeAttr(next, 'id');
    appendChild(next, tail);
    insertAfter(next, block);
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
    if (!isText(node) && (back ? offset > 0 : offset < childNodes(node).length)) {
      other = childNodes(node)[back ? offset - 1 : offset];
      while (!ATOMIC[nameOf(other)] && (back ? lastChild(other) : firstChild(other)) !== null) other = back ? lastChild(other) : firstChild(other);
    } else {
      other = step(node, host, back);
    }
    while (other !== null && isText(other) && textData(other) === '') other = step(other, host, back);
    if (other === null) return false;
    const here = blockOf(node, host), there = blockOf(other, host);
    if (here !== there) {
      // En el borde de un bloque se juntan los dos.
      const first = back ? there : here, second = back ? here : there;
      if (first !== null && second !== null) {
        const end = childNodes(first).length;
        const br = lastChild(first);
        if (br !== null && nameOf(br) === 'br') remove(br);
        const at = Math.min(end, childNodes(first).length);
        moveChildren(second, first);
        remove(second);
        select(first, at);
        return true;
      }
      if (first === null && second !== null) {
        const at = lastChild(back ? other : node);
        moveChildren(second, parentNode(second));
        remove(second);
        if (at !== null) select(at, length(at));
        return true;
      }
    }
    if (ATOMIC[nameOf(other)]) {
      const p = parentNode(other), i = indexOf(other);
      remove(other);
      if (back && isText(node) && offset === 0) select(node, 0); else select(p, i);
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
    for (let el = parentNode(n); el !== null && el !== host; el = parentNode(el)) if (test(el)) return el;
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

  // ---- ordenes ----
  const SUPPORTED = set('backcolor bold copy createlink cut defaultparagraphseparator delete fontname fontsize forecolor formatblock forwarddelete hilitecolor inserthorizontalrule inserthtml insertimage insertlinebreak insertorderedlist insertparagraph inserttext insertunorderedlist italic justifycenter justifyfull justifyleft justifyright removeformat selectall strikethrough stylewithcss subscript superscript underline unlink unselect usecss');
  // Las que tambien actuan sobre un campo de texto.
  const IN_FIELDS = set('copy cut delete forwarddelete insertlinebreak insertparagraph inserttext selectall unselect');
  const ANYWHERE = set('copy cut selectall unselect stylewithcss usecss defaultparagraphseparator');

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
      target = r === null ? activeElement(doc) : isElement(startC(r)) ? startC(r) : parentNode(startC(r));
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
  const inDocument = (command, value, c) => {
    const { host, range } = c;
    if (command === 'selectall') {
      const root = host !== null ? host : doc.body !== null ? doc.body : doc.documentElement;
      select(root, 0, root, childNodes(root).length);
      return true;
    }
    if (command === 'unselect') { removeAllRanges(selection()); return true; }
    if (host === null) return false;
    let type, data, done = true;
    const spec = INLINE[command];
    if (spec !== undefined) {
      done = !collapsed(range) && toggle(spec, range, host);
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
          deleteSelection(range, host);
          const lines = value.replace(/\r\n?/g, '\n').split('\n');
          for (let i = 0; i < lines.length && i < 10000; i++) {
            if (i > 0) paragraph(host);
            if (lines[i] !== '') insertPlain(lines[i]);
          }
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
          lineBreak();
          type = 'insertLineBreak';
          break;
        case 'insertparagraph':
          deleteSelection(range, host);
          paragraph(host);
          type = 'insertParagraph';
          break;
        case 'delete':
        case 'forwarddelete': {
          const back = command === 'delete';
          type = back ? 'deleteContentBackward' : 'deleteContentForward';
          if (!collapsed(range)) deleteSelection(range, host);
          else if (!deleteOne(host, back)) return true;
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
    const c = context();
    if (c.field !== null) return IN_FIELDS[command] === 1 && inField(command, value, c);
    return inDocument(command, value, c);
  };

  const enabled = command => {
    if (SUPPORTED[command] !== 1) return false;
    if (command === 'copy' || command === 'cut') return N.canCopy();
    const c = context();
    if (ANYWHERE[command] === 1) return true;
    if (c.field !== null) return c.editable && IN_FIELDS[command] === 1;
    return c.editable;
  };
  // Los textos (o el del cursor) cuyo formato decide `state` y `value`.
  const probe = c => {
    const r = c.range;
    if (r === null || c.host === null) return null;
    let n = startC(r);
    if (!collapsed(r) && isText(n) && startO(r) >= textData(n).length) n = step(n, c.host, false) || n;
    else if (!isText(n) && childNodes(n).length > startO(r)) n = childNodes(n)[startO(r)];
    while (!isText(n) && firstChild(n) !== null) n = firstChild(n);
    return n;
  };
  const state = command => {
    const c = context();
    if (command === 'stylewithcss') return styleWithCSS;
    if (c.field !== null) return false;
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
  };
})
