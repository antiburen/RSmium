//! Paginas hostiles y GC bajo estres.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::time::Duration;

#[test]
fn oyentes_que_mutan_el_arbol() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        document.body.innerHTML = '<div id=a><div id=b><div id=c></div></div></div>';
        const a = document.getElementById('a'), b = document.getElementById('b'), c = document.getElementById('c');
        const log = [];
        b.addEventListener('x', () => { log.push('b'); a.remove(); document.body.innerHTML = '<p>nuevo</p>'; });
        a.addEventListener('x', () => log.push('a'));
        c.addEventListener('x', () => { log.push('c'); c.remove(); });
        c.dispatchEvent(new Event('x', { bubbles: true }));
        eq(log.join(), 'c,b,a', 'la ruta se fija antes del despacho');
        eq(document.body.textContent, 'nuevo');
        // Oyentes que se anaden durante el despacho no se llaman en esa fase.
        const t = document.body.firstChild; let n = 0;
        t.addEventListener('y', () => { n++; t.addEventListener('y', () => n += 100); });
        t.dispatchEvent(new Event('y')); eq(n, 1);
        "#,
    );
}

#[test]
fn recursion_de_eventos() {
    let (mut w, sh) = window();
    let r = w.eval("let d = 0; document.body.addEventListener('r', () => { d++; document.body.dispatchEvent(new Event('r')); }); document.body.dispatchEvent(new Event('r')); d", "r.js");
    // La recursion se corta (por profundidad de despacho o de pila) sin tumbar nada.
    let _ = r;
    assert_eq!(js(&mut w, "'vivo'"), "vivo");
    let _ = sh;
    // click() dentro de su propio oyente no recurre.
    check(&mut w, "const b = document.createElement('button'); let k = 0; b.onclick = () => { k++; b.click(); }; b.click(); eq(k, 1);");
}

#[test]
fn observadores_que_se_realimentan() {
    let opts = WindowOptions { url: "https://example.test/".into(), task_time_limit: Duration::from_millis(200), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><body><div id=d></div></body>", opts);
    js(
        &mut w,
        "const d = document.getElementById('d'); new MutationObserver(() => { d.setAttribute('x', Math.random()); }).observe(d, { attributes: true }); d.setAttribute('x', 1);",
    );
    assert_eq!(js(&mut w, "'sigue'"), "sigue");
    // ResizeObserver que cambia lo que observa: se corta tras unas vueltas.
    let (mut w, sh) = window();
    sh.rects.borrow_mut().push(("r".into(), Rect { x: 0.0, y: 0.0, width: 10.0, height: 10.0 }));
    js(&mut w, "document.body.innerHTML = '<div id=r></div>'; window.calls = 0; new ResizeObserver(() => { calls++; }).observe(document.getElementById('r'));");
    w.run_resize_observers();
    assert_eq!(js(&mut w, "calls"), "1");
}

#[test]
fn millones_de_nodos_hasta_el_limite() {
    let opts = WindowOptions { url: "https://example.test/".into(), task_time_limit: Duration::from_secs(60), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><body></body>", opts);
    let r = w.eval(
        "let n = 0, err = ''; window.keep = []; try { for (;;) { const d = document.createElement('div'); d.innerHTML = '<i></i>'.repeat(200000); keep.push(d); n += 200000; } } catch (e) { err = e.name; } err + ':' + (n >= 1400000)",
        "muchos.js",
    );
    assert_eq!(r.as_deref(), Ok("QuotaExceededError:true"));
    // La memoria se recupera al soltar los arboles.
    js(&mut w, "window.keep = null; let k = 0; for (let i = 0; i < 1000; i++) { document.createTextNode('x'); k++; } k");
    w.collect_garbage();
    w.collect_garbage();
    assert!(w.node_count() < 1000, "nodos tras liberar: {}", w.node_count());
    // Arbol muy profundo: limite explicito, sin desbordar la pila.
    let r = w.eval("(() => { let p = document.body, err = ''; try { for (let i = 0; i < 100000; i++) { const d = document.createElement('i'); p.appendChild(d); p = d; } } catch (e) { err = e.name; } return err; })()", "hondo.js");
    assert_eq!(r.as_deref(), Ok("HierarchyRequestError"));
    let depth_ok = w.eval("document.body.innerHTML.length > 0 && document.body.textContent === '' && document.querySelectorAll('i').length > 4000", "q.js");
    assert_eq!(depth_ok.as_deref(), Ok("true"));
    js(&mut w, "document.body.innerHTML = ''");
}

#[test]
fn gc_bajo_estres() {
    // Con una recoleccion en cada punto seguro el script tarda segundos, y mas con la maquina
    // cargada: el limite de tiempo por tarea no es lo que se prueba aqui (RULES, regla 9).
    let opts = WindowOptions { url: "https://example.test/dir/page.html".into(), task_time_limit: Duration::from_secs(600), ..Default::default() };
    let (mut w, _) = window_with("<!DOCTYPE html><html><head><title>prueba</title></head><body></body></html>", opts);
    w.runtime().set_gc_stress(true);
    check(
        &mut w,
        r#"
        for (let i = 0; i < 200; i++) {
            const d = document.createElement('div');
            d.innerHTML = '<a href=x>l</a><span>s</span>';
            d.addEventListener('click', e => d.dataset.n = i);
            document.body.appendChild(d);
            d.querySelector('a').click();
            if (i % 2) d.remove();
            const r = document.createRange(); r.selectNodeContents(d); r.toString();
            new MutationObserver(() => {}).observe(d, { childList: true });
            structuredClone({ a: [i] });
        }
        eq(document.body.children.length, 100);
        eq(document.body.lastChild.dataset.n, '198');
        "#,
    );
    w.runtime().set_gc_stress(false);
    w.collect_garbage();
    check(&mut w, "eq(document.body.firstChild.querySelector('span').textContent, 's');");
}

#[test]
fn prototipos_secuestrados() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        Object.defineProperty(Object.prototype, 'then', { get() { throw new Error('then'); }, configurable: true });
        Array.prototype[Symbol.iterator] = function* () { throw new Error('iter'); };
        Object.defineProperty(Array.prototype, 0, { set() { throw new Error('set0'); }, configurable: true });
        Function.prototype.call = () => { throw new Error('call'); };
        Function.prototype.apply = () => { throw new Error('apply'); };
        document.body.innerHTML = '<p>a</p><p>b</p>';
        const ps = document.querySelectorAll('p'); eq(ps.length, 2);
        document.body.addEventListener('z', function () { window.zz = 1; });
        document.body.dispatchEvent(new Event('z')); eq(window.zz, 1);
        const c = structuredClone({ x: 1 }); eq(c.x, 1);
        document.body.classList.add('q'); eq(document.body.className, 'q');
        delete Object.prototype.then; delete Array.prototype[0];
        "#,
    );
}

#[test]
fn entradas_raras() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        throws(() => document.createElement(''), 'InvalidCharacterError');
        throws(() => document.createElement('a b'), 'InvalidCharacterError');
        const d = document.createElement('div');
        d.innerHTML = '<' + 'b>'.repeat(5000);
        assert(d.querySelectorAll('b').length > 0);
        d.textContent = '\uD800'; eq(d.textContent.length, 1);
        d.setAttribute('data-x', '\u0000'); eq(d.getAttribute('data-x'), '\u0000');
        throws(() => document.querySelector(':not('), 'SyntaxError');
        throws(() => document.querySelector('a'.repeat(70000)), 'SyntaxError');
        const r = document.createRange(); throws(() => r.setStart(document.body, 99), 'IndexSizeError');
        throws(() => new MutationObserver(() => {}).observe(document, {}), 'TypeError');
        eq(atob(''), ''); throws(() => atob('a'), 'InvalidCharacterError');
        for (let i = 0; i < 1000; i++) setTimeout(() => {}, 1e10);
        "#,
    );
}

#[test]
#[ignore]
fn medir_creacion() {
    let (mut w, _) = window();
    let t = std::time::Instant::now();
    js(&mut w, "const f = document.createDocumentFragment(); for (let i = 0; i < 100000; i++) f.appendChild(document.createElement('i'));");
    eprintln!("100k createElement+appendChild: {:?}", t.elapsed());
    for (name, code) in [
        ("solo crear", "for (let i = 0; i < 100000; i++) document.createElement('i');"),
        ("crear texto", "for (let i = 0; i < 100000; i++) document.createTextNode('i');"),
        ("bucle vacio", "let q = 0; for (let i = 0; i < 100000; i++) q += document.nodeType;"),
        (
            "append",
            "const a = []; for (let i = 0; i < 100000; i++) a.push(document.createElement('b')); const t0 = performance.now(); const h = document.createDocumentFragment(); for (let i = 0; i < 100000; i++) h.appendChild(a[i]); window.tt = performance.now() - t0;",
        ),
    ] {
        let t = std::time::Instant::now();
        js(&mut w, code);
        eprintln!("100k {name}: {:?}", t.elapsed());
    }
    let t = std::time::Instant::now();
    js(&mut w, "const g = document.createElement('div'); g.innerHTML = '<i></i>'.repeat(100000);");
    eprintln!("100k por innerHTML: {:?}", t.elapsed());
}

/// Agotar el presupuesto dentro de codigo que llama el propio navegador (al crear el documento de
/// un marco, o al leer nombre y mensaje de un error) no salva al script: antes se trataba como un
/// fallo cualquiera y seguia. El reloj cuenta comprobaciones (trabajo): no depende de la maquina.
#[test]
fn el_presupuesto_no_se_esquiva_por_codigo_que_llama_el_navegador() {
    use std::sync::atomic::{AtomicU64, Ordering};
    static CHECKS: AtomicU64 = AtomicU64::new(0);
    let casos = [
        ("marco vacio", "const f = document.createElement('iframe'); document.body.appendChild(f); f.contentWindow; f.remove();"),
        (
            "getter de un error",
            "const t = new EventTarget(); t.addEventListener('x', () => { const e = new DOMException(); Object.defineProperty(e, 'name', { get() { for (;;) {} } }); throw e; }); t.dispatchEvent(new Event('x'));",
        ),
    ];
    for (caso, paso) in casos {
        let opts = WindowOptions {
            url: "https://example.test/".into(),
            task_time_limit: Duration::from_nanos(10),
            budget_clock: Some(|| Some(Duration::from_nanos(CHECKS.fetch_add(1, Ordering::SeqCst)))),
            ..Default::default()
        };
        let (mut w, _) = window_with("<!DOCTYPE html><body></body>", opts);
        let r = w.eval(&format!("var k = 0; for (let i = 0; i < 60; i++) {{ {paso} k++; }}"), "p.js");
        assert!(r.as_ref().is_err_and(|e| e.to_string().contains("time budget")), "{caso}: {r:?}");
        assert_ne!(js(&mut w, "String(k)"), "60", "{caso}");
    }
}
