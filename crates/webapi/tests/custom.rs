//! Elementos personalizados: definicion, mejora, reacciones y casos hostiles.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::WindowOptions;

fn opts() -> WindowOptions {
    WindowOptions { url: "https://example.test/".into(), ..Default::default() }
}

#[test]
fn definir_y_crear() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        const log = [];
        class XFoo extends HTMLElement {
          static observedAttributes = ['a'];
          constructor() { super(); log.push('ctor'); }
          connectedCallback() { log.push('con'); }
          disconnectedCallback() { log.push('dis'); }
          attributeChangedCallback(n, o, v, ns) { log.push('attr:' + n + ':' + o + ':' + v); }
        }
        eq(customElements.get('x-foo'), undefined);
        customElements.define('x-foo', XFoo);
        eq(customElements.get('x-foo'), XFoo);
        eq(customElements.getName(XFoo), 'x-foo');
        const e = document.createElement('x-foo');
        assert(e instanceof XFoo && e instanceof HTMLElement);
        eq(e.localName, 'x-foo');
        eq(log.join(), 'ctor');
        e.setAttribute('a', '1'); e.setAttribute('b', '2');
        eq(log.join(), 'ctor,attr:a:null:1');
        document.body.appendChild(e);
        eq(log.join(), 'ctor,attr:a:null:1,con');
        e.remove();
        eq(log.join(), 'ctor,attr:a:null:1,con,dis');
        const n = new XFoo();
        eq(n.localName, 'x-foo'); assert(n.matches(':defined'));
        throws(() => new HTMLElement(), 'TypeError');
        throws(() => customElements.define('x-foo', class extends HTMLElement {}), 'NotSupportedError');
        throws(() => customElements.define('x-bar', XFoo), 'NotSupportedError');
        throws(() => customElements.define('nodash', class extends HTMLElement {}), 'SyntaxError');
        throws(() => customElements.define('font-face', class extends HTMLElement {}), 'SyntaxError');
        throws(() => customElements.define('x-q', () => {}), 'TypeError');
        throws(() => customElements.define('x-r', class extends HTMLElement {}, { extends: 'x-foo' }), 'NotSupportedError');
        throws(() => customElements.define('x-s', class extends HTMLElement {}, { extends: 'bogus' }), 'NotSupportedError');
        "#,
    );
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}

#[test]
fn mejora_de_elementos_existentes_y_orden() {
    let (mut w, _) = window_with(
        r#"<!DOCTYPE html><body><x-up id=a a=1><x-up id=b></x-up></x-up><p><x-up id=c></x-up></p>
        <script>
          window.log = [];
          window.undefBefore = document.querySelectorAll(':not(:defined)').length;
        </script></body>"#,
        opts(),
    );
    check(
        &mut w,
        r#"
        eq(undefBefore, 3);
        assert(document.getElementById('a').matches(':not(:defined)'));
        class XUp extends HTMLElement {
          static get observedAttributes() { return ['a']; }
          constructor() { super(); log.push('ctor:' + this.id); }
          connectedCallback() { log.push('con:' + this.id); }
          attributeChangedCallback(n, o, v) { log.push('attr:' + this.id + ':' + v); }
        }
        const p = customElements.whenDefined('x-up');
        customElements.define('x-up', XUp);
        eq(log.join(), 'ctor:a,attr:a:1,con:a,ctor:b,con:b,ctor:c,con:c');
        eq(document.querySelectorAll(':not(:defined)').length, 0);
        assert(document.getElementById('b') instanceof XUp);
        window.pr = p;
        "#,
    );
    assert_eq!(js(&mut w, "let r; pr.then(c => window.res = c === customElements.get('x-up')); 1"), "1");
    assert_eq!(js(&mut w, "String(window.res)"), "true");
}

#[test]
fn elementos_del_parser_tras_definir() {
    let (mut w, s) = window_with(
        r#"<!DOCTYPE html><body><script>
          window.log = [];
          customElements.define('x-late', class extends HTMLElement {
            constructor() { super(); log.push('ctor:' + this.getAttribute('n')); }
            connectedCallback() { log.push('con:' + this.getAttribute('n') + ':' + this.isConnected); }
          });
        </script><x-late n=1></x-late><div><x-late n=2></x-late></div>
        <script>window.seen = log.join();</script></body>"#,
        opts(),
    );
    assert_eq!(js(&mut w, "seen"), "ctor:1,con:1:true,ctor:2,con:2:true");
    assert!(errors(&s).is_empty(), "{:?}", errors(&s));
}

#[test]
fn incorporados_personalizados() {
    let (mut w, _) = window_with(r#"<!DOCTYPE html><body><button is="x-btn" id=b>hola</button></body>"#, opts());
    check(
        &mut w,
        r#"
        class XBtn extends HTMLButtonElement { constructor() { super(); this.dataset.up = '1'; } }
        customElements.define('x-btn', XBtn, { extends: 'button' });
        const b = document.getElementById('b');
        assert(b instanceof XBtn, 'mejorado'); eq(b.dataset.up, '1');
        const c = document.createElement('button', { is: 'x-btn' });
        assert(c instanceof XBtn); eq(c.localName, 'button');
        throws(() => new XBtn().attachInternals(), 'NotSupportedError');
        const d = new XBtn(); eq(d.localName, 'button');
        class Bad extends HTMLDivElement {}
        customElements.define('x-bad', Bad);
        throws(() => new Bad(), 'TypeError');
        "#,
    );
}

#[test]
fn reacciones_en_cola_y_respaldo() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const log = [];
        customElements.define('x-a', class extends HTMLElement {
          connectedCallback() { log.push('a-con'); this.appendChild(document.createElement('x-b')); log.push('a-after'); }
        });
        customElements.define('x-b', class extends HTMLElement {
          connectedCallback() { log.push('b-con'); }
        });
        document.body.appendChild(document.createElement('x-a'));
        eq(log.join(), 'a-con,b-con,a-after');
        const t = document.createElement('div');
        t.innerHTML = '<x-a></x-a>';
        eq(t.firstChild.constructor, HTMLElement, 'fragmento sin mejora');
        document.body.appendChild(t);
        assert(t.firstChild.matches(':defined'), 'mejorado al conectar');
        const c = t.cloneNode(true);
        assert(c.firstChild.matches(':defined'), 'clon mejorado');
        "#,
    );
}

#[test]
fn constructores_hostiles() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        // Constructor que devuelve otro objeto: la mejora falla y el elemento queda sin definir.
        document.body.innerHTML = '<x-liar></x-liar><x-thrower></x-thrower><x-twice></x-twice>';
        customElements.define('x-liar', class extends HTMLElement { constructor() { super(); return {}; } });
        customElements.define('x-thrower', class extends HTMLElement { constructor() { super(); throw new Error('boom'); } });
        customElements.define('x-twice', class extends HTMLElement { constructor() { super(); super.constructor; } });
        assert(document.querySelector('x-liar').matches(':not(:defined)'));
        assert(document.querySelector('x-thrower').matches(':not(:defined)'));
        // createElement con constructor que falla: HTMLUnknownElement en estado fallido.
        const f = document.createElement('x-thrower');
        assert(f instanceof HTMLUnknownElement);
        // define durante define (desde un getter) se rechaza.
        let inner;
        class R extends HTMLElement {}
        Object.defineProperty(R.prototype, 'connectedCallback', { get() { try { customElements.define('x-in', class extends HTMLElement {}); } catch (e) { inner = e.name; } return undefined; } });
        customElements.define('x-outer', R);
        eq(inner, 'NotSupportedError');
        // Mutar el arbol durante la mejora.
        document.body.innerHTML = '<x-mut></x-mut><x-mut></x-mut><x-mut></x-mut>';
        let n = 0;
        customElements.define('x-mut', class extends HTMLElement { constructor() { super(); n++; document.body.appendChild(document.createElement('p')); } connectedCallback() { if (this.nextSibling) this.nextSibling.remove(); } });
        assert(n >= 1);
        // Recursion sin fin en connectedCallback: se corta sin colgar.
        customElements.define('x-rec', class extends HTMLElement { connectedCallback() { const c = document.createElement('x-rec'); this.appendChild(c); } });
        try { document.body.appendChild(document.createElement('x-rec')); } catch (e) {}
        "#,
    );
    let _ = errors(&s);
    assert_eq!(js(&mut w, "1+1"), "2");
}

#[test]
fn internos_basicos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        let i;
        customElements.define('x-int', class extends HTMLElement { constructor() { super(); i = this.attachInternals(); } });
        const e = document.createElement('x-int');
        assert(i instanceof ElementInternals);
        throws(() => e.attachInternals(), 'NotSupportedError');
        eq(i.shadowRoot, null);
        i.states.add('--on'); assert(i.states.has('--on'));
        throws(() => document.createElement('div').attachInternals(), 'NotSupportedError');
        customElements.define('x-noint', class extends HTMLElement { static disabledFeatures = ['internals']; });
        throws(() => document.createElement('x-noint').attachInternals(), 'NotSupportedError');
        "#,
    );
}

#[test]
fn gc_de_componentes() {
    let (mut w, _) = window();
    js(
        &mut w,
        "customElements.define('x-gc', class extends HTMLElement { connectedCallback() { this.big = new Array(1000).fill(1); } disconnectedCallback() {} })",
    );
    w.collect_garbage();
    let base = w.node_count();
    for _ in 0..20 {
        js(
            &mut w,
            "for (let i = 0; i < 200; i++) { const e = document.createElement('x-gc'); e.innerHTML = '<span>a</span><b>b</b>'; document.body.appendChild(e); e.remove(); }",
        );
        w.collect_garbage();
    }
    let after = w.node_count();
    assert!(after < base + 100, "nodos retenidos: {base} -> {after}");
}

#[test]
fn propiedades_asignadas_antes_de_la_mejora() {
    // Patron de Lit y Stencil: una propiedad puesta antes de definir el elemento queda como
    // propia y se recupera al conectarse; el orden de las reacciones es el del estandar.
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<x-cal month-date="2026-12"></x-cal>';
        const el = document.querySelector('x-cal');
        el.fecha = 'previa';
        const log = [];
        customElements.define('x-cal', class extends HTMLElement {
            static get observedAttributes() { return ['month-date']; }
            constructor() { super(); log.push('ctor:' + this.hasOwnProperty('fecha')); }
            get fecha() { return this._f; }
            set fecha(v) { log.push('set:' + v); this._f = v; }
            attributeChangedCallback(n, o, v) { log.push('attr:' + n + '=' + v + ':' + o); }
            connectedCallback() {
                if (this.hasOwnProperty('fecha')) { const v = this.fecha; delete this.fecha; this.fecha = v; }
                log.push('conn:' + this.fecha);
            }
        });
        eq(log.join(','), 'ctor:true,attr:month-date=2026-12:null,set:previa,conn:previa');
        eq(el instanceof customElements.get('x-cal'), true);
        "#,
    );
}

/// El clon de algo del contenido de un `<template>` es del documento inerte de la plantilla: sus
/// elementos personalizados no se construyen hasta entrar en el documento. `importNode` al
/// documento si los mejora al momento. Es el orden de Chrome; antes se construian ya al clonar
/// (Polymer recibia `attributeChangedCallback` con los enlaces `[[...]]` sin resolver).
#[test]
fn clones_of_template_contents_are_not_upgraded_until_connected() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        window.log = [];
        customElements.define('x-plantilla', class extends HTMLElement {
          static get observedAttributes() { return ['data']; }
          constructor() { super(); log.push('ctor'); }
          attributeChangedCallback(n, o, v) { log.push('attr ' + v); }
          connectedCallback() { log.push('conn'); }
        });
        const t = document.createElement('template');
        t.innerHTML = '<x-plantilla data="[[data]]"></x-plantilla>';
        log.push('innerHTML');
        const c = t.content.cloneNode(true);
        log.push('clon');
        const i = document.importNode(t.content, true);
        log.push('import');
        document.body.appendChild(i);
        log.push('append');
        document.body.appendChild(c);
        eq(log.join(' | '), 'innerHTML | clon | ctor | attr [[data]] | import | conn | append | ctor | attr [[data]] | conn');
        "#,
    );
}

/// Muchas definiciones seguidas sin cambios en el documento (YouTube define cientos al arrancar)
/// buscan los candidatos a mejora una sola vez, no recorriendo el documento en cada una. La mejora
/// sigue el orden de arbol, sombras incluidas, y no toca lo desconectado.
#[test]
fn muchas_definiciones_buscan_candidatos_una_vez() {
    let (mut w, s) = window();
    check(
        &mut w,
        r#"
        for (let i = 0; i < 300; i++) document.body.appendChild(document.createElement('div'));
        const host = document.createElement('div');
        document.body.prepend(host);
        host.attachShadow({mode: 'open'}).innerHTML = '<x-b id=s1></x-b>';
        host.innerHTML = '<x-b id=l1></x-b>';
        document.body.insertAdjacentHTML('beforeend', '<x-b id=l2></x-b><p><x-b id=l3></x-b></p>');
        document.createElement('x-b');
        "#,
    );
    let before = rsm_webapi::candidate_scans();
    check(
        &mut w,
        r#"
        for (let i = 0; i < 100; i++) customElements.define('x-n' + i, class extends HTMLElement {});
        "#,
    );
    assert_eq!(rsm_webapi::candidate_scans() - before, 1, "una busqueda para cien definiciones seguidas");
    check(
        &mut w,
        r#"
        const order = [];
        customElements.define('x-b', class extends HTMLElement { constructor() { super(); order.push(this.id); } });
        eq(order.join(), 's1,l1,l2,l3');
        "#,
    );
    drop(s);
}
