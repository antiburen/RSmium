//! Scripts clasicos: orden, currentScript, document.write y CSP.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;
use std::collections::HashMap;
use std::rc::Rc;

/// Carga una pagina sirviendo los scripts externos de `files`. `order` decide en
/// que orden responde la red a los no bloqueantes (por URL).
fn load(html: &str, files: &[(&str, &str)], order: &[&str], csp: &[&str]) -> (Window, Rc<Shared>) {
    let shared = Rc::new(Shared::default());
    let files: HashMap<String, String> = files.iter().map(|(k, v)| (format!("https://example.test/{k}"), v.to_string())).collect();
    let mut parser = rsm_html::Parser::new(rsm_html::ParserOptions::default());
    parser.feed_str(html);
    parser.finish();
    let opts = WindowOptions { url: "https://example.test/".into(), csp: csp.iter().map(|s| s.to_string()).collect(), ..Default::default() };
    let mut w = Window::with_parser(Box::new(TestHost(shared.clone())), opts, parser).unwrap();
    let serve = |w: &mut Window, sh: &Shared, url_filter: Option<&str>, served: &mut usize| {
        let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
        for (id, r) in reqs.iter().skip(*served) {
            if url_filter.is_some_and(|u| !r.url.ends_with(u)) {
                continue;
            }
            match files.get(&r.url) {
                Some(src) => {
                    let head = ResponseHead {
                        url: r.url.clone(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), "text/javascript".into())],
                        response_type: "basic".into(),
                        redirected: false,
                    };
                    w.fetch_response(*id, &head);
                    w.fetch_data(*id, src.as_bytes());
                    w.fetch_finished(*id, true);
                }
                None => w.fetch_finished(*id, false),
            }
        }
    };
    loop {
        let ev = w.parser().unwrap().run();
        match ev {
            rsm_html::ParseEvent::Script(n) => {
                if w.parser_script(n) == ScriptOutcome::Blocking {
                    // Responde solo a la ultima peticion (la bloqueante).
                    let last = shared.fetches.borrow().len();
                    let reqs: Vec<(RequestId, FetchRequest)> = shared.fetches.borrow().clone();
                    let url = reqs[last - 1].1.url.rsplit('/').next().unwrap().to_string();
                    let mut s = last - 1;
                    serve(&mut w, &shared, Some(&url), &mut s);
                    assert!(w.blocking_script_ready());
                    w.run_blocking_script();
                }
                w.parser().unwrap().script_finished();
            }
            rsm_html::ParseEvent::Done => break,
            _ => {}
        }
    }
    w.finish_parsing();
    for u in order {
        let mut s = 0;
        serve(&mut w, &shared, Some(u), &mut s);
        w.run_tasks(100);
    }
    w.run_tasks(100);
    w.fire_load();
    (w, shared)
}

#[test]
fn orden_de_ejecucion() {
    let html = r#"<!DOCTYPE html><html><head>
        <script>var log = ['inline1'];</script>
        <script src="defer1.js" defer></script>
        <script src="async1.js" async></script>
        <script src="block.js"></script>
        <script src="defer2.js" defer></script>
        <script>log.push('inline2:' + document.currentScript.textContent.length); document.addEventListener('DOMContentLoaded', () => log.push('dcl'));</script>
        </head><body><p id=p>x</p><script>log.push('body:' + !!document.getElementById('p'))</script></body></html>"#;
    let files = [
        ("defer1.js", "log.push('defer1:' + document.currentScript.src.split('/').pop())"),
        ("defer2.js", "log.push('defer2')"),
        ("async1.js", "log.push('async1')"),
        ("block.js", "log.push('block:' + document.readyState)"),
    ];
    let (mut w, sh) = load(html, &files, &["defer2.js", "async1.js", "defer1.js"], &[]);
    let log = js(&mut w, "log.join()");
    assert_eq!(log, "inline1,block:loading,inline2:135,body:true,async1,defer1:defer1.js,defer2,dcl");
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn scripts_dinamicos() {
    let html = "<!DOCTYPE html><body><script>var log = [];</script></body>";
    let (mut w, sh) = load(html, &[], &[], &[]);
    js(
        &mut w,
        r#"
        const s = document.createElement('script'); s.textContent = "log.push('inline-dyn:' + (document.currentScript === s2ref()))"; window.s2ref = () => s;
        document.body.appendChild(s);
        const a = document.createElement('script'); a.src = 'a.js'; a.async = false; document.body.appendChild(a);
        const b = document.createElement('script'); b.src = 'b.js'; b.async = false; b.onload = () => log.push('b-load'); document.body.appendChild(b);
        const c = document.createElement('script'); c.src = 'c.js'; c.onerror = () => log.push('c-error'); document.body.appendChild(c);
        const m = document.createElement('script'); m.type = 'module'; m.textContent = 'log.push("module")'; document.body.appendChild(m);
        const n = document.createElement('script'); n.noModule = true; n.textContent = 'log.push("nomodule")'; document.body.appendChild(n);
        const t = document.createElement('script'); t.type = 'text/plain'; t.textContent = 'log.push("texto")'; document.body.appendChild(t);
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    assert_eq!(reqs.len(), 3);
    let ok = |w: &mut Window, id: RequestId, src: &str| {
        let head =
            ResponseHead { url: String::new(), status: 200, status_text: "OK".into(), headers: vec![], response_type: "basic".into(), redirected: false };
        w.fetch_response(id, &head);
        w.fetch_data(id, src.as_bytes());
        w.fetch_finished(id, true);
    };
    // b llega antes que a, pero se ejecutan en orden de insercion.
    ok(&mut w, reqs[1].0, "log.push('b')");
    ok(&mut w, reqs[0].0, "log.push('a')");
    w.fetch_finished(reqs[2].0, false);
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join()"), "inline-dyn:true,module,a,b,b-load,c-error");
    assert_eq!(w.module_scripts().len(), 1);
}

/// Modo y credenciales de cada script segun `crossorigin`: sin el, `no-cors` con cookies (como
/// una imagen); `anonymous` (o cualquier otro valor), CORS sin ellas de otro origen.
#[test]
fn credenciales_segun_crossorigin() {
    let (mut w, sh) = load("<!DOCTYPE html><body></body>", &[], &[], &[]);
    js(
        &mut w,
        r#"for (const c of [null, '', 'anonymous', 'x', 'use-credentials', 'USE-CREDENTIALS']) {
            const s = document.createElement('script'); if (c !== null) s.setAttribute('crossorigin', c);
            s.src = 'https://otro.test/s.js'; document.body.appendChild(s);
        }"#,
    );
    let got: Vec<(String, String)> = sh.fetches.borrow().iter().map(|r| (r.1.mode.clone(), r.1.credentials.clone())).collect();
    let want = [("no-cors", "include"), ("cors", "same-origin"), ("cors", "same-origin"), ("cors", "same-origin"), ("cors", "include"), ("cors", "include")];
    assert_eq!(got, want.map(|(m, c)| (m.to_string(), c.to_string())));
}

#[test]
fn document_write() {
    let html = r#"<!DOCTYPE html><body><script>document.write('<p id=w>escrito</p><script>window.w2 = document.getElementById("w").textContent<\/script>');</script><span>fin</span></body>"#;
    let (mut w, _) = load(html, &[], &[], &[]);
    assert_eq!(js(&mut w, "w2 + ':' + document.body.children.length + ':' + document.body.lastElementChild.tagName"), "escrito:4:SPAN");
}

#[test]
fn csp_scripts() {
    let html = r#"<!DOCTYPE html><head><script>window.log = ['sin-nonce'];</script>
        <script nonce="abc">window.log = ['nonce'];</script>
        <script src="https://otro.test/x.js"></script>
        <script src="/ok.js"></script>
        </head><body><button id=b onclick="log.push('handler')">x</button></body>"#;
    let (mut w, sh) = load(html, &[("ok.js", "log.push('ok.js')")], &[], &["script-src 'self' 'nonce-abc'"]);
    js(&mut w, "document.getElementById('b').click(); setTimeout('log.push(\"cadena\")', 0);");
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join()"), "nonce,ok.js");
    let errs = errors(&sh);
    assert!(errs.iter().any(|e| e.contains("Refused to execute inline script")), "{errs:?}");
    assert!(errs.iter().any(|e| e.contains("otro.test")), "{errs:?}");
    assert!(errs.iter().any(|e| e.contains("inline event handler")), "{errs:?}");
    // Sin red para el origen ajeno: el navegador ni siquiera recibe la peticion.
    assert!(!sh.fetches.borrow().iter().any(|r| r.1.url.contains("otro.test")));
}

#[test]
fn csp_hashes_e_inline() {
    let src = "window.h = 1;";
    let hash = window_api_b64(&fake_digest(src.as_bytes()));
    let html = format!("<!DOCTYPE html><script>{src}</script><script>window.h2 = 1;</script><div id=d onclick=\"window.c = 1\"></div>");
    let policy = format!("script-src 'sha256-{hash}'");
    let (mut w, _) = load(&html, &[], &[], &[&policy]);
    js(&mut w, "document.getElementById('d').click();");
    assert_eq!(js(&mut w, "[window.h, window.h2, window.c].join()"), "1,,");
    let (mut w, _) = load("<!DOCTYPE html><script>window.u = 1</script><div id=d onclick=\"window.c = 2\"></div>", &[], &[], &["script-src 'unsafe-inline'"]);
    js(&mut w, "document.getElementById('d').click();");
    assert_eq!(js(&mut w, "[window.u, window.c].join()"), "1,2");
}

fn window_api_b64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for ch in b.chunks(3) {
        let v = [ch[0], *ch.get(1).unwrap_or(&0), *ch.get(2).unwrap_or(&0)];
        let n = (v[0] as u32) << 16 | (v[1] as u32) << 8 | v[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if ch.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if ch.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[test]
fn document_write_se_analiza_en_el_acto() {
    let (mut w, sh) = window_with(
        "<body><script>document.write('<p id=a>uno</p><script>window.anidado = document.getElementById(\\'a\\') !== null<\\/script><p id=b>dos</p>'); \
         window.visto = document.getElementById('b') !== null && window.anidado === true;</script><p id=c>tres</p>",
        WindowOptions::default(),
    );
    assert_eq!(js(&mut w, "String(visto)"), "true");
    assert_eq!(js(&mut w, "[...document.querySelectorAll('p')].map(p => p.id).join()"), "a,b,c");
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

/// Un script clasico sin `charset` en la respuesta se lee con la codificacion del documento,
/// salvo que el elemento diga otra con su atributo `charset`.
#[test]
fn codificacion_de_los_scripts_externos() {
    for (doc_charset, attr, bytes, want) in [
        ("UTF-8", None, "window.t = 'ñá€';".as_bytes().to_vec(), "ñá€"),
        ("windows-1252", None, b"window.t = '\xF1\xE1\x80';".to_vec(), "ñá€"),
        ("UTF-8", Some("windows-1252"), b"window.t = '\xF1';".to_vec(), "ñ"),
    ] {
        let opts = WindowOptions { url: "https://example.test/".into(), charset: doc_charset.into(), ..Default::default() };
        let (mut w, sh) = window_with("<!DOCTYPE html><head></head>", opts);
        let set = attr.map(|a| format!("s.charset = '{a}';")).unwrap_or_default();
        js(&mut w, &format!("const s = document.createElement('script'); s.src = 'a.js'; {set} document.head.append(s);"));
        let (id, r) = sh.fetches.borrow().last().cloned().unwrap();
        let head = ResponseHead {
            url: r.url,
            status: 200,
            status_text: "OK".into(),
            headers: vec![("content-type".into(), "text/javascript".into())],
            response_type: "basic".into(),
            redirected: false,
        };
        w.fetch_response(id, &head);
        w.fetch_data(id, &bytes);
        w.fetch_finished(id, true);
        w.run_tasks(100);
        assert_eq!(js(&mut w, "window.t"), want, "{doc_charset} {attr:?}");
    }
}

#[test]
fn document_open_vacia_el_documento_de_la_pagina() {
    let html = "<!DOCTYPE html><body onkeydown='1'><p id=p>hola</p><script>window.glob = 7; window.log = [];\
        addEventListener('x', () => log.push('ventana')); document.addEventListener('x', () => log.push('documento'));\
        window.p = document.getElementById('p'); p.addEventListener('x', () => log.push('p'));\
        window.onclick = () => 1; document.onkeyup = () => 1; p.onclick = () => 1;\
        const h = p.attachShadow({mode: 'open'}); h.innerHTML = '<i></i>'; window.i = h.firstChild; i.onclick = () => 1;\
        </script></body>";
    let (mut w, sh) = load(html, &[], &[], &[]);
    w.fire_load();
    check(
        &mut w,
        r#"
        eq(document.open(), document);
        eq(document.childNodes.length, 0);
        eq(document.documentElement, null);
        eq(document.readyState, 'loading');
        eq(window.glob, 7);
        eq(document.URL, 'https://example.test/');
        eq(document.compatMode, 'CSS1Compat');
        eq(p.isConnected, false);
        for (const h of [window.onclick, window.onkeydown, document.onkeyup, p.onclick, i.onclick]) eq(h, null);
        for (const t of [window, document, p]) t.dispatchEvent(new Event('x'));
        eq(log.join(), '');
        document.write('<p id=a>x</p><scr' + 'ipt>window.ran = 1; document.write("<i id=deep>y</i>")</scr' + 'ipt><b>z</b>');
        eq(window.ran, 1);
        eq(document.getElementById('deep').nextSibling.nodeName, 'B');
        // Sin DOCTYPE el modo lo decide lo escrito.
        eq(document.compatMode, 'BackCompat');
        eq(document.readyState, 'loading');
        addEventListener('load', (e) => log.push('load ' + (e.target === document)));
        onload = () => log.push('onload');
        addEventListener('pageshow', () => log.push('pageshow'));
        document.addEventListener('DOMContentLoaded', () => log.push('dcl'));
        document.addEventListener('readystatechange', () => log.push(document.readyState));
        document.close();
        // Todo en el acto, como Chrome.
        eq(log.join(), 'interactive,dcl,complete,load true,onload,pageshow');
        // Escribir tras la carga lo abre otra vez, con lo nuevo detras de lo anterior hasta cerrar.
        document.write('<em>uno</em>');
        document.write('<em>dos</em>');
        eq(document.documentElement.outerHTML, '<html><head></head><body><em>uno</em><em>dos</em></body></html>');
        eq(document.readyState, 'loading');
        // Abrir lo abierto vuelve a empezar; un `<` a medias espera a lo siguiente.
        document.open(); document.write('x<'); eq(document.body.innerHTML, 'x');
        document.write('p>y'); eq(document.body.innerHTML, 'x<p>y</p>');
        document.close();
        document.body.innerHTML = 'q'; document.close(); eq(document.body.innerHTML, 'q');
        document.write(); eq(document.documentElement, null); document.close();
        document.open(); document.write('<!DOCTYPE html><p>'); eq(document.compatMode, 'CSS1Compat'); document.close();
        eq([document.open.length, document.write.length, document.close.length].join(), '0,0,0');
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn document_open_no_actua_durante_el_analisis_ni_desde_un_script_externo_tardio() {
    let html = "<!DOCTYPE html><body><p id=antes></p><script>document.open(); document.close(); window.tras = document.body.childNodes.length</script>\
        <script defer src=d.js></script><script type=module>document.write('<i>modulo</i>'); window.modulo = 1</script><p id=despues></p></body>";
    let files = [("d.js", "document.write('<i>diferido</i>'); window.diferido = 1")];
    let (mut w, sh) = load(html, &files, &["d.js"], &[]);
    w.run_tasks(100);
    w.fire_load();
    check(
        &mut w,
        r#"
        eq(window.tras, 2);
        eq(window.diferido, 1);
        eq(window.modulo, 1);
        eq(!!(document.getElementById('antes') && document.getElementById('despues')), true);
        eq(document.getElementsByTagName('i').length, 0);
        const s = document.createElement('script'); s.textContent = 'document.write("<s>en linea</s>")'; document.body.appendChild(s);
        eq(document.body.innerHTML, '<s>en linea</s>');
        "#,
    );
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn document_open_antes_de_la_carga_al_irse_y_con_tres_argumentos() {
    let html = "<!DOCTYPE html><body><script>window.cargas = 0;\
        document.addEventListener('DOMContentLoaded', () => { document.open(); document.write('<p id=nuevo>'); addEventListener('load', () => cargas++); });\
        </script></body>";
    let (mut w, sh) = load(html, &[], &[], &[]);
    // La carga del documento anterior ya no se avisa: la del nuevo llega al cerrarlo.
    check(
        &mut w,
        r#"
        eq(cargas, 0);
        eq(document.readyState, 'loading');
        document.close();
        eq(cargas, 1);
        // Con tres argumentos abre una ventana de verdad, aunque la pagina haya cambiado `open`.
        window.open = () => { throw new Error('la de la pagina'); };
        eq(document.open('otra.html', 'marco', 'noopener'), null);
        let e;
        try { document.implementation.createHTMLDocument('').open('a', 'b', 'c'); } catch (x) { e = x.name; }
        eq(e, 'InvalidAccessError');
        eq(!!document.getElementById('nuevo'), true);
        addEventListener('unload', () => { document.open(); document.write('<i>adios</i>'); });
        "#,
    );
    assert_eq!(
        sh.navigations.borrow().iter().map(|n| (n.url.clone(), n.target.clone())).collect::<Vec<_>>(),
        [("https://example.test/otra.html".into(), "marco".into())]
    );
    w.unload(std::time::Duration::from_secs(10), true);
    let doc = w.document();
    assert!(doc.element_by_id("nuevo").is_some(), "{:?}", errors(&sh));
    assert!(errors(&sh).is_empty(), "{:?}", errors(&sh));
}

#[test]
fn la_csp_de_un_meta_escrito_rige_lo_que_sigue() {
    let (mut w, sh) = load("<!DOCTYPE html><body></body>", &[], &[], &[]);
    check(
        &mut w,
        r#"
        document.write('<!DOCTYPE html><head><meta http-equiv=content-security-policy content="script-src \'none\'"></head><body><scr' + 'ipt>window.tras = 1</scr' + 'ipt><p id=p onclick="window.tras = 2">x</p>');
        document.getElementById('p').click();
        eq(window.tras, undefined);
        "#,
    );
    assert!(errors(&sh).iter().any(|e| e.contains("Content Security Policy")), "{:?}", errors(&sh));
}

#[test]
fn un_meta_de_csp_puesto_por_un_script_rige_desde_ese_momento() {
    let (mut w, sh) = load("<!DOCTYPE html><head></head><body></body>", &[], &[], &[]);
    check(
        &mut w,
        r#"
        window.meta = (content, donde, equiv) => {
            const m = document.createElement('meta');
            if (equiv !== null) m.httpEquiv = equiv || 'Content-Security-Policy';
            if (content !== null) m.content = content;
            (donde || document.head).appendChild(m);
            return m;
        };
        window.evalua = () => { try { new Function(''); return true; } catch (e) { return e.name; } };
        const todo = "default-src 'none'; script-src 'unsafe-inline'";
        // Fuera de un <head> del documento no cuenta: en el cuerpo, en una sombra, suelto, en
        // otro documento; tampoco sin `content` ni la de solo aviso.
        meta(todo, document.body);
        const d = document.createElement('div'); document.head.appendChild(d); meta(todo, d.attachShadow({ mode: 'open' }));
        meta(todo, document.createElement('head'));
        meta(todo, document.implementation.createHTMLDocument('').head);
        meta(null);
        meta(todo, null, 'Content-Security-Policy-Report-Only');
        eq(evalua(), true);
        // `http-equiv` puesto despues.
        window.conexion = meta("connect-src 'none'", null, null);
        fetch('/antes');
        conexion.httpEquiv = 'content-security-policy';
        fetch('/despues').catch(e => window.negada = e.name);
        const x = new XMLHttpRequest(); x.open('GET', '/xhr'); x.send();
        eq(evalua(), true);
        // `content` puesto despues; quitar el meta no la retira.
        const m = meta(null);
        m.content = "script-src 'unsafe-inline'";
        eq(evalua(), 'EvalError');
        m.remove();
        eq(evalua(), 'EvalError');
        "#,
    );
    let urls: Vec<String> = sh.fetches.borrow().iter().map(|f| f.1.url.clone()).collect();
    assert_eq!(urls, ["https://example.test/antes"]);
    check(&mut w, "eq(window.negada, 'TypeError')");
    check(
        &mut w,
        r#"
        // Con innerHTML, y lo que ya se inserto en el cuerpo al pasarlo a <head>.
        const inserta = t => { const s = document.createElement('script'); s.textContent = t; document.body.appendChild(s); };
        const p = document.createElement('p'); document.body.appendChild(p);
        document.head.innerHTML = '<meta http-equiv=content-security-policy content="script-src-attr \'none\'">';
        p.setAttribute('onclick', 'window.pulsado = 1'); p.click();
        eq(window.pulsado, undefined);
        inserta('window.uno = 1'); eq(window.uno, 1);
        const fuera = meta("script-src-elem 'none'", document.body);
        inserta('window.dos = 1'); eq(window.dos, 1);
        document.head.appendChild(fuera);
        inserta('window.tres = 1'); eq(window.tres, undefined);
        "#,
    );
}

/// Donde esta, segun su pila, la primera linea de la pila guardada en `name`.
fn at(w: &mut rsm_webapi::Window, name: &str) -> String {
    js(w, &format!("{name}.split('\\n')[1].trim()"))
}

#[test]
fn las_pilas_de_un_guion_en_linea_cuentan_desde_el_documento() {
    // Como Chrome: lineas y columnas del documento (la columna, solo en la primera linea del
    // guion); lo escrito con `document.write` y lo que inserta otro guion, desde su principio.
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body>\r\n<p>\u{e9}\u{1F600}<script>window.a = new Error().stack;</script>\r\n<script>\r\n\r\n  window.b = new Error().stack;\r\n</script>\n\
         <script type=module>\nwindow.c = new Error().stack;\n</script>\n\
         <script>document.write('<scr' + 'ipt>window.d = new Error().stack;</scr' + 'ipt>');\nconst s = document.createElement('script'); s.text = 'window.e = new Error().stack'; document.body.append(s);</script>",
        WindowOptions { url: "https://example.test/p".into(), ..Default::default() },
    );
    w.run_tasks(20);
    let p = "at https://example.test/p";
    // `<p>`, la e, los dos de la cara y `<script>` van antes: 14 columnas.
    assert_eq!(at(&mut w, "a"), format!("{p}:2:26"));
    assert_eq!(at(&mut w, "b"), format!("{p}:5:14"));
    assert_eq!(at(&mut w, "c"), format!("{p}:8:12"));
    assert_eq!(at(&mut w, "d"), format!("{p}:1:12"));
    assert_eq!(at(&mut w, "e"), format!("{p}:1:12"));
}

#[test]
fn source_url_nombra_el_guion_y_cuenta_desde_el() {
    let (mut w, _) = window_with(
        "<!DOCTYPE html><body>\n<p>\n<script>\nwindow.a = new Error().stack;\n//# sourceURL=https://s.test/a.js?v=1\n</script>\n\
         <script>window.b = new Error().stack;\n//# sourceURL=dos palabras\n</script>",
        WindowOptions { url: "https://example.test/p".into(), ..Default::default() },
    );
    js(
        &mut w,
        "window.c = eval('new Error().stack\\n//@ sourceURL=viejo.js');
         window.d = new Function('return new Error().stack\\n//# sourceURL=f.js')();
         window.e = eval('const x = \"//# sourceURL=no.js\"; new Error().stack'); 1",
    );
    assert_eq!(at(&mut w, "a"), "at https://s.test/a.js?v=1:2:12");
    assert_eq!(at(&mut w, "b"), "at https://example.test/p:7:20");
    assert!(at(&mut w, "c").starts_with("at viejo.js:1:"), "{}", at(&mut w, "c"));
    assert!(at(&mut w, "d").contains("f.js:3:"), "{}", at(&mut w, "d"));
    assert!(!at(&mut w, "e").contains("no.js"), "{}", at(&mut w, "e"));
}
