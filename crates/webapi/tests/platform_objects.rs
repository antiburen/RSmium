//! Escribir en una coleccion no cambia lo que se lee, ni en las que leen por interceptor
//! (`NodeList`, `HTMLCollection`...) ni en las que llevan sus indices puestos (`CSSRuleList`,
//! `TouchList`). Lo que se observa, como en Chrome 159.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// `locked(o, k)`: la escritura se ignora, en modo estricto lanza, `defineProperty` lanza y `delete`
/// no quita nada de lo que hay; fuera de rango no se puede crear.
const LOCKED: &str = r#"
    const strict = new Function('o', 'k', '"use strict"; o[k] = "zz"');
    const locked = (o, k, what) => {
        const before = o[k], had = k in o;
        o[k] = 'zz';
        eq(o[k], before, what + ' set');
        throws(() => strict(o, k), 'TypeError', what + ' strict');
        throws(() => Object.defineProperty(o, k, { value: 'yy' }), 'TypeError', what + ' define');
        eq(delete o[k], !had, what + ' delete');
        eq(o[k], before, what + ' despues');
    };
    const sealed = (o, what) => {
        eq(Reflect.preventExtensions(o), false, what);
        throws(() => Object.freeze(o), 'TypeError', what + ' freeze');
        o.expando = 1; eq(o.expando, 1, what + ' expando');
    };
"#;

#[test]
fn indexed_collections_are_read_only() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body><form id=f name=f><input name=uno><input type=radio name=r><input type=radio name=r></form><select id=s><option>a</option></select><div id=d class='a b'></div></body>",
        Default::default(),
    );
    check(
        &mut w,
        &[
            LOCKED,
            r#"
        const f = document.getElementById('f'), d = document.getElementById('d');
        const sheet = new CSSStyleSheet(); sheet.replaceSync('a{}p{}');
        const touches = new TouchEvent('x', { touches: [new Touch({ identifier: 1, target: d })] }).touches;
        const lists = {
            childNodes: document.body.childNodes, all: document.querySelectorAll('input'), tags: document.getElementsByTagName('input'),
            children: f.children, forms: document.forms, elements: f.elements, radios: f.elements.r, form: f, attributes: d.attributes,
            classList: d.classList, style: d.style, rules: sheet.cssRules, touches,
        };
        for (const [what, list] of Object.entries(lists)) {
            assert(list[0] !== undefined || what === 'style', what);
            locked(list, 50, what + ' fuera');
            if (what !== 'style') {
                locked(list, 0, what);
                const x = Object.getOwnPropertyDescriptor(list, 0);
                eq([x.writable, x.enumerable, x.configurable].join(), 'false,true,true', what);
            }
            sealed(list, what);
        }
        "#,
        ]
        .concat(),
    );
}

#[test]
fn the_host_still_updates_its_own_lists() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const sheet = new CSSStyleSheet(); sheet.replaceSync('a{}p{}');
        const rules = sheet.cssRules, first = rules[0], second = rules[1];
        sheet.insertRule('b{}', 0);
        eq([rules.length, rules[1], rules[2]].join(), [3, first, second].join());
        eq(rules[0].selectorText, 'b');
        sheet.deleteRule(0); sheet.deleteRule(0);
        eq(rules.length, 1); eq(rules[0], second); eq(rules[1], undefined); eq(1 in rules, false);
        "#,
    );
}

#[test]
fn named_properties_without_a_setter_cannot_be_written() {
    let (mut w, _) = window_with("<!DOCTYPE html><body><form id=f name=f><input id=uno name=uno></form></body>", Default::default());
    check(
        &mut w,
        &[
            LOCKED,
            r#"
        const f = document.getElementById('f'), tags = document.getElementsByTagName('input');
        for (const [o, k] of [[tags, 'uno'], [document.forms, 'f'], [f.attributes, 'id']]) {
            locked(o, k, k);
            const x = Object.getOwnPropertyDescriptor(o, k);
            eq([x.writable, x.enumerable, x.configurable].join(), 'false,false,true', k);
            assert(!Object.keys(o).includes(k), k);
        }
        // `form.campo` tampoco se escribe, pero `delete` dice que si, como en Chrome.
        const uno = f.uno; f.uno = 1; eq(f.uno, uno); throws(() => strict(f, 'uno'), 'TypeError');
        eq(delete f.uno, true); eq(f.uno, uno);
        // Un nombre que tambien esta en el prototipo sigue yendo a su setter.
        f.innerHTML = '<input name=title>';
        f.title = 'puesto'; eq(f.getAttribute('title'), 'puesto');
        // Los nombres que no da la interfaz son propiedades corrientes, y lo escrito antes se queda.
        tags.dos = 2; eq(tags.dos, 2);
        document.body.insertAdjacentHTML('beforeend', '<input id=dos>'); eq(tags.dos, 2);
        "#,
        ]
        .concat(),
    );
}

#[test]
fn indices_of_named_objects_are_names_and_setters_take_definitions() {
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><body><div id=d></div><select id=s><option>a</option></select></body>", opts);
    check(
        &mut w,
        r#"
        const d = document.getElementById('d'), s = document.getElementById('s');
        d.dataset[0] = 'cero'; eq(d.getAttribute('data-0'), 'cero'); eq(d.dataset[0], 'cero');
        Object.defineProperty(d.dataset, 'uno', { value: 'u' }); eq(d.getAttribute('data-uno'), 'u');
        localStorage.clear();
        localStorage[5] = 'cinco'; eq(localStorage.getItem('5'), 'cinco'); eq(localStorage.length, 1);
        Object.defineProperty(localStorage, 'clave', { value: 'v' }); eq(localStorage.getItem('clave'), 'v');
        delete localStorage[5]; eq(localStorage.getItem('5'), null);
        // Con escritor de indices, definir pasa por el, y borrar uno que hay no se puede.
        for (const list of [s, s.options]) {
            throws(() => Object.defineProperty(list, 0, { value: 'x' }), 'TypeError');
            eq(delete list[0], false);
            eq(list[0].value, 'a');
        }
        s[1] = new Option('b'); eq(s.length, 2);
        Object.defineProperty(s.options, 1, { value: new Option('c') }); eq(s[1].value, 'c');
        "#,
    );
}
