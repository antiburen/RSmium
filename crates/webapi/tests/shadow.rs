//! Shadow DOM: arboles de sombra, slots, eventos y Shadow DOM declarativo.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

fn opts() -> WindowOptions {
    WindowOptions { url: "https://example.test/".into(), ..Default::default() }
}

#[test]
fn adjuntar_y_consultar() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        const h = document.createElement('div');
        document.body.appendChild(h);
        const r = h.attachShadow({ mode: 'open' });
        assert(r instanceof ShadowRoot && r instanceof DocumentFragment);
        eq(h.shadowRoot, r); eq(r.host, h); eq(r.mode, 'open'); eq(r.slotAssignment, 'named');
        throws(() => h.attachShadow({ mode: 'open' }), 'NotSupportedError');
        throws(() => document.createElement('img').attachShadow({ mode: 'open' }), 'NotSupportedError');
        throws(() => document.createElement('div').attachShadow({}), 'TypeError');
        r.innerHTML = '<p id=x>hola <slot></slot></p>';
        eq(r.innerHTML, '<p id="x">hola <slot></slot></p>');
        const p = r.getElementById ? r.getElementById('x') : r.querySelector('#x');
        assert(p.isConnected, 'conectado a traves del anfitrion');
        eq(p.getRootNode(), r); eq(p.getRootNode({ composed: true }), document);
        eq(document.querySelector('#x'), null, 'encapsulado');
        assert(!document.contains(p));
        const c = document.createElement('span');
        const cl = c.attachShadow({ mode: 'closed' });
        eq(c.shadowRoot, null); eq(cl.mode, 'closed');
        "#,
    );
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}

#[test]
fn slots_y_slotchange() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const h = document.createElement('div');
        h.innerHTML = '<b slot=a>A</b><i>I</i>texto';
        document.body.appendChild(h);
        const r = h.attachShadow({ mode: 'open' });
        r.innerHTML = '<slot name=a></slot><slot id=def></slot>';
        const [sa, sd] = r.querySelectorAll('slot');
        eq(sa.assignedNodes().length, 1); eq(sa.assignedElements()[0].localName, 'b');
        eq(sd.assignedNodes().length, 2);
        eq(h.querySelector('b').assignedSlot, sa);
        eq(sd.name, '');
        h.querySelector('i').slot = 'a';
        eq(sa.assignedNodes().length, 2);
        eq(sd.assignedNodes().length, 1);
        // Aplanado con slots anidados.
        const outer = document.createElement('div');
        document.body.appendChild(outer);
        const or = outer.attachShadow({ mode: 'open' });
        or.innerHTML = '<div id=inner><slot id=pass></slot></div>';
        const inner = or.getElementById ? or.querySelector('#inner') : null;
        const ir = inner.attachShadow({ mode: 'open' });
        ir.innerHTML = '<slot id=deep>reserva</slot>';
        outer.append('luz');
        const deep = ir.querySelector('#deep');
        eq(deep.assignedNodes({ flatten: true }).map(n => n.data).join(), 'luz');
        outer.firstChild.remove();
        eq(deep.assignedNodes({ flatten: true }).length, 0, 'el slot intermedio sigue asignado');
        window.changes = [];
        sa.addEventListener('slotchange', e => changes.push(e.target.name));
        h.appendChild(Object.assign(document.createElement('u'), { slot: 'a' }));
        "#,
    );
    assert_eq!(js(&mut w, "changes.join()"), "a");
}

#[test]
fn eventos_redirigidos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const h = document.createElement('div');
        h.id = 'host';
        document.body.appendChild(h);
        const r = h.attachShadow({ mode: 'closed' });
        r.innerHTML = '<button id=b>x</button>';
        const b = r.querySelector('#b');
        const seen = [];
        document.body.addEventListener('ping', e => seen.push('body:' + e.target.id + ':' + e.composedPath().length));
        r.addEventListener('ping', e => seen.push('root:' + e.target.id));
        b.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
        // Desde `body`: el anfitrion, `body`, `html`, el documento y la ventana, como Chrome.
        eq(seen.join(), 'root:b,body:host:5');
        seen.length = 0;
        b.dispatchEvent(new Event('ping', { bubbles: true }));
        eq(seen.join(), 'root:b', 'sin composed no sale de la sombra');
        const ev = new Event('ping', { bubbles: true, composed: true });
        b.dispatchEvent(ev);
        // Como en Chrome: si salio de la sombra queda lo que se veia fuera; si no, se limpia.
        eq(ev.target, h, 'compuesto: queda el anfitrion');
        const dentro = new Event('ping', { bubbles: true });
        b.dispatchEvent(dentro);
        eq(dentro.target, null, 'sin componer: objetivo limpiado');
        "#,
    );
}

#[test]
fn shadow_dom_declarativo() {
    let (mut w, _) = window_with(
        r#"<!DOCTYPE html><body><div id=h><template shadowrootmode=open><style>p{color:red}</style><p>dentro <slot></slot></p></template><span>luz</span></div>
        <div id=c><template shadowrootmode=closed><i>x</i></template></div>
        <div id=t><template><b>plantilla</b></template></div></body>"#,
        opts(),
    );
    check(
        &mut w,
        r#"
        const h = document.getElementById('h');
        assert(h.shadowRoot, 'raiz abierta');
        eq(h.shadowRoot.querySelector('p').textContent, 'dentro ');
        eq(h.children.length, 1, 'la plantilla no queda en el arbol');
        eq(h.shadowRoot.querySelector('slot').assignedNodes()[0].localName, 'span');
        eq(document.getElementById('c').shadowRoot, null);
        assert(document.querySelector('#t template').content.firstChild, 'plantilla normal');
        // attachShadow sobre una declarativa la vacia y la devuelve.
        const r = h.attachShadow({ mode: 'open' });
        eq(r, h.shadowRoot); eq(r.childNodes.length, 0);
        // innerHTML no crea raices declarativas.
        const d = document.createElement('div');
        d.innerHTML = '<div><template shadowrootmode=open><b></b></template></div>';
        eq(d.firstChild.shadowRoot, null);
        "#,
    );
}

#[test]
fn componentes_con_sombra() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        const log = [];
        customElements.define('x-card', class extends HTMLElement {
          constructor() { super(); this.attachShadow({ mode: 'open' }).innerHTML = '<x-inner></x-inner><slot></slot>'; }
          connectedCallback() { log.push('card'); }
        });
        customElements.define('x-inner', class extends HTMLElement { connectedCallback() { log.push('inner'); } disconnectedCallback() { log.push('inner-out'); } });
        const c = document.createElement('x-card');
        document.body.appendChild(c);
        eq(log.join(), 'card,inner');
        c.remove();
        eq(log.join(), 'card,inner,inner-out');
        customElements.define('x-noshadow', class extends HTMLElement { static disabledFeatures = ['shadow']; });
        throws(() => document.createElement('x-noshadow').attachShadow({ mode: 'open' }), 'NotSupportedError');
        "#,
    );
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}

#[test]
fn hostiles() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        // Sombras anidadas en profundidad.
        let h = document.body;
        for (let i = 0; i < 300; i++) { const d = document.createElement('div'); (h.shadowRoot || h).appendChild(d); h = d; h.attachShadow({ mode: 'open' }); }
        assert(h.isConnected);
        eq(h.getRootNode({ composed: true }), document);
        // Slots reasignados en bucle.
        const host = document.createElement('div');
        document.body.appendChild(host);
        const r = host.attachShadow({ mode: 'open' });
        r.innerHTML = '<slot name=a></slot><slot name=b></slot>';
        const k = document.createElement('p');
        host.appendChild(k);
        for (let i = 0; i < 2000; i++) k.slot = i % 2 ? 'a' : 'b';
        eq(r.querySelector('[name=a]').assignedNodes().length, 1);
        // slotchange que reasigna en cada aviso: se corta solo por microtareas acotadas.
        let n = 0;
        r.querySelector('[name=a]').addEventListener('slotchange', () => { if (++n < 50) k.slot = k.slot === 'a' ? 'b' : 'a'; });
        r.querySelector('[name=b]').addEventListener('slotchange', () => { if (++n < 50) k.slot = k.slot === 'a' ? 'b' : 'a'; });
        k.slot = 'a';
        "#,
    );
    assert_eq!(js(&mut w, "document.body.children.length > 0"), "true");
}

#[test]
fn gc_de_arboles_de_sombra() {
    let (mut w, _) = window();
    w.collect_garbage();
    let base = w.node_count();
    for _ in 0..20 {
        js(
            &mut w,
            "for (let i = 0; i < 200; i++) { const e = document.createElement('div'); e.attachShadow({ mode: 'open' }).innerHTML = '<p>a<slot></slot></p>'; e.textContent = 'luz'; document.body.appendChild(e); e.remove(); }",
        );
        w.collect_garbage();
    }
    let after = w.node_count();
    assert!(after < base + 100, "nodos retenidos: {base} -> {after}");
}

#[test]
fn hojas_construidas_y_adoptadas() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const s = new CSSStyleSheet();
        s.replaceSync('p { color: red } @import url(x.css);');
        eq(s.cssRules.length, 1, 'sin @import ' + Array.from(s.cssRules, r => r.cssText).join('|'));
        s.insertRule('b { top: 1px }', 1);
        eq(s.cssRules.length, 2);
        const h = document.createElement('div');
        const r = h.attachShadow({ mode: 'open' });
        eq(r.adoptedStyleSheets.length, 0);
        r.adoptedStyleSheets = [s];
        eq(r.adoptedStyleSheets[0], s);
        r.adoptedStyleSheets.push(new CSSStyleSheet());
        eq(r.adoptedStyleSheets.length, 2);
        throws(() => { r.adoptedStyleSheets = [{}]; }, 'TypeError');
        eq(r.adoptedStyleSheets.length, 2, 'sin cambios tras el error');
        document.adoptedStyleSheets = [s];
        eq(document.adoptedStyleSheets.length, 1);
        window.done = false;
        s.replace('i { top: 2px }').then(x => { window.done = x === s; });
        "#,
    );
    assert_eq!(js(&mut w, "String(done)"), "true");
}

#[test]
fn composed_path_ensena_toda_la_ruta_aunque_nadie_escuche_en_ella() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body><div><section><b id=x>x</b></section></div></body></html>", Default::default());
    check(
        &mut w,
        r#"
        const x = document.getElementById('x'), seen = [];
        x.addEventListener('ping', e => seen.push(e.composedPath().map(n => n.nodeName || 'window').join(' ')));
        x.dispatchEvent(new Event('ping'));
        // Un oyente que se anade mas arriba durante el despacho se llama.
        x.addEventListener('pong', () => x.parentNode.addEventListener('pong', () => seen.push('arriba')));
        x.dispatchEvent(new Event('pong', { bubbles: true }));
        eq(seen.join('|'), 'B SECTION DIV BODY HTML #document window|arriba');
        "#,
    );
}

#[test]
fn un_nodo_no_cabe_dentro_de_su_propia_sombra_ni_de_su_plantilla() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body><section id=s><div id=h><p id=c>c</p></div></section></body></html>", Default::default());
    check(
        &mut w,
        r#"
        const s = document.getElementById('s'), h = document.getElementById('h'), c = document.getElementById('c');
        const root = h.attachShadow({ mode: 'open' }), inner = root.appendChild(document.createElement('div'));
        const t = document.createElement('template'), deep = t.content.appendChild(document.createElement('template'));
        const wrap = document.createElement('div'), t2 = wrap.appendChild(document.createElement('template'));
        const range = document.createRange(); range.selectNodeContents(inner);
        const tries = [() => root.appendChild(h), () => inner.appendChild(h), () => inner.append(s), () => inner.insertBefore(s, null),
          () => root.replaceChildren(s), () => range.insertNode(h), () => t.content.appendChild(t), () => deep.content.appendChild(t),
          () => t2.content.appendChild(wrap), () => inner.appendChild(document.body)];
        const got = tries.map(f => { try { f(); return 'dentro'; } catch (e) { return e.name; } });
        eq(got.join(), Array(tries.length).fill('HierarchyRequestError').join());
        eq(s.parentNode, document.body);
        // Lo que no hace un ciclo si entra: al contenido de otra plantilla y a la sombra de otro.
        deep.content.appendChild(document.createElement('template'));
        t.content.appendChild(wrap);
        inner.appendChild(c);
        eq(c.parentNode, inner);
        "#,
    );
}

#[test]
fn composed_path_conserva_los_nodos_que_un_oyente_quita_y_nadie_mas_sujeta() {
    let (mut w, _) = window_with("<!DOCTYPE html><html><body><div><section><b id=x>x</b></section></div></body></html>", Default::default());
    check(
        &mut w,
        r#"
        const scratch = document.createElement('div'), keep = document.documentElement;
        // Pide mas nodos de los que caben: antes de fallar libera los arboles que nadie alcanza.
        const flood = () => throws(() => { scratch.innerHTML = '<!--' + '<'.repeat(1 << 21) + '-->'; }, 'QuotaExceededError');
        const names = e => e.composedPath().map(n => n === null ? 'null' : n.nodeName || 'window').join(' ');
        const run = (x, remove) => {
          let seen = '';
          const first = () => { remove(); flood(); };
          const then = e => { seen = names(e); };
          x.addEventListener('ping', first);
          x.addEventListener('ping', then);
          x.dispatchEvent(new Event('ping', { bubbles: true, composed: true }));
          x.removeEventListener('ping', first);
          x.removeEventListener('ping', then);
          return seen;
        };
        // Dentro de una sombra: la cadena de dentro no la ha tocado nadie. El objetivo se queda en
        // ella: la raiz se ensena desde donde esta ahora.
        const host = document.body.appendChild(document.createElement('p'));
        const root = host.attachShadow({ mode: 'open' });
        root.innerHTML = '<div><section><i></i></section></div>';
        const inner = root.querySelector('i');
        eq(run(inner, () => { root.replaceChildren(inner); }), 'I SECTION DIV #document-fragment P BODY HTML #document window', 'sombra');
        // En el documento.
        const x = document.getElementById('x');
        eq(run(x, () => { keep.appendChild(x); document.body.innerHTML = ''; }), 'B SECTION DIV BODY HTML #document window', 'documento');
        "#,
    );
}

#[test]
fn composed_path_conserva_la_ruta_si_un_oyente_reabre_el_documento() {
    let (mut w, _) = window_with("<!DOCTYPE html>", Default::default());
    check(
        &mut w,
        r#"
        // En un documento aparte: el de la ventana, ya analizado, no se vacia con `open()`. Recien
        // analizado, ninguno de sus nodos tiene envoltorio salvo los que se pidan.
        const scratch = document.createElement('div');
        const doc = new DOMParser().parseFromString('<div><section><b>x</b></section></div>', 'text/html'), x = doc.querySelector('b');
        let seen = '';
        x.addEventListener('ping', e => {
          x.remove();
          doc.open();
          throws(() => { scratch.innerHTML = '<!--' + '<'.repeat(1 << 21) + '-->'; }, 'QuotaExceededError');
          seen = e.composedPath().map(n => n === null ? 'null' : n.nodeName).join(' ');
        });
        x.dispatchEvent(new Event('ping', { bubbles: true }));
        eq(doc.documentElement, null);
        eq(seen, 'B SECTION DIV BODY HTML #document');
        "#,
    );
}

/// Lo que ve cada oyente de un evento que cruza sombras (lo esperado es lo que da Chrome 159
/// con este mismo guion).
const CAMINOS: &str = r#"const N = n => n === null ? '-' : n === window ? 'W' : n === document ? 'D' : n instanceof ShadowRoot ? '#' : n.id || n.localName;
let L = [];
// Cada oyente: quien, captura o burbuja, fase y lo que ve como objetivo (y `relatedTarget`).
const oye = (nodes, type) => { for (const n of nodes) for (const c of [true, false]) n.addEventListener(type, e => L.push(N(e.currentTarget) + (c ? 'c' : 'b') + e.eventPhase + ':' + N(e.target) + ('relatedTarget' in e ? '/' + N(e.relatedTarget) : '')), c); };
const toma = () => L.splice(0).join(' ');
const monta = mode => {
  document.body.innerHTML = '<div id=h><span id=l></span></div><p id=o></p>';
  const r = h.attachShadow({ mode });
  r.innerHTML = '<div id=w><b id=a></b><b id=c></b><slot id=s></slot></div>';
  return { r, w: r.getElementById('w'), a: r.getElementById('a'), c: r.getElementById('c'), s: r.getElementById('s') };
};
function probe() {
  const out = [];
  for (const mode of ['open', 'closed']) {
    const { r, w, a, c, s } = monta(mode);
    const q = document.getElementById('o'), hh = document.getElementById('h'), l = document.getElementById('l');
    // `composedPath()` visto desde cada sitio.
    for (const [from, at] of [[a, 'a'], [l, 'l']]) {
      for (const n of [a, r, hh, document]) if (at === 'a') n.addEventListener('k', e => out.push(mode + ' ' + at + ' desde ' + N(e.currentTarget) + ': ' + e.composedPath().map(N)), { once: true });
      for (const n of [s, l, hh, document]) if (at === 'l') n.addEventListener('k', e => out.push(mode + ' ' + at + ' desde ' + N(e.currentTarget) + ': ' + e.composedPath().map(N)), { once: true });
      from.dispatchEvent(new Event('k', { bubbles: true, composed: true }));
    }
    oye([document, hh, r, w, a], 'x');
    for (const [titulo, opts] of [['composed sin burbujear', { composed: true }], ['sin componer', { bubbles: true }]]) {
      const e = new Event('x', opts); a.dispatchEvent(e);
      out.push(mode + ' ' + titulo + ': ' + toma() + ' | despues ' + N(e.target));
    }
    oye([document, hh, r, a, q], 'mouseover');
    for (const [titulo, t, rel] of [['dentro<-fuera', a, q], ['dentro<-dentro', a, c], ['dentro<-anfitrion', a, hh], ['anfitrion<-dentro', hh, a], ['fuera<-dentro', q, a], ['mismo nodo', q, q]]) {
      const e = new MouseEvent('mouseover', { bubbles: true, composed: true, relatedTarget: rel });
      const ok = t.dispatchEvent(e);
      out.push(mode + ' ' + titulo + ': ' + toma() + ' | despues ' + N(e.target) + '/' + N(e.relatedTarget) + ' ' + ok);
    }
  }
  // Parar la propagacion y anadir oyentes en el objetivo y en el anfitrion.
  const { r, a } = monta('open');
  const hh = document.getElementById('h');
  a.addEventListener('p', () => L.push('a burbuja'));
  a.addEventListener('p', e => { L.push('a captura'); e.stopPropagation(); }, true);
  a.dispatchEvent(new Event('p'));
  out.push('parar en el objetivo: ' + toma());
  a.addEventListener('n', () => a.addEventListener('n', () => L.push('nuevo'), { once: true }), { capture: true, once: true });
  a.dispatchEvent(new Event('n'));
  out.push('anadido en captura: ' + toma());
  hh.addEventListener('q', () => L.push('h captura'), true);
  hh.addEventListener('q', () => L.push('h burbuja'));
  hh.addEventListener('q', e => e.stopPropagation(), { capture: true, once: true });
  a.dispatchEvent(new Event('q', { composed: true }));
  out.push('parar en el anfitrion: ' + toma());
  // El camino y lo que se ve se fijan al empezar.
  const o = document.getElementById('o');
  a.addEventListener('m', () => o.appendChild(a), { once: true });
  oye([hh, r], 'm');
  hh.addEventListener('m', e => L.push(e.composedPath().map(N).join()), { once: true });
  a.dispatchEvent(new Event('m', { bubbles: true, composed: true }));
  out.push('mover el objetivo: ' + toma());
  return out.join('\n');
}
"#;

#[test]
fn caminos_objetivos_y_relacionados_como_chrome() {
    let (mut w, s) = window();
    let got = js(&mut w, &format!("{CAMINOS}\nprobe()"));
    let want = r#"open a desde a: a,w,#,h,body,html,D,W
open a desde #: a,w,#,h,body,html,D,W
open a desde h: a,w,#,h,body,html,D,W
open a desde D: a,w,#,h,body,html,D,W
open l desde l: l,s,w,#,h,body,html,D,W
open l desde s: l,s,w,#,h,body,html,D,W
open l desde h: l,s,w,#,h,body,html,D,W
open l desde D: l,s,w,#,h,body,html,D,W
open composed sin burbujear: Dc1:h hc2:h #c1:a wc1:a ac2:a ab2:a hb2:h | despues h
open sin componer: #c1:a wc1:a ac2:a ab2:a wb3:a #b3:a | despues -
open dentro<-fuera: Dc1:h/o hc2:h/o #c1:a/o ac2:a/o ab2:a/o #b3:a/o hb2:h/o Db3:h/o | despues h/o true
open dentro<-dentro: #c1:a/c ac2:a/c ab2:a/c #b3:a/c | despues -/- true
open dentro<-anfitrion: #c1:a/h ac2:a/h ab2:a/h #b3:a/h | despues -/- true
open anfitrion<-dentro:  | despues -/a true
open fuera<-dentro: Dc1:o/h oc2:o/h ob2:o/h Db3:o/h | despues o/h true
open mismo nodo: Dc1:o/o oc2:o/o ob2:o/o Db3:o/o | despues o/o true
closed a desde a: a,w,#,h,body,html,D,W
closed a desde #: a,w,#,h,body,html,D,W
closed a desde h: h,body,html,D,W
closed a desde D: h,body,html,D,W
closed l desde l: l,h,body,html,D,W
closed l desde s: l,s,w,#,h,body,html,D,W
closed l desde h: l,h,body,html,D,W
closed l desde D: l,h,body,html,D,W
closed composed sin burbujear: Dc1:h Dc1:h hc2:h #c1:a wc1:a ac2:a ab2:a hb2:h | despues h
closed sin componer: #c1:a wc1:a ac2:a ab2:a wb3:a #b3:a | despues -
closed dentro<-fuera: Dc1:h/o Dc1:h/o hc2:h/o #c1:a/o ac2:a/o ab2:a/o #b3:a/o hb2:h/o Db3:h/o Db3:h/o | despues h/o true
closed dentro<-dentro: #c1:a/c ac2:a/c ab2:a/c #b3:a/c | despues -/- true
closed dentro<-anfitrion: #c1:a/h ac2:a/h ab2:a/h #b3:a/h | despues -/- true
closed anfitrion<-dentro:  | despues -/a true
closed fuera<-dentro: Dc1:o/h Dc1:o/h oc2:o/h ob2:o/h Db3:o/h Db3:o/h | despues o/h true
closed mismo nodo: Dc1:o/o Dc1:o/o oc2:o/o ob2:o/o Db3:o/o Db3:o/o | despues o/o true
parar en el objetivo: a captura
anadido en captura: nuevo
parar en el anfitrion: h captura
mover el objetivo: hc2:h #c1:a #b3:a hb2:h a,w,#,h,body,html,D,W"#;
    let (got, want): (Vec<&str>, Vec<&str>) = (got.lines().collect(), want.lines().collect());
    assert_eq!(got, want);
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}
