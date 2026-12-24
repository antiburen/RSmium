//! Fase 1: identidad de envoltorios y vida de los nodos separados.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::{Window, WindowOptions};
use std::cell::Cell;
use std::rc::Rc;

/// La ventana de estas pruebas. Con `RSM_JS_ESTRES` (`cargo x probar estres`), el recolector en cada
/// punto seguro; el presupuesto de cada tarea crece en proporcion, como en las pruebas del motor,
/// para que un fallo en estres sea un fallo de verdad. Las pruebas que fijan ellas el modo
/// (`set_gc_stress`) lo siguen fijando.
fn window() -> (Window, Rc<Shared>) {
    let stress = std::env::var_os("RSM_JS_ESTRES").is_some();
    let mut options = WindowOptions { url: "https://example.test/dir/page.html".into(), ..Default::default() };
    if stress {
        options.task_time_limit *= 90;
    }
    let (mut w, shared) = window_with("<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>", options);
    if stress {
        w.runtime().set_gc_stress(true);
    }
    (w, shared)
}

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
    // Mide lo que se retiene tras muchisimas creaciones: recogiendo en cada punto seguro tardaria
    // horas sin ver nada mas.
    let (mut w, _) = common::window();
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

#[test]
fn una_lista_estatica_sujeta_sus_nodos() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=c><p>uno<b></b></p><p>dos</p></div><div id=h></div><template><i></i><i></i></template>';
        var c = document.getElementById('c');
        var quitados = c.querySelectorAll('p');
        document.querySelector('p').marca = 7;
        c.innerHTML = '';
        var sombra = document.getElementById('h').attachShadow({ mode: 'open' });
        sombra.innerHTML = '<u></u><s></s>';
        var enSombra = sombra.querySelectorAll('*');
        sombra = null;
        document.getElementById('h').remove();
        var tpl = document.querySelector('template');
        var enPlantilla = tpl.content.querySelectorAll('i');
        tpl.remove(); tpl = null;
        var frag = document.createDocumentFragment();
        frag.append(document.createElement('em'), document.createElement('em'));
        var deFragmento = frag.querySelectorAll('em');
        document.body.append(frag);
        frag = null;
        document.body.innerHTML = '';
        // La que se pide con el nodo ya fuera, y otra que se suelta antes de quitar nada.
        var suelto = document.createElement('div');
        suelto.innerHTML = '<a></a><a></a>';
        var deSuelto = suelto.querySelectorAll('a');
        suelto.querySelectorAll('a');
        suelto.firstChild.remove();
        suelto = null;
        c = null;
        // Varias listas sobre los mismos nodos, muchas sueltas antes de quitar nada y otra despues.
        var doble = document.createElement('div');
        doble.innerHTML = '<s></s><s></s>';
        var primera = doble.querySelectorAll('s'), segunda = doble.querySelectorAll('s'), tercera = doble.querySelectorAll('s');
        for (let i = 0; i < 200; i++) doble.querySelectorAll('s');
        doble.firstChild.remove();
        primera = null;
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    js(&mut w, "doble.textContent = ''; segunda = null; doble = null;");
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(
        &mut w,
        r#"
        eq(quitados.length, 2); eq(quitados[0].textContent, 'uno'); eq(quitados[0].marca, 7); eq(quitados[1].textContent, 'dos');
        eq(quitados[0].firstElementChild.nodeName, 'B'); eq(quitados[1].parentNode, null);
        eq(enSombra[0].nodeName, 'U'); eq(enSombra[1].nodeName, 'S'); eq(enSombra[0].nextSibling, enSombra[1]);
        eq(enPlantilla[1].nodeName, 'I'); eq(enPlantilla[0].nextSibling, enPlantilla[1]);
        eq(deFragmento[0].nodeName, 'EM'); eq(deFragmento[1].nodeName, 'EM');
        eq(deSuelto[0].nodeName, 'A'); eq(deSuelto[1].nodeName, 'A');
        eq(tercera[0].nodeName, 'S'); eq(tercera[1].nodeName, 'S');
        "#,
    );
    // Los nodos de un registro de mutacion son arboles distintos: la lista los sujeta aunque el
    // registro ya no exista.
    js(
        &mut w,
        r#"
        var caja = document.createElement('div');
        document.body.append(caja);
        caja.innerHTML = '<q>1</q><q>2</q><q>3</q>';
        var obs = new MutationObserver(function () {});
        obs.observe(caja, { childList: true });
        caja.innerHTML = '';
        var fuera = obs.takeRecords().map(function (r) { return r.removedNodes; }).filter(function (l) { return l.length; })[0];
        obs.disconnect(); obs = null; caja = null;
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(&mut w, "eq(fuera.length, 3); eq(fuera[0].textContent, '1'); eq(fuera[2].textContent, '3');");
    // Al soltar las listas, sus nodos se liberan.
    w.collect_garbage();
    let base = w.node_count();
    js(
        &mut w,
        "for (let i = 0; i < 100; i++) { const d = document.createElement('div'); d.innerHTML = '<p></p><p></p>'; document.body.append(d); const l = d.querySelectorAll('p'); d.firstChild.remove(); d.remove(); }",
    );
    js(&mut w, "quitados = enSombra = enPlantilla = deFragmento = deSuelto = fuera = tercera = null; document.body.textContent = '';");
    for _ in 0..4 {
        w.collect_garbage();
    }
    assert!(w.node_count() <= base, "nodos: {} (antes {base})", w.node_count());
}

#[test]
fn un_rango_en_una_sombra_o_una_plantilla_sujeta_su_arbol() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=h></div><section><template><i>t</i></template></section>';
        var h = document.getElementById('h');
        h.attachShadow({ mode: 'open' }).innerHTML = '<p>en sombra</p>';
        var r = document.createRange();
        r.selectNodeContents(h.shadowRoot.firstChild);
        var t = document.createRange();
        t.selectNodeContents(document.querySelector('template').content.firstChild);
        h.remove(); h = null;
        document.querySelector('section').remove();
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(
        &mut w,
        r#"
        eq(r.startContainer.textContent, 'en sombra'); eq(r.toString(), 'en sombra');
        eq(r.startContainer.getRootNode().host.id, 'h');
        eq(t.startContainer.textContent, 't');
        "#,
    );
}

/// Modelo en JS, sin referencias a nodos, de los arboles que la pagina puede alcanzar. Cada paso
/// crea, mueve, quita, suelta o sujeta al azar; todo nodo al que se vuelve tiene que ser el mismo
/// objeto (su propiedad `uid`) y estar donde dice el modelo.
const AZAR: &str = r#"
// `semilla` es la del principio, para repetir la tanda; `seed`, el estado del generador.
var semilla = 20240607, seed = semilla;
function rnd(n) { seed ^= seed << 13; seed >>>= 0; seed ^= seed >>> 17; seed ^= seed << 5; seed >>>= 0; return seed % n; }
function fallo(m) { throw new Error(m + ' (semilla ' + semilla + ')'); }
var M = new Map(), next = 1, held = [], ranges = [], lists = [], iters = [], marcas = new WeakMap();
// Con `EXTRAS`, ademas viajes a la ventana de un marco e iteradores.
var EXTRAS = false, marco = null, viajes = 0;
// `owner`: la plantilla o el anfitrion de un contenido o de una raiz de sombra.
function alta(tag, fresh) { const u = next++; M.set(u, { tag, kids: [], parent: null, owner: null, shadow: null, content: null, fresh: !!fresh }); return u; }
const BODY = 0; M.set(BODY, { tag: 'body', kids: [], parent: null, owner: null, shadow: null, content: null, fresh: false });
document.body.uid = BODY; marcas.set(document.body, BODY);
function mira(n, u) {
    const m = M.get(u);
    if (!n) fallo('falta el nodo ' + u);
    if (m.fresh) { if (n.uid !== undefined) fallo('nodo ' + u + ' nuevo con uid ' + n.uid); n.uid = u; marcas.set(n, u); m.fresh = false; }
    else if (n.uid !== u || marcas.get(n) !== u) fallo('nodo ' + u + ' (' + m.tag + '): otro objeto, uid ' + n.uid);
    return n;
}
function nuevo() {
    const tag = ['div', 'span', 'template', 'section', '#text', '#frag'][rnd(6)];
    const n = tag === '#text' ? document.createTextNode('t') : tag === '#frag' ? document.createDocumentFragment() : document.createElement(tag);
    const u = alta(tag); n.uid = u; marcas.set(n, u);
    if (tag === 'template') { const c = alta('#content'); M.get(u).content = c; M.get(c).owner = u; n.content.uid = c; marcas.set(n.content, c); }
    return [n, u];
}
const cabe = tag => tag !== '#text';
function raiz(u) { for (;;) { const m = M.get(u); if (m.parent !== null) u = m.parent; else if (m.owner !== null) u = m.owner; else return u; } }
function dentro(u, a) { while (u !== null) { if (u === a) return true; const m = M.get(u); u = m.parent !== null ? m.parent : m.owner; } return false; }
function bajo(u, a) { while (u !== null) { if (u === a) return true; u = M.get(u).parent; } return false; }
function quita(u) {
    const p = M.get(u).parent; if (p === null) return;
    for (const r of ranges) if (bajo(r.uid, u)) r.uid = p;
    const k = M.get(p).kids; k.splice(k.indexOf(u), 1); M.get(u).parent = null;
}
function paseo(n, u) {
    for (let i = rnd(5); i > 0; i--) {
        const m = M.get(u), op = rnd(4);
        if (op === 0 && m.parent !== null) { u = m.parent; n = mira(n.parentNode, u); }
        else if (op === 1 && m.kids.length) { const j = rnd(m.kids.length); u = m.kids[j]; n = mira(n.childNodes[j], u); }
        else if (op === 2 && m.shadow !== null) { u = m.shadow; n = mira(n.shadowRoot, u); }
        else if (op === 2 && m.content !== null) { u = m.content; n = mira(n.content, u); }
        else if (op === 3 && M.get(u).tag === '#shadow') { u = m.owner; n = mira(n.host, u); }
    }
    return [n, u];
}
function elige() {
    // Tambien se vuelve a los nodos por las listas estaticas, que los sujetan.
    if (lists.length && rnd(6) === 0) {
        const x = lists[rnd(lists.length)];
        if (x.uids.length) { const i = rnd(x.uids.length); return paseo(mira(x.l[i], x.uids[i]), x.uids[i]); }
    }
    if (iters.length && rnd(6) === 0) { const x = iters[rnd(iters.length)]; return paseo(mira(x.i.root, x.uid), x.uid); }
    if (!held.length || rnd(4) === 0) return paseo(mira(document.body, BODY), BODY);
    const h = held[rnd(held.length)];
    return paseo(mira(h.node, h.uid), h.uid);
}
function sujeta(n, u) { held.push({ node: n, uid: u }); if (held.length > 24) held.splice(rnd(held.length), 1); }
function inserta(a, au, t, tu) {
    if (au === BODY || M.get(au).tag === '#shadow' || M.get(au).tag === '#content') return;
    if (!cabe(M.get(tu).tag) || dentro(tu, au)) return;
    const k = M.get(tu).kids;
    let i = k.length ? rnd(k.length + 1) : 0;
    if (k[i] === au) i++;
    const refu = i < k.length ? k[i] : null;
    const ref = refu === null ? null : mira(t.childNodes[i], refu);
    t.insertBefore(a, ref);
    const movidos = M.get(au).tag === '#frag' ? M.get(au).kids.slice() : [au];
    for (const x of movidos) { quita(x); k.splice(refu === null ? k.length : k.indexOf(refu), 0, x); M.get(x).parent = tu; }
}
function paso() {
    const op = rnd(EXTRAS ? 19 : 16);
    if (op < 3) {
        const [n, u] = nuevo();
        if (rnd(3) === 0) sujeta(n, u);
        const [t, tu] = elige();
        if (rnd(2)) inserta(n, u, t, tu);
    } else if (op < 6) { const [a, au] = elige(), [t, tu] = elige(); inserta(a, au, t, tu); }
    else if (op === 6) { const [a, au] = elige(); if (au !== BODY && M.get(au).parent !== null) { a.remove ? a.remove() : a.parentNode.removeChild(a); quita(au); } }
    else if (op === 7) { if (held.length) held.splice(rnd(held.length), 1); }
    else if (op === 8) { const [a, au] = elige(); sujeta(a, au); }
    else if (op === 9) { const [a, au] = elige(); const r = document.createRange(); r.setStart(a, 0); r.setEnd(a, 0); ranges.push({ r, uid: au }); if (ranges.length > 6) ranges.shift(); }
    else if (op === 10) {
        const [a, au] = elige();
        if (!a.querySelectorAll) return;
        const uids = [];
        const baja = u => { for (const k of M.get(u).kids) if (M.get(k).tag !== '#text') { uids.push(k); baja(k); } };
        baja(au);
        const l = a.querySelectorAll('*');
        if (l.length !== uids.length) fallo('lista de ' + au);
        uids.forEach((u, i) => mira(l[i], u));
        // La lista sujeta ademas el arbol en el que se pidio.
        if (rnd(2)) { lists.push({ l, uids, de: raiz(au) }); if (lists.length > 6) lists.shift(); }
    } else if (op === 11) { const [a, au] = elige(); a.addEventListener('x', () => a.uid); a.onclick = () => a; }
    else if (op === 12) {
        const [a, au] = elige(), m = M.get(au);
        if ((m.tag === 'div' || m.tag === 'span' || m.tag === 'section') && m.shadow === null) {
            const s = a.attachShadow({ mode: 'open' }), su = alta('#shadow');
            m.shadow = su; M.get(su).owner = au; s.uid = su; marcas.set(s, su);
        }
    } else if (op === 13) {
        const [a, au] = elige(), m = M.get(au);
        if (au === BODY || m.tag === 'div' || m.tag === 'span' || m.tag === 'section') {
            if (au === BODY && rnd(8)) return;
            a.innerHTML = '<span><section></section></span>x';
            for (const k of m.kids.slice()) quita(k);
            const s = alta('span', true), q = alta('section', true), t = alta('#text', true);
            M.get(s).kids.push(q); M.get(q).parent = s; m.kids.push(s, t); M.get(s).parent = au; M.get(t).parent = au;
        }
    } else if (op === 16 || op === 17) {
        const [a, au] = elige(), m = M.get(au);
        let va = au !== BODY && m.tag !== '#shadow' && m.tag !== '#content';
        // Lo que no se puede mover a otra ventana se queda donde esta.
        if (va) try { marco.contentDocument.adoptNode(a); } catch (e) { if (e.name !== 'NotSupportedError') throw e; va = false; }
        if (va) {
            quita(au);
            // Un fragmento se quedaria alli sin sus hijos.
            if (op === 17 && m.tag !== '#frag') marco.contentDocument.body.appendChild(a);
            document.adoptNode(a);
            viajes++;
            if (rnd(2)) sujeta(a, au);
        }
    } else if (op === 18) { const [a, au] = elige(); iters.push({ i: document.createNodeIterator(a), uid: au }); if (iters.length > 4) iters.shift(); }
    else if (rnd(2)) { if (ranges.length) ranges.splice(rnd(ranges.length), 1); }
    else if (lists.length) lists.splice(rnd(lists.length), 1);
}
// Lo que ya nadie alcanza sale del modelo: no se puede volver a ello.
function poda() {
    const vivas = new Set([BODY]);
    for (const h of held) vivas.add(raiz(h.uid));
    for (const r of ranges) vivas.add(raiz(r.uid));
    for (const x of lists) { vivas.add(raiz(x.de)); for (const u of x.uids) vivas.add(raiz(u)); }
    for (const x of iters) vivas.add(raiz(x.uid));
    const muertos = [];
    for (const u of M.keys()) if (!vivas.has(raiz(u))) muertos.push(u);
    for (const u of muertos) M.delete(u);
}
function pasos(k) { for (let i = 0; i < k; i++) paso(); poda(); }
function arbol(n, u) {
    mira(n, u);
    const m = M.get(u);
    if (n.childNodes.length !== m.kids.length) fallo('hijos de ' + u + ': ' + n.childNodes.length + ' y no ' + m.kids.length);
    m.kids.forEach((k, i) => arbol(n.childNodes[i], k));
    if (m.shadow !== null) arbol(n.shadowRoot, m.shadow);
    if (m.content !== null) arbol(n.content, m.content);
}
function desde(n, u) {
    mira(n, u);
    for (;;) {
        const m = M.get(u);
        if (m.parent !== null) { u = m.parent; n = mira(n.parentNode, u); }
        else if (m.owner !== null && m.tag === '#shadow') { u = m.owner; n = mira(n.host, u); }
        else return [n, u];
    }
}
function verifica() {
    const vistas = new Set();
    const una = (n, u) => { const [r, ru] = desde(n, u); if (!vistas.has(ru)) { vistas.add(ru); arbol(r, ru); } };
    una(document.body, BODY);
    for (const h of held) una(h.node, h.uid);
    for (const r of ranges) una(r.r.startContainer, r.uid);
    for (const x of lists) x.uids.forEach((u, i) => una(x.l[i], u));
    for (const x of iters) una(x.i.root, x.uid);
}
"#;

/// Las tandas del modelo al azar, recogiendo entre ellas; al final, soltarlo todo lo libera. Con
/// `semilla`, ademas viajes entre ventanas e iteradores, y en cada tanda se mira que no quede
/// ningun arbol que el modelo no alcance.
fn al_azar(tandas: u32, pasos: u32, estres: bool, semilla: Option<u32>) {
    let (mut w, _) = window();
    js(&mut w, "var f = document.createElement('iframe'); document.head.appendChild(f); f.contentDocument.body;");
    w.collect_garbage();
    let base = w.node_count();
    js(&mut w, AZAR);
    if let Some(x) = semilla {
        js(&mut w, &format!("semilla = seed = {x}; EXTRAS = true; marco = f;"));
    }
    // Sale en la salida de la prueba que falle, sea cual sea el fallo.
    let cual = format!("semilla {}, {tandas} tandas de {pasos}, estres {estres}", js(&mut w, "semilla"));
    println!("{cual}");
    // En estres ademas se recoge (y se verifica) en cada punto seguro, a mitad de las operaciones.
    w.runtime().set_gc_stress(estres);
    for tanda in 0..tandas {
        js(&mut w, &format!("pasos({pasos})"));
        w.collect_garbage();
        if semilla.is_some() {
            w.collect_garbage();
            w.collect_garbage();
            // El cuerpo ya esta en la base.
            let de_mas = w.node_count() - base;
            check(&mut w, &format!("assert({de_mas} <= M.size - 1, 'retenidos: {de_mas} y el modelo alcanza ' + (M.size - 1) + ' ({cual})')"));
        }
        // No en todas: recorrerlo entero envuelve todos los nodos.
        if tanda % 7 == 6 {
            js(&mut w, "verifica()");
        }
    }
    js(&mut w, "verifica()");
    if semilla.is_some() {
        check(&mut w, "assert(viajes > 0, 'sin viajes')");
    }
    js(&mut w, "held = []; ranges = []; lists = []; iters = []; document.body.innerHTML = ''; M = null;");
    w.runtime().set_gc_stress(false);
    for _ in 0..3 {
        w.collect_garbage();
    }
    let (nodes, wraps) = (w.node_count(), w.wrapper_count());
    assert!(nodes <= base + 4, "nodos: {nodes} (base {base}); {cual}");
    assert!(wraps < 20, "envoltorios vivos: {wraps}; {cual}");
}

#[test]
fn mover_crear_y_recoger_al_azar_conserva_identidad() {
    al_azar(120, 60, false, None);
}

#[test]
fn al_azar_con_el_recolector_en_cada_punto_seguro() {
    al_azar(14, 20, true, None);
}

#[test]
fn al_azar_con_viajes_entre_ventanas_e_iteradores_no_retiene_de_mas() {
    for semilla in [7, 99, 1234] {
        al_azar(20, 50, false, Some(semilla));
    }
    al_azar(10, 20, true, Some(5));
}

#[test]
fn un_rango_sigue_sujetando_su_arbol_cuando_sale_la_raiz_que_fijo() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        // Los extremos se fijan con `k` como raiz; `k` entra en otro arbol y sale, solo o dentro
        // de lo que sale, y los extremos se quedan en el arbol al que entro.
        var r = document.createRange(), s = document.createRange();
        (function () {
            var t = document.createElement('div'); t.id = 't';
            var k = document.createElement('p'); k.textContent = 'x';
            r.setStart(k, 0); r.setEnd(k.firstChild, 1);
            t.appendChild(k); k.remove();
            var v = document.createElement('div'); v.id = 'v';
            var medio = v.appendChild(document.createElement('section'));
            var j = document.createElement('b');
            s.setStart(j, 0); s.setEnd(j, 0);
            medio.appendChild(j); medio.remove();
        })();
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    js(&mut w, "for (let i = 0; i < 50; i++) document.createElement('i');");
    check(&mut w, "eq(r.startContainer.id, 't'); eq(r.endContainer.id, 't'); eq(s.startContainer.id, 'v'); eq(s.startContainer.childNodes.length, 0);");
}

#[test]
fn los_registros_de_un_observador_sujetan_los_nodos_de_un_arbol_suelto() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    js(
        &mut w,
        r#"
        var registros;
        (function () {
            const d = document.createElement('div');
            d.innerHTML = '<p><b>x</b></p>';
            new MutationObserver(function (rs) { registros = rs; }).observe(d, { childList: true });
            d.innerHTML = '';
        })();
        "#,
    );
    w.runtime().set_gc_stress(false);
    // Entregados pero sin leer: ni el observado ni lo quitado tienen mas quien los sujete.
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(
        &mut w,
        r#"
        const r = registros[0];
        eq(r.target.nodeName, 'DIV'); eq(r.target.childNodes.length, 0);
        eq(r.removedNodes[0].nodeName, 'P'); eq(r.removedNodes[0].textContent, 'x'); eq(r.removedNodes[0].firstChild.parentNode, r.removedNodes[0]);
        "#,
    );
}

#[test]
fn documentos_sueltos_iteradores_y_nodos_de_otra_ventana_sujetan_su_arbol() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    js(
        &mut w,
        r#"
        var hoja = (function () { const d = document.implementation.createHTMLDocument('x'); return d.body.appendChild(d.createElement('i')); })();
        var leida = new DOMParser().parseFromString('<p><b>uno</b></p>', 'text/html').querySelector('b');
        var raizXml = (function () { const d = new Document(); return d.appendChild(d.createElement('a')); })();
        var it = (function () { const d = document.createElement('div'); d.innerHTML = '<p>1</p>'; return document.createNodeIterator(d.firstChild.firstChild); })();
        var f = document.createElement('iframe'); document.head.appendChild(f);
        var otro = f.contentDocument;
        var ida = (function () { const c = document.createElement('div'); c.innerHTML = '<s><u>t</u></s>'; const u = c.querySelector('u'); u.marca = 5; otro.adoptNode(c); return u; })();
        var vuelta = (function () { const c = document.createElement('em'); c.innerHTML = '<b></b>'; const b = c.firstChild; b.marca = 6; otro.adoptNode(c); document.adoptNode(c); return b; })();
        hoja.marca = 1; leida.marca = 2; raizXml.marca = 3; it.root.marca = 4;
        "#,
    );
    w.runtime().set_gc_stress(false);
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(
        &mut w,
        r#"
        eq(hoja.parentNode.nodeName, 'BODY'); eq(hoja.ownerDocument.title, 'x'); eq(hoja.ownerDocument.body.firstChild, hoja);
        eq(leida.textContent, 'uno'); eq(leida.ownerDocument.querySelector('b'), leida); eq(leida.marca, 2);
        eq(raizXml.ownerDocument.documentElement, raizXml); eq(raizXml.marca, 3);
        eq(it.root.parentNode.parentNode.nodeName, 'DIV'); eq(it.root.marca, 4);
        eq(ida.ownerDocument, otro); eq(ida.parentNode.parentNode.nodeName, 'DIV'); eq(ida.parentNode.parentNode.firstChild.firstChild, ida); eq(ida.marca, 5);
        eq(vuelta.ownerDocument, document); eq(vuelta.parentNode.nodeName, 'EM'); eq(vuelta.parentNode.firstChild, vuelta); eq(vuelta.marca, 6);
        "#,
    );
}

/// Una sola tarea que crea cientos de miles de eventos: los datos de los muertos se sueltan
/// dentro de ella y sus huecos se reutilizan.
#[test]
fn una_tarea_larga_no_acumula_los_eventos_muertos() {
    // Mide lo que se retiene tras muchisimas creaciones: recogiendo en cada punto seguro tardaria
    // horas sin ver nada mas.
    let (mut w, _) = common::window();
    js(&mut w, "for (let i = 0; i < 300000; i++) new Event('x'); 1");
    let slots = w.host_object_slots();
    assert!(slots < 150_000, "huecos: {slots}");
}

/// Los que siguen vivos conservan su dato, con oyentes y todo, mientras otros mueren alrededor.
#[test]
fn los_objetos_vivos_conservan_su_dato_durante_la_tarea() {
    // Mide lo que se retiene tras muchisimas creaciones: recogiendo en cada punto seguro tardaria
    // horas sin ver nada mas.
    let (mut w, _) = common::window();
    check(
        &mut w,
        r#"
        const vivos = [], t = new EventTarget();
        let n = 0;
        for (let i = 0; i < 200000; i++) {
            const e = new CustomEvent('x', { detail: i, cancelable: true });
            if (i % 1000 === 0) vivos.push(e);
        }
        t.addEventListener('x', e => { n++; for (let i = 0; i < 2000; i++) new Event('y'); e.preventDefault(); });
        for (const e of vivos) {
            eq(t.dispatchEvent(e), false);
            eq(e.type, 'x');
            eq(e.defaultPrevented, true);
        }
        eq(n, 200);
        "#,
    );
}

/// La instalacion guarda valores en Rust entre guiones internos: con el recolector a tope desde
/// el principio ninguno se puede soltar antes de tiempo, ni en la primera ventana ni en la de
/// otro documento de su mismo runtime.
#[test]
fn se_instala_con_el_recolector_forzado() {
    let o = WindowOptions {
        url: "https://example.test/a".into(),
        limits: rsm_js::Limits { gc_stress: true, ..Default::default() },
        task_time_limit: std::time::Duration::from_secs(36000),
        ..Default::default()
    };
    let api = "typeof WebAssembly.instantiate + ',' + typeof document.createElement('p').click";
    let (mut a, _) = window_with("<!DOCTYPE html><body></body>", o.clone());
    assert_eq!(js(&mut a, api), "function,function");
    let mut agent = a.share(1).expect("comparte");
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str("<!DOCTYPE html><body></body>");
    parser.finish();
    let host = Box::new(TestHost(Rc::new(Shared { seed: Cell::new(1), ..Default::default() })));
    let Ok(Ok(mut b)) = Window::new_in(&mut agent, 2, host, o, parser) else { panic!("fuera del agente") };
    assert_eq!(js(&mut b, api), "function,function");
}

/// La seleccion es un rango vivo del navegador: sujeta los nodos en los que esta aunque el guion
/// los suelte, y al quitarlos se muda a su padre sin seguir reteniendolos.
#[test]
fn la_seleccion_sujeta_sus_nodos_y_los_suelta_al_mudarse() {
    let (mut w, _) = window();
    js(&mut w, "document.body.innerHTML = '<div id=h></div>'");
    for _ in 0..3 {
        w.collect_garbage();
    }
    let base = w.node_count();
    js(
        &mut w,
        r#"
        document.body.insertAdjacentHTML('beforeend', '<section><p>uno</p><p>dos</p></section>');
        document.querySelector('p').firstChild.marca = 7;
        document.querySelectorAll('p')[1].firstChild.marca = 9;
        getSelection().setBaseAndExtent(document.querySelector('p').firstChild, 1, document.querySelectorAll('p')[1].firstChild, 2);
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(
        &mut w,
        r#"
        const s = getSelection();
        eq(s.toString().replace(/\s/g, ''), 'nodo');
        eq(s.anchorNode.marca, 7); eq(s.focusNode.marca, 9);
        eq(s.anchorNode, document.querySelector('p').firstChild);
        "#,
    );
    check(&mut w, "document.querySelector('section').remove(); eq(getSelection().anchorNode, document.body); eq(getSelection().toString(), '');");
    for _ in 0..3 {
        w.collect_garbage();
    }
    assert_eq!(w.node_count(), base, "los nodos que la seleccion dejo se liberan");
    // En una sombra cuyo anfitrion sale del documento la seleccion queda vacia para el guion: el
    // arbol se libera, con el anfitrion, en cuanto se suelta.
    js(
        &mut w,
        r#"
        document.getElementById('h').attachShadow({ mode: 'open' }).innerHTML = '<b>en sombra</b>';
        var texto = document.getElementById('h').shadowRoot.firstChild.firstChild;
        getSelection().setBaseAndExtent(texto, 0, texto, 2);
        texto = null;
        document.getElementById('h').remove();
        "#,
    );
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(&mut w, "eq(getSelection().rangeCount, 0); getSelection().removeAllRanges();");
    for _ in 0..3 {
        w.collect_garbage();
    }
    assert_eq!(w.node_count(), base - 1, "sin seleccion, el anfitrion y su sombra se liberan");
}

/// El array de hojas adoptadas, que la pagina puede guardar mas que su raiz, la sujeta: al cambiar
/// se busca en ella.
#[test]
fn el_array_de_hojas_adoptadas_sujeta_su_raiz() {
    let (mut w, _) = window();
    w.runtime().set_gc_stress(true);
    js(&mut w, "var a = (function () { const h = document.createElement('div'); return h.attachShadow({ mode: 'closed' }).adoptedStyleSheets; })();");
    for _ in 0..3 {
        w.collect_garbage();
    }
    check(&mut w, "a.push(new CSSStyleSheet()); eq(a.length, 1);");
}
