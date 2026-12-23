//! Reflejo de ARIA en `Element` y `ElementInternals`. Lo esperado es lo que da Chrome.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn las_cadenas_son_los_atributos_aria() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
const d = document.createElement('div');
eq(d.role, null); eq(d.ariaLabel, null); eq(d.ariaBrailleRoleDescription, null);
d.setAttribute('ARIA-LABEL', 'z'); eq(d.ariaLabel, 'z');
d.ariaColIndexText = 5; eq(d.getAttribute('aria-colindextext'), '5');
d.role = 'button'; eq(d.getAttribute('role'), 'button');
d.ariaLabel = null; eq(d.hasAttribute('aria-label'), false);
d.ariaColIndexText = undefined; eq(d.hasAttribute('aria-colindextext'), false);
d.ariaBrailleRoleDescription = 'b'; eq(d.getAttribute('aria-brailleroledescription'), 'b');
const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg'); svg.ariaPressed = 'true'; eq(svg.getAttribute('aria-pressed'), 'true');
eq(Object.getOwnPropertyNames(Element.prototype).filter(n => /^aria|^role$/.test(n)).length, 52);
const own = Object.getOwnPropertyDescriptor(Element.prototype, 'ariaLabel');
eq(own.enumerable, true); eq(own.configurable, true); eq(own.get.name, 'get ariaLabel'); eq(own.set.length, 1);
throws(() => own.get.call({}), 'TypeError');
throws(() => own.get.call(document.createTextNode('')), 'TypeError');
"#,
    );
}

#[test]
fn las_referencias_salen_de_los_id_o_de_lo_puesto_por_el_script() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
const ids = a => a === null ? 'null' : Array.isArray(a) ? a.map(e => e.id || e.localName).join() : a.id || a.localName;
const make = (tag, id, parent) => { const e = document.createElement(tag); e.id = id || ''; if (parent) parent.append(e); return e; };
const box = make('div', 'box', document.body), a = make('i', 'a', box), b = make('b', 'b', box), c = make('u', 'c', box);
eq(a.ariaLabelledByElements, null); eq(a.ariaActiveDescendantElement, null);
a.setAttribute('aria-labelledby', ' b\tc  b nada'); eq(ids(a.ariaLabelledByElements), 'b,c,b');
const list = a.ariaLabelledByElements; eq(a.ariaLabelledByElements, list); eq(Object.isFrozen(list), true);
b.id = 'otro'; eq(ids(a.ariaLabelledByElements), 'c'); b.id = 'b'; eq(ids(a.ariaLabelledByElements), 'b,c,b');
a.setAttribute('aria-labelledby', ''); eq(ids(a.ariaLabelledByElements), ''); eq(a.ariaActiveDescendantElement, null);
a.setAttribute('aria-activedescendant', 'c'); eq(a.ariaActiveDescendantElement, c);

// Puestos por el script: el atributo queda vacio y cada uno cuenta una vez.
const sin = make('s', '', box);
a.ariaLabelledByElements = [sin, b, sin]; eq(a.getAttribute('aria-labelledby'), ''); eq(ids(a.ariaLabelledByElements), 's,b');
const kept = a.ariaLabelledByElements;
sin.remove(); eq(ids(a.ariaLabelledByElements), 'b'); eq(ids(kept), 's,b'); box.append(sin); eq(ids(a.ariaLabelledByElements), 's,b');
// Escribir el atributo, aunque sea lo mismo, manda.
a.setAttribute('aria-labelledby', ''); eq(ids(a.ariaLabelledByElements), '');
a.ariaLabelledByElements = [b]; a.getAttributeNode('aria-labelledby').value = ''; eq(ids(a.ariaLabelledByElements), '');
a.ariaLabelledByElements = [b]; a.removeAttribute('aria-labelledby'); eq(a.ariaLabelledByElements, null);
a.ariaLabelledByElements = [b]; const n = document.createAttribute('aria-labelledby'); n.value = 'c'; a.setAttributeNode(n); eq(ids(a.ariaLabelledByElements), 'c');
a.ariaLabelledByElements = [b]; eq(a.cloneNode().getAttribute('aria-labelledby'), ''); eq(ids(a.cloneNode().ariaLabelledByElements), '');
a.ariaActiveDescendantElement = b; eq(a.getAttribute('aria-activedescendant'), ''); eq(a.ariaActiveDescendantElement, b);
a.ariaActiveDescendantElement = undefined; eq(a.hasAttribute('aria-activedescendant'), false); eq(a.ariaActiveDescendantElement, null);

// Fuera de un documento se mira el arbol del elemento, sin su raiz.
const p = make('div', 'p'), x = make('i', 'x', p), y = make('b', 'y', p);
x.setAttribute('aria-labelledby', 'y p'); eq(ids(x.ariaLabelledByElements), 'y');
x.ariaLabelledByElements = [p, y, a]; eq(ids(x.ariaLabelledByElements), 'p,y');

// Una sombra ve lo de fuera; lo de dentro no se ve desde fuera.
const host = make('div', 'host', document.body), shadow = host.attachShadow({ mode: 'open' });
const inner = make('em', 'inner', shadow);
inner.ariaLabelledByElements = [b]; eq(ids(inner.ariaLabelledByElements), 'b');
a.ariaLabelledByElements = [inner]; eq(ids(a.ariaLabelledByElements), '');
a.ariaActiveDescendantElement = inner; eq(a.ariaActiveDescendantElement, null);
inner.setAttribute('aria-labelledby', 'b'); eq(ids(inner.ariaLabelledByElements), '');

// Lo de otro documento se admite y no se ve.
const other = document.implementation.createHTMLDocument('').createElement('p');
a.ariaLabelledByElements = [other]; eq(ids(a.ariaLabelledByElements), '');
const frame = make('iframe', '', document.body);
const far = frame.contentDocument.createElement('u'); frame.contentDocument.body.append(far);
a.ariaLabelledByElements = [far]; eq(ids(a.ariaLabelledByElements), '');

a.ariaLabelledByElements = new Set([c]); eq(ids(a.ariaLabelledByElements), 'c');
for (const v of [3, 'ab', {}]) throws(() => { a.ariaLabelledByElements = v; }, 'TypeError');
for (const v of [[b, 3], [document.createTextNode('')]]) throws(() => { a.ariaLabelledByElements = v; }, 'TypeError');
throws(() => { a.ariaActiveDescendantElement = 'b'; }, 'TypeError');
eq(ids(a.ariaLabelledByElements), 'c');
try { a.ariaActiveDescendantElement = 3; } catch (e) { eq(e.message, "Failed to set the 'ariaActiveDescendantElement' property on 'Element': Failed to convert value to 'Element'."); }
"#,
    );
}

#[test]
fn element_internals_guarda_sus_propios_valores() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
class X extends HTMLElement { constructor() { super(); this.i = this.attachInternals(); } }
customElements.define('x-a', X);
const x = document.createElement('x-a'), i = x.i; document.body.append(x);
eq(i.role, null); eq(i.ariaLabel, null); eq(i.ariaLabelledByElements, null); eq(i.ariaActiveDescendantElement, null);
i.role = 'tab'; i.ariaLabel = 5; eq(i.role, 'tab'); eq(i.ariaLabel, '5'); eq(x.getAttributeNames().length, 0);
i.ariaLabel = undefined; eq(i.ariaLabel, null);
x.setAttribute('aria-label', 'z'); eq(i.ariaLabel, null); eq(x.ariaLabel, 'z');
const e = document.createElement('em');
i.ariaLabelledByElements = [e, e]; const v = i.ariaLabelledByElements;
eq(v.length, 2); eq(v[0], e); eq(Object.isFrozen(v), true); eq(i.ariaLabelledByElements, v);
i.ariaActiveDescendantElement = e; eq(i.ariaActiveDescendantElement, e);
i.ariaActiveDescendantElement = null; eq(i.ariaActiveDescendantElement, null);
i.ariaLabelledByElements = null; eq(i.ariaLabelledByElements, null);
throws(() => { i.ariaLabelledByElements = [3]; }, 'TypeError');
throws(() => { i.ariaActiveDescendantElement = 3; }, 'TypeError');
throws(() => Object.getOwnPropertyDescriptor(ElementInternals.prototype, 'ariaLabel').get.call(x), 'TypeError');
"#,
    );
}
