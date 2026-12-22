//! Fase 1: identidad de envoltorios y vida de los nodos separados.
#![forbid(unsafe_code)]

mod common;
use common::*;

#[test]
fn identidad_estable() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const b = document.body;
        eq(b, document.body, 'mismo body');
        eq(document.documentElement.lastChild, b);
        const d = document.createElement('div');
        b.appendChild(d);
        eq(b.firstChild, d);
        d.foo = 42;
        eq(document.querySelector('div').foo, 42, 'expando');
        const m = new WeakMap(); m.set(d, 1);
        eq(m.get(b.firstElementChild), 1);
        "#,
    );
}

#[test]
fn identidad_tras_gc() {
    let (mut w, _) = window();
    js(
        &mut w,
        "var d = document.createElement('section'); d.marca = 'x'; document.body.appendChild(d); d = null; var wm = new WeakMap(); wm.set(document.body.firstChild, 7);",
    );
    w.collect_garbage();
    w.collect_garbage();
    check(&mut w, "eq(document.body.firstChild.marca, 'x'); eq(wm.get(document.querySelector('section')), 7);");
    // Un subarbol separado sigue vivo si el script alcanza cualquiera de sus nodos.
    js(
        &mut w,
        "var root = document.createElement('div'); root.innerHTML = '<p><b id=x>hola</b></p>'; root.firstChild.firstChild.tag = 1; var hoja = root.querySelector('#x'); root = null;",
    );
    w.collect_garbage();
    check(&mut w, "eq(hoja.tag, 1); eq(hoja.parentNode.parentNode.nodeName, 'DIV'); eq(hoja.parentNode.parentNode.firstChild.firstChild, hoja);");
}

#[test]
fn nodos_separados_se_liberan() {
    let (mut w, _) = window();
    w.collect_garbage();
    let base_nodes = w.node_count();
    // Muchos ciclos de crear y descartar, con oyentes que capturan su propio nodo.
    for _ in 0..20 {
        js(
            &mut w,
            r#"
            for (let i = 0; i < 500; i++) {
                const d = document.createElement('div');
                d.innerHTML = '<span>a</span><span>b</span>';
                d.addEventListener('click', () => d.remove());
                d.firstChild.onclick = function () { return d; };
                document.body.appendChild(d);
                d.remove();
            }
            "#,
        );
        w.collect_garbage();
    }
    w.collect_garbage();
    w.collect_garbage();
    let nodes = w.node_count();
    assert!(nodes <= base_nodes + 4, "nodos: {nodes} (base {base_nodes})");
    let wraps = w.wrapper_count();
    assert!(wraps < 50, "envoltorios vivos: {wraps}");
}

#[test]
fn memoria_estable_en_ciclos() {
    let (mut w, _) = window();
    let ciclo = r#"
        for (let i = 0; i < 2000; i++) {
            const d = document.createElement('div');
            const t = document.createTextNode('x' + i);
            d.appendChild(t);
            d.addEventListener('x', function () { return d.textContent; });
            const l = d.childNodes; const c = d.children;
            if (l.length !== 1) throw new Error('lista');
        }
    "#;
    for _ in 0..3 {
        js(&mut w, ciclo);
        w.collect_garbage();
    }
    let (n0, h0, o0) = (w.node_count(), w.js_heap_bytes(), w.host_object_count());
    for _ in 0..10 {
        js(&mut w, ciclo);
        w.collect_garbage();
    }
    let (n1, h1, o1) = (w.node_count(), w.js_heap_bytes(), w.host_object_count());
    assert!(n1 <= n0 + 2, "nodos {n0} -> {n1}");
    assert!(o1 <= o0 + 8, "objetos del anfitrion {o0} -> {o1}");
    assert!(h1 <= h0 + h0 / 10 + 64 * 1024, "heap {h0} -> {h1}");
}

#[test]
fn arbol_alcanzado_por_oyente_de_ventana() {
    let (mut w, _) = window();
    js(&mut w, "(function(){ const d = document.createElement('div'); d.id = 'vivo'; window.addEventListener('ping', () => { window.visto = d.id; }); })();");
    w.collect_garbage();
    check(&mut w, "window.dispatchEvent(new Event('ping')); eq(window.visto, 'vivo');");
}
