//! Fase 2: DOM.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

#[test]
fn nodos_basicos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = document.createElement('DIV');
        eq(d.nodeType, 1); eq(d.tagName, 'DIV'); eq(d.localName, 'div'); eq(d.namespaceURI, 'http://www.w3.org/1999/xhtml');
        assert(d instanceof HTMLDivElement && d instanceof HTMLElement && d instanceof Element && d instanceof Node && d instanceof EventTarget);
        const t = document.createTextNode('hola');
        d.appendChild(t);
        eq(d.textContent, 'hola'); eq(t.parentNode, d); eq(t.nodeName, '#text'); eq(t.data, 'hola'); eq(t.length, 4);
        d.append('x', document.createElement('b'), 'y');
        eq(d.childNodes.length, 4); eq(d.children.length, 1); eq(d.firstElementChild.tagName, 'B');
        const live = d.childNodes; d.prepend('0'); eq(live.length, 5); eq(live[0].data, '0');
        eq(d.lastChild.data, 'y'); eq(d.lastChild.previousSibling.tagName, 'B');
        d.normalize(); eq(d.childNodes.length, 3, 'normalize'); eq(d.firstChild.data, '0holax');
        throws(() => d.appendChild(d), 'HierarchyRequestError');
        throws(() => document.appendChild(document.createElement('p')), 'HierarchyRequestError');
        throws(() => d.removeChild(document.body), 'NotFoundError');
        const c = d.cloneNode(true); assert(c.isEqualNode(d)); assert(c !== d); eq(c.parentNode, null);
        eq(d.compareDocumentPosition(d.firstChild), Node.DOCUMENT_POSITION_CONTAINED_BY | Node.DOCUMENT_POSITION_FOLLOWING);
        document.body.appendChild(d); assert(d.isConnected); assert(document.contains(d.firstChild));
        eq(d.ownerDocument, document); eq(d.getRootNode(), document);
        const b = d.querySelector('b'); b.replaceWith('Z'); eq(d.textContent, '0holaxZy');
        d.firstChild.splitText(2); eq(d.firstChild.data, '0h'); eq(d.firstChild.nextSibling.data, 'olax');
        eq(d.firstChild.wholeText, '0holaxZy');
        d.replaceChildren(); eq(d.childNodes.length, 0);
        eq(Node.ELEMENT_NODE, 1); eq(d.TEXT_NODE, 3);
        "#,
    );
}

#[test]
fn atributos_y_listas() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = document.createElement('div');
        d.setAttribute('ID', 'a'); eq(d.id, 'a'); eq(d.getAttribute('id'), 'a');
        d.className = 'x y'; eq(d.classList.length, 2); assert(d.classList.contains('y'));
        d.classList.add('z', 'x'); eq(d.className, 'x y z');
        d.classList.remove('x'); eq(d.className, 'y z');
        eq(d.classList.toggle('w'), true); eq(d.classList.toggle('w'), false);
        assert(d.classList.replace('y', 'q')); eq(d.className, 'q z');
        throws(() => d.classList.add(''), 'SyntaxError');
        throws(() => d.classList.add('a b'), 'InvalidCharacterError');
        eq([...d.classList].join(), 'q,z');
        eq(d.classList, d.classList, 'misma lista');
        d.dataset.fooBar = '1'; eq(d.getAttribute('data-foo-bar'), '1'); eq(d.dataset.fooBar, '1');
        assert('fooBar' in d.dataset); delete d.dataset.fooBar; eq(d.hasAttribute('data-foo-bar'), false);
        eq(d.attributes.length, 2); const a = d.attributes[0]; eq(a.name, 'id'); eq(a.value, 'a'); eq(a.ownerElement, d);
        eq(d.getAttributeNode('id'), a, 'identidad Attr'); a.value = 'b'; eq(d.id, 'b');
        d.removeAttribute('id'); eq(a.ownerElement, null); eq(a.value, 'b');
        d.setAttributeNode(a); eq(d.id, 'b');
        assert(d.toggleAttribute('hidden')); assert(d.hidden);
        d.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', '#x');
        eq(d.getAttributeNS('http://www.w3.org/1999/xlink', 'href'), '#x');
        eq(d.getAttributeNames().join(), 'class,id,hidden,xlink:href');
        throws(() => d.setAttribute('a b', '1'), 'InvalidCharacterError');
        "#,
    );
}

#[test]
fn html_y_selectores() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const b = document.body;
        b.innerHTML = '<ul id=l><li class=a>1</li><li class="a b">2</li><li>3</li></ul><p>t<script>window.mal = 1<\/script></p>';
        eq(window.mal, undefined, 'innerHTML no ejecuta scripts');
        eq(b.querySelectorAll('li.a').length, 2);
        eq(document.getElementById('l').children.length, 3);
        eq(b.querySelector('li:nth-child(2)').textContent, '2');
        const li = b.querySelector('.b'); eq(li.closest('ul').id, 'l'); assert(li.matches('ul > li.b'));
        throws(() => b.querySelector('##'), 'SyntaxError');
        const coll = document.getElementsByTagName('li'); eq(coll.length, 3);
        b.querySelector('ul').appendChild(document.createElement('li')); eq(coll.length, 4, 'coleccion viva');
        eq(document.getElementsByClassName('a').length, 2);
        eq(b.querySelector('ul').outerHTML.slice(0, 13), '<ul id="l"><l');
        b.querySelector('p').insertAdjacentHTML('beforeend', '<i>x</i>');
        eq(b.querySelector('p').lastChild.tagName, 'I');
        b.querySelector('p').insertAdjacentText('afterbegin', 'A'); eq(b.querySelector('p').firstChild.data, 'A');
        const tpl = document.createElement('template'); tpl.innerHTML = '<b>t</b>';
        eq(tpl.childNodes.length, 0); eq(tpl.content.firstChild.tagName, 'B'); eq(tpl.innerHTML, '<b>t</b>');
        const imp = document.importNode(tpl.content, true); eq(imp.firstChild.textContent, 't');
        const all = b.querySelectorAll('*'); assert(all.length > 5); all.forEach(e => assert(e.nodeType === 1));
        eq(document.title, 'prueba'); document.title = 'nuevo'; eq(document.querySelector('title').textContent, 'nuevo');
        eq(document.head.nodeName, 'HEAD'); eq(document.doctype.name, 'html'); eq(document.compatMode, 'CSS1Compat');
        "#,
    );
}

#[test]
fn acceso_por_nombre_y_prototipo() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const b = document.body;
        // Lo que tiene el prototipo tapa a un elemento con ese id o nombre en una coleccion.
        b.innerHTML = '<div id=c><i id=length></i><i id=item></i><i id=namedItem name=toString></i><i id=otro></i></div>';
        const c = document.getElementById('c').children;
        for (let k = 0; k < 40; k++) {
            eq(c.length, 4); eq(typeof c.item, 'function'); eq(typeof c.namedItem, 'function'); eq(typeof c.toString, 'function');
            eq(c.otro, b.querySelector('#otro'));
        }
        eq(c.namedItem('length'), b.querySelector('#length'), 'por namedItem si se alcanza');
        eq(Object.getOwnPropertyDescriptor(c, 'length'), undefined);
        // Una propiedad que el prototipo gana despues tambien lo tapa.
        HTMLCollection.prototype.otro = 'proto'; eq(c.otro, 'proto'); delete HTMLCollection.prototype.otro; eq(c.otro.id, 'otro');
        // En formularios y en `dataset` manda el nombre ([LegacyOverrideBuiltIns]).
        b.innerHTML = '<form id=f><input name=action><input name=submit></form><p data-constructor=x data-to-string=y></p>';
        const f = document.getElementById('f');
        for (let k = 0; k < 40; k++) { eq(f.action.name, 'action'); eq(f.submit.name, 'submit'); }
        const d = b.querySelector('p').dataset;
        for (let k = 0; k < 40; k++) { eq(d.constructor, 'x'); eq(d.toString, 'y'); }
        // Selectores largos o no ASCII: el mismo resultado que los cortos.
        b.innerHTML = '<p class="\u00f1 \u4e00"></p>';
        const p = b.firstChild, largo = 'p' + ':not(.no)'.repeat(40);
        for (let k = 0; k < 3; k++) {
            assert(p.matches('.\u00f1') && p.matches('.\u4e00') && p.matches(largo) && p.matches({ toString: () => 'p' }));
            eq(p.closest(largo), p); eq(b.querySelector('.\u00f1'), p); eq(b.querySelectorAll(largo).length, 1);
            assert(!p.matches('.no'));
        }
        throws(() => p.matches(''), 'SyntaxError');
        throws(() => p.matches(Symbol()), 'TypeError');
        // Los pasos de una coleccion viva ven los cambios hechos durante el recorrido.
        b.innerHTML = '<i></i><i></i>';
        const vivos = b.children, vistos = [];
        for (const e of vivos) { vistos.push(e.tagName); if (vistos.length < 4) b.appendChild(document.createElement('b')); }
        eq(vistos.join(), 'I,I,B,B,B');
        eq(Array.from(vivos).length, 5); eq([...document.querySelectorAll('b')].length, 3);
        "#,
    );
}

/// Cada recorrido de una coleccion viva cuesta segun lo que mide, tambien mientras el bucle
/// cambia el documento: se cuentan los nodos visitados.
#[test]
fn colecciones_vivas_sin_recorridos_repetidos() {
    const N: u64 = 200;
    let (mut w, _) = window();
    js(
        &mut w,
        r#"var n = 200, b = document.body;
        b.innerHTML = '<div id=c>' + '<i class=k></i>'.repeat(n) + '</div><form id=f>' + '<input name=g>'.repeat(n) + '</form><select id=s>' + '<option>o</option>'.repeat(n) + '</select><table id=t>' + '<tr></tr>'.repeat(n) + '</table><ul id=u></ul>';
        var c = document.getElementById('c'), f = document.getElementById('f'), s = document.getElementById('s'), t = document.getElementById('t'), u = document.getElementById('u');"#,
    );
    // Los nodos del documento: lo que cuesta, una vez, una coleccion de todo el documento.
    let all = w.document().len() as u64;
    let mut visited = |src: &str| {
        let before = w.document().walked();
        let r = js(&mut w, src);
        assert!(!r.contains("Error"), "{src}: {r}");
        w.document().walked() - before
    };
    for (src, max) in [
        ("Array.from(c.children)", 3 * N),
        ("for (const e of c.childNodes) e.nodeName", 3 * N),
        ("for (let i = 0; i < c.children.length; i++) c.children[i].setAttribute('data-x', i)", 3 * N),
        ("for (let i = c.childNodes.length - 1; i >= 0; i--) c.childNodes.item(i).nodeName", 3 * N),
        ("for (let i = 0; i < c.children.length; i++) { c.children[i].append('t'); u.appendChild(document.createElement('li')) }", 3 * N),
        ("for (let i = 0; i < f.length; i++) { f[i].value = i; f.elements[i].title = i; u.appendChild(document.createElement('li')).remove() }", 2 * N),
        ("for (let i = 0; i < s.length; i++) { s[i].textContent = 'x'; s.options[i].value = i }", 3 * N),
        ("for (const row of t.rows) row.appendChild(document.createElement('td')).textContent = 'c'", 3 * N),
        ("for (let i = 0; i < t.rows.length; i++) t.rows[i].cells.length", 3 * N),
        ("var l = document.getElementsByTagName('i'); for (let i = 0; i < l.length; i++) { l[i].style.color = 'red'; l[i].className = 'k' }", 2 * all),
        ("var k = document.getElementsByClassName('k'); for (let i = 0; i < k.length; i++) { k[i].style.top = '0'; k[i].title = i }", 2 * all),
    ] {
        let v = visited(src);
        assert!(v <= max + 50, "{src}: {v} > {max}");
    }
    // Vaciar por delante o por detras no vuelve a contar los que quedan.
    let v = visited("while (c.childNodes.length > 100) c.removeChild(c.childNodes[0]); while (c.children.length) c.children[c.children.length - 1].remove()");
    assert!(v <= 2 * N, "{v}");
}

/// Tras cambios de todo tipo, cada coleccion guardada dice lo mismo que un recorrido nuevo.
#[test]
fn colecciones_vivas_al_dia() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const b = document.body;
        b.innerHTML = '<div id=r><form id=f></form><select id=s><optgroup></optgroup></select><table id=t><thead></thead><tbody><tr></tr></tbody></table><i id=x></i></div><input form=f name=fuera><label for=a></label>';
        const r = document.getElementById('r'), f = document.getElementById('f'), s = document.getElementById('s'), t = document.getElementById('t');
        const a = document.createElement('input'); a.id = 'a'; r.appendChild(a);
        const vivas = {
            hijos: [r.children, () => { const v = []; for (let e = r.firstElementChild; e; e = e.nextElementSibling) v.push(e); return v; }],
            nodos: [r.childNodes, () => { const v = []; for (let e = r.firstChild; e; e = e.nextSibling) v.push(e); return v; }],
            por_etiqueta: [r.getElementsByTagName('input'), () => r.querySelectorAll('input')],
            por_clase: [r.getElementsByClassName('k'), () => r.querySelectorAll('.k')],
            enlaces: [document.links, () => document.querySelectorAll('a[href]')],
            por_nombre: [document.getElementsByName('n'), () => document.querySelectorAll('[name=n]')],
            elementos: [f.elements, () => [...document.querySelectorAll('input')].filter(e => e.form === f)],
            opciones: [s.options, () => [...s.children].flatMap(c => c.localName == 'optgroup' ? [...c.children].filter(o => o.localName == 'option') : c.localName == 'option' ? [c] : [])],
            elegidas: [s.selectedOptions, () => [...s.options].filter(o => o.selected)],
            filas: [t.rows, () => ['thead', '', 'tfoot'].flatMap(s => [...t.children].flatMap(c => c.localName == 'tr' ? (s == '' ? [c] : []) : (s == '' ? c.localName == 'tbody' : c.localName == s) ? [...c.children].filter(x => x.localName == 'tr') : []))],
            etiquetas: [a.labels, () => [...document.querySelectorAll('label')].filter(l => l.control === a)],
        };
        let semilla = 1;
        const azar = n => (semilla = (semilla * 48271) % 2147483647) % n;
        const crear = () => {
            const e = document.createElement(['div', 'input', 'a', 'label', 'option', 'tr', 'i'][azar(7)]);
            if (azar(3) == 0) e.className = 'k';
            if (azar(3) == 0) e.setAttribute('href', 'x');
            if (azar(3) == 0) e.setAttribute('name', 'n');
            if (azar(4) == 0) e.setAttribute('for', 'a');
            return e;
        };
        for (let paso = 0; paso < 600; paso++) {
            const todos = [r, f, s, s.querySelector('optgroup'), t, t.tHead, t.tBodies[0], ...r.querySelectorAll('*')].filter(Boolean);
            const e = todos[azar(todos.length)];
            switch (azar(9)) {
                case 0: case 1: e.insertBefore(crear(), e.childNodes[azar(e.childNodes.length + 1)] || null); break;
                case 2: if (![r, f, s, t, a].includes(e)) e.remove(); break;
                case 3: e.classList.toggle('k'); break;
                case 4: e.toggleAttribute(['href', 'name', 'title'][azar(3)]); if (e.hasAttribute('name')) e.setAttribute('name', azar(2) ? 'n' : 'm'); break;
                case 5: if (e.localName == 'option') e.selected = !e.selected; else if (azar(2)) e.setAttribute('for', 'a'); else e.removeAttribute('for'); break;
                case 6: if (e.localName == 'input' && e !== a) e.toggleAttribute('form') && e.setAttribute('form', 'f'); break;
                case 7: e.append('t'); break;
                case 8: if (![r, f, s, t, a].includes(e) && !e.contains(f)) f.appendChild(e); break;
            }
            for (const [nombre, [viva, esperada]] of Object.entries(vivas)) {
                const want = [...esperada()];
                // Por indice en orden y a saltos, para usar el cursor desde los dos extremos.
                eq(viva.length, want.length, nombre + ' longitud en el paso ' + paso);
                for (let k = 0; k < 3 && want.length; k++) { const i = azar(want.length); assert(viva[i] === want[i], nombre + '[' + i + '] en el paso ' + paso); }
                if (paso % 37 == 0) assert(want.every((x, i) => viva.item ? viva.item(i) === x : viva[i] === x), nombre + ' entera en el paso ' + paso);
            }
        }
        "#,
    );
}

/// El formulario que el parser asocio a un control se pierde al sacar uno de los dos, como en
/// Chrome.
#[test]
fn formulario_del_parser_tras_mover() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<form id=f><input name=a><div><input name=b></div></form><table><form id=g><tr><td><input name=c></td></tr></form></table>';
        const f = document.getElementById('f'), g = document.getElementById('g');
        eq(f.elements.length, 2); eq(g.elements.length, 1);
        const a = f.elements[0]; document.body.appendChild(a);
        eq(f.elements.length, 1); eq(a.form, null);
        const c = g.elements[0]; eq(c.form, g); document.body.appendChild(c);
        eq(g.elements.length, 0); eq(c.form, null);
        const d = f.querySelector('div'); document.body.appendChild(d);
        eq(f.elements.length, 0); eq(d.firstChild.form, null);
        "#,
    );
}

/// Un elemento llamado como un miembro de la interfaz no lo tapa al leer la propiedad, y
/// `namedItem` lo alcanza igualmente; en un formulario manda el nombre. Como en Chrome.
#[test]
fn nombres_de_miembros_en_colecciones() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const nombres = ['length', 'item', 'namedItem', 'toString'];
        const cuatro = f => nombres.map(f).join('');
        document.body.innerHTML = '<div id=c>' + cuatro(n => '<i id=' + n + '></i>') + '</div>'
            + '<form id=f>' + cuatro(n => '<input name=' + n + '>') + '</form>'
            + '<select id=s>' + cuatro(n => '<option id=' + n + '></option>') + '</select>'
            + cuatro(n => '<img name=' + n + '>') + cuatro(n => '<form name=' + n + '></form>');
        const f = document.getElementById('f');
        const colecciones = {
            hijos: document.getElementById('c').children, por_etiqueta: document.getElementsByTagName('i'), elementos: f.elements,
            opciones: document.getElementById('s').options, imagenes: document.images, formularios: document.forms, todo: document.all,
        };
        for (const [nombre, c] of Object.entries(colecciones)) {
            eq(typeof c.length, 'number', nombre);
            for (const n of nombres.slice(1)) eq(typeof c[n], 'function', nombre + '.' + n);
            for (const n of nombres) assert(c.namedItem(n) !== null, nombre + '.namedItem(' + n + ')');
        }
        for (const n of nombres) {
            eq(f[n].name, n, 'form.' + n);
            eq(f.elements.namedItem(n), f[n]);
        }
        const radios = document.createElement('form');
        radios.innerHTML = '<input type=radio name=r><input type=radio name=r>';
        const r = radios.elements.namedItem('r');
        eq(r.length, 2); eq(typeof r.item, 'function'); eq(typeof r.toString, 'function'); eq(r.item(1).type, 'radio');
        const m = document.createElement('div');
        m.setAttribute('length', '1'); m.setAttribute('item', '2'); m.setAttribute('tostring', '3');
        eq(m.attributes.length, 3); eq(typeof m.attributes.item, 'function'); eq(typeof m.attributes.toString, 'function');
        eq(m.attributes.getNamedItem('length').value, '1'); eq(m.attributes.getNamedItem('item').value, '2');
        "#,
    );
}

#[test]
fn parser_y_serializador() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const p = new DOMParser();
        const d = p.parseFromString('<p id=a>hola</p><script>window.mal=1<\/script>', 'text/html');
        eq(d.getElementById('a').textContent, 'hola'); eq(window.mal, undefined);
        assert(d instanceof Document); eq(d.body.childNodes.length, 2);
        const x = p.parseFromString('<root xmlns="urn:x"><a:b xmlns:a="urn:a" c="1">t</a:b><e/></root>', 'application/xml');
        eq(x.documentElement.namespaceURI, 'urn:x'); eq(x.documentElement.firstChild.prefix, 'a');
        eq(x.documentElement.firstChild.localName, 'b'); eq(x.documentElement.firstChild.namespaceURI, 'urn:a');
        const s = new XMLSerializer().serializeToString(x.documentElement);
        assert(s.indexOf('<a:b xmlns:a="urn:a" c="1">t</a:b>') >= 0, s);
        const bad = p.parseFromString('<a><b></a>', 'text/xml');
        eq(bad.documentElement.localName, 'parsererror');
        throws(() => p.parseFromString('', 'text/plain'), 'TypeError');
        const h = document.implementation.createHTMLDocument('t'); eq(h.title, 't'); assert(h.body);
        const dd = document.implementation.createDocument(null, 'r'); eq(dd.documentElement.localName, 'r');
        "#,
    );
}

#[test]
fn rangos_y_recorridos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const b = document.body; b.innerHTML = '<p>abcdef</p><p>ghi</p>';
        const t = b.firstChild.firstChild;
        const r = document.createRange(); r.setStart(t, 1); r.setEnd(b.lastChild.firstChild, 2);
        eq(r.toString(), 'bcdefgh'); eq(r.commonAncestorContainer, b);
        const f = r.cloneContents(); eq(f.textContent, 'bcdefgh');
        t.insertData(0, 'X'); eq(r.startOffset, 2, 'rango vivo');
        r.deleteContents(); eq(b.textContent, 'Xai'); eq(r.collapsed, true);
        b.innerHTML = '<div><span>1</span><span>2</span></div>';
        const w = document.createTreeWalker(b, NodeFilter.SHOW_ELEMENT);
        const names = []; while (w.nextNode()) names.push(w.currentNode.tagName); eq(names.join(), 'DIV,SPAN,SPAN');
        const it = document.createNodeIterator(b, NodeFilter.SHOW_TEXT, { acceptNode: n => n.data === '2' ? NodeFilter.FILTER_ACCEPT : NodeFilter.FILTER_SKIP });
        eq(it.nextNode().data, '2'); eq(it.nextNode(), null);
        const sel = getSelection(); sel.selectAllChildren(b.firstChild); eq(sel.toString(), '12'); eq(sel.rangeCount, 1);
        sel.collapse(b, 0); assert(sel.isCollapsed); sel.removeAllRanges(); eq(sel.rangeCount, 0);
        const r2 = new Range(); r2.selectNodeContents(b.firstChild); const sp = document.createElement('em');
        r2.surroundContents(sp); eq(b.firstChild.firstChild.tagName, 'EM');
        "#,
    );
}

#[test]
fn mutation_observer() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.recs = [];
        const d = document.createElement('div'); document.body.appendChild(d);
        window.mo = new MutationObserver((list, obs) => { for (const r of list) recs.push(r.type + ':' + (r.attributeName || '') + ':' + (r.oldValue || '') + ':' + r.addedNodes.length + ':' + r.removedNodes.length); });
        mo.observe(d, { attributes: true, attributeOldValue: true, childList: true, subtree: true, characterData: true });
        d.setAttribute('a', '1'); d.setAttribute('a', '2');
        d.appendChild(document.createTextNode('x')); d.firstChild.data = 'y'; d.firstChild.remove();
        eq(mo.takeRecords().length, 5); d.id = 'q';
        "#,
    );
    check(&mut w, "eq(recs.join('|'), 'attributes:id::0:0'); mo.disconnect(); document.body.firstChild.id = 'z';");
    check(&mut w, "eq(recs.length, 1);");
}

#[test]
fn registros_sujetan_sus_nodos_hasta_leerlos() {
    // Los envoltorios de un registro se crean al leerlo: hasta entonces sus nodos, ya
    // fuera del arbol y sin envoltorio, no se pueden liberar ni reutilizar.
    let (mut w, _) = window();
    js(
        &mut w,
        r#"(() => {
            const h = document.createElement('section'); document.body.appendChild(h);
            const mo = new MutationObserver(() => {}); mo.observe(h, { childList: true });
            h.innerHTML = '<p>uno</p><i>dos</i>'; h.innerHTML = '<b>tres</b>';
            window.rs = mo.takeRecords(); mo.disconnect(); h.remove();
        })()"#,
    );
    w.collect_garbage();
    let held = w.node_count();
    js(&mut w, "for (let i = 0; i < 50; i++) document.body.appendChild(document.createElement('hr')).remove()");
    w.collect_garbage();
    check(
        &mut w,
        r#"
        eq(rs.length, 2); eq(rs[0].type, 'childList'); eq(rs[0].target.nodeName, 'SECTION');
        eq(rs[0].addedNodes[0].textContent + rs[0].addedNodes[1].nodeName, 'unoI');
        eq(rs[1].removedNodes[1].textContent, 'dos'); eq(rs[1].addedNodes[0].textContent, 'tres');
        eq(rs[1].addedNodes, rs[1].addedNodes); eq(rs[0].previousSibling, null); eq(rs[0].attributeName, null);
        "#,
    );
    js(&mut w, "rs = null");
    w.collect_garbage();
    assert!(w.node_count() + 6 <= held, "los nodos siguen sujetos: {held} -> {}", w.node_count());
    // Registros que nadie lee: al morir sueltan sus nodos, que nunca tuvieron envoltorio.
    js(
        &mut w,
        r#"(() => {
            const h = document.createElement('section'); document.body.appendChild(h);
            const mo = new MutationObserver(() => {}); mo.observe(h, { childList: true });
            h.innerHTML = '<p>uno</p><i>dos</i><b>tres</b>';
            window.rs = mo.takeRecords(); mo.disconnect(); h.remove();
        })()"#,
    );
    w.collect_garbage();
    let held = w.node_count();
    js(&mut w, "rs = null");
    w.collect_garbage();
    assert!(w.node_count() + 7 <= held, "los nodos de registros sin leer siguen sujetos: {held} -> {}", w.node_count());
}

#[test]
fn registros_cuentan_sus_valores_antiguos_en_el_monton() {
    // Un registro sujeta el valor antiguo del atributo mientras el script lo guarde: ese texto
    // tiene que contar en el monton de JS, o una pagina sujeta memoria sin limite.
    let (mut w, _) = window();
    js(
        &mut w,
        r#"(() => {
            const d = document.createElement('div'); document.body.appendChild(d);
            const mo = new MutationObserver(() => {}); mo.observe(d, { attributes: true, attributeOldValue: true });
            const big = 'v'.repeat(256 * 1024);
            for (let i = 0; i <= 40; i++) d.setAttribute('a', big + i);
            window.rs = mo.takeRecords(); mo.disconnect(); d.removeAttribute('a');
        })()"#,
    );
    w.collect_garbage();
    let held = w.js_heap_bytes();
    check(
        &mut w,
        "eq(rs.length, 41); eq(rs[40].oldValue.length, 256 * 1024 + 2); eq(rs[40].oldValue.slice(-2), '39'); eq(rs[0].oldValue, null); eq(rs[3].attributeName, 'a');",
    );
    js(&mut w, "rs = null");
    w.collect_garbage();
    let freed = held.saturating_sub(w.js_heap_bytes());
    assert!(freed >= 40 * 256 * 1024, "los valores antiguos no cuentan en el monton: se liberaron {freed} bytes");
}

#[test]
fn cada_registro_cuenta_en_el_monton() {
    // Lo de la revision: 200 000 registros de `setAttributeNS` con valores de 64 B. Cada uno
    // sujeta fuera del monton sus datos y sus textos cortos (de 315 a 530 B medidos); el monton
    // tiene que crecer mas o menos eso, no solo lo del objeto de JS.
    const N: usize = 200_000;
    let (mut w, _) = window();
    w.collect_garbage();
    let before = w.js_heap_bytes();
    js(
        &mut w,
        r#"(() => {
            const d = document.createElement('div'); document.body.appendChild(d);
            const mo = new MutationObserver(() => {}); mo.observe(d, { attributes: true, attributeOldValue: true });
            const v = 'v'.repeat(62);
            for (let i = 0; i < 200000; i++) d.setAttributeNS('urn:x', 'a', v + (i % 100).toString().padStart(2, '0'));
            window.rs = mo.takeRecords(); mo.disconnect();
        })()"#,
    );
    w.collect_garbage();
    let held = w.js_heap_bytes();
    check(&mut w, "eq(rs.length, 200000); eq(rs[199999].oldValue.length, 64); eq(rs[5].attributeNamespace, 'urn:x');");
    js(&mut w, "rs = null");
    w.collect_garbage();
    let grown = held.saturating_sub(before) / N;
    let freed = held.saturating_sub(w.js_heap_bytes()) / N;
    // Coste fijo (256), valor antiguo (64), nombre (1) y espacio de nombres (5), mas el objeto.
    assert!(freed >= 256 + 64 + 6, "cada registro libero {freed} bytes del monton");
    assert!(grown >= freed && grown < 2048, "cada registro hizo crecer el monton {grown} bytes");
}

/// Bytes del monton que suelta cada uno de los `n` registros que `make` deja en `rs`.
fn freed_per_record(make: &str, n: usize) -> usize {
    let (mut w, _) = window();
    js(&mut w, make);
    check(&mut w, &format!("eq(rs.length, {n})"));
    w.collect_garbage();
    let held = w.js_heap_bytes();
    js(&mut w, "rs = null");
    w.collect_garbage();
    held.saturating_sub(w.js_heap_bytes()) / n
}

#[test]
fn los_textos_cortos_de_un_registro_cuentan() {
    // Mismo registro salvo el nombre y el espacio de nombres: 1 + 5 B contra 60 + 60 B, cortos
    // los dos, asi que viven fuera del monton y solo los cuenta el coste nativo del registro.
    let make = |name: &str, ns: &str| {
        format!(
            "(() => {{ const d = document.createElement('div'); const mo = new MutationObserver(() => {{}});
               mo.observe(d, {{ attributes: true }});
               for (let i = 0; i < 20000; i++) d.setAttributeNS('{ns}', '{name}', 'x');
               window.rs = mo.takeRecords(); mo.disconnect(); }})()"
        )
    };
    let short = freed_per_record(&make("a", "urn:x"), 20_000);
    let long = freed_per_record(&make(&"a".repeat(60), &format!("urn:{}", "x".repeat(56))), 20_000);
    assert!(long >= short + 110, "textos de 120 B: {long} bytes por registro; de 6 B: {short}");
}

#[test]
fn los_nodos_de_un_registro_cuentan() {
    // Mismo registro salvo los nodos anadidos: 50 contra 1. Los nodos siguen en el documento,
    // asi que lo que se suelta de mas es la lista del registro (8 B por nodo).
    let make = |k: usize| {
        format!(
            "(() => {{ const d = document.createElement('div'); const mo = new MutationObserver(() => {{}});
               mo.observe(d, {{ childList: true }}); const h = '<i></i>'.repeat({k});
               for (let i = 0; i < 4000; i++) d.insertAdjacentHTML('beforeend', h);
               window.rs = mo.takeRecords(); mo.disconnect(); window.d = d; }})()"
        )
    };
    let one = freed_per_record(&make(1), 4000);
    let fifty = freed_per_record(&make(50), 4000);
    assert!(fifty >= one + 49 * 8 * 9 / 10, "50 nodos: {fifty} bytes por registro; 1 nodo: {one}");
}

#[test]
fn el_valor_anterior_corto_de_un_registro_cuenta() {
    // Mismo registro salvo `oldValue`: 1 B contra 60 B, cortos los dos (fuera del monton).
    let make = |old: &str| {
        format!(
            "(() => {{ const t = document.createTextNode('{old}'); const mo = new MutationObserver(() => {{}});
               mo.observe(t, {{ characterData: true, characterDataOldValue: true }});
               for (let i = 0; i < 20000; i++) t.data = '{old}';
               window.rs = mo.takeRecords(); mo.disconnect(); window.t = t; }})()"
        )
    };
    let short = freed_per_record(&make("x"), 20_000);
    let long = freed_per_record(&make(&"x".repeat(60)), 20_000);
    assert!(long >= short + 55, "oldValue de 60 B: {long} bytes por registro; de 1 B: {short}");
}

#[test]
fn los_nodos_quitados_de_un_registro_cuentan() {
    // Mismo registro salvo los nodos quitados: 50 contra 1. Los nodos los sigue sujetando la
    // pagina, asi que lo que se suelta de mas es la lista del registro (8 B por nodo).
    let make = |k: usize| {
        format!(
            "(() => {{ const d = document.createElement('div'); window.keep = []; const mo = new MutationObserver(() => {{}});
               mo.observe(d, {{ childList: true }}); const h = '<i></i>'.repeat({k});
               window.rs = [];
               for (let i = 0; i < 4000; i++) {{
                 d.insertAdjacentHTML('beforeend', h); for (const n of d.childNodes) keep.push(n); mo.takeRecords();
                 d.textContent = ''; rs.push(...mo.takeRecords());
               }}
               mo.disconnect(); window.d = d; }})()"
        )
    };
    let one = freed_per_record(&make(1), 4000);
    let fifty = freed_per_record(&make(50), 4000);
    assert!(fifty >= one + 49 * 8 * 9 / 10, "50 nodos quitados: {fifty} bytes por registro; 1 nodo: {one}");
}

#[test]
fn formularios() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<form id=f action="/enviar"><input name=a value=1><input name=b type=checkbox checked><input type=radio name=r value=x checked><input type=radio name=r value=y>' +
          '<select name=s><option>uno<option selected value=2>dos</select><textarea name=t>txt</textarea><input name=req required><button id=go>Go</button></form>';
        const f = document.forms[0]; eq(f, document.getElementById('f'));
        eq(f.elements.length, 8); eq(f.elements.a.value, '1'); eq(f.a.value, '1', 'acceso con nombre');
        const i = f.elements[0]; i.value = 'nuevo'; eq(i.value, 'nuevo'); eq(i.getAttribute('value'), '1'); eq(i.defaultValue, '1');
        const s = f.elements.s; eq(s.value, '2'); eq(s.selectedIndex, 1); s.selectedIndex = 0; eq(s.value, 'uno');
        eq(s.options.length, 2); s.options.add(new Option('tres', '3')); eq(s.length, 3);
        const r = document.querySelectorAll('[type=radio]'); r[1].checked = true; eq(r[0].checked, false);
        eq(f.elements.r.value, 'y'); eq(f.elements.t.value, 'txt');
        const req = f.elements.req; eq(req.validity.valueMissing, true); eq(req.checkValidity(), false); eq(f.checkValidity(), false);
        req.value = 'ok'; eq(req.validity.valid, true);
        const n = document.createElement('input'); n.type = 'number'; n.value = 'abc'; eq(n.value, ''); n.value = '5'; eq(n.valueAsNumber, 5);
        n.min = '10'; eq(n.validity.rangeUnderflow, true); n.stepUp(); eq(n.value, '10');
        const e = document.createElement('input'); e.type = 'email'; e.value = 'x'; eq(e.validity.typeMismatch, true);
        const p = document.createElement('input'); p.pattern = '[a-z]+'; p.value = 'ABC'; eq(p.validity.patternMismatch, true);
        const cb = f.elements.b; cb.click(); eq(cb.checked, false);
        const fd = []; f.addEventListener('submit', ev => { fd.push(ev.submitter && ev.submitter.id); ev.preventDefault(); });
        document.getElementById('go').click(); eq(fd.join(), 'go');
        window.fdCount = fd.length;
        f.requestSubmit && (f.onsubmit = null);
        "#,
    );
    // Envio real: navega con los datos codificados.
    check(&mut w, "const f = document.forms[0]; f.submit();");
    let nav = sh.navigations.borrow();
    let last = nav.last().expect("navegacion");
    assert!(last.url.starts_with("https://example.test/enviar?a=nuevo&r=y&s=uno&t=txt&req=ok"), "{}", last.url);
}

#[test]
fn elementos_html() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const a = document.createElement('a'); a.href = 'sub/x.html?q=1#h';
        eq(a.href, 'https://example.test/dir/sub/x.html?q=1#h'); eq(a.pathname, '/dir/sub/x.html'); eq(a.search, '?q=1'); eq(a.hash, '#h'); eq(a.host, 'example.test');
        a.search = 'z=2'; eq(a.getAttribute('href'), 'https://example.test/dir/sub/x.html?z=2#h');
        const img = new Image(10, 20); eq(img.width, 10); eq(img.getAttribute('height'), '20'); assert(img instanceof HTMLImageElement);
        img.src = '/i.png'; eq(img.src, 'https://example.test/i.png'); eq(img.crossOrigin, null); img.crossOrigin = 'x'; eq(img.crossOrigin, 'anonymous');
        const inp = document.createElement('input'); eq(inp.type, 'text'); inp.type = 'BOGUS'; eq(inp.type, 'text'); eq(inp.size, 20); throws(() => inp.size = 0, 'IndexSizeError');
        const ol = document.createElement('ol'); eq(ol.start, 1); ol.setAttribute('start', 'x'); eq(ol.start, 1);
        const td = document.createElement('td'); eq(td.colSpan, 1);
        const t = document.createElement('table'); const row = t.insertRow(); row.insertCell().textContent = 'c'; eq(t.rows.length, 1); eq(t.tBodies.length, 1); eq(row.cells[0].textContent, 'c');
        t.createCaption().textContent = 'cap'; eq(t.firstChild.tagName, 'CAPTION');
        const c = document.createElement('canvas'); eq(c.width, 300); eq(c.getContext('2d'), null);
        const au = new Audio(); eq(au instanceof HTMLAudioElement, true); eq(au.paused, true); eq(au.duration !== au.duration, true); eq(au.buffered.length, 0);
        eq(au.error, null); eq(HTMLMediaElement.HAVE_ENOUGH_DATA, 4);
        throws(() => { au.volume = 2; }, 'IndexSizeError'); throws(() => { au.currentTime = NaN; }, 'TypeError'); throws(() => au.buffered.start(0), 'IndexSizeError');
        const dl = document.createElement('dialog'); document.body.append(dl); dl.showModal(); assert(dl.open); dl.close('r'); eq(dl.returnValue, 'r'); assert(!dl.open);
        const byName = document.createElement('div'); byName.innerHTML = '<i id=length></i><i name=item></i><i id=otro></i>';
        eq(byName.children.length, 3); eq(typeof byName.children.item, 'function'); eq(byName.children.otro.id, 'otro');
        const u = document.createElement('foo'); assert(u instanceof HTMLUnknownElement); assert(document.createElement('x-y').constructor === HTMLElement);
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); assert(svg instanceof SVGSVGElement); eq(svg.tagName, 'svg');
        svg.setAttribute('class', 'k'); eq(svg.className.baseVal, 'k');
        const div = document.createElement('div'); div.innerHTML = 'a<br>b<p>c</p>'; eq(div.innerText, 'a\nb\nc');
        // Iconos SVG (WhatsApp): su <title> no se pinta y no cuenta; el <text> si, en su linea.
        document.body.append(div); div.innerHTML = '<span>a<svg><title>t1</title><desc>d1</desc><metadata>m1</metadata><style>s1{}</style><text>tx</text><g><title>t2</title></g></svg>b</span>';
        eq(div.innerText, 'a\ntx\nb');
        div.tabIndex = 3; eq(div.tabIndex, 3); eq(document.createElement('button').tabIndex, 0); eq(document.createElement('span').tabIndex, -1);
        const sel = document.createElement('select'); sel.innerHTML = '<option>a</option><option>b</option>'; eq(sel.selectedOptions.length, 1); sel.multiple = true; eq(sel.selectedOptions.length, 0);
        const det = document.createElement('details'); det.open = true; eq(det.getAttribute('open'), '');
        "#,
    );
}

/// `document.all` existe y emula `undefined`. El saneador de plantillas de Polymer que usa
/// YouTube deja pasar un valor vacio con `!v && v !== document.all`; sin `document.all`, un
/// `undefined` acababa en `hidden = "zClosurez"` y ocultaba los resultados de busqueda.
#[test]
fn document_all() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<p id="x">a</p><a name="n"></a>';
        const all = document.all;
        eq(typeof all, 'undefined');
        eq(all === undefined, false);
        eq(all == undefined, true);
        eq(all == null, true);
        eq(!all, true);
        eq(all ? 1 : 2, 2);
        eq(all ?? 'x', all);
        eq(document.all, all);
        eq(Object.prototype.toString.call(all), '[object HTMLAllCollection]');
        eq(all.length, document.getElementsByTagName('*').length);
        eq(all[0], document.documentElement);
        eq(all.item(0), document.documentElement);
        eq(all.x, document.getElementById('x'));
        eq(all.namedItem('x'), document.getElementById('x'));
        eq(all.item('x'), document.getElementById('x'));
        eq(all.n, document.querySelector('a'));
        eq(all.nada, undefined);
        const keep = v => !v && v !== document.all;
        eq(keep(undefined), true);
        eq(keep(null), true);
        eq(keep(0), true);
        eq(keep(all), false);
        "#,
    );
}

/// `document.all(x)` se puede llamar, como `item`: por posicion, `id` o `name` (este solo en los
/// elementos que lo admiten); varios del mismo dan una coleccion.
#[test]
fn document_all_se_puede_llamar() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a></div><i name=b></i><a name=b></a><p id=c></p><p id=c></p>';
        const all = document.all;
        eq(all('a').id, 'a');
        eq(all('b').localName, 'a');
        eq(all.b.localName, 'a');
        eq(all(0).localName, 'html');
        eq(all('1').localName, 'head');
        eq(all(), null);
        eq(all('zz'), null);
        eq(all('c').length, 2);
        assert(all('c') instanceof HTMLCollection);
        eq(all.namedItem('c').length, 2);
        eq(all.c.length, 2);
        eq(all.item('c').length, 2);
        eq(Reflect.apply(all, null, ['a', 1]).id, 'a');
        eq(all.call, undefined);
        eq(typeof all, 'undefined');
        throws(() => new all('a'), 'TypeError');
        throws(() => all.namedItem(), 'TypeError');
        document.body.insertAdjacentHTML('beforeend', '<div id=4294967295></div>');
        eq(all(4294967295).id, '4294967295');
        "#,
    );
}

/// El acceso por nombre en la ventana sigue el orden del documento, da lo mismo tras muchas
/// busquedas y se entera de cada cambio.
#[test]
fn elementos_con_nombre_en_la_ventana() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<p id="uno">1</p><img name="dos"><p id="dos">otro</p><span name="tres"></span><p id="eval">x</p>';
        // `dos` son dos: una coleccion, como en Chrome.
        const look = () => [window.uno && uno.id, window.dos && Array.from(dos, e => e.localName).join('+'), typeof window.tres, typeof eval];
        eq(look().join(), 'uno,img+p,undefined,function');
        // Mas nombres de los que se buscan sueltos en una version: se indexa y da lo mismo.
        for (let i = 0; i < 20; i++) eq(window['nada' + i], undefined);
        eq(look().join(), 'uno,img+p,undefined,function');
        document.getElementById('uno').id = 'cuatro';
        eq(window.uno, undefined);
        eq(window.cuatro.textContent, '1');
        document.querySelector('img').remove();
        eq(window.dos.textContent, 'otro');
        // `name` cuenta en marcos, embed, form, img y object; el marco va antes que cualquier id.
        document.body.innerHTML = '<div id="m">d</div><iframe name="m"></iframe><form name="f"></form><p id="f">p</p><div name="nada"></div>';
        eq(window.m, document.querySelector('iframe').contentWindow);
        eq(Array.from(window.f, e => e.localName).join(), 'form,p');
        eq(window.nada, undefined);
        document.querySelector('iframe').name = 'n';
        eq(window.m.textContent, 'd');
        eq(window.n, document.querySelector('iframe').contentWindow);
        // Varios con el mismo nombre: una `HTMLCollection` viva en orden de documento, como en
        // Chrome; si queda uno, el elemento.
        document.body.innerHTML = '<object name="o" id="a"></object><img name="o" id="b"><p id="o">c</p>';
        const ids = () => Array.from(window.o, e => e.id).join();
        eq(Object.prototype.toString.call(window.o), '[object HTMLCollection]');
        eq(ids(), 'a,b,o');
        document.body.prepend(document.getElementById('o'));
        eq(ids(), 'o,a,b');
        document.body.append(document.getElementById('o'));
        document.body.append(document.getElementById('a'));
        eq(ids(), 'b,o,a');
        document.getElementById('b').remove();
        document.getElementById('o').remove();
        eq(window.o.id, 'a');
        // Separado o dentro de una sombra no cuenta.
        document.body.textContent = '';
        eq(window.o, undefined);
        const host = document.body.appendChild(document.createElement('div'));
        host.attachShadow({ mode: 'open' }).innerHTML = '<img name="s" id="s2">';
        eq(window.s, undefined);
        eq(window.s2, undefined);
        "#,
    );
}

/// `validationMessage` de cada tipo de fallo, en los dos idiomas de la interfaz: los mismos textos
/// que la burbuja del navegador.
#[test]
fn validation_messages_follow_the_interface_language() {
    let (mut w, _) = window();
    let probe = r#"
        var mk = (attrs, value) => { const i = document.createElement('input'); Object.assign(i, attrs); i.value = value; return i; };
        [mk({ type: 'email' }, 'x').validationMessage,
         mk({ type: 'url' }, 'x').validationMessage,
         mk({ pattern: '[a-z]+' }, 'ABC').validationMessage,
         mk({ maxLength: 3 }, 'abcde').validationMessage,
         mk({ type: 'number', min: '10' }, '5').validationMessage,
         mk({ type: 'number', max: '10' }, '50').validationMessage,
         mk({ required: true }, '').validationMessage].join('|')
    "#;
    let cases = [
        (
            rsm_strings::Lang::En,
            "Please enter an email address.|Please enter a URL.|Please match the requested format.|Please shorten this text to 3 characters or less (you are currently using 5 characters).|Value must be greater than or equal to 10.|Value must be less than or equal to 10.|Please fill out this field.",
        ),
        (
            rsm_strings::Lang::Es,
            "Introduce una dirección de correo electrónico.|Introduce una URL.|Utiliza un formato que coincida con el solicitado.|Reduce la longitud del texto a 3 caracteres como máximo (actualmente, el texto tiene 5).|El valor debe ser superior o igual a 10.|El valor debe ser inferior o igual a 10.|Rellena este campo.",
        ),
    ];
    for (lang, want) in cases {
        with_lang(lang, || assert_eq!(js(&mut w, probe), want, "{lang:?}"));
    }
}

/// El idioma de la interfaz es global del proceso y las pruebas de este binario corren en
/// paralelo: toda prueba que lea textos de la interfaz (`validationMessage` y similares) lo fija
/// con esto, que las serializa y deja el idioma como estaba aunque la prueba falle.
fn with_lang<R>(lang: rsm_strings::Lang, f: impl FnOnce() -> R) -> R {
    static LANG: std::sync::Mutex<()> = std::sync::Mutex::new(());
    struct Restore(rsm_strings::Lang);
    impl Drop for Restore {
        fn drop(&mut self) {
            rsm_strings::set_lang(self.0);
        }
    }
    let _guard = LANG.lock().unwrap_or_else(|e| e.into_inner());
    let _restore = Restore(rsm_strings::lang());
    rsm_strings::set_lang(lang);
    f()
}

#[test]
fn lista_de_tokens_en_los_casos_limite() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const d = document.createElement('div'), l = d.classList;
        const mira = new MutationObserver(() => {});
        mira.observe(d, { attributes: true });
        // Sin atributo y sin tokens no se escribe nada.
        assert(!l.contains('a')); l.remove('a'); l.add(); eq(l.toggle('a', false), false);
        assert(!l.replace('a', 'b')); eq(d.getAttribute('class'), null); eq(l.length, 0); eq(l.item(0), null);
        // Espacios y repetidos: se leen como conjunto y se escriben al cambiar.
        d.setAttribute('class', '  b\ta  b\n');
        eq(l.length, 2); eq(l[0], 'b'); eq(l[1], 'a'); eq(l.item(2), null); eq(l.value, '  b\ta  b\n');
        assert(l.contains('a')); assert(!l.contains('a b')); assert(!l.contains('')); assert(!l.contains('A'));
        eq(l.toggle('a', true), true); eq(d.className, '  b\ta  b\n', 'toggle que no cambia');
        assert(!l.replace('z', 'y')); eq(d.className, '  b\ta  b\n', 'replace que no cambia');
        l.add('a'); eq(d.className, 'b a', 'add escribe aunque ya este');
        l.add('c', 'c', 'b'); eq(d.className, 'b a c');
        eq(l.toggle('a'), false); eq(d.className, 'b c'); eq(l.toggle('a', true), true); eq(d.className, 'b c a');
        assert(l.replace('c', 'b')); eq(d.className, 'b a');
        assert(l.replace('b', 'b')); eq(d.className, 'b a');
        l.remove('b', 'a', 'zz'); eq(d.getAttribute('class'), '');
        const largo = 'x'.repeat(100); l.add(largo, 'ñ', '€'); assert(l.contains(largo)); assert(l.contains('ñ'));
        assert(l.contains({ toString() { return '€'; } }));
        // Los argumentos se convierten todos antes de tocar nada.
        throws(() => l.contains(), 'TypeError'); throws(() => l.toggle(), 'TypeError');
        throws(() => l.add('ok', ''), 'SyntaxError'); throws(() => l.remove('ñ', 'a b'), 'InvalidCharacterError');
        assert(!l.contains('ok')); assert(l.contains('ñ'));
        throws(() => l.replace('', 'a b'), 'SyntaxError'); throws(() => l.replace('a b', ''), 'SyntaxError');
        eq(mira.takeRecords().length, 9, 'escrituras');
        "#,
    );
}

#[test]
fn consultas_por_id_y_por_clase() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const $ = (s, r) => (r || document).querySelector(s);
        const todos = (s, r) => [...(r || document).querySelectorAll(s)].map(e => e.id || e.tagName).join();
        document.body.innerHTML = '<section id=a><p id=x class="u v">1</p></section><section id=b><span id=x class=u>2</span><i id=y class="v">3</i></section>';
        const a = $('#a'), b = $('#b'), p = $('p'), s = $('span');
        // `id` repetido: el primero en orden de arbol que cumpla todo lo demas.
        eq($('#x'), p); eq($('span#x'), s); eq($('#x.u'), p); eq($('#b #x'), s); eq($('#x', b), s); eq($('b#x'), null);
        eq($('#x + i').id, 'y'); eq($('#x + em'), null); eq($('#x + #y').id, 'y'); eq(todos('#x'), 'x,x');
        // La raiz no cuenta, y lo de fuera tampoco.
        eq($('#a', a), null); eq($('#y', a), null); eq($('#nada'), null); eq($('section #y').id, 'y');
        eq($('#X'), null); eq($(':scope > #x', b), s); eq($('body #x', b), s, 'ancestros fuera de la raiz');
        // Cambios despues de la primera consulta.
        p.id = 'z'; eq($('#x'), s); eq($('#z'), p); p.remove(); eq($('#z'), null); eq($('#z', p), null);
        a.append(p); eq($('#z'), p); eq($('#z', a), p);
        // Arbol separado y arbol de sombra.
        const d = document.createElement('div'); d.innerHTML = '<b id=q></b>';
        eq($('#q'), null); eq($('#q', d).tagName, 'B'); eq($('#y', d), null);
        const h = document.createElement('div'); document.body.append(h);
        const r = h.attachShadow({ mode: 'open' }); r.innerHTML = '<em id=q class=u></em>';
        eq($('#q'), null); eq($('#q', r).tagName, 'EM'); eq(r.getElementById('q'), $('#q', r)); eq($('#y', r), null);
        // Solo etiquetas y clases.
        eq(todos('.u'), 'z,x'); eq(todos('.u.v'), 'z'); eq(todos('P.u'), 'z'); eq(todos('i.v', b), 'y'); eq(todos('.U'), '');
        eq($('.v').id, 'z'); eq($('.v', b).id, 'y'); eq($('.v', p), null); eq($('.u', r).tagName, 'EM');
        const svg = document.createElementNS('http://www.w3.org/2000/svg', 'linearGradient'); h.append(svg);
        eq($('linearGradient'), svg); eq($('lineargradient'), null);
        "#,
    );
}

#[test]
fn nombres_de_dataset() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const e = document.createElement('div');
        e.setAttribute('data-a-b', '1'); e.setAttribute('data-x-1', '2'); e.setAttribute('data--y', '3');
        e.setAttribute('data-ñ-É', '4'); e.setAttribute('data-', '5'); e.setAttribute('data-largo-' + 'n'.repeat(99), '6');
        const d = e.dataset;
        eq(d.aB, '1'); eq(d['a-b'], undefined); eq(d.ab, undefined); eq(d['x-1'], '2'); eq(d.x1, undefined);
        eq(d.Y, '3'); eq(d['-y'], undefined); eq(d['ñÉ'], undefined); eq(d['ñ-É'], '4'); eq(d[''], '5'); eq(d.AB, undefined);
        eq(d['largo' + '-' + 'n'.repeat(99)], undefined); eq(d['largo-' + 'n'.repeat(99)], undefined);
        eq(d['largo' + 'N' + 'n'.repeat(98)], '6');
        eq(d.a, undefined); eq(d.aBc, undefined);
        "#,
    );
}

#[test]
fn estilo_en_linea_y_su_atributo() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const e = document.createElement('div'), f = document.createElement('div'), s = e.style;
        s.left = '1px'; eq(s.left, '1px'); eq(e.getAttribute('style'), 'left: 1px;');
        s.left = '2px'; eq(s.left, '2px'); eq(s.length, 1); eq(e.getAttribute('style'), 'left: 2px;');
        // Cambiar el atributo manda, aunque el texto ya se hubiera visto en otro elemento.
        e.setAttribute('style', 'TOP: 3px'); eq(s.left, ''); eq(s.top, '3px'); eq(s.cssText, 'top: 3px;');
        f.style.top = '3px'; f.style.top = '5px'; eq(s.top, '3px'); eq(f.style.top, '5px');
        e.setAttribute('style', 'left: 2px;'); eq(s.left, '2px'); eq(s.top, '');
        e.removeAttribute('style'); eq(s.length, 0); eq(s.left, ''); s.TOP = '1px'; eq(e.getAttribute('style'), null);
        // Las variables distinguen mayusculas; las propiedades, no.
        s.setProperty('--Foo', 'a'); s.setProperty('--foo', 'b'); eq(s.getPropertyValue('--Foo'), 'a');
        eq(s.removeProperty('--Foo'), 'a'); eq(s.getPropertyValue('--foo'), 'b'); eq(s.cssText, '--foo: b;');
        s.cssText = 'margin: 1px; color: red !important'; eq(s.marginLeft, '1px'); eq(s.getPropertyPriority('COLOR'), 'important');
        eq(s.removeProperty('Color'), 'red'); eq(s.color, '');
        s.backgroundImage = 'url(a.png)'; assert(s.backgroundImage.includes('a.png'), 'url'); eq(s.marginTop, '1px');
        s.setProperty('content', '"x y"'); eq(s.content, '"x y"'); eq(s.content, '"x y"');
        "#,
    );
}

#[test]
fn estilo_en_linea_cambiado_por_otras_vias() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const $ = i => document.getElementById(i);
        document.body.innerHTML = '<div id=a></div><div id=caja></div><template id=t><p style="left: 7px"></p></template><iframe id=f></iframe>';
        const e = $('a'), s = e.style;
        s.left = '1px'; eq(s.left, '1px');
        // setAttribute, con otro texto y con el mismo; Attr; quitarlo.
        e.setAttribute('style', 'left: 2px;'); eq(s.left, '2px');
        e.setAttribute('style', 'left: 2px;'); eq(s.left, '2px');
        e.setAttributeNS(null, 'style', 'left: 3px;'); eq(s.left, '3px');
        e.getAttributeNode('style').value = 'left: 4px;'; eq(s.left, '4px');
        const n = document.createAttribute('style'); n.value = 'top: 5px'; e.setAttributeNode(n); eq(s.left, ''); eq(s.top, '5px');
        e.attributes.removeNamedItem('style'); eq(s.top, '');
        s.top = '6px'; e.toggleAttribute('style'); eq(s.top, ''); eq(s.length, 0);
        // cloneNode: el clon es otro elemento.
        s.left = '8px'; const c = e.cloneNode(); eq(c.style.left, '8px'); c.style.left = '9px'; eq(s.left, '8px');
        s.left = '10px'; eq(c.style.left, '9px'); eq(s.left, '10px');
        // Lo que crea el analizador.
        const caja = $('caja');
        caja.innerHTML = '<b style="left: 1px"></b>'; eq(caja.firstChild.style.left, '1px');
        caja.innerHTML = '<b style="left: 2px"></b>'; eq(caja.firstChild.style.left, '2px');
        caja.insertAdjacentHTML('afterbegin', '<i style="top: 3px"></i>'); eq(caja.firstChild.style.top, '3px');
        const p = $('t').content.firstChild; eq(p.style.left, '7px'); caja.append(p); eq(p.style.left, '7px');
        // Otra ventana: su script escribe aqui, aqui se escribe en la suya y un nodo se muda.
        const w2 = $('f').contentWindow, d2 = w2.document;
        s.left = '11px'; w2.eval("parent.document.getElementById('a').style.left = '12px'"); eq(s.left, '12px');
        w2.eval("parent.document.getElementById('a').setAttribute('style', 'left: 13px')"); eq(s.left, '13px');
        w2.CSSStyleDeclaration.prototype.setProperty.call(s, 'left', '14px'); eq(s.left, '14px'); eq(e.getAttribute('style'), 'left: 14px;');
        d2.body.innerHTML = '<p></p>';
        const q = d2.body.firstChild, qs = q.style;
        qs.left = '1px'; eq(qs.left, '1px'); q.setAttribute('style', 'left: 2px'); eq(qs.left, '2px');
        w2.eval("document.body.firstChild.style.left = '3px'"); eq(qs.left, '3px');
        document.adoptNode(q); eq(q.style.left, '3px'); q.setAttribute('style', 'left: 4px'); eq(q.style.left, '4px'); eq(qs.left, '4px');
        q.style.left = '5px'; d2.body.append(q); eq(q.style.left, '5px'); q.style.left = '6px'; eq(qs.left, '6px');
        "#,
    );
}

/// El atajo de `#id` con el indice del documento, desde toda clase de raices y con `id` repetidos
/// en los que el primero no sirve.
#[test]
fn consultas_por_id_desde_otras_raices() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const $ = (s, r) => (r || document).querySelector(s);
        const todos = (s, r) => [...(r || document).querySelectorAll(s)].map(e => e.id || e.tagName).join();
        document.body.innerHTML = '<div id=out><p id=k class=first></p></div><div id=in><p id=k></p><b id=c><i id=d></i></b></div>'
            + '<span id="1x"></span><span id="a.b"></span><span id="ñ"></span><span id="a b"></span><span id="-"></span>';
        const out = $('#out'), dentro = $('#in'), primero = out.firstChild, segundo = dentro.firstChild, c = $('#c'), d = $('#d');
        // El primero con ese `id` esta fuera de la raiz, o no cumple el resto.
        eq($('#k'), primero); eq($('#k', dentro), segundo); eq($('p#k:not(.first)'), segundo); eq($('#in #k'), segundo);
        eq($('#in > #k'), segundo); eq($('div + div #k'), segundo); eq($('#k', segundo), null); eq($('#k', c), null);
        // Combinadores, listas y pseudoclases.
        eq($('#c #d'), d); eq($('#c > #d'), d); eq($('#in > #d'), null); eq($('#in #d'), d); eq($('#d #c'), null);
        eq($('#nada #d'), null); eq($('#c #nada'), null); eq($(':is(#d, #c)'), c); eq($(':where(#d)'), d);
        eq($(':not(#out)', document.body), primero); eq($('#in :not(#k)'), c); eq($('#d, #c'), c); eq($('#c, #k'), primero);
        eq($('#nada, #d'), d); eq($('#k#k'), primero); eq($('#k#c'), null); eq($('#d:first-child'), d);
        eq($('#d:has(b)'), null); eq($('#c:has(> #d)'), c); eq(todos('#k'), 'k,k'); eq($('#k:nth-child(2)'), null);
        // `id` con escapes.
        eq($('#\\31 x').id, '1x'); eq($('#a\\.b').id, 'a.b'); eq($('#\\f1 ').id, 'ñ'); eq($('#ñ').id, 'ñ');
        eq($('#a\\ b').id, 'a b'); eq($('#\\-').id, '-'); throws(() => $('#1x'), 'SyntaxError');
        // Un nodo dentro de un arbol de sombra como raiz, y la raiz de sombra.
        const h = document.createElement('div'); document.body.append(h);
        const r = h.attachShadow({ mode: 'open' });
        r.innerHTML = '<div id=w><em id=q></em><p><u id=q2></u></p></div><em id=k></em>';
        const env = r.querySelector('div');
        eq($('#q', env).tagName, 'EM'); eq($('#q2', env).tagName, 'U'); eq($('#w #q2', env).tagName, 'U'); eq($('#w', env), null);
        eq($('#k', env), null); eq($('#k', r).tagName, 'EM'); eq($('#k'), primero); eq($('#d', env), null); eq($('#q', h), null);
        // Un fragmento y un elemento dentro de el.
        const f = document.createDocumentFragment(), s = document.createElement('section');
        s.innerHTML = '<b id=k></b><i id=fi></i>'; f.append(s);
        eq($('#k', f), s.firstChild); eq($('#fi', f).tagName, 'I'); eq($('#fi', s).tagName, 'I'); eq($('#d', f), null); eq($('#fi'), null);
        // Un subarbol desconectado, con la raiz del arbol por `id` buscado.
        const t = document.createElement('div'); t.id = 'k';
        t.innerHTML = '<section id=s><b id=k></b></section>';
        eq($('#k', t).tagName, 'B'); eq($('#k', t.firstChild).tagName, 'B'); eq($('#s', t).tagName, 'SECTION');
        eq($('#s', t.firstChild), null); eq($('#d', t), null); eq($('div#k', t), null); eq($('div#k > section > #k', t).tagName, 'B');
        // Documentos aparte, HTML y XML.
        const pd = new DOMParser().parseFromString('<div id=k></div><div><i id=z></i></div>', 'text/html');
        eq($('#z', pd).tagName, 'I'); eq($('#k', pd).tagName, 'DIV'); eq($('#z'), null); eq($('#z', pd.body.lastChild).tagName, 'I');
        eq($('#d', pd), null); eq($('#z', pd.body.firstChild), null);
        const xd = new DOMParser().parseFromString('<r><a id="Z"/><B id="z"/></r>', 'application/xml');
        eq($('#z', xd).localName, 'B'); eq($('#Z', xd).localName, 'a'); eq($('#z', xd.documentElement).localName, 'B');
        // El nodo se muda de documento.
        const z = $('#z', pd); document.body.append(z); eq($('#z'), z); eq($('#z', pd), null);
        "#,
    );
}

/// En modo quirks los `id` no distinguen mayusculas y el atajo no se usa.
#[test]
fn consultas_por_id_en_modo_quirks() {
    let (mut w, _) = window_with(
        "<html><body><div id=a><p id=Abc></p></div><div id=b><span id=abc></span></div></body></html>",
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        eq(document.compatMode, 'BackCompat');
        eq(document.querySelector('#abc').tagName, 'P'); eq(document.querySelector('#ABC').tagName, 'P');
        eq(document.querySelector('#b #ABC').tagName, 'SPAN'); eq(document.querySelectorAll('#abc').length, 2);
        eq(document.querySelector('#a > #aBC').tagName, 'P'); eq(document.getElementById('ABC'), null);
        "#,
    );
}

/// El bloque guardado se deja si cambia el atributo a mitad de una escritura (un elemento
/// personalizado que lo observa, un observador), al mudar el elemento de documento y al quitarlo.
#[test]
fn estilo_en_linea_cambiado_mientras_se_escribe() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        let modo = '';
        customElements.define('x-s', class extends HTMLElement {
            static get observedAttributes() { return ['style']; }
            attributeChangedCallback() {
                const m = modo; modo = '';
                if (m === 'anade') this.style.color = 'red';
                else if (m === 'sustituye') this.setAttribute('style', 'top: 9px');
                else if (m === 'quita') this.removeAttribute('style');
                else if (m === 'repone') { const t = this.getAttribute('style'); this.setAttribute('style', 'top: 1px'); this.setAttribute('style', t); }
                else if (m === 'lee') this.leido = this.style.cssText;
            }
        });
        const x = document.createElement('x-s'); document.body.append(x);
        const s = x.style;
        modo = 'anade'; s.left = '1px'; eq(x.getAttribute('style'), 'left: 1px; color: red;'); eq(s.color, 'red'); eq(s.left, '1px');
        modo = 'sustituye'; s.left = '2px'; eq(x.getAttribute('style'), 'top: 9px'); eq(s.top, '9px'); eq(s.left, ''); eq(s.color, '');
        modo = 'quita'; s.left = '3px'; eq(x.getAttribute('style'), null); eq(s.left, ''); eq(s.top, ''); eq(s.length, 0);
        modo = 'repone'; s.left = '4px'; eq(x.getAttribute('style'), 'left: 4px;'); eq(s.left, '4px'); eq(s.top, '');
        modo = 'lee'; s.left = '5px'; eq(x.leido, 'left: 5px;'); eq(s.left, '5px');
        s.top = '1px'; x.removeAttribute('style'); eq(s.length, 0); eq(s.top, ''); s.left = '1px'; eq(x.getAttribute('style'), 'left: 1px;');
        // Otro documento, sin arbol propio: adoptar, cambiar alli, volver.
        const otro = document.implementation.createHTMLDocument(''), e = document.createElement('div');
        e.style.left = '1px'; eq(e.style.left, '1px'); otro.adoptNode(e); eq(e.style.left, '1px');
        e.setAttribute('style', 'left: 2px'); eq(e.style.left, '2px'); otro.body.append(e); e.style.left = '3px'; eq(e.style.left, '3px');
        eq(e.getAttribute('style'), 'left: 3px;'); document.adoptNode(e); e.setAttribute('style', 'left: 4px'); eq(e.style.left, '4px');
        // Un observador que escribe: corre al acabar el script.
        const m = document.createElement('div'); m.id = 'm'; document.body.append(m);
        m.style.left = '1px';
        const mo = new MutationObserver(() => { mo.disconnect(); window.visto = m.style.left; m.style.color = 'blue'; });
        mo.observe(m, { attributes: true });
        m.style.left = '2px'; eq(m.style.left, '2px');
        "#,
    );
    check(
        &mut w,
        "const m = document.getElementById('m'); eq(window.visto, '2px'); eq(m.style.color, 'blue'); eq(m.style.left, '2px'); eq(m.getAttribute('style'), 'left: 2px; color: blue;');",
    );
}

/// Con `url()` el bloque depende de la URL base y no se guarda; sin el, cambiarla no lo toca.
#[test]
fn estilo_en_linea_y_url_base() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const a = document.createElement('div'), b = document.createElement('div'), c = document.createElement('div');
        a.setAttribute('style', 'background-image: url(a.png); left: 1px'); b.setAttribute('style', 'left: 1px');
        c.style.backgroundImage = 'url(a.png)';
        const antes = [a.style.backgroundImage, b.style.left, c.style.backgroundImage];
        const base = document.createElement('base'); base.href = 'https://otra.test/d/'; document.head.append(base);
        const n = document.createElement('div'); n.setAttribute('style', a.getAttribute('style'));
        eq(a.style.backgroundImage, n.style.backgroundImage); eq(a.style.cssText, n.style.cssText);
        const m = document.createElement('div'); m.setAttribute('style', c.getAttribute('style'));
        eq(c.style.backgroundImage, m.style.backgroundImage); eq(a.style.backgroundImage, antes[0]);
        eq(b.style.left, '1px'); eq(c.style.backgroundImage, antes[2]); b.style.top = '2px'; eq(b.style.cssText, 'left: 1px; top: 2px;');
        "#,
    );
}

/// Un nodo nuevo que ocupa el sitio de otro ya recogido no hereda su bloque.
#[test]
fn estilo_en_linea_tras_recoger_nodos() {
    let (mut w, _) = window();
    for vuelta in 0..3 {
        check(
            &mut w,
            r#"
            for (let i = 0; i < 40; i++) { const e = document.createElement('div'); e.style.left = i + 'px'; eq(e.style.left, i + 'px'); }
            "#,
        );
        w.collect_garbage();
        w.collect_garbage();
        check(
            &mut w,
            &format!(
                r#"
                for (let i = 0; i < 80; i++) {{
                    const e = document.createElement('div'), s = e.style;
                    eq(s.left, '', 'vuelta {vuelta}'); eq(s.length, 0); eq(s.cssText, '');
                    if (i % 2) {{ e.setAttribute('style', 'top: ' + i + 'px'); eq(s.top, i + 'px'); eq(s.left, ''); }}
                }}
                "#
            ),
        );
        w.collect_garbage();
    }
}

/// Lo que se lee tras escribir por el CSSOM es lo que da analizar de nuevo el atributo.
#[test]
fn estilo_en_linea_leido_como_reanalizado() {
    let (mut w, _) = window();
    // Un paso por tarea: con el recolector forzado todos juntos pasan del presupuesto.
    check(
        &mut w,
        r#"
        globalThis.e = document.createElement('div'); globalThis.s = e.style;
        const nombres = ['margin', 'margin-top', 'margin-right', 'margin-bottom', 'margin-left', 'padding', 'padding-left', 'border',
            'border-top', 'border-top-width', 'border-top-style', 'border-top-color', 'border-color', 'border-width', 'border-left',
            'border-radius', 'color', 'background', 'background-color', 'background-image', 'background-position', 'font', 'font-size',
            'font-family', 'font-weight', 'line-height', 'flex', 'flex-grow', 'flex-basis', 'grid-area', 'grid-row-start', 'overflow',
            'overflow-x', 'inset', 'top', 'left', 'gap', 'row-gap', 'place-items', 'align-items', 'transition', 'transition-duration',
            'animation', 'animation-name', 'text-decoration', 'list-style', 'outline', '--v', '--w', '--Foo', '--vacia', 'width',
            'height', 'min-width', 'transform', 'content', 'opacity', 'z-index', 'display', 'columns', 'column-count', 'box-shadow'];
        const pasos = [
            ['margin', '1px 2px'], ['margin-left', '3px', 'important'], ['margin', '5px', 'important'], ['margin-top', '1em'],
            ['border', '1px solid red'], ['border-color', 'blue green'], ['border-top-width', 'thick'], ['border', 'none'],
            ['padding', 'calc(1px + 2px) 3%'], ['background', 'url(a.png) no-repeat left top / 10px 20px, linear-gradient(red, blue)'],
            ['background-color', '#abc'], ['background', 'red'], ['font', 'italic bold 12px/1.5 "Times New Roman", serif'],
            ['line-height', 'normal'], ['--v', '  1px  2px '], ['--w', '{a:b; c}'], ['--Foo', '"x;y"'], ['--vacia', ' '],
            ['margin', 'var(--v)'], ['margin-top', '4px'], ['border-top', 'var(--w) dashed'], ['padding', 'var(--v)', 'important'],
            ['padding-left', '1px'], ['width', 'basura'], ['width', 'calc(100% - 2em)'], ['height', '-1px'], ['color', 'rgb(1,2,3)'],
            ['color', 'no-es-color'], ['color', 'currentColor', 'important'], ['flex', '1 1 0%'], ['flex', 'none'],
            ['overflow', 'hidden auto'], ['inset', '0'], ['gap', '1px 2px'], ['place-items', 'center'], ['border-radius', '1px 2px / 3px'],
            ['content', '"a\\"b"'], ['content', '"\\a "'], ['transform', 'translate(1px, 2px) rotate(3deg)'], ['opacity', '50%'],
            ['z-index', '2.5'], ['grid-area', '1 / 2 / 3 / 4'], ['transition', 'opacity 1s ease-in 2s, left .5s'],
            ['animation', 'x 1s linear infinite'], ['text-decoration', 'underline wavy red'], ['list-style', 'square inside'],
            ['outline', '2px dotted'], ['columns', '2 10em'], ['box-shadow', '1px 2px 3px red inset, 0 0 1px'],
            ['margin-top', ''], ['margin', ''], ['border', ''], ['background', 'inherit'], ['font', 'var(--Foo)'],
            ['font-size', '2em'], ['overflow', 'var(--nada, visible)'], ['margin', 'initial'], ['width', 'revert-layer'],
            ['font-family', 'a b, "c,d"'], ['all', 'unset'], ['margin', '1px'], ['all', 'var(--v)'], ['top', '1px'],
        ];
        const fallos = [];
        const comparar = paso => {
            const f = document.createElement('div');
            if (e.hasAttribute('style')) f.setAttribute('style', e.getAttribute('style'));
            const t = f.style;
            if (s.cssText !== t.cssText) fallos.push(paso + ' cssText: ' + s.cssText.slice(0, 200) + ' | ' + t.cssText.slice(0, 200));
            if (s.length !== t.length) fallos.push(paso + ' length: ' + s.length + ' | ' + t.length);
            for (let i = 0; i < s.length; i++) if (s[i] !== t[i]) { fallos.push(paso + ' item ' + i + ': ' + s[i] + ' | ' + t[i]); break; }
            for (const n of nombres) {
                const a = s.getPropertyValue(n) + '/' + s.getPropertyPriority(n), b = t.getPropertyValue(n) + '/' + t.getPropertyPriority(n);
                if (a !== b) fallos.push(paso + ' ' + n + ': [' + a + '] | [' + b + ']');
            }
        };
        globalThis.pasos = pasos.length;
        globalThis.paso = i => {
            const [n, v, p] = pasos[i];
            s.setProperty(n, v, p || '');
            comparar(n + '=' + v);
        };
        globalThis.suelto = i => {
            const [n, v, p] = pasos[i];
            s.cssText = ''; s.setProperty(n, v, p || ''); comparar('solo ' + n + '=' + v);
            s.setProperty('margin-left', '7px'); comparar('tras ' + n + ' margin-left');
            s.removeProperty('margin-left'); comparar('sin margin-left tras ' + n);
        };
        globalThis.fin = () => assert(!fallos.length, fallos.length + ' diferencias: ' + fallos.slice(0, 12).join(' ;; '));
        globalThis.vaciar = () => { s.cssText = ''; comparar('vacio'); };
        "#,
    );
    let pasos: usize = js(&mut w, "String(pasos)").parse().expect("numero");
    for i in 0..pasos {
        check(&mut w, &format!("paso({i})"));
    }
    check(&mut w, "vaciar()");
    for i in 0..pasos {
        check(&mut w, &format!("suelto({i})"));
    }
    check(&mut w, "fin()");
}

/// Nombres y valores ASCII cortos, largos, fuera de ASCII y que no son cadenas: el mismo resultado
/// por cualquiera de los caminos.
#[test]
fn atributos_con_textos_de_toda_clase() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const e = document.createElement('div');
        const largo = 'x'.repeat(200), nombre = 'data-' + 'n'.repeat(100);
        for (const v of ['', 'a', largo, 'ñandú', '€ 😀', 'a\0b', 7, null, undefined, { toString() { return 'obj'; } }]) {
            e.setAttribute('data-v', v);
            const want = String(v);
            eq(e.getAttribute('data-v'), want); eq(e.getAttribute('DATA-V'), want); eq(e.getAttribute({ toString() { return 'data-v'; } }), want);
        }
        e.setAttribute(nombre.toUpperCase(), largo); eq(e.getAttribute(nombre), largo); eq(e.hasAttribute(nombre.toUpperCase()), true);
        // Solo las mayusculas ASCII se pasan a minusculas.
        e.setAttribute('DATA-Ñ', '1'); eq(e.getAttributeNames().includes('data-Ñ'), true); eq(e.getAttribute('data-Ñ'), '1'); eq(e.getAttribute('data-ñ'), null);
        const s = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
        s.setAttribute('viewBox', '0 0 1 1'); eq(s.getAttribute('viewBox'), '0 0 1 1'); eq(s.getAttribute('viewbox'), null);
        let t = null; try { e.setAttribute('data-v', Symbol()); } catch (x) { t = x; } eq(t instanceof TypeError, true);
        t = null; try { e.getAttribute(Symbol.iterator); } catch (x) { t = x; } eq(t instanceof TypeError, true);
        t = null; try { e.setAttribute('a b', '1'); } catch (x) { t = x; } eq(t.name, 'InvalidCharacterError');
        // El valor anterior llega a los observadores.
        const o = new MutationObserver(() => {}); o.observe(e, { attributeOldValue: true });
        e.setAttribute('data-o', '1'); e.setAttribute('data-o', '2'); e.setAttribute('data-o', '2'); e.removeAttribute('data-o');
        eq(o.takeRecords().map(r => String(r.oldValue)).join(), 'null,1,2,2');
        "#,
    );
}

/// Buscar por clase descarta elementos sin mirar sus atributos: tras cambiar clases de todas las
/// maneras, lo que encuentra es lo mismo que mirando cada elemento.
#[test]
fn consultas_por_clase_tras_cambios_al_azar() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        let semilla = 7;
        const azar = n => { semilla = (semilla * 48271) % 2147483647; return semilla % n; };
        const clases = ['a', 'b', 'c', 'A', 'uno', 'x-1', 'ñ'];
        const lista = () => Array.from({ length: azar(4) }, () => clases[azar(clases.length)]).join([' ', '  ', '\t', '\n'][azar(4)]);
        const una = () => clases[azar(clases.length)];
        const host = document.createElement('div');
        document.body.append(host);
        const otro = new DOMParser().parseFromString('<div></div>', 'text/html');
        const todos = () => [host, ...host.getElementsByTagName('*')];
        const alguno = () => { const t = todos(); return t[azar(t.length)]; };
        const nuevo = () => {
            const svg = azar(5) === 0;
            const e = svg ? document.createElementNS('http://www.w3.org/2000/svg', 'g') : document.createElement(['div', 'p', 'span'][azar(3)]);
            e.setAttribute('class', lista());
            return e;
        };
        const cambios = [
            e => { if (e instanceof HTMLElement) e.className = lista(); else e.className.baseVal = lista(); },
            e => e.classList.add(una()),
            e => e.classList.remove(una()),
            e => e.classList.toggle(una()),
            e => e.classList.replace(una(), una()),
            e => { e.classList.value = lista(); },
            e => e.setAttribute('class', lista()),
            e => e.setAttribute('CLASS', lista()),
            e => e.removeAttribute('class'),
            e => e.toggleAttribute('class'),
            e => e.setAttributeNS(null, 'class', lista()),
            e => e.setAttributeNS('urn:x', 'p:class', lista()),
            e => { const a = e.getAttributeNode('class'); if (a) a.value = lista(); },
            e => { const a = e.attributes.getNamedItem('class'); if (a) a.nodeValue = lista(); },
            e => { const a = e.attributes.getNamedItem('class'); if (a) a.textContent = lista(); },
            e => { const a = document.createAttribute('class'); a.value = lista(); e.setAttributeNode(a); },
            e => { const a = document.createAttribute('class'); a.value = lista(); e.attributes.setNamedItem(a); },
            e => { if (e.hasAttribute('class')) e.attributes.removeNamedItem('class'); },
            e => e.append(nuevo()),
            e => { if (e !== host) e.remove(); },
            e => { const p = alguno(); if (!e.contains(p) && e !== host) p.append(e); },
            e => { if (todos().length < 60) e.append(e.cloneNode(false)); },
            e => { e.innerHTML = `<i class="${lista()}"><b class="${lista()}"></b></i>texto`; },
            e => e.insertAdjacentHTML('beforeend', `<u class="${lista()}">t</u>`),
            e => { if (e !== host && e instanceof HTMLElement) e.outerHTML = `<s class="${lista()}"></s>`; },
            e => {
                const x = otro.createElement('em');
                x.className = lista();
                otro.body.append(x);
                otro.querySelectorAll('.a');
                x.className = lista();
                e.append(azar(2) ? document.adoptNode(x) : document.importNode(x, true));
                otro.body.textContent = '';
            },
            e => {
                const t = document.createElement('template');
                t.innerHTML = `<div class="${lista()}"></div>`;
                t.content.querySelectorAll('.a');
                e.append(azar(2) ? t.content.cloneNode(true) : document.importNode(t.content, true));
            },
            e => { if (e !== host) { const x = otro.adoptNode(e); otro.body.append(x); otro.querySelector('.a'); x.setAttribute('class', lista()); host.append(document.adoptNode(x)); } },
        ];
        const tiene = (e, c) => e.classList.contains(c);
        globalThis.comprueba = () => {
            const dentro = [...host.getElementsByTagName('*')];
            for (const c of clases) {
                const esperado = dentro.filter(e => tiene(e, c));
                const hallado = [...host.querySelectorAll('.' + c)];
                if (hallado.length !== esperado.length || hallado.some((e, i) => e !== esperado[i])) return '.' + c + ': ' + host.innerHTML;
                if (host.querySelector('.' + c) !== (esperado[0] ?? null)) return 'primero .' + c;
            }
            const [c, d] = [una(), una()];
            const casos = {
                [`div.${c}`]: e => e.localName === 'div' && tiene(e, c),
                [`.${c}.${d}`]: e => tiene(e, c) && tiene(e, d),
                [`.${c} .${d}`]: e => e.matches(`.${c} .${d}`),
                [`.${c} > i.${d}`]: e => e.matches(`.${c} > i.${d}`),
                [`.${c}:not(.${d})`]: e => tiene(e, c) && !tiene(e, d),
                [`.${c}, .${d}`]: e => tiene(e, c) || tiene(e, d),
            };
            for (const [s, f] of Object.entries(casos)) {
                const esperado = dentro.filter(f);
                const hallado = [...host.querySelectorAll(s)];
                if (hallado.length !== esperado.length || hallado.some((e, i) => e !== esperado[i])) return s + ': ' + host.innerHTML;
                if (host.querySelector(s) !== (esperado[0] ?? null)) return 'primero ' + s;
            }
            return '';
        };
        globalThis.cambia = n => {
            for (let i = 0; i < n; i++) {
                if (todos().length < 8) host.append(nuevo());
                cambios[azar(cambios.length)](alguno());
                const mal = comprueba();
                if (mal) return i + ': ' + mal;
                if (todos().length > 60) host.lastChild.remove();
            }
            return '';
        };
        "#,
    );
    // En tareas cortas: cada una tiene su presupuesto, tambien recogiendo en cada punto seguro.
    // Con `RSM_JS_ESTRES` se recoge en cada uno, que es cientos de veces mas lento: menos tareas.
    let stress = std::env::var_os("RSM_JS_ESTRES").is_some();
    if stress {
        w.runtime().set_gc_stress(true);
    }
    for tanda in 0..if stress { 30 } else { 300 } {
        assert_eq!(js(&mut w, "cambia(8)"), "", "tanda {tanda}");
    }
}

/// En modo quirks las clases de un selector no distinguen mayusculas ASCII.
#[test]
fn consultas_por_clase_en_modo_quirks() {
    let (mut w, _) = window_with(
        "<html><body><div class='Foo bAr'><p class=FOO></p></div><span class=otra></span></body></html>",
        WindowOptions { url: "https://example.test/".into(), ..Default::default() },
    );
    check(
        &mut w,
        r#"
        eq(document.compatMode, 'BackCompat');
        eq(document.querySelectorAll('.foo').length, 2); eq(document.querySelectorAll('.FoO').length, 2);
        eq(document.querySelector('.BAR.foo').tagName, 'DIV'); eq(document.querySelector('.foo .foo').tagName, 'P');
        eq(document.querySelector('div.FOO > p.foo').tagName, 'P'); eq(document.querySelector('.OTRA').tagName, 'SPAN');
        eq(document.querySelector('.nada'), null);
        const s = document.querySelector('span'); s.className = 'Nueva';
        eq(document.querySelector('.NUEVA'), s); eq(document.querySelector('.otra'), null);
        "#,
    );
}

/// Un cambio que no llega a escribirse no toca el bloque guardado ni el atributo.
#[test]
fn estilo_en_linea_sin_cambios() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const e = document.createElement('div');
        document.body.append(e);
        e.style.cssText = 'color: red; left: 1px';
        const escritos = [];
        const o = new MutationObserver(() => {});
        o.observe(e, { attributes: true });
        e.style.left = 'nope'; e.style.setProperty('left', '2px', 'bogus'); eq(e.style.removeProperty('top'), '');
        e.style.nada = '1px'; eq(o.takeRecords().length, 0);
        eq(e.getAttribute('style'), 'color: red; left: 1px;'); eq(e.style.left, '1px'); eq(e.style.color, 'red');
        e.style.top = '3px'; eq(e.getAttribute('style'), 'color: red; left: 1px; top: 3px;'); eq(o.takeRecords().length, 1);
        eq(e.style.removeProperty('left'), '1px'); eq(e.getAttribute('style'), 'color: red; top: 3px;');
        // Escrito a mano: el bloque guardado sigue siendo el de ese texto.
        e.setAttribute('style', 'LEFT:4PX ;'); eq(e.style.left, '4px');
        e.style.left = 'zz'; eq(e.getAttribute('style'), 'LEFT:4PX ;'); eq(e.style.left, '4px'); eq(e.style.length, 1);
        e.style.color = 'blue'; eq(e.getAttribute('style'), 'left: 4px; color: blue;');
        e.style.all = 'unset'; eq(e.getAttribute('style'), 'all: unset;');
        e.style.color = 'red'; assert(e.style.cssText.includes('color: red;'), e.style.cssText);
        const t = e.style.cssText; e.setAttribute('style', t); eq(e.style.cssText, t);
        e.style.cssText = 'margin-top: 1px; margin-right: 1px; margin-bottom: 1px; margin-left: 1px; --x:;';
        eq(e.style.cssText, 'margin: 1px; --x: ;');
        "#,
    );
}

/// `id`, `class` y los selectores miran los atributos sin espacio de nombres: los de otro que se
/// llamen igual, aun sin prefijo, son otros. `getAttribute` sigue yendo por el nombre cualificado.
#[test]
fn atributos_con_espacio_de_nombres_y_sin_prefijo() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const pon = f => { const e = document.createElement('div'); f(e); document.body.append(e); return e; };
        const nada = e => {
            eq(document.querySelector('.q'), null); eq(document.querySelectorAll('.q').length, 0);
            eq(document.getElementsByClassName('q').length, 0); eq(e.matches('.q'), false); eq(e.classList.length, 0);
            eq(e.matches('[class]'), false); eq(e.matches('[class=q]'), false);
            eq(e.id, ''); eq(document.getElementById('q'), null); eq(document.querySelector('#q'), null);
            eq(e.matches('#q'), false); eq(e.matches('[id]'), false);
        };
        const todo = e => {
            eq(document.querySelector('.q'), e); eq(document.querySelectorAll('.q').length, 1);
            eq(document.getElementsByClassName('q')[0], e); eq(e.matches('.q.q'), true); eq(e.classList.contains('q'), true);
            eq(e.matches('[class=q]'), true); eq(e.className, 'q');
            eq(e.id, 'q'); eq(document.getElementById('q'), e); eq(document.querySelector('#q'), e); eq(e.matches('[id=q]'), true);
        };
        let e = pon(e => { e.setAttributeNS('urn:x', 'class', 'q'); e.setAttributeNS('urn:x', 'id', 'q'); });
        nada(e); eq(e.className, ''); eq(e.getAttribute('class'), 'q'); e.remove();
        e = pon(e => {
            e.setAttributeNS('urn:x', 'class', 'otra'); e.setAttributeNS(null, 'class', 'q');
            e.setAttributeNS('urn:x', 'id', 'otro'); e.setAttributeNS(null, 'id', 'q');
        });
        todo(e); eq(e.getAttribute('class'), 'otra'); e.remove();
        // `setAttribute` cambia el primero con ese nombre cualificado, que aqui es el ajeno.
        e = pon(e => { e.setAttributeNS('urn:x', 'class', 'a'); e.setAttribute('class', 'q'); });
        nada(e); eq(e.getAttribute('class'), 'q'); e.remove();
        e = pon(e => { e.setAttributeNS('urn:x', 'class', 'a'); e.className = 'q'; e.setAttributeNS('urn:x', 'id', 'b'); e.id = 'q'; });
        todo(e); eq(e.getAttribute('class'), 'a'); eq(e.getAttribute('id'), 'b'); e.remove();
        e = pon(e => { e.setAttributeNS('urn:x', 'class', 'a'); e.classList.add('q'); e.id = 'q'; });
        todo(e); e.remove();

        const a = document.createElement('a');
        a.setAttributeNS('http://www.w3.org/1999/xlink', 'href', 'x');
        eq(a.matches('[href]'), false); eq(a.matches(':link'), false); eq(a.matches(':any-link'), false);
        const g = document.createElementNS('http://www.w3.org/2000/svg', 'a');
        g.setAttributeNS('http://www.w3.org/1999/xlink', 'xlink:href', 'x'); eq(g.matches(':link'), true); eq(g.matches('[href]'), false);

        const d = pon(d => {
            for (const [n, v] of [['name', 'n'], ['title', 't'], ['style', 'left: 3px'], ['dir', 'rtl'], ['lang', 'fr'], ['hidden', '']]) d.setAttributeNS('urn:x', n, v);
        });
        eq(d.matches('[name]'), false); eq(d.matches('[title]'), false); eq(d.title, ''); eq(document.getElementsByName('n').length, 0);
        eq(d.style.length, 0);
        eq(d.matches(':dir(rtl)'), false); eq(d.matches(':lang(fr)'), false); eq(d.getAttribute('title'), 't');
        "#,
    );
}
