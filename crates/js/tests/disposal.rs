//! `using`, `await using`, `DisposableStack`, `AsyncDisposableStack` y `SuppressedError`.
#![forbid(unsafe_code)]

mod common;
use common::{check, ev_in, runtime};

/// Anota las liberaciones en `log`; `r(n)` es un recurso y `bad(n)` uno que falla al liberar.
const RES: &str = "const log = []; const r = n => ({ [Symbol.dispose]() { log.push(n) } }); \
     const bad = n => ({ [Symbol.dispose]() { log.push(n); throw n } }); ";

#[test]
fn using_libera_al_salir_en_orden_inverso() {
    let cases = [
        "{ using a = r(1), b = r(2); log.push('cuerpo') } log.join()",
        "(function () { using a = r('a'); { using b = r('b'); return 'x' } })() + log.join('')",
        "for (const i of [1, 2]) { using a = r(i); if (i == 1) continue; break } log.join()",
        "for (using a = r('a'); log.length < 1;) log.push('cuerpo'); log.join()",
        "for (using x of [r(1), r(2)]) log.push('v') ; log.join()",
        "try { using a = r(1); throw 'e' } catch (e) { log.push(e) } log.join()",
        "const f = []; for (using x of [r(1), r(2)]) f.push(() => typeof x); log.join() + f[0]()",
        "{ using n = null, u = undefined; } 'ok'",
        "function* g() { using a = r('g'); yield 1; yield 2 } const it = g(); it.next(); it.return(); log.join()",
        "class C { static { using a = r('s'); log.push('b') } } log.join()",
        "let n = 0; for (const x of [1, 2, 3]) { using a = r(x); n += x } n + ':' + log.join()",
    ];
    let want = ["cuerpo,2,1", "xba", "1,2", "cuerpo,a", "v,1,v,2", "1,e", "1,2object", "ok", "g", "b,s", "6:1,2,3"];
    let cases: Vec<(String, &str)> = cases.iter().zip(want).map(|(c, w)| (format!("{RES}{c}"), w)).collect();
    check(&cases.iter().map(|(c, w)| (c.as_str(), *w)).collect::<Vec<_>>());
}

#[test]
fn errores_al_liberar() {
    let show = "const show = e => e instanceof SuppressedError ? `S(${show(e.error)},${show(e.suppressed)})` : String(e); ";
    let cases = [
        ("try { using a = bad('a'); } catch (e) { show(e) }", "a"),
        ("try { using a = bad('a'), b = bad('b'); } catch (e) { show(e) }", "S(a,b)"),
        ("try { using a = bad('a'), b = r('b'); throw 'c' } catch (e) { show(e) + log.join('') }", "S(a,c)ba"),
        ("(function () { try { using a = bad('a'); return 1 } catch (e) { return show(e) } })()", "a"),
        // Fallar al declarar libera lo anterior; el valor tiene que tener el metodo.
        ("try { using a = r('a'), b = {}; } catch (e) { e.name + log.join('') }", "TypeErrora"),
        ("try { using a = 1; } catch (e) { e.name }", "TypeError"),
        ("try { using a = r(1); a = 2 } catch (e) { e.name + log.join('') }", "TypeError1"),
        // El metodo se busca al declarar.
        ("const o = r('antes'); { using a = o; o[Symbol.dispose] = () => log.push('despues') } log.join()", "antes"),
    ];
    let cases: Vec<(String, &str)> = cases.iter().map(|(c, w)| (format!("{RES}{show}{c}"), *w)).collect();
    check(&cases.iter().map(|(c, w)| (c.as_str(), *w)).collect::<Vec<_>>());
}

#[test]
fn donde_no_vale() {
    check(&[
        ("try { eval('using a = null') } catch (e) { e.name }", "SyntaxError"),
        ("try { eval('switch (1) { case 1: using a = null }') } catch (e) { e.name }", "SyntaxError"),
        ("try { Function('{ using a = null, [b] = c }') } catch (e) { e.name }", "SyntaxError"),
        ("try { Function('{ using a }') } catch (e) { e.name }", "SyntaxError"),
        ("try { Function('for (using a in {});') } catch (e) { e.name }", "SyntaxError"),
        ("try { Function('await using a = null') } catch (e) { e.name }", "SyntaxError"),
        // `using` sigue siendo un identificador.
        ("var using = [0, 1], x = 0; using[x] = 5; { using\nx = 1 } for (using of [7]) x += using; x + ',' + using", "8,7"),
        ("{ using /1/ 1 } var using = 2; 'ok'", "ok"),
    ]);
}

#[test]
fn await_using_espera_cada_recurso() {
    let mut rt = runtime();
    let src = r#"
        var log = [];
        const a = n => ({ async [Symbol.asyncDispose]() { log.push(n + ' empieza'); await null; log.push(n + ' acaba') } });
        const s = n => ({ [Symbol.dispose]() { log.push(n) } });
        const tick = () => { let i = 0; const f = () => { if (i < 12) { log.push('t' + i++); Promise.resolve().then(f) } }; f() };
        (async () => {
            { await using x = a('x'), y = s('y'), z = a('z'); log.push('cuerpo') }
            log.push('fuera');
            try { await using p = a('p'), q = { [Symbol.asyncDispose]() { return Promise.reject('q') } }; throw 'c' }
            catch (e) { log.push(e.error + '>' + e.suppressed) }
            for await (await using v of [a('v')]) log.push('en');
            { await using n = null; log.push('nulo') }
            log.push('fin');
        })();
    "#;
    ev_in(&mut rt, src);
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.join()"), "cuerpo,z empieza,z acaba,y,x empieza,x acaba,fuera,p empieza,p acaba,q>c,en,v empieza,v acaba,nulo,fin");
}

#[test]
fn pilas() {
    let cases = [
        "const s = new DisposableStack(); s.use(r('u')); s.defer(() => log.push('d')); s.adopt('v', v => log.push(v)); s.use(null); s.dispose(); s.dispose(); log.join() + s.disposed",
        "const s = new DisposableStack(); s.use(r(1)); const t = s.move(); s.disposed + ':' + log.length + (t.dispose(), log.join())",
        "const s = new DisposableStack(); s.dispose(); try { s.use(r(1)) } catch (e) { e.name }",
        "{ using s = new DisposableStack(); s.defer(() => log.push('dentro')); } log.join()",
        "const s = new DisposableStack(); s.use(bad(1)); s.use(bad(2)); try { s.dispose() } catch (e) { [e.error, e.suppressed, e.message === '', Object.keys(e).length].join() }",
        "DisposableStack.prototype[Symbol.dispose] === DisposableStack.prototype.dispose && String(new DisposableStack())",
        "const e = new SuppressedError(1, 2, 'm', { cause: 3 }); [e.name, e.message, e.error, e.suppressed, 'cause' in e, e instanceof Error, SuppressedError.length].join()",
        "let closed = 0; const it = [1, 2].values(); it.return = () => (closed++, {}); it[Symbol.dispose](); closed",
    ];
    let want = ["v,d,utrue", "true:01", "ReferenceError", "dentro", "1,2,true,0", "[object DisposableStack]", "SuppressedError,m,1,2,false,true,3", "1"];
    let cases: Vec<(String, &str)> = cases.iter().zip(want).map(|(c, w)| (format!("{RES}{c}"), w)).collect();
    check(&cases.iter().map(|(c, w)| (c.as_str(), *w)).collect::<Vec<_>>());

    let mut rt = runtime();
    ev_in(
        &mut rt,
        "var log = []; const s = new AsyncDisposableStack();
         s.use({ async [Symbol.asyncDispose]() { log.push('a') } }); s.defer(async () => log.push('d'));
         s.adopt(1, v => Promise.reject('r' + v));
         s.disposeAsync().then(() => log.push('bien'), e => log.push('mal ' + e));
         AsyncDisposableStack.prototype.disposeAsync.call({}).catch(e => log.push(e.name))",
    );
    rt.run_microtasks().unwrap();
    assert_eq!(ev_in(&mut rt, "log.join() + s.disposed"), "d,TypeError,a,mal r1true");
}

/// Con el recolector en estres, los recursos y los errores a medias siguen vivos.
#[test]
fn recolector_a_media_liberacion() {
    let mut rt = runtime();
    rt.set_gc_stress(true);
    let r = ev_in(
        &mut rt,
        "const out = [];
         for (let i = 0; i < 20; i++) {
             try { using a = { [Symbol.dispose]() { throw { n: 'a' + i, pad: [{}, {}] } } },
                         b = { x: { y: i }, [Symbol.dispose]() { out.push(this.x.y); throw { n: 'b' + i } } }; }
             catch (e) { out.push(e.error.n + e.suppressed.n) }
         }
         out.slice(-2).join()",
    );
    assert_eq!(r, "19,a19b19");
}
