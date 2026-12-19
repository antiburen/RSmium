//! Separacion de las areas (WebGL, medios y MSE, WebCrypto): sus objetos guardan su estado con un
//! tipo propio que el nucleo no conoce. Un metodo de un area llamado con `this` (o con un
//! argumento) de otra area, de un objeto corriente o de otro realm da el mismo error que siempre,
//! nunca acepta el objeto ni entra en panico.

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
/// cambiar. Los marcos en blanco no tienen WebGL (`gl2` es null); `TextTrackList.length` no
/// comprueba su `this` y el `MediaSource` y el `CryptoKey` del marco valen en la ventana: asi era.
const ESPERADO: &str = r#"
gl2 -> null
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
gl.clear gl2 -> TypeError: Illegal invocation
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
gl.drawingBufferWidth gl2 -> TypeError: Illegal invocation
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
tracks.length gl -> ok
tracks.length buf -> ok
tracks.length prec -> ok
tracks.length ext -> ok
tracks.length ranges -> ok
tracks.length track -> ok
tracks.length tracks -> ok
tracks.length ms -> ok
tracks.length sbl -> ok
tracks.length key -> ok
tracks.length plain -> ok
tracks.length node -> ok
tracks.length gl2 -> ok
tracks.length ms2 -> ok
tracks.length ranges2 -> ok
tracks.length key2 -> ok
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
gl.bindBuffer(arg) gl2 -> ok
gl.uniform1f(arg) gl2 -> ok
URL.createObjectURL gl2 -> TypeError: Failed to execute 'createObjectURL' on 'URL': Overload resolution failed.
structuredClone gl2 -> ok
"#;
