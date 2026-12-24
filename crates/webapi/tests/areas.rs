//! Separacion de las areas (WebGL, medios y MSE, WebCrypto): sus objetos guardan su estado con un
//! tipo propio que el nucleo no conoce. Un metodo de un area llamado con `this` (o con un
//! argumento) de otra area, de un objeto corriente o de otro realm da el mismo error que siempre,
//! nunca acepta el objeto ni entra en panico.
#![forbid(unsafe_code)]

mod common;
use common::*;

/// Ventana con WebGL, un marco en blanco (otro realm) y objetos de cada area en globales.
fn objetos() -> rsm_webapi::Window {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(0x9e3779b97f4a7c15), webgl: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, _) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    js(
        &mut w,
        r#"
        var O = {};
        const c = document.createElement('canvas'); document.body.appendChild(c);
        O.gl = c.getContext('webgl');
        O.buf = O.gl.createBuffer();
        O.prec = O.gl.getShaderPrecisionFormat(O.gl.VERTEX_SHADER, O.gl.HIGH_FLOAT);
        O.ext = O.gl.getExtension('OES_vertex_array_object');
        const v = document.createElement('video');
        O.ranges = v.buffered;
        O.track = v.addTextTrack('subtitles', 'a', 'es');
        O.tracks = v.textTracks;
        O.ms = new MediaSource();
        O.sbl = O.ms.sourceBuffers;
        O.plain = {};
        O.node = document.body;
        crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']).then(k => { O.key = k; });
        const f = document.createElement('iframe'); document.body.appendChild(f);
        const cw = f.contentWindow;
        const c2 = cw.document.createElement('canvas'); cw.document.body.appendChild(c2);
        O.gl2 = c2.getContext('webgl');
        O.ms2 = new cw.MediaSource();
        O.ranges2 = cw.document.createElement('video').buffered;
        cw.crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']).then(k => { O.key2 = k; });
        "#,
    );
    for _ in 0..200 {
        w.run_tasks(100);
        if js(&mut w, "!!(O.key && O.key2)") == "true" {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(js(&mut w, "!!(O.key && O.key2)"), "true", "claves de WebCrypto");
    w
}

/// Resultado de llamar a cada funcion con cada `this`: `ok` o `nombre: mensaje` del error.
const PRUEBA: &str = r#"
(function () {
  function get(P, n) { const d = Object.getOwnPropertyDescriptor(P, n); return d.get || d.value; }
  function set(P, n) { return Object.getOwnPropertyDescriptor(P, n).set; }
  const fns = {
    'gl.clear': [get(WebGLRenderingContext.prototype, 'clear'), [0]],
    'gl.drawingBufferWidth': [get(WebGLRenderingContext.prototype, 'drawingBufferWidth'), []],
    'prec.rangeMin': [get(WebGLShaderPrecisionFormat.prototype, 'rangeMin'), []],
    'ext.createVertexArrayOES': [get(Object.getPrototypeOf(O.ext), 'createVertexArrayOES'), []],
    'ranges.start': [get(TimeRanges.prototype, 'start'), [0]],
    'track.kind': [get(TextTrack.prototype, 'kind'), []],
    'track.mode=': [set(TextTrack.prototype, 'mode'), ['showing']],
    'tracks.length': [get(TextTrackList.prototype, 'length'), []],
    'ms.readyState': [get(MediaSource.prototype, 'readyState'), []],
    'sbl.length': [get(SourceBufferList.prototype, 'length'), []],
    'key.type': [get(CryptoKey.prototype, 'type'), []],
  };
  const out = ['gl2 -> ' + (O.gl2 === null ? 'null' : 'contexto'), 'ms2 -> ' + typeof O.ms2, 'key2 -> ' + typeof O.key2];
  for (const f in fns) {
    for (const t of ['gl', 'buf', 'prec', 'ext', 'ranges', 'track', 'tracks', 'ms', 'sbl', 'key', 'plain', 'node', 'gl2', 'ms2', 'ranges2', 'key2']) {
      let r;
      try { fns[f][0].apply(O[t], fns[f][1]); r = 'ok'; } catch (e) { r = e.name + ': ' + e.message; }
      out.push(f + ' ' + t + ' -> ' + r);
    }
  }
  // Argumentos de otra area.
  for (const t of ['buf', 'prec', 'ranges', 'track', 'ms', 'key', 'plain', 'gl2']) {
    let r;
    try { O.gl.bindBuffer(O.gl.ARRAY_BUFFER, O[t]); r = 'ok'; } catch (e) { r = e.name + ': ' + e.message; }
    out.push('gl.bindBuffer(arg) ' + t + ' -> ' + r);
    try { O.gl.uniform1f(O[t], 1); r = 'ok'; } catch (e) { r = e.name + ': ' + e.message; }
    out.push('gl.uniform1f(arg) ' + t + ' -> ' + r);
    try { URL.createObjectURL(O[t]); r = 'ok'; } catch (e) { r = e.name + ': ' + e.message; }
    out.push('URL.createObjectURL ' + t + ' -> ' + r);
    try { structuredClone(O[t]); r = 'ok'; } catch (e) { r = e.name; }
    out.push('structuredClone ' + t + ' -> ' + r);
  }
  return out.join('\n');
})()
"#;

#[test]
fn ningun_objeto_pasa_por_otra_area() {
    let mut w = objetos();
    let got = js(&mut w, PRUEBA);
    if std::env::var("RSM_AREAS_VER").is_ok() {
        eprintln!("{got}");
    }
    let got: Vec<&str> = got.lines().collect();
    let want: Vec<&str> = ESPERADO.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(got, want);
}

/// Medido antes de separar las areas (con las variantes de `ObjData` de cada una) y no debe
/// cambiar. El `MediaSource` y el `CryptoKey` del marco valen en la ventana: asi era. Desde que
/// los marcos en blanco tienen WebGL, como la ventana, `gl2` es un contexto suyo, que vale donde
/// vale un contexto y en ningun otro sitio (antes era `null`). `TextTrackList.length` aceptaba cualquier
/// `this` (devolvia 0); desde la revision de seguridad da `TypeError` como los demas.
const ESPERADO: &str = r#"
gl2 -> contexto
ms2 -> object
key2 -> object
gl.clear gl -> ok
gl.clear buf -> TypeError: Illegal invocation
gl.clear prec -> TypeError: Illegal invocation
gl.clear ext -> TypeError: Illegal invocation
gl.clear ranges -> TypeError: Illegal invocation
gl.clear track -> TypeError: Illegal invocation
gl.clear tracks -> TypeError: Illegal invocation
gl.clear ms -> TypeError: Illegal invocation
gl.clear sbl -> TypeError: Illegal invocation
gl.clear key -> TypeError: Illegal invocation
gl.clear plain -> TypeError: Illegal invocation
gl.clear node -> TypeError: Illegal invocation
gl.clear gl2 -> ok
gl.clear ms2 -> TypeError: Illegal invocation
gl.clear ranges2 -> TypeError: Illegal invocation
gl.clear key2 -> TypeError: Illegal invocation
gl.drawingBufferWidth gl -> ok
gl.drawingBufferWidth buf -> TypeError: Illegal invocation
gl.drawingBufferWidth prec -> TypeError: Illegal invocation
gl.drawingBufferWidth ext -> TypeError: Illegal invocation
gl.drawingBufferWidth ranges -> TypeError: Illegal invocation
gl.drawingBufferWidth track -> TypeError: Illegal invocation
gl.drawingBufferWidth tracks -> TypeError: Illegal invocation
gl.drawingBufferWidth ms -> TypeError: Illegal invocation
gl.drawingBufferWidth sbl -> TypeError: Illegal invocation
gl.drawingBufferWidth key -> TypeError: Illegal invocation
gl.drawingBufferWidth plain -> TypeError: Illegal invocation
gl.drawingBufferWidth node -> TypeError: Illegal invocation
gl.drawingBufferWidth gl2 -> ok
gl.drawingBufferWidth ms2 -> TypeError: Illegal invocation
gl.drawingBufferWidth ranges2 -> TypeError: Illegal invocation
gl.drawingBufferWidth key2 -> TypeError: Illegal invocation
prec.rangeMin gl -> TypeError: Illegal invocation
prec.rangeMin buf -> TypeError: Illegal invocation
prec.rangeMin prec -> ok
prec.rangeMin ext -> TypeError: Illegal invocation
prec.rangeMin ranges -> TypeError: Illegal invocation
prec.rangeMin track -> TypeError: Illegal invocation
prec.rangeMin tracks -> TypeError: Illegal invocation
prec.rangeMin ms -> TypeError: Illegal invocation
prec.rangeMin sbl -> TypeError: Illegal invocation
prec.rangeMin key -> TypeError: Illegal invocation
prec.rangeMin plain -> TypeError: Illegal invocation
prec.rangeMin node -> TypeError: Illegal invocation
prec.rangeMin gl2 -> TypeError: Illegal invocation
prec.rangeMin ms2 -> TypeError: Illegal invocation
prec.rangeMin ranges2 -> TypeError: Illegal invocation
prec.rangeMin key2 -> TypeError: Illegal invocation
ext.createVertexArrayOES gl -> TypeError: Illegal invocation
ext.createVertexArrayOES buf -> TypeError: Illegal invocation
ext.createVertexArrayOES prec -> TypeError: Illegal invocation
ext.createVertexArrayOES ext -> ok
ext.createVertexArrayOES ranges -> TypeError: Illegal invocation
ext.createVertexArrayOES track -> TypeError: Illegal invocation
ext.createVertexArrayOES tracks -> TypeError: Illegal invocation
ext.createVertexArrayOES ms -> TypeError: Illegal invocation
ext.createVertexArrayOES sbl -> TypeError: Illegal invocation
ext.createVertexArrayOES key -> TypeError: Illegal invocation
ext.createVertexArrayOES plain -> TypeError: Illegal invocation
ext.createVertexArrayOES node -> TypeError: Illegal invocation
ext.createVertexArrayOES gl2 -> TypeError: Illegal invocation
ext.createVertexArrayOES ms2 -> TypeError: Illegal invocation
ext.createVertexArrayOES ranges2 -> TypeError: Illegal invocation
ext.createVertexArrayOES key2 -> TypeError: Illegal invocation
ranges.start gl -> TypeError: Illegal invocation
ranges.start buf -> TypeError: Illegal invocation
ranges.start prec -> TypeError: Illegal invocation
ranges.start ext -> TypeError: Illegal invocation
ranges.start ranges -> IndexSizeError: The index provided is greater than or equal to the maximum bound.
ranges.start track -> TypeError: Illegal invocation
ranges.start tracks -> TypeError: Illegal invocation
ranges.start ms -> TypeError: Illegal invocation
ranges.start sbl -> TypeError: Illegal invocation
ranges.start key -> TypeError: Illegal invocation
ranges.start plain -> TypeError: Illegal invocation
ranges.start node -> TypeError: Illegal invocation
ranges.start gl2 -> TypeError: Illegal invocation
ranges.start ms2 -> TypeError: Illegal invocation
ranges.start ranges2 -> IndexSizeError: The index provided is greater than or equal to the maximum bound.
ranges.start key2 -> TypeError: Illegal invocation
track.kind gl -> TypeError: Illegal invocation
track.kind buf -> TypeError: Illegal invocation
track.kind prec -> TypeError: Illegal invocation
track.kind ext -> TypeError: Illegal invocation
track.kind ranges -> TypeError: Illegal invocation
track.kind track -> ok
track.kind tracks -> TypeError: Illegal invocation
track.kind ms -> TypeError: Illegal invocation
track.kind sbl -> TypeError: Illegal invocation
track.kind key -> TypeError: Illegal invocation
track.kind plain -> TypeError: Illegal invocation
track.kind node -> TypeError: Illegal invocation
track.kind gl2 -> TypeError: Illegal invocation
track.kind ms2 -> TypeError: Illegal invocation
track.kind ranges2 -> TypeError: Illegal invocation
track.kind key2 -> TypeError: Illegal invocation
track.mode= gl -> TypeError: Illegal invocation
track.mode= buf -> TypeError: Illegal invocation
track.mode= prec -> TypeError: Illegal invocation
track.mode= ext -> TypeError: Illegal invocation
track.mode= ranges -> TypeError: Illegal invocation
track.mode= track -> ok
track.mode= tracks -> TypeError: Illegal invocation
track.mode= ms -> TypeError: Illegal invocation
track.mode= sbl -> TypeError: Illegal invocation
track.mode= key -> TypeError: Illegal invocation
track.mode= plain -> TypeError: Illegal invocation
track.mode= node -> TypeError: Illegal invocation
track.mode= gl2 -> TypeError: Illegal invocation
track.mode= ms2 -> TypeError: Illegal invocation
track.mode= ranges2 -> TypeError: Illegal invocation
track.mode= key2 -> TypeError: Illegal invocation
tracks.length gl -> TypeError: Illegal invocation
tracks.length buf -> TypeError: Illegal invocation
tracks.length prec -> TypeError: Illegal invocation
tracks.length ext -> TypeError: Illegal invocation
tracks.length ranges -> TypeError: Illegal invocation
tracks.length track -> TypeError: Illegal invocation
tracks.length tracks -> ok
tracks.length ms -> TypeError: Illegal invocation
tracks.length sbl -> TypeError: Illegal invocation
tracks.length key -> TypeError: Illegal invocation
tracks.length plain -> TypeError: Illegal invocation
tracks.length node -> TypeError: Illegal invocation
tracks.length gl2 -> TypeError: Illegal invocation
tracks.length ms2 -> TypeError: Illegal invocation
tracks.length ranges2 -> TypeError: Illegal invocation
tracks.length key2 -> TypeError: Illegal invocation
ms.readyState gl -> TypeError: Illegal invocation
ms.readyState buf -> TypeError: Illegal invocation
ms.readyState prec -> TypeError: Illegal invocation
ms.readyState ext -> TypeError: Illegal invocation
ms.readyState ranges -> TypeError: Illegal invocation
ms.readyState track -> TypeError: Illegal invocation
ms.readyState tracks -> TypeError: Illegal invocation
ms.readyState ms -> ok
ms.readyState sbl -> TypeError: Illegal invocation
ms.readyState key -> TypeError: Illegal invocation
ms.readyState plain -> TypeError: Illegal invocation
ms.readyState node -> TypeError: Illegal invocation
ms.readyState gl2 -> TypeError: Illegal invocation
ms.readyState ms2 -> ok
ms.readyState ranges2 -> TypeError: Illegal invocation
ms.readyState key2 -> TypeError: Illegal invocation
sbl.length gl -> TypeError: Illegal invocation
sbl.length buf -> TypeError: Illegal invocation
sbl.length prec -> TypeError: Illegal invocation
sbl.length ext -> TypeError: Illegal invocation
sbl.length ranges -> TypeError: Illegal invocation
sbl.length track -> TypeError: Illegal invocation
sbl.length tracks -> TypeError: Illegal invocation
sbl.length ms -> TypeError: Illegal invocation
sbl.length sbl -> ok
sbl.length key -> TypeError: Illegal invocation
sbl.length plain -> TypeError: Illegal invocation
sbl.length node -> TypeError: Illegal invocation
sbl.length gl2 -> TypeError: Illegal invocation
sbl.length ms2 -> TypeError: Illegal invocation
sbl.length ranges2 -> TypeError: Illegal invocation
sbl.length key2 -> TypeError: Illegal invocation
key.type gl -> TypeError: Illegal invocation
key.type buf -> TypeError: Illegal invocation
key.type prec -> TypeError: Illegal invocation
key.type ext -> TypeError: Illegal invocation
key.type ranges -> TypeError: Illegal invocation
key.type track -> TypeError: Illegal invocation
key.type tracks -> TypeError: Illegal invocation
key.type ms -> TypeError: Illegal invocation
key.type sbl -> TypeError: Illegal invocation
key.type key -> ok
key.type plain -> TypeError: Illegal invocation
key.type node -> TypeError: Illegal invocation
key.type gl2 -> TypeError: Illegal invocation
key.type ms2 -> TypeError: Illegal invocation
key.type ranges2 -> TypeError: Illegal invocation
key.type key2 -> ok
gl.bindBuffer(arg) buf -> ok
gl.uniform1f(arg) buf -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL buf -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone buf -> DataCloneError
gl.bindBuffer(arg) prec -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) prec -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL prec -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone prec -> DataCloneError
gl.bindBuffer(arg) ranges -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) ranges -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL ranges -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone ranges -> DataCloneError
gl.bindBuffer(arg) track -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) track -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL track -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone track -> DataCloneError
gl.bindBuffer(arg) ms -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) ms -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL ms -> ok
structuredClone ms -> DataCloneError
gl.bindBuffer(arg) key -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) key -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL key -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone key -> ok
gl.bindBuffer(arg) plain -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) plain -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL plain -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone plain -> ok
gl.bindBuffer(arg) gl2 -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'.
gl.uniform1f(arg) gl2 -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'.
URL.createObjectURL gl2 -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone gl2 -> DataCloneError
"#;

/// Atiende tareas, IndexedDB y la red de mentira (todo falla) hasta que `done` o se agota el tiempo.
fn bombear(w: &mut rsm_webapi::Window, sh: &Shared, idb: &mut Option<rsm_idb::Backend>, done: &str) {
    let mut streams: std::collections::HashMap<u32, rsm_idb::tlv::Stream> = std::collections::HashMap::new();
    let origin = ("https://example.test".to_string(), "https://example.test".to_string());
    let mut served = 0;
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    loop {
        w.run_tasks(1000);
        let reqs: Vec<_> = sh.fetches.borrow()[served..].iter().map(|r| r.0).collect();
        served += reqs.len();
        for id in reqs {
            w.fetch_finished(id, false);
        }
        if let Some(b) = idb.as_mut() {
            let msgs: Vec<(u32, Vec<u8>)> = std::mem::take(&mut *sh.idb.borrow_mut());
            for (ctx, data) in msgs {
                let frames = streams.entry(ctx).or_default().push(&data).expect("corriente valida");
                for f in frames {
                    b.handle(rsm_idb::Client { host: 1, page: 1, doc: 1, ctx }, &origin, f).expect("mensaje valido");
                }
            }
            for (c, bytes) in b.take_out() {
                w.idb_message(c.ctx, &bytes);
            }
        }
        if js(w, done) == "true" {
            return;
        }
        assert!(std::time::Instant::now() < end, "tiempo agotado; consola: {:?}", sh.console.borrow());
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Compara con lo medido antes de separar las areas; con `RSM_AREAS_VER` imprime lo obtenido.
fn igual(got: &str, esperado: &str) {
    if std::env::var("RSM_AREAS_VER").is_ok() {
        eprintln!("----\n{got}\n----");
    }
    let got: Vec<&str> = got.lines().map(str::trim).collect();
    let want: Vec<&str> = esperado.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
    assert_eq!(got, want);
}

#[test]
fn confusion_dentro_de_webgl() {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(0x9e3779b97f4a7c15), webgl: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, _) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    let got = js(
        &mut w,
        r#"
        (function () {
          const out = [];
          const mk = () => { const c = document.createElement('canvas'); document.body.appendChild(c); return c.getContext('webgl'); };
          const gl = mk(), glB = mk();
          function prog(g) {
            const v = g.createShader(g.VERTEX_SHADER); g.shaderSource(v, 'attribute vec4 p; uniform float u; void main() { gl_Position = p * u; }'); g.compileShader(v);
            const f = g.createShader(g.FRAGMENT_SHADER); g.shaderSource(f, 'void main() { gl_FragColor = vec4(1.0); }'); g.compileShader(f);
            const p = g.createProgram(); g.attachShader(p, v); g.attachShader(p, f); g.linkProgram(p); return [p, v];
          }
          const [p, sh] = prog(gl), [pB] = prog(glB);
          const O = {
            buf: gl.createBuffer(), tex: gl.createTexture(), fb: gl.createFramebuffer(), rb: gl.createRenderbuffer(), prog: p, shader: sh,
            loc: gl.getUniformLocation(p, 'u'), info: gl.getActiveAttrib(p, 0), prec: gl.getShaderPrecisionFormat(gl.VERTEX_SHADER, gl.HIGH_FLOAT),
            bufB: glB.createBuffer(), texB: glB.createTexture(), progB: pB, locB: glB.getUniformLocation(pB, 'u'), plain: {},
          };
          O.ext = gl.getExtension('OES_vertex_array_object'); O.vao = O.ext.createVertexArrayOES();
          O.extB = glB.getExtension('OES_vertex_array_object'); O.vaoB = O.extB.createVertexArrayOES();
          const d = (P, n) => Object.getOwnPropertyDescriptor(P, n).get;
          function r(name, f) {
            let s;
            try { const v = f(); s = 'ok ' + (v === undefined ? '' : typeof v === 'object' ? (v === null ? 'null' : 'obj') : String(v)); } catch (e) { s = e.name + ': ' + e.message; }
            out.push(name + ' -> ' + s + ' | ' + gl.getError() + '/' + glB.getError());
          }
          for (const k of Object.keys(O)) {
            r('bindTexture ' + k, () => gl.bindTexture(gl.TEXTURE_2D, O[k]));
            r('bindFramebuffer ' + k, () => gl.bindFramebuffer(gl.FRAMEBUFFER, O[k]));
            r('bindRenderbuffer ' + k, () => gl.bindRenderbuffer(gl.RENDERBUFFER, O[k]));
            r('bindBuffer ' + k, () => gl.bindBuffer(gl.ARRAY_BUFFER, O[k]));
            r('isTexture ' + k, () => gl.isTexture(O[k]));
            r('useProgram ' + k, () => gl.useProgram(O[k]));
            r('uniform1f ' + k, () => gl.uniform1f(O[k], 1));
            r('getUniform ' + k, () => gl.getUniform(p, O[k]));
            r('attachShader ' + k, () => gl.attachShader(p, O[k]));
            r('bindVertexArrayOES ' + k, () => O.ext.bindVertexArrayOES(O[k]));
            r('framebufferRenderbuffer ' + k, () => { gl.bindFramebuffer(gl.FRAMEBUFFER, O.fb); gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.RENDERBUFFER, O[k]); });
            r('framebufferTexture2D ' + k, () => { gl.bindFramebuffer(gl.FRAMEBUFFER, O.fb); gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, O[k], 0); });
            r('info.name this=' + k, () => d(WebGLActiveInfo.prototype, 'name').call(O[k]));
            r('prec.precision this=' + k, () => d(WebGLShaderPrecisionFormat.prototype, 'precision').call(O[k]));
          }
          return out.join('\n');
        })()
        "#,
    );
    igual(&got, ESPERADO_WEBGL);
}

#[test]
fn media_error_y_source_buffer() {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(0x9e3779b97f4a7c15), ..Default::default() });
    *shared.media_error.borrow_mut() = Some((4, "no se puede".into()));
    shared.can_play.set(true);
    let (mut w, sh) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body><video id=v></video></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    let url = js(&mut w, "var ms = new MediaSource(); var abierto = false; ms.onsourceopen = () => { abierto = true; }; URL.createObjectURL(ms)");
    let node = w.document().element_by_id("v").expect("video");
    assert!(w.media_source_attach(&url, node));
    bombear(&mut w, &sh, &mut None, "abierto");
    let got = js(
        &mut w,
        r#"
        (function () {
          const out = [];
          const v = document.getElementById('v');
          let sb; try { sb = ms.addSourceBuffer('video/mp4; codecs="avc1.42E01E"'); } catch (e) { out.push('addSourceBuffer -> ' + e.name); }
          const O = { me: v.error, sb: sb, ms: ms, sbl: ms.sourceBuffers, ranges: v.buffered, plain: {}, node: v };
          const d = (P, n) => Object.getOwnPropertyDescriptor(P, n).get;
          function r(name, f) {
            let s;
            try { const x = f(); s = 'ok ' + (x === undefined ? '' : typeof x === 'object' ? (x === null ? 'null' : 'obj') : String(x)); } catch (e) { s = e.name + ': ' + e.message; }
            out.push(name + ' -> ' + s);
          }
          for (const k of Object.keys(O)) {
            r('me.code this=' + k, () => d(MediaError.prototype, 'code').call(O[k]));
            r('me.message this=' + k, () => d(MediaError.prototype, 'message').call(O[k]));
            r('sb.updating this=' + k, () => d(SourceBuffer.prototype, 'updating').call(O[k]));
            r('sb.mode this=' + k, () => d(SourceBuffer.prototype, 'mode').call(O[k]));
            r('sb.buffered this=' + k, () => d(SourceBuffer.prototype, 'buffered').call(O[k]));
            r('sb.abort this=' + k, () => SourceBuffer.prototype.abort.call(O[k]));
            r('ranges.length this=' + k, () => d(TimeRanges.prototype, 'length').call(O[k]));
            r('URL.createObjectURL ' + k, () => typeof URL.createObjectURL(O[k]));
            r('structuredClone ' + k, () => structuredClone(O[k]));
          }
          // `sb` el ultimo: lo quita de verdad.
          for (const k of ['me', 'ms', 'sbl', 'ranges', 'plain', 'node', 'sb']) {
            r('removeSourceBuffer ' + k, () => ms.removeSourceBuffer(O[k]));
          }
          return out.join('\n');
        })()
        "#,
    );
    igual(&got, ESPERADO_MEDIOS);
}

#[test]
fn crypto_key_por_mensaje_e_indexeddb() {
    let (mut w, sh) = window_with("<!DOCTYPE html><body>", rsm_webapi::WindowOptions { url: "https://example.test/a.html".into(), ..Default::default() });
    let mut idb = rsm_idb::Backend::new(rsm_webapi::idb_extractor());
    idb.set_injector(rsm_webapi::idb_injector());
    let mut idb = Some(idb);
    js(
        &mut w,
        r#"
        var log = [], fin = false;
        const hex = b => Array.from(new Uint8Array(b)).join(',');
        (async () => {
          try {
            const k = await crypto.subtle.generateKey({ name: 'HMAC', hash: 'SHA-256' }, true, ['sign']);
            const raw = hex(await crypto.subtle.exportKey('raw', k));
            const firma = hex(await crypto.subtle.sign('HMAC', k, new Uint8Array([1, 2])));
            const falsa = Object.create(CryptoKey.prototype);
            // Worker: ida y vuelta.
            const src = `onmessage = async e => {
              const r = [];
              for (const x of e.data) {
                let s;
                try { s = [x instanceof CryptoKey, x.type, x.algorithm.name, x.usages.join('+'), (await crypto.subtle.sign('HMAC', x, new Uint8Array([1, 2]))).byteLength].join(' '); } catch (err) { s = err.name; }
                r.push(s);
              }
              postMessage([r.join(';'), e.data[0]]);
            };`;
            const wk = new Worker(URL.createObjectURL(new Blob([src], { type: 'text/javascript' })));
            for (const [n, x] of [['falsa', falsa], ['objeto', { type: 'secret' }]]) {
              let r1;
              try { structuredClone(x); r1 = 'ok'; } catch (e) { r1 = e.name; }
              log.push('clonar ' + n + ': ' + r1);
            }
            const vuelta = await new Promise(res => { wk.onmessage = e => res(e.data); wk.postMessage([k, { type: 'secret' }]); });
            log.push('worker: ' + vuelta[0]);
            const k2 = vuelta[1];
            log.push('vuelta: ' + [k2 instanceof CryptoKey, k2 === k, hex(await crypto.subtle.exportKey('raw', k2)) === raw, hex(await crypto.subtle.sign('HMAC', k2, new Uint8Array([1, 2]))) === firma].join(' '));
            // IndexedDB: guardar y leer.
            const p = r => new Promise((res, rej) => { r.onsuccess = () => res(r.result); r.onerror = e => { e.preventDefault(); rej(r.error); }; });
            const req = indexedDB.open('claves', 1);
            req.onupgradeneeded = () => req.result.createObjectStore('s');
            const db = await p(req);
            let t = db.transaction('s', 'readwrite');
            t.objectStore('s').put(k, 'k');
            let r2;
            try { t.objectStore('s').put(falsa, 'falsa'); r2 = 'ok'; } catch (e) { r2 = e.name; }
            log.push('put falsa: ' + r2);
            await new Promise(res => { t.oncomplete = res; });
            t = db.transaction('s');
            const k3 = await p(t.objectStore('s').get('k'));
            const f3 = await p(t.objectStore('s').get('falsa'));
            log.push('idb: ' + [k3 instanceof CryptoKey, k3.type, hex(await crypto.subtle.exportKey('raw', k3)) === raw, hex(await crypto.subtle.sign('HMAC', k3, new Uint8Array([1, 2]))) === firma].join(' '));
            log.push('idb falsa: ' + (f3 === undefined ? 'undefined' : String(f3 instanceof CryptoKey)));
            let r3;
            try { await crypto.subtle.sign('HMAC', falsa, new Uint8Array(1)); r3 = 'ok'; } catch (e) { r3 = e.name; }
            log.push('sign falsa: ' + r3);
          } catch (e) { log.push('EXC ' + e.name + ': ' + e.message); }
          fin = true;
        })();
        "#,
    );
    bombear(&mut w, &sh, &mut idb, "fin");
    igual(&js(&mut w, "log.join('\\n')"), ESPERADO_CRYPTO);
}

/// Medido antes de separar las areas.
const ESPERADO_WEBGL: &str = r#"
bindTexture buf -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer buf -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer buf -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer buf -> ok  | 0/0
isTexture buf -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram buf -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f buf -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform buf -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader buf -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES buf -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer buf -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D buf -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=buf -> TypeError: Illegal invocation | 0/0
prec.precision this=buf -> TypeError: Illegal invocation | 0/0
bindTexture tex -> ok  | 0/0
bindFramebuffer tex -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer tex -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer tex -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture tex -> ok true | 0/0
useProgram tex -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f tex -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform tex -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader tex -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES tex -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer tex -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D tex -> ok  | 0/0
info.name this=tex -> TypeError: Illegal invocation | 0/0
prec.precision this=tex -> TypeError: Illegal invocation | 0/0
bindTexture fb -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer fb -> ok  | 0/0
bindRenderbuffer fb -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer fb -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture fb -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram fb -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f fb -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform fb -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader fb -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES fb -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer fb -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D fb -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=fb -> TypeError: Illegal invocation | 0/0
prec.precision this=fb -> TypeError: Illegal invocation | 0/0
bindTexture rb -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer rb -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer rb -> ok  | 0/0
bindBuffer rb -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture rb -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram rb -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f rb -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform rb -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader rb -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES rb -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer rb -> ok  | 0/0
framebufferTexture2D rb -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=rb -> TypeError: Illegal invocation | 0/0
prec.precision this=rb -> TypeError: Illegal invocation | 0/0
bindTexture prog -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer prog -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer prog -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer prog -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture prog -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram prog -> ok  | 0/0
uniform1f prog -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform prog -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader prog -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES prog -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer prog -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D prog -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=prog -> TypeError: Illegal invocation | 0/0
prec.precision this=prog -> TypeError: Illegal invocation | 0/0
bindTexture shader -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer shader -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer shader -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer shader -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture shader -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram shader -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f shader -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform shader -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader shader -> ok  | 1282/0
bindVertexArrayOES shader -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer shader -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D shader -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=shader -> TypeError: Illegal invocation | 0/0
prec.precision this=shader -> TypeError: Illegal invocation | 0/0
bindTexture loc -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer loc -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer loc -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer loc -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture loc -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram loc -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f loc -> ok  | 0/0
getUniform loc -> ok 1 | 0/0
attachShader loc -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES loc -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer loc -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D loc -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=loc -> TypeError: Illegal invocation | 0/0
prec.precision this=loc -> TypeError: Illegal invocation | 0/0
bindTexture info -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer info -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer info -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer info -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture info -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram info -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f info -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform info -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader info -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES info -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer info -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D info -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=info -> ok p | 0/0
prec.precision this=info -> TypeError: Illegal invocation | 0/0
bindTexture prec -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer prec -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer prec -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer prec -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture prec -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram prec -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f prec -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform prec -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader prec -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES prec -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer prec -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D prec -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=prec -> TypeError: Illegal invocation | 0/0
prec.precision this=prec -> ok 23 | 0/0
bindTexture bufB -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer bufB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer bufB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer bufB -> ok  | 1282/0
isTexture bufB -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram bufB -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f bufB -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform bufB -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader bufB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES bufB -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer bufB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D bufB -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=bufB -> TypeError: Illegal invocation | 0/0
prec.precision this=bufB -> TypeError: Illegal invocation | 0/0
bindTexture texB -> ok  | 1282/0
bindFramebuffer texB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer texB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer texB -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture texB -> ok false | 0/0
useProgram texB -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f texB -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform texB -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader texB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES texB -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer texB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D texB -> ok  | 1282/0
info.name this=texB -> TypeError: Illegal invocation | 0/0
prec.precision this=texB -> TypeError: Illegal invocation | 0/0
bindTexture progB -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer progB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer progB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer progB -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture progB -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram progB -> ok  | 1282/0
uniform1f progB -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform progB -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader progB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES progB -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer progB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D progB -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=progB -> TypeError: Illegal invocation | 0/0
prec.precision this=progB -> TypeError: Illegal invocation | 0/0
bindTexture locB -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer locB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer locB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer locB -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture locB -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram locB -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f locB -> ok  | 1282/0
getUniform locB -> ok null | 1282/0
attachShader locB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES locB -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer locB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D locB -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=locB -> TypeError: Illegal invocation | 0/0
prec.precision this=locB -> TypeError: Illegal invocation | 0/0
bindTexture plain -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer plain -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer plain -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer plain -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture plain -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram plain -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f plain -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform plain -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader plain -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES plain -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer plain -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D plain -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=plain -> TypeError: Illegal invocation | 0/0
prec.precision this=plain -> TypeError: Illegal invocation | 0/0
bindTexture ext -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer ext -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer ext -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer ext -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture ext -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram ext -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f ext -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform ext -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader ext -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES ext -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer ext -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D ext -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=ext -> TypeError: Illegal invocation | 0/0
prec.precision this=ext -> TypeError: Illegal invocation | 0/0
bindTexture vao -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer vao -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer vao -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer vao -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture vao -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram vao -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f vao -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform vao -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader vao -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES vao -> ok  | 0/0
framebufferRenderbuffer vao -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D vao -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=vao -> TypeError: Illegal invocation | 0/0
prec.precision this=vao -> TypeError: Illegal invocation | 0/0
bindTexture extB -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer extB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer extB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer extB -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture extB -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram extB -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f extB -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform extB -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader extB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES extB -> TypeError: Failed to execute 'bindVertexArrayOES' on 'WebGLRenderingContext': parameter is not of type 'WebGLVertexArrayObjectOES'. | 0/0
framebufferRenderbuffer extB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D extB -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=extB -> TypeError: Illegal invocation | 0/0
prec.precision this=extB -> TypeError: Illegal invocation | 0/0
bindTexture vaoB -> TypeError: Failed to execute 'bindTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
bindFramebuffer vaoB -> TypeError: Failed to execute 'bindFramebuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLFramebuffer'. | 0/0
bindRenderbuffer vaoB -> TypeError: Failed to execute 'bindRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
bindBuffer vaoB -> TypeError: Failed to execute 'bindBuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLBuffer'. | 0/0
isTexture vaoB -> TypeError: Failed to execute 'isTexture' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
useProgram vaoB -> TypeError: Failed to execute 'useProgram' on 'WebGLRenderingContext': parameter is not of type 'WebGLProgram'. | 0/0
uniform1f vaoB -> TypeError: Failed to execute 'uniform1f' on 'WebGLRenderingContext': parameter 1 is not of type 'WebGLUniformLocation'. | 0/0
getUniform vaoB -> TypeError: Failed to execute 'getUniform' on 'WebGLRenderingContext': parameter 2 is not of type 'WebGLUniformLocation'. | 0/0
attachShader vaoB -> TypeError: Failed to execute 'attachShader' on 'WebGLRenderingContext': parameter is not of type 'WebGLShader'. | 0/0
bindVertexArrayOES vaoB -> ok  | 1282/0
framebufferRenderbuffer vaoB -> TypeError: Failed to execute 'framebufferRenderbuffer' on 'WebGLRenderingContext': parameter is not of type 'WebGLRenderbuffer'. | 0/0
framebufferTexture2D vaoB -> TypeError: Failed to execute 'framebufferTexture2D' on 'WebGLRenderingContext': parameter is not of type 'WebGLTexture'. | 0/0
info.name this=vaoB -> TypeError: Illegal invocation | 0/0
prec.precision this=vaoB -> TypeError: Illegal invocation | 0/0
"#;
/// Medido antes de separar las areas.
const ESPERADO_MEDIOS: &str = r#"
me.code this=me -> ok 4
me.message this=me -> ok no se puede
sb.updating this=me -> TypeError: Illegal invocation
sb.mode this=me -> TypeError: Illegal invocation
sb.buffered this=me -> TypeError: Illegal invocation
sb.abort this=me -> TypeError: Illegal invocation
ranges.length this=me -> TypeError: Illegal invocation
URL.createObjectURL me -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone me -> DataCloneError: The object could not be cloned.
me.code this=sb -> TypeError: Illegal invocation
me.message this=sb -> TypeError: Illegal invocation
sb.updating this=sb -> ok false
sb.mode this=sb -> ok segments
sb.buffered this=sb -> ok obj
sb.abort this=sb -> ok 
ranges.length this=sb -> TypeError: Illegal invocation
URL.createObjectURL sb -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone sb -> DataCloneError: The object could not be cloned.
me.code this=ms -> TypeError: Illegal invocation
me.message this=ms -> TypeError: Illegal invocation
sb.updating this=ms -> TypeError: Illegal invocation
sb.mode this=ms -> TypeError: Illegal invocation
sb.buffered this=ms -> TypeError: Illegal invocation
sb.abort this=ms -> TypeError: Illegal invocation
ranges.length this=ms -> TypeError: Illegal invocation
URL.createObjectURL ms -> ok string
structuredClone ms -> DataCloneError: The object could not be cloned.
me.code this=sbl -> TypeError: Illegal invocation
me.message this=sbl -> TypeError: Illegal invocation
sb.updating this=sbl -> TypeError: Illegal invocation
sb.mode this=sbl -> TypeError: Illegal invocation
sb.buffered this=sbl -> TypeError: Illegal invocation
sb.abort this=sbl -> TypeError: Illegal invocation
ranges.length this=sbl -> TypeError: Illegal invocation
URL.createObjectURL sbl -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone sbl -> DataCloneError: The object could not be cloned.
me.code this=ranges -> TypeError: Illegal invocation
me.message this=ranges -> TypeError: Illegal invocation
sb.updating this=ranges -> TypeError: Illegal invocation
sb.mode this=ranges -> TypeError: Illegal invocation
sb.buffered this=ranges -> TypeError: Illegal invocation
sb.abort this=ranges -> TypeError: Illegal invocation
ranges.length this=ranges -> ok 0
URL.createObjectURL ranges -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone ranges -> DataCloneError: The object could not be cloned.
me.code this=plain -> TypeError: Illegal invocation
me.message this=plain -> TypeError: Illegal invocation
sb.updating this=plain -> TypeError: Illegal invocation
sb.mode this=plain -> TypeError: Illegal invocation
sb.buffered this=plain -> TypeError: Illegal invocation
sb.abort this=plain -> TypeError: Illegal invocation
ranges.length this=plain -> TypeError: Illegal invocation
URL.createObjectURL plain -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone plain -> ok obj
me.code this=node -> TypeError: Illegal invocation
me.message this=node -> TypeError: Illegal invocation
sb.updating this=node -> TypeError: Illegal invocation
sb.mode this=node -> TypeError: Illegal invocation
sb.buffered this=node -> TypeError: Illegal invocation
sb.abort this=node -> TypeError: Illegal invocation
ranges.length this=node -> TypeError: Illegal invocation
URL.createObjectURL node -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone node -> DataCloneError: The object could not be cloned.
removeSourceBuffer me -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer ms -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer sbl -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer ranges -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer plain -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer node -> TypeError: Failed to execute 'removeSourceBuffer' on 'MediaSource': parameter 1 is not of type 'SourceBuffer'.
removeSourceBuffer sb -> ok 
"#;
/// Medido antes de separar las areas.
const ESPERADO_CRYPTO: &str = r#"
clonar falsa: DataCloneError
clonar objeto: ok
worker: true secret HMAC sign 32;TypeError
vuelta: true false true true
put falsa: DataCloneError
idb: true secret true true
idb falsa: undefined
sign falsa: TypeError
"#;

/// Regresion: el objeto de una extension solo vale como `this` de los metodos de su propia
/// extension. Antes bastaba con ser una extension del mismo contexto: `loseContext` llamado
/// con el objeto de `OES_vertex_array_object` perdia el contexto.
#[test]
fn extension_con_this_de_otra_extension() {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(0x9e3779b97f4a7c15), webgl: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, _) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    let got = js(
        &mut w,
        r#"
        (function () {
          const c = document.createElement('canvas'); document.body.appendChild(c);
          const gl = c.getContext('webgl');
          const E = {};
          for (const n of ['ANGLE_instanced_arrays', 'OES_vertex_array_object', 'WEBGL_lose_context', 'WEBGL_draw_buffers']) E[n] = gl.getExtension(n);
          const calls = {
            ANGLE_instanced_arrays: [['vertexAttribDivisorANGLE', [0, 1]], ['drawArraysInstancedANGLE', [gl.TRIANGLES, 0, 3, 1]], ['drawElementsInstancedANGLE', [gl.TRIANGLES, 3, gl.UNSIGNED_SHORT, 0, 1]]],
            OES_vertex_array_object: [['createVertexArrayOES', []], ['isVertexArrayOES', [null]], ['bindVertexArrayOES', [null]], ['deleteVertexArrayOES', [null]]],
            WEBGL_lose_context: [['loseContext', []], ['restoreContext', []]],
            WEBGL_draw_buffers: [['drawBuffersWEBGL', [[gl.BACK]]]],
          };
          const out = [];
          for (const owner of Object.keys(calls)) {
            if (!E[owner]) { out.push(owner + ' sin extension'); continue; }
            for (const [m, args] of calls[owner]) {
              const f = Object.getPrototypeOf(E[owner])[m];
              for (const other of Object.keys(E)) {
                if (other === owner || !E[other]) continue;
                let s;
                try { f.apply(E[other], args); s = 'aceptado'; } catch (e) { s = e.name; }
                if (s !== 'TypeError') out.push(owner + '.' + m + ' this=' + other + ' -> ' + s);
              }
            }
          }
          out.push('perdido ' + gl.isContextLost());
          // Con su propio objeto, sigue funcionando.
          E.WEBGL_lose_context.loseContext();
          out.push('perdido ' + gl.isContextLost());
          return out.join('\n');
        })()
        "#,
    );
    assert_eq!(got, "perdido false\nperdido true");
}
