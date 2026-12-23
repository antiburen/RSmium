//! Fase 6: red y datos.
#![forbid(unsafe_code)]

mod common;
use common::*;
use rsm_webapi::*;

fn respond(w: &mut Window, id: RequestId, status: u16, ct: &str, body: &[u8]) {
    let head = ResponseHead {
        url: "https://example.test/api".into(),
        status,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), ct.into()), ("X-Uno".into(), "1".into())],
        response_type: "basic".into(),
        redirected: false,
    };
    w.fetch_response(id, &head);
    let (a, b) = body.split_at(body.len() / 2);
    w.fetch_data(id, a);
    w.fetch_data(id, b);
    w.fetch_finished(id, true);
}

#[test]
fn fetch_y_respuestas() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        fetch('api?x=1', { method: 'post', body: JSON.stringify({ a: 1 }), headers: { 'X-Mio': 'v', 'Cookie': 'robada' } })
          .then(r => { log.push(r.status + ':' + r.ok + ':' + r.headers.get('x-uno') + ':' + r.url); return r.json(); })
          .then(j => log.push('json:' + j.k));
        fetch('https://example.test/stream').then(async r => { const rd = r.body.getReader(); let n = 0; for (;;) { const x = await rd.read(); if (x.done) break; n += x.value.length; } log.push('stream:' + n); });
        const ac = new AbortController(); fetch('/lento', { signal: ac.signal }).catch(e => log.push('abort:' + e.name)); ac.abort();
        fetch('data:text/plain;base64,aG9sYQ==').then(r => r.text()).then(t => log.push('data:' + t));
        fetch('ftp://x/').catch(e => log.push('ftp:' + e.name));
        fetch('/falla').catch(e => log.push('red:' + e.message));
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    assert_eq!(reqs.len(), 4);
    let (id0, r0) = &reqs[0];
    assert_eq!(r0.url, "https://example.test/dir/api?x=1");
    assert_eq!(r0.method, "POST");
    assert!(r0.headers.iter().any(|h| h.0 == "x-mio"));
    assert!(!r0.headers.iter().any(|h| h.0 == "cookie"), "cabecera prohibida descartada");
    assert_eq!(r0.body.as_deref(), Some(&b"{\"a\":1}"[..]));
    assert_eq!(sh.aborted.borrow().as_slice(), [reqs[2].0]);
    respond(&mut w, *id0, 200, "application/json", b"{\"k\":7}");
    respond(&mut w, reqs[1].0, 200, "text/plain", &[b'z'; 1000]);
    w.fetch_finished(reqs[3].0, false);
    w.run_tasks(10);
    js(&mut w, "1");
    let log = js(&mut w, "log.sort().join('|')");
    assert_eq!(log, "200:true:1:https://example.test/api|abort:AbortError|data:hola|ftp:TypeError|json:7|red:Failed to fetch|stream:1000");
}

#[test]
fn request_response_headers() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const h = new Headers({ 'B': '2', 'a': ' 1 ' }); h.append('a', 'x'); eq(h.get('A'), '1, x'); eq([...h.keys()].join(), 'a,b');
        h.set('c', '3'); h.delete('b'); assert(!h.has('b')); throws(() => h.append('mal nombre', 'v'), 'TypeError');
        const r = new Request('/x', { method: 'put', body: 'abc', headers: h }); eq(r.method, 'PUT'); eq(r.url, 'https://example.test/x'); eq(r.headers.get('c'), '3');
        throws(() => new Request('/x', { method: 'TRACE' }), 'TypeError');
        throws(() => new Request('/x', { body: 'b' }), 'TypeError');
        const res = new Response('{"v":2}', { status: 201, headers: { 'content-type': 'application/json' } });
        eq(res.status, 201); eq(res.ok, true); eq(res.headers.get('content-type'), 'application/json');
        throws(() => new Response('', { status: 99 }), 'RangeError');
        throws(() => Response.error().headers.set('a', 'b'), 'TypeError');
        eq(Response.redirect('/a', 301).headers.get('location'), 'https://example.test/a');
        window.p = Promise.all([res.clone().json(), res.text(), Response.json({ q: 1 }).json(), new Blob(['xy'], { type: 'Text/Plain' }).text()]).then(v => window.res = v[0].v + v[1] + v[2].q + v[3]);
        "#,
    );
    js(&mut w, "1");
    assert_eq!(js(&mut w, "res"), "2{\"v\":2}1xy");
}

#[test]
fn xhr() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const x = new XMLHttpRequest(); window.x = x;
        x.onreadystatechange = () => log.push('rs' + x.readyState);
        x.onload = () => log.push('load:' + x.status + ':' + x.responseText + ':' + x.getResponseHeader('x-uno'));
        x.onloadend = () => log.push('end');
        x.open('GET', '/datos'); x.setRequestHeader('X-A', '1'); x.send();
        try { new XMLHttpRequest().open('GET', '/', false); } catch (e) { log.push(e.name); }
        const j = new XMLHttpRequest(); j.responseType = 'json'; j.onload = () => log.push('json:' + j.response.n); j.open('GET', 'data:application/json,%7B%22n%22%3A5%7D'); j.send();
        "#,
    );
    let id = sh.fetches.borrow()[0].0;
    respond(&mut w, id, 200, "text/plain", b"hola mundo");
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert_eq!(log, "rs1|InvalidAccessError|rs2|rs3|rs3|rs4|load:200:hola mundo:1|end|json:5");
}

#[test]
fn datos() {
    let (mut w, _) = window();
    check(
        &mut w,
        r#"
        const u = new URL('../a/b?c=1#d', 'https://h.test/x/y'); eq(u.href, 'https://h.test/a/b?c=1#d'); eq(u.searchParams.get('c'), '1');
        u.searchParams.append('e', 'f g'); eq(u.search, '?c=1&e=f+g'); u.search = '?z=9'; eq(u.searchParams.get('z'), '9');
        throws(() => new URL('nada'), 'TypeError'); eq(URL.canParse('https://ok'), true); eq(URL.parse('mal'), null);
        const sp = new URLSearchParams({ b: '2', a: '1' }); sp.sort(); eq(sp.toString(), 'a=1&b=2'); eq([...sp].length, 2); eq(sp.size, 2);
        eq(new URLSearchParams([['x', '1'], ['x', '2']]).getAll('x').join(), '1,2');
        const b = new Blob(['ab', new Uint8Array([99]), new Blob(['d'])]); eq(b.size, 4); eq(b.slice(1, -1).size, 2);
        const f = new File(['x'], 'n.txt', { type: 'text/plain', lastModified: 5 }); eq(f.name, 'n.txt'); eq(f.lastModified, 5); assert(f instanceof Blob);
        const fd = new FormData(); fd.append('a', '1'); fd.append('f', f); fd.set('a', '2'); eq(fd.get('a'), '2'); eq(fd.get('f').name, 'n.txt'); eq([...fd.keys()].join(), 'a,f');
        const te = new TextEncoder(); const bytes = te.encode('ñ€'); eq(bytes.length, 5); eq(new TextDecoder().decode(bytes), 'ñ€');
        const dst = new Uint8Array(3); const r = te.encodeInto('añb', dst); eq(r.read, 2); eq(r.written, 3);
        throws(() => new TextDecoder('utf-8', { fatal: true }).decode(new Uint8Array([0xff])), 'TypeError');
        eq(new TextDecoder('windows-1252').decode(new Uint8Array([0x80])), '€'); eq(new TextDecoder('latin1').encoding, 'windows-1252');
        eq(new TextDecoder(' \t\n\f\rutf8 ').encoding, 'utf-8');
        for (const bad of ['\vutf-8', 'utf-8\v', '\u00a0utf-8', 'utf-8\u3000', '\u0085utf-8']) throws(() => new TextDecoder(bad), 'RangeError');
        const td = new TextDecoder(); eq(td.decode(new Uint8Array([0xe2, 0x82]), { stream: true }) + td.decode(new Uint8Array([0xac])), '€');
        const ou = URL.createObjectURL(b); assert(ou.startsWith('blob:https://example.test/'));
        const fr = new FileReader(); fr.onload = () => window.fr = fr.result; fr.readAsDataURL(new Blob(['hi'], { type: 'text/plain' }));
        const rs = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } });
        window.rsOut = []; (async () => { for await (const v of rs) rsOut.push(v); })();
        "#,
    );
    w.run_tasks(10);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "fr + ' ' + rsOut.join()"), "data:text/plain;base64,aGk= 1,2");
}

#[test]
fn almacenamiento_y_cookies() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        localStorage.setItem('a', '1'); eq(localStorage.getItem('a'), '1'); eq(localStorage.a, '1'); localStorage.b = 2; eq(localStorage.length, 2);
        eq(localStorage.key(0), 'a'); delete localStorage.a; eq(localStorage.getItem('a'), null); sessionStorage.x = 'y'; eq(sessionStorage.x, 'y');
        throws(() => localStorage.setItem('big', 'x'.repeat(10000)), 'QuotaExceededError');
        eq(Object.keys(localStorage).join(), 'b');
        // Una clave con el nombre de un metodo no lo tapa (asi lo dejan algunos scripts de prensa).
        sessionStorage.getItem = 'x'; sessionStorage.setItem('key', 'k'); eq(typeof sessionStorage.getItem, 'function');
        eq(sessionStorage.getItem('getItem'), 'x'); eq(typeof sessionStorage.key, 'function'); eq(sessionStorage.getItem('key'), 'k');
        sessionStorage.clear();
        document.cookie = 'k=v; Path=/'; document.cookie = 'z=1'; eq(document.cookie, 'k=v; z=1');
        document.cookie = 'mal=\u0001';
        "#,
    );
    assert_eq!(sh.cookies.borrow().len(), 2);
    assert_eq!(sh.local.borrow().get("b").map(String::as_str), Some("2"));
}

#[test]
fn origen_opaco_sin_almacenamiento() {
    let (mut w, _) = window_with("<p>x</p>", WindowOptions { url: "data:text/html,x".into(), ..Default::default() });
    check(&mut w, "throws(() => localStorage, 'SecurityError'); throws(() => document.cookie, 'SecurityError');");
}

#[test]
fn flujos_de_escritura_y_transformacion() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        throws(() => new WritableStream({ type: 'bytes' }), 'RangeError'); throws(() => new TransformStream({ readableType: 'x' }), 'RangeError');
        eq(Object.prototype.toString.call(new TransformStream()), '[object TransformStream]'); eq(new TextDecoderStream('latin1').encoding, 'windows-1252');
        window.log = [];
        const got = []; const ws = new WritableStream({ write(c) { got.push(c); }, close() { log.push('cerrado:' + got.join('')); } });
        const wr = ws.getWriter(); assert(ws.locked); throws(() => ws.getWriter(), 'TypeError'); wr.write('a'); wr.write('b'); wr.close();
        const up = new TransformStream({ transform(c, ctl) { ctl.enqueue(c.toUpperCase()); }, flush(ctl) { ctl.enqueue('!'); } });
        const src = new ReadableStream({ start(c) { c.enqueue('x'); c.enqueue('y'); c.close(); } });
        (async () => { let s = ''; for await (const v of src.pipeThrough(up)) s += v; log.push('mayus:' + s); })();
        const bad = new WritableStream({ write() { throw new Error('no'); } });
        new ReadableStream({ start(c) { c.enqueue(1); } }).pipeTo(bad).catch(e => log.push('error:' + e.message));
        const [t1, t2] = new ReadableStream({ start(c) { c.enqueue(1); c.enqueue(2); c.close(); } }).tee();
        (async () => { let a = 0, b = 0; for await (const v of t1) a += v; for await (const v of t2) b += v; log.push('tee:' + a + ',' + b); })();
        const bytes = new ReadableStream({ start(c) { c.enqueue('añ'); c.enqueue('\ud83d'); c.enqueue('\ude00'); c.close(); } }).pipeThrough(new TextEncoderStream());
        (async () => { let n = 0; for await (const v of bytes) n += v.length; log.push('bytes:' + n); })();
        fetch('trozos').then(async r => { const rd = r.body.pipeThrough(new TextDecoderStream()).getReader(); let s = ''; for (;;) { const { done, value } = await rd.read(); if (done) break; s += value; } log.push('texto:' + s); });
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    // El euro queda partido entre los dos trozos.
    respond(&mut w, reqs[0].0, 200, "text/plain", "a€b".as_bytes());
    w.run_tasks(10);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "bytes:7|cerrado:ab|error:no|mayus:XY!|tee:3,3|texto:a€b");
}

#[test]
fn clonar_una_respuesta_que_aun_llega() {
    // Muchas bibliotecas (Apollo, medidores de rendimiento) clonan la respuesta en cuanto
    // llega la cabecera y leen las dos copias.
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        fetch('api').then(r => { const c = r.clone(); const d = c.clone();
          c.json().then(j => log.push('copia:' + j.k)); r.text().then(t => log.push('original:' + t)); d.arrayBuffer().then(b => log.push('otra:' + b.byteLength)); });
        const ac = new AbortController();
        fetch('lento', { signal: ac.signal }).then(r => { const c = r.clone(); window.ac = ac; c.text().catch(e => log.push('abortada:' + e.name)); });
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    let head = ResponseHead {
        url: "https://example.test/api".into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        response_type: "basic".into(),
        redirected: false,
    };
    w.fetch_response(reqs[0].0, &head);
    w.fetch_response(reqs[1].0, &head);
    w.run_tasks(10);
    w.fetch_data(reqs[0].0, b"{\"k\":");
    js(&mut w, "ac.abort(); 1");
    w.fetch_data(reqs[0].0, b"7}");
    w.fetch_finished(reqs[0].0, true);
    w.run_tasks(10);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "abortada:AbortError|copia:7|original:{\"k\":7}|otra:7");
}

/// Mirar `body` no gasta el cuerpo: YouTube comprueba `r.body && r.body.getReader` y luego clona la
/// respuesta para leer el primer trozo y despues la lee por un lector. Antes `clone()` lanzaba
/// "body is already used" y la pagina del video salia como "Conectate a Internet".
#[test]
fn mirar_body_no_gasta_la_respuesta() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        fetch('api').then(async r => {
          log.push('used:' + r.bodyUsed + ':' + typeof r.body.getReader + ':' + r.bodyUsed);
          const h = r.clone().body.getReader();
          const first = await h.read();
          h.cancel();
          log.push('primero:' + first.value[0]);
          const x = r.body.getReader(); let n = 0;
          for (;;) { const c = await x.read(); if (c.done) break; n += c.value.length; }
          log.push('todo:' + n + ':' + r.bodyUsed);
          try { r.clone(); } catch (e) { log.push('clon:' + e.name); }
        });
        fetch('otra').then(r => { r.body; return r.json(); }).then(j => log.push('json:' + j[0].k));
        fetch('tercera').then(r => { r.body; const c = r.clone(); return Promise.all([c.text(), r.text()]); }).then(v => log.push('dos:' + v.join('+')));
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    let head = ResponseHead {
        url: "https://example.test/api".into(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), "application/json".into())],
        response_type: "basic".into(),
        redirected: false,
    };
    for (id, _) in &reqs {
        w.fetch_response(*id, &head);
    }
    w.run_tasks(10);
    js(&mut w, "1");
    for (id, _) in &reqs {
        w.fetch_data(*id, b"[{\"k\":");
        w.fetch_data(*id, b"7}]");
        w.fetch_finished(*id, true);
    }
    w.run_tasks(20);
    js(&mut w, "1");
    w.run_tasks(20);
    assert_eq!(js(&mut w, "log.sort().join('|')"), "clon:TypeError|dos:[{\"k\":7}]+[{\"k\":7}]|json:7|primero:91|todo:9:true|used:false:function:false");
}

#[test]
fn mirar_body_no_consume_la_respuesta() {
    // Apollo comprueba `response.body` antes de leer con `text()`: mirar el flujo no lo gasta.
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        fetch('api').then(r => { log.push('usado:' + r.bodyUsed + ':' + (typeof r.body.getReader)); return r.text().then(t => log.push('texto:' + t + ':' + r.bodyUsed)); }).catch(e => log.push('error:' + e.message));
        fetch('otra').then(r => { const rd = r.body.getReader(); log.push('leido:' + r.bodyUsed); return r.text(); }).catch(e => log.push('bloqueado:' + e.name));
        "#,
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    for (id, _) in &reqs {
        respond(&mut w, *id, 200, "text/plain", b"hola mundo");
    }
    w.run_tasks(20);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "log.sort().join('|')"), "bloqueado:TypeError|leido:false|texto:hola mundo:true|usado:false:function");
}

/// Regresion: `new Response(readableStream)` (lo que hace el cargador de archivos de three.js
/// para medir el progreso) lee el flujo; antes el cuerpo era el texto "[object ReadableStream]".
#[test]
fn response_from_readable_stream() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.out = [];
        fetch('modelo.glb').then(r => {
          const reader = r.body.getReader();
          const s = new ReadableStream({ start(c) { (function pump() { reader.read().then(({ done, value }) => { if (done) { c.close(); return; } c.enqueue(value); pump(); }); })(); } });
          return new Response(s);
        }).then(r => r.arrayBuffer()).then(b => { const u = new Uint8Array(b); out.push(u.length + ':' + u[0] + ',' + u[255]); });
        const u = new Uint8Array([1, 2, 3]);
        new Response(new ReadableStream({ start(c) { c.enqueue(u); c.close(); } })).text().then(t => out.push('texto:' + t.length));
        "#,
    );
    let id = sh.fetches.borrow()[0].0;
    let bytes: Vec<u8> = (0..=255u8).collect();
    respond(&mut w, id, 200, "model/gltf-binary", &bytes);
    w.run_tasks(20);
    js(&mut w, "1");
    assert_eq!(js(&mut w, "out.sort().join('|')"), "256:0,255|texto:3");
}

/// Codificacion del documento: URL, formularios, `characterSet` y `TextDecoder` con las heredadas.
#[test]
fn codificaciones() {
    let html = r#"<!DOCTYPE html><form action="/enviar" method=get><input name=q value="日本"><input type=hidden name=_charset_><input name=e value="&#x1F600;"></form>
        <form id=u action="/enviar" accept-charset="bogus utf-8"><input name=q value="日"></form>
        <form id=m action="/enviar" method=post enctype="multipart/form-data"><input name=q value="日"></form>"#;
    let (mut w, sh) = window_with(html, WindowOptions { url: "https://example.test/dir/page.html".into(), charset: "Shift_JIS".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        eq(document.characterSet, 'Shift_JIS'); eq(document.charset, 'Shift_JIS'); eq(document.inputEncoding, 'Shift_JIS');
        const a = document.createElement('a'); a.href = 'https://example.com/?日\u{1F600}#日';
        eq(a.search, '?%93%FA%26%23128512%3B'); eq(a.hash, '#%E6%97%A5');
        // TextDecoder: heredadas, fatal y BOM.
        eq(new TextDecoder('shift_jis').decode(new Uint8Array([0x93, 0xfa, 0x96, 0x7b])), '日本');
        eq(new TextDecoder('euc-kr').encoding, 'euc-kr'); eq(new TextDecoder('gb2312').encoding, 'gbk');
        throws(() => new TextDecoder('big5', { fatal: true }).decode(new Uint8Array([0x81, 0x20])), 'TypeError');
        const sj = new TextDecoder('shift_jis'); eq(sj.decode(new Uint8Array([0x93]), { stream: true }) + sj.decode(new Uint8Array([0xfa])), '日');
        eq(new TextDecoder().decode(new Uint8Array([0xef, 0xbb, 0xbf, 0x41])), 'A');
        eq(new TextDecoder('utf-8', { ignoreBOM: true }).decode(new Uint8Array([0xef, 0xbb, 0xbf, 0x41])), '\ufeffA');
        eq(new TextDecoder('utf-16be').decode(new Uint8Array([0xfe, 0xff, 0, 0x41])), 'A');
        const td = new TextDecoder('utf-8', { fatal: true });
        throws(() => td.decode(new Uint8Array([0xff, 0x41]), { stream: true }), 'TypeError'); eq(td.decode(new Uint8Array([0x41])), 'A');
        "#,
    );
    check(&mut w, "document.forms[0].submit();");
    check(&mut w, "document.getElementById('u').submit();");
    check(&mut w, "document.getElementById('m').submit();");
    let nav = sh.navigations.borrow();
    assert_eq!(nav[0].url, "https://example.test/enviar?q=%93%FA%96%7B&_charset_=Shift_JIS&e=%26%23128512%3B");
    assert_eq!(nav[1].url, "https://example.test/enviar?q=%E6%97%A5");
    let body = nav[2].body.as_deref().unwrap_or_default();
    assert!(body.windows(10).any(|w| w == b"q\"\r\n\r\n\x93\xFA\r\n"), "{}", String::from_utf8_lossy(body));
}

/// XHR decodifica el texto con el `charset` de la respuesta o de `overrideMimeType`; `fetch`, siempre UTF-8.
#[test]
fn texto_de_respuestas_con_charset() {
    let (mut w, sh) = window();
    check(
        &mut w,
        r#"
        window.out = [];
        const x = new XMLHttpRequest(); x.open('GET', '/a'); x.onload = () => out.push(x.responseText); x.send();
        const y = new XMLHttpRequest(); y.open('GET', '/b'); y.overrideMimeType('text/plain; charset=euc-kr'); y.onload = () => out.push(y.response); y.send();
        fetch('/c').then(r => r.text()).then(t => out.push(t));
        "#,
    );
    let ids: Vec<RequestId> = sh.fetches.borrow().iter().map(|f| f.0).collect();
    respond(&mut w, ids[0], 200, "text/plain; charset=Shift_JIS", b"\x93\xFA");
    respond(&mut w, ids[1], 200, "text/plain; charset=shift_jis", b"\xC7\xD1");
    respond(&mut w, ids[2], 200, "text/plain; charset=shift_jis", "日".as_bytes());
    w.run_tasks(10);
    assert_eq!(js(&mut w, "out.join(',')"), "日,한,日");
}

/// En cualquier codificacion del documento, lo que no se puede codificar en la consulta de una URL
/// sale como `%26%23NNNN%3B`: nunca como `&`, `#` o `=` sueltos que cambien la estructura de la URL.
#[test]
fn consulta_no_representable_no_cambia_la_url() {
    for charset in ["Shift_JIS", "EUC-JP", "ISO-2022-JP", "GBK", "gb18030", "Big5", "EUC-KR", "windows-1252", "KOI8-R", "x-user-defined"] {
        let (mut w, _) = window_with("<!DOCTYPE html>", WindowOptions { url: "https://example.test/".into(), charset: charset.into(), ..Default::default() });
        let r = js(
            &mut w,
            "const a = document.createElement('a'); a.href = 'https://h.test/p?a=\\u{1F600}\\u{10FFFF}&b=\\u{E5E5}#f'; [a.pathname, a.search, a.hash, new URLSearchParams(a.search).get('b') === null ? 'sin b' : 'con b'].join(' ')",
        );
        let (path, rest) = r.split_once(' ').unwrap();
        let (search, rest) = rest.split_once(' ').unwrap();
        assert_eq!(path, "/p", "{charset}");
        // gb18030 lo codifica todo salvo U+E5E5.
        if charset == "gb18030" {
            assert!(search.ends_with("&b=%26%2358853%3B"), "{charset}: {search}");
        } else {
            assert!(search.starts_with("?a=%26%23128512%3B%26%231114111%3B&b="), "{charset}: {search}");
        }
        assert_eq!(search.matches('&').count(), 1, "{charset}: {search}");
        assert!(!search.contains('#') && !search[1..].contains('?'), "{charset}: {search}");
        assert_eq!(rest, "#f con b", "{charset}");
    }
}

/// En un documento ISO-2022-JP, los caracteres que si caben (cuyos bytes JIS incluyen `&` y `=`)
/// salen escapados enteros en la consulta: la URL no gana parametros.
#[test]
fn consulta_iso_2022_jp_no_gana_parametros() {
    let (mut w, _) = window_with("<!DOCTYPE html>", WindowOptions { url: "https://example.test/".into(), charset: "ISO-2022-JP".into(), ..Default::default() });
    let r = js(
        &mut w,
        "const a = document.createElement('a'); a.href = '/p?q=x\u{3b1}\u{8972}&r=1'; a.search + ' ' + [...new URLSearchParams(a.search).keys()].join(',')",
    );
    assert_eq!(r, "?q=x%1B%24%42%26%41%3D%31%1B%28%42&r=1 q,r");
    // Tras `¥` o `‾` (estado Roman de ISO-2022-JP) los parametros del autor se conservan.
    for c in ["\u{a5}", "\u{203e}"] {
        let r = js(
            &mut w,
            &format!(
                "(() => {{ const b = document.createElement('a'); b.href = '/b?a={c}&b=1'; return [...new URLSearchParams(b.search).keys()].join(',') + ' ' + new URLSearchParams(b.search).get('b') }})()"
            ),
        );
        assert!(r.starts_with("a,b "), "{c}: {r}");
    }
}

/// La codificacion del documento solo vale donde el estandar la pide: `WebSocket`, `sendBeacon`,
/// `fetch`, `Request` y `URL` codifican la consulta en UTF-8; `EventSource` y los enlaces, en la
/// del documento.
#[test]
fn consultas_en_utf8_o_en_la_codificacion_del_documento() {
    let (mut w, sh) =
        window_with("<!DOCTYPE html>", WindowOptions { url: "https://example.test/".into(), charset: "windows-1252".into(), ..Default::default() });
    check(
        &mut w,
        r#"
        eq(new WebSocket('wss://example.test/s?€').url, 'wss://example.test/s?%E2%82%AC');
        eq(new Request('/r?€').url, 'https://example.test/r?%E2%82%AC');
        eq(new URL('/u?€', location.href).href, 'https://example.test/u?%E2%82%AC');
        eq(new EventSource('/e?€').url, 'https://example.test/e?%80');
        const a = document.createElement('a'); a.href = '/a?€'; eq(a.href, 'https://example.test/a?%80');
        navigator.sendBeacon('/b?€', 'x'); fetch('/f?€');
        "#,
    );
    w.run_tasks(5);
    let urls: Vec<String> = sh.fetches.borrow().iter().map(|f| f.1.url.clone()).collect();
    assert!(urls.iter().any(|u| u == "https://example.test/b?%E2%82%AC"), "{urls:?}");
    assert!(urls.iter().any(|u| u == "https://example.test/f?%E2%82%AC"), "{urls:?}");
    assert!(sh.ws.borrow().iter().any(|u| u.contains("s?%E2%82%AC")), "{:?}", sh.ws.borrow());
}

/// Un `ReadableStream` como cuerpo, tambien el de un `Request` pasado como init
/// (`fetch(url, new Request(...))`): como Chrome, sin `duplex: 'half'` es un TypeError y con el no
/// se sube (Chrome solo sube flujos por HTTP/2). Antes se mandaba el texto «[object ReadableStream]».
#[test]
fn stream_bodies_like_chrome() {
    let (mut w, sh) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        const st = () => new ReadableStream({ start(c) { c.enqueue(new Uint8Array([9])); c.close(); } });
        const t = (n, f) => { try { log.push(n + ' ' + f()); } catch (e) { log.push(n + ' ' + e.name + ': ' + e.message); } };
        t('sin-duplex', () => new Request('/x', { method: 'POST', body: st() }) && 'creado');
        t('full', () => new Request('/x', { method: 'POST', body: st(), duplex: 'full' }) && 'creado');
        t('half', () => new Request('/x', { method: 'POST', body: st(), duplex: 'half' }).duplex);
        t('propiedad', () => new Request('/x').duplex);
        fetch('/init', new Request('/init', { method: 'POST', body: 'abc' })).then(() => log.push('init enviado'), e => log.push('init ' + e.name + ': ' + e.message));
        fetch('/flujo', { method: 'POST', body: st() }).then(() => log.push('flujo enviado'), e => log.push('flujo ' + e.name));
        fetch(new Request(new Request('/copia', { method: 'POST', body: 'abc' })));
        "#,
    );
    w.run_tasks(10);
    let log = js(&mut w, "log.join('|')");
    assert_eq!(
        log,
        "sin-duplex TypeError: Failed to construct 'Request': The `duplex` member must be specified for a request with a streaming body|\
         full TypeError: Failed to construct 'Request': Failed to read the 'duplex' property from 'RequestInit': The provided value 'full' is not a valid enum value of type RequestDuplex.|\
         half half|propiedad half|init TypeError: Failed to fetch|flujo TypeError"
    );
    let reqs: Vec<(RequestId, FetchRequest)> = sh.fetches.borrow().clone();
    assert_eq!(reqs.len(), 1, "solo sale la copia: {:?}", reqs.iter().map(|r| &r.1.url).collect::<Vec<_>>());
    assert_eq!(reqs[0].1.url, "https://example.test/copia");
    assert_eq!(reqs[0].1.body.as_deref(), Some(&b"abc"[..]));
}

/// La prueba de cuerpos en flujo que hace axios al cargarse: `request.body` es el flujo dado, que
/// se puede cancelar sin errores ni rechazos sueltos.
#[test]
fn stream_request_body_is_the_given_stream() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        window.log = [];
        addEventListener('unhandledrejection', e => log.push('rechazo ' + e.reason));
        const s = new ReadableStream();
        let asked = false;
        const r = new Request('/x', { body: s, method: 'POST', get duplex() { asked = true; return 'half'; } });
        log.push(asked + ' ' + (r.body === s) + ' ' + r.headers.has('content-type'));
        r.body.cancel().then(() => log.push('cancelado'), e => log.push('error ' + e));
        "#,
    );
    w.run_tasks(10);
    assert_eq!(js(&mut w, "log.join('|')"), "true true false|cancelado");
}

/// Los miembros de `Window` son propios del global (WebIDL, [Global]), como en Chrome: las paginas
/// leen sus descriptores de `window`.
#[test]
fn window_members_are_own_properties() {
    let (mut w, _) = window();
    js(
        &mut w,
        r#"
        const d = n => Object.getOwnPropertyDescriptor(window, n);
        window.log = [];
        log.push(['closed', 'document', 'name', 'onclick', 'innerWidth', 'location'].every(n => typeof d(n).get === 'function'));
        log.push(typeof d('alert').value + ' ' + Object.getOwnPropertyNames(Window.prototype).join());
        log.push(d('closed').get.call(window) + ' ' + window.hasOwnProperty('indexedDB'));
        log.push(['window', 'document', 'location', 'top'].every(n => !d(n).configurable) && d('closed').configurable && d('setTimeout').enumerable);
        window.closed = true;
        log.push(window.closed);
        (function () { 'use strict'; try { window.closed = true; } catch (e) { log.push(e.name); } })();
        "#,
    );
    js(&mut w, "var closed = 7; var innerWidth = 5; var name = 3; function focus() { return 'propia'; } function close() { return 'mia'; }");
    // `let` de un nombre que el global no deja sustituir es un error al evaluar el script.
    assert!(w.eval("let top = 1;", "prueba.js").is_err_and(|e| e.contains("SyntaxError")));
    assert_eq!(
        js(&mut w, "log.join('|') + '|' + closed + ' ' + innerWidth + ' ' + typeof name + ' ' + focus() + ' ' + close()"),
        "true|function constructor|false true|true|false|TypeError|false 5 string propia mia"
    );
}

#[test]
fn write_in_secondary_documents() {
    let (mut w, _) = window();
    let r = js(
        &mut w,
        "const d = document.implementation.createHTMLDocument('');
         d.open(); d.write('<head><title>t</title></head><body><p id=x>a'); d.write('b</p><script>var ran = 1<\\/script>'); d.close();
         const e = document.implementation.createHTMLDocument('old'); e.writeln('<b>z</b>');
         const p = new DOMParser().parseFromString('<i>q</i>', 'text/html'); p.open(); p.write('<u>w</u>'); p.close();
         const x = new DOMParser().parseFromString('<a/>', 'text/xml');
         const err = f => { try { f(); return 'ok' } catch (e) { return e.name } };
         [d.title, d.getElementById('x').textContent, d.body.firstChild.outerHTML, typeof ran, e.body.innerHTML, e.title === '', p.body.innerHTML,
          err(() => x.write('a')), err(() => x.open()), err(() => x.close()), document.body.innerHTML === ''].join('|')",
    );
    assert_eq!(r, "t|ab|<p id=\"x\">ab</p>|undefined|<b>z</b>\n|true|<u>w</u>|InvalidStateError|InvalidStateError|InvalidStateError|true");
}
