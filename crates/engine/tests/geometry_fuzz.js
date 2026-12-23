// Documentos al azar (con semilla) y todas las preguntas de geometria, seleccion, cursor y puntero
// sobre cada uno de sus nodos. Lo usa `geometry_fuzz.rs`.
let seed = 0;
const rnd = () => {
  seed = (seed + 0x6D2B79F5) | 0;
  let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
};
const pick = a => a[(rnd() * a.length) | 0];
const TAGS = ('div div div span span span p b a table table tbody thead tfoot tr tr td td th caption colgroup col ul ol li img br wbr ' +
  'input textarea button select option optgroup details summary fieldset legend ruby rt rp pre canvas video hr dialog label meter progress svg ' +
  'input img iframe h1 blockquote math audio object').split(' ');
const STYLES = ['display:inline', 'display:block', 'display:inline-block', 'display:contents', 'display:contents', 'display:none', 'display:flex',
  'display:inline-flex', 'display:grid', 'display:inline-grid', 'display:table', 'display:inline-table', 'display:table-row', 'display:table-row-group',
  'display:table-cell', 'display:table-caption', 'display:table-column', 'display:table-column-group', 'display:table-header-group',
  'display:table-footer-group', 'display:list-item', 'display:flow-root', 'display:ruby', 'display:ruby-text', 'display:-webkit-box;-webkit-line-clamp:2',
  'float:left', 'float:right', 'clear:both', 'position:relative', 'position:absolute', 'position:fixed', 'position:sticky;top:2px', 'top:5px',
  'left:-30px', 'inset:0', 'visibility:hidden', 'visibility:visible', 'visibility:collapse', 'overflow:hidden', 'overflow:scroll',
  'writing-mode:vertical-rl', 'writing-mode:vertical-lr', 'direction:rtl', 'unicode-bidi:bidi-override', 'unicode-bidi:isolate',
  'unicode-bidi:plaintext', 'columns:2', 'column-span:all', 'transform:rotate(30deg)', 'transform:scale(0)', 'width:0', 'width:20px',
  'height:0', 'height:3px', 'max-height:10px', 'white-space:pre', 'white-space:nowrap', 'white-space:pre-wrap', 'white-space:break-spaces',
  'text-overflow:ellipsis;overflow:hidden', 'vertical-align:top', 'vertical-align:middle', 'vertical-align:sub', 'zoom:2',
  'content-visibility:hidden', 'line-height:0', 'font-size:0', 'padding:7px', 'margin:-8px', 'border:3px solid', 'text-indent:-50px',
  'text-align:justify', 'text-align:right', 'word-break:break-all', 'border-collapse:collapse', 'caption-side:bottom', 'empty-cells:hide',
  'contain:size', 'contain:layout', 'aspect-ratio:2', 'order:-1', 'flex:1', 'grid-column:2', 'z-index:-1', 'opacity:0', 'pointer-events:none',
  'user-select:none', 'user-select:all', 'text-transform:uppercase', 'letter-spacing:4px', 'word-spacing:9px', 'field-sizing:content',
  'flex-wrap:wrap', 'flex-direction:column-reverse', 'grid-template-columns:repeat(3,1fr)', 'grid-template-columns:subgrid', 'grid-row:span 3',
  'grid-column:-5 / 9', 'text-wrap:balance', 'text-wrap:pretty', 'list-style-position:inside', 'column-count:3;column-rule:1px solid',
  'column-width:1px', 'min-width:100px;max-width:10px', 'min-height:50px;max-height:2px', 'width:min-content', 'width:fit-content',
  'height:100%', 'width:-20px', 'box-sizing:border-box;width:1px;padding:9px', 'border-spacing:30px', 'table-layout:fixed;width:5px',
  'resize:both;overflow:auto', 'overflow:clip', 'overflow-x:scroll;overflow-y:visible', 'position:relative;top:-9999px', 'margin-left:1e9px',
  'font-size:9000px', 'line-height:900px', 'letter-spacing:-20px', 'text-indent:100%', 'padding:100%', 'transform:translate(50%,-50%) skew(80deg)',
  'filter:blur(2px)', 'backface-visibility:hidden;transform:rotateY(180deg)', 'perspective:1px', 'scroll-snap-type:both mandatory',
  'scroll-snap-align:center', 'anchor-name:--a', 'position:absolute;position-anchor:--a;top:anchor(bottom);width:anchor-size(width)',
  'mix-blend-mode:multiply', 'appearance:none', 'text-decoration:underline wavy', 'text-shadow:1px 1px', 'outline:2px solid', 'shape-outside:circle()'];
const WORDS = ['a', 'ab', 'hola', 'mundo que sigue', ' ', '  ', '\n', '\t', '', 'שלום', 'עולם abc', 'مرحبا', '123', 'e\u0301', '\u00ad', '\u200b',
  '👨‍👩‍👧', '🇪🇸', 'ﬁ', 'x'.repeat(60), '.', '-', '(', ')', '\u2028', '\u00a0', '中文字', '\u202e', '\u2067', '\u2069', 'una línea\notra'];
const VOID = new Set('img br wbr input col hr'.split(' '));
const SVG = 'http://www.w3.org/2000/svg';

function drawing(e) {
  e.setAttribute('width', '60');
  e.setAttribute('height', '30');
  const t = e.appendChild(document.createElementNS(SVG, pick(['text', 'g', 'a'])));
  t.setAttribute('x', '5');
  t.setAttribute('y', '20');
  t.appendChild(document.createTextNode(pick(WORDS)));
  t.appendChild(document.createElementNS(SVG, pick(['tspan', 'rect', 'foreignObject']))).textContent = pick(WORDS);
}

function fill(parent, depth, budget) {
  const n = 1 + ((rnd() * 4) | 0);
  for (let i = 0; i < n && budget.left > 0; i++) {
    budget.left--;
    if (rnd() < 0.3 || depth > 4) {
      parent.appendChild(document.createTextNode(pick(WORDS) + (rnd() < 0.5 ? pick(WORDS) : '')));
      continue;
    }
    const tag = pick(TAGS);
    const e = tag === 'svg' ? document.createElementNS(SVG, tag) : document.createElement(tag);
    let style = '';
    for (let k = (rnd() * 3.5) | 0; k > 0; k--) style += pick(STYLES) + ';';
    if (style) e.setAttribute('style', style);
    if (rnd() < 0.2) e.setAttribute('class', pick(['a', 'b', 'c', 'd', 'e', 'f']));
    if (rnd() < 0.04) e.setAttribute('contenteditable', pick(['true', 'false', 'plaintext-only']));
    if (rnd() < 0.05) e.setAttribute('dir', pick(['rtl', 'ltr', 'auto']));
    parent.appendChild(e);
    if (tag === 'svg') { drawing(e); continue; }
    if (VOID.has(tag)) continue;
    if (tag === 'details' && rnd() < 0.5) e.open = true;
    if (tag === 'dialog' && rnd() < 0.7) e.setAttribute('open', '');
    if (tag === 'textarea') { e.value = pick(WORDS) + pick(WORDS); continue; }
    if (tag === 'input') e.type = pick(['text', 'checkbox', 'radio', 'range', 'file', 'color', 'date', 'number', 'password', 'submit', 'image', 'hidden', 'search', 'time']), e.value = e.type === 'file' ? '' : pick(['', 'abc', '12', 'שלום']);
    if (tag === 'img' && rnd() < 0.5) e.alt = pick(WORDS), e.src = pick(['data:image/gif;base64,R0lGODlhAQABAIAAAP///wAAACH5BAEAAAAALAAAAAABAAEAAAICRAEAOw==', 'data:,x', '']);
    if ((tag === 'td' || tag === 'th') && rnd() < 0.5) e.setAttribute(pick(['colspan', 'rowspan']), pick(['0', '2', '3', '1000']));
    if ((tag === 'col' || tag === 'colgroup') && rnd() < 0.3) e.setAttribute('span', pick(['0', '3', '1000']));
    if (tag === 'select') { if (rnd() < 0.3) e.multiple = true; if (rnd() < 0.3) e.size = 3; }
    if (tag === 'math') { e.innerHTML = '<mi>x</mi><mfrac><mn>1</mn><mn>2</mn></mfrac>'; continue; }
    if (tag === 'iframe') { if (rnd() < 0.5) e.srcdoc = '<p>marco ' + pick(WORDS); continue; }
    if (rnd() < 0.05 && (tag === 'div' || tag === 'span' || tag === 'p')) {
      const root = e.attachShadow({ mode: 'open' });
      fill(root, depth + 1, budget);
      root.appendChild(document.createElement('slot'));
    }
    fill(e, depth + 1, budget);
  }
}

window.gen = s => {
  seed = s;
  scrollTo(0, 0);
  getSelection().removeAllRanges();
  const old = document.getElementById('r');
  if (old) old.remove();
  const r = document.createElement('div');
  r.id = 'r';
  if (rnd() < 0.6) r.setAttribute('contenteditable', 'true');
  if (rnd() < 0.2) r.setAttribute('style', pick(STYLES));
  fill(r, 0, { left: 12 + ((rnd() * 30) | 0) });
  document.body.appendChild(r);
  return '';
};

const all = () => {
  const out = [document.documentElement, document.body];
  const walk = n => {
    out.push(n);
    if (n.shadowRoot) walk(n.shadowRoot);
    for (let c = n.firstChild; c; c = c.nextSibling) walk(c);
  };
  const r = document.getElementById('r');
  if (r) walk(r);
  return out;
};
const size = n => (n.nodeType === 3 ? n.data.length : n.childNodes.length);
let thrown = 0;
const attempt = f => { try { f(); } catch (e) { thrown++; } };

window.probe = s => {
  seed = s * 31 + 7;
  const nodes = all(), points = [], range = document.createRange(), sel = getSelection();
  for (const n of nodes) {
    if (n.nodeType === 1) {
      attempt(() => {
        const b = n.getBoundingClientRect();
        points.push([b.left, b.top], [b.right - 1, b.bottom - 1], [b.left + b.width / 2, b.top + b.height / 2]);
        n.getClientRects();
        void [n.offsetTop, n.offsetLeft, n.offsetWidth, n.offsetHeight, n.offsetParent, n.clientWidth, n.clientHeight, n.clientTop, n.clientLeft,
          n.scrollWidth, n.scrollHeight, n.innerText, n.checkVisibility && n.checkVisibility()];
        const cs = getComputedStyle(n);
        void [cs.width, cs.height, cs.top, cs.left, cs.transform, cs.margin];
      });
    }
    if (n.nodeType === 11) continue;
    const len = size(n), step = len > 12 ? Math.ceil(len / 12) : 1;
    for (let at = 0; at <= len; at += step) {
      attempt(() => {
        range.setStart(n, at);
        range.collapse(true);
        range.getClientRects();
        range.getBoundingClientRect();
      });
    }
    attempt(() => {
      range.selectNodeContents(n);
      range.getClientRects();
      range.getBoundingClientRect();
      range.toString();
      range.selectNode(n);
      range.getClientRects();
    });
    const other = pick(nodes.filter(m => m.nodeType !== 11));
    attempt(() => {
      sel.setBaseAndExtent(n, (rnd() * (len + 1)) | 0, other, (rnd() * (size(other) + 1)) | 0);
      sel.toString();
      for (let i = 0; i < sel.rangeCount; i++) { const g = sel.getRangeAt(i); g.getClientRects(); g.getBoundingClientRect(); }
    });
    attempt(() => sel.collapse(n, (rnd() * (len + 1)) | 0));
    for (const granularity of ['character', 'word', 'line', 'lineboundary', 'sentence', 'paragraph', 'paragraphboundary', 'documentboundary']) {
      const direction = pick(['forward', 'backward', 'left', 'right']);
      attempt(() => sel.modify(pick(['move', 'extend']), direction, granularity));
    }
    attempt(() => sel.containsNode(n, true));
  }
  for (let y = 0; y < 300; y += 23) for (let x = 0; x < 420; x += 29) points.push([x, y]);
  for (const [x, y] of points) {
    attempt(() => {
      document.elementFromPoint(x, y);
      document.elementsFromPoint(x, y);
      if (document.caretPositionFromPoint) { const p = document.caretPositionFromPoint(x, y); if (p && p.getClientRect) p.getClientRect(); }
      if (document.caretRangeFromPoint) document.caretRangeFromPoint(x, y);
    });
  }
  // Sin volver a pintar: se cambia el arbol y se pregunta otra vez, tambien por lo que ya no esta.
  const live = nodes.slice(3).filter(n => n.nodeType !== 11);
  for (let i = 0; i < 8 && live.length; i++) {
    const a = pick(live), b = pick(live);
    attempt(() => {
      switch ((rnd() * 9) | 0) {
        case 0: a.remove(); break;
        case 1: b.appendChild(a); break;
        case 2: a.setAttribute('style', pick(STYLES)); break;
        case 3: if (a.nodeType === 3) a.splitText((rnd() * a.length) | 0); else a.textContent = pick(WORDS); break;
        case 4: if (a.nodeType === 3) a.data = pick(WORDS); else a.hidden = true; break;
        case 5: a.parentNode.normalize(); break;
        case 6: a.scrollTop = 1e9; a.scrollLeft = -5; break;
        case 7: sel.selectAllChildren(a.nodeType === 1 ? a : a.parentNode); document.execCommand(pick(['bold', 'italic', 'delete', 'forwardDelete', 'insertUnorderedList', 'insertOrderedList', 'indent', 'outdent', 'insertParagraph', 'insertLineBreak', 'justifyCenter', 'removeFormat']), false); break;
        default: sel.collapse(a, (rnd() * (size(a) + 1)) | 0); document.execCommand(pick(['insertText', 'insertHTML', 'formatBlock']), false, pick(['z', ' ', '<table><tr><td>t</table>', 'h2', '\n'])); break;
      }
    });
    for (const n of [a, b]) {
      attempt(() => {
        range.selectNodeContents(n);
        range.getClientRects();
        range.getBoundingClientRect();
        if (n.nodeType === 1) void [n.getBoundingClientRect(), n.offsetTop, n.offsetParent, n.scrollHeight, n.innerText];
        sel.collapse(n, (rnd() * (size(n) + 1)) | 0);
        sel.modify('move', 'forward', pick(['character', 'line', 'lineboundary']));
        sel.modify('extend', 'backward', pick(['word', 'line', 'paragraphboundary']));
        sel.toString();
      });
    }
    const [x, y] = points.length ? pick(points) : [1, 1];
    attempt(() => { document.elementsFromPoint(x, y); document.caretPositionFromPoint(x, y); });
  }
  for (const n of nodes) if (n.nodeType === 1 && rnd() < 0.15) attempt(() => n.scrollIntoView({ block: pick(['start', 'end', 'center', 'nearest']) }));
  scrollTo(0, 0);
  return String(nodes.length);
};
