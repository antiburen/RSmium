//! WebGL a traves del motor (con lienzo 2D, `ImageData` e `ImageBitmap` de verdad), con un
//! ejecutor WARP en el propio proceso.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn gl2() -> Test {
    let mut t = Test::scripted();
    // Pixeles exactos: sin la perturbacion contra huellas (clave aleatoria por sesion).
    if let Some(s) = t.script.as_mut() {
        s.canvas_noise = false;
    }
    t.services.borrow_mut().webgl = true;
    t.load("<!DOCTYPE html><canvas id=c width=16 height=16></canvas>");
    t.js(r#"
        window.gl = document.getElementById('c').getContext('webgl2');
        window.px = (x, y) => { const b = new Uint8Array(4); gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, b); return Array.from(b).join(); };
        window.prog = (vs, fs) => {
          const sh = (k, s) => { const x = gl.createShader(k); gl.shaderSource(x, s); gl.compileShader(x); return x; };
          const p = gl.createProgram(); gl.attachShader(p, sh(gl.VERTEX_SHADER, vs)); gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
          gl.linkProgram(p); gl.useProgram(p);
          gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
          gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
          gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        };
        'ok'
        "#);
    t
}

/// Regresion: un `ImageBitmap` sin premultiplicar conserva el color donde el alfa es 0 y no le
/// afectan `UNPACK_FLIP_Y_WEBGL` ni `UNPACK_PREMULTIPLY_ALPHA_WEBGL`; con otras fuentes, la imagen
/// se voltea antes de tomar el rectangulo de `UNPACK_SKIP_ROWS`.
#[test]
fn image_bitmap_and_flip_before_skip() {
    let mut t = gl2();
    t.js("window.id = new ImageData(new Uint8ClampedArray([255,0,0,0, 0,255,0,255]), 1, 2); createImageBitmap(id, { premultiplyAlpha: 'none' }).then(b => { window.bm = b; }); 'ok'");
    t.settle();
    let r = t.js(r#"
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nout vec2 uv;\nvoid main() { uv = p * 0.5 + 0.5; gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nin vec2 uv;\nuniform sampler2D s;\nout vec4 o;\nvoid main() { o = vec4(texture(s, uv).rgb, 1.0); }');
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true); gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, gl.RGBA, gl.UNSIGNED_BYTE, window.bm);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        const a = px(8, 2) + ' ' + px(8, 13);
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, false);
        gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 1);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, id);
        gl.pixelStorei(gl.UNPACK_SKIP_ROWS, 0); gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, false);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        a + ' | ' + px(8, 8) + ' ' + gl.getError()
        "#);
    // Fila 0 del bitmap abajo y con su color; luego, volteado y saltada una fila, el rojo.
    assert_eq!(r, "255,0,0,255 0,255,0,255 | 255,0,0,255 0");
}

/// WebGL en un `OffscreenCanvas`: dibuja y sirve de fuente de imagen y de `ImageBitmap`.
#[test]
fn offscreen_canvas_webgl() {
    let mut t = gl2();
    let r = t.js(r#"
        const oc = new OffscreenCanvas(2, 2);
        const og = oc.getContext('webgl');
        const ok = og instanceof WebGLRenderingContext && og.canvas === oc && oc.getContext('2d') === null && og.drawingBufferWidth === 2;
        og.clearColor(0, 0, 1, 1); og.clear(og.COLOR_BUFFER_BIT);
        const b = new Uint8Array(4); og.readPixels(0, 0, 1, 1, og.RGBA, og.UNSIGNED_BYTE, b);
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nout vec2 uv;\nvoid main() { uv = p * 0.5 + 0.5; gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nin vec2 uv;\nuniform sampler2D s;\nout vec4 o;\nvoid main() { o = texture(s, uv); }');
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, oc);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        const bm = oc.transferToImageBitmap();
        ok + ' ' + Array.from(b).join() + ' ' + px(8, 8) + ' ' + (bm instanceof ImageBitmap) + ' ' + bm.width
        "#);
    assert_eq!(r, "true 0,0,255,255 0,0,255,255 true 2");
}

/// Las imagenes que crea el propio documento (`data:` y `blob:`) no ensucian: se leen en 2D y se
/// suben a WebGL.
#[test]
fn data_and_blob_images_are_clean() {
    let mut t = gl2();
    t.js(r#"
        const src = document.createElement('canvas'); src.width = src.height = 2;
        const sx = src.getContext('2d'); sx.fillStyle = '#00ff00'; sx.fillRect(0, 0, 2, 2);
        window.di = new Image(); di.src = src.toDataURL(); document.body.appendChild(di);
        src.toBlob(b => { window.bi = new Image(); bi.src = URL.createObjectURL(b); document.body.appendChild(bi); });
        'ok'
        "#);
    t.settle();
    let r = t.js(r#"
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nout vec2 uv;\nvoid main() { uv = p * 0.5 + 0.5; gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nin vec2 uv;\nuniform sampler2D s;\nout vec4 o;\nvoid main() { o = texture(s, uv); }');
        const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        const check = (img) => {
          const c = document.createElement('canvas'); c.width = c.height = 2;
          const x = c.getContext('2d'); x.drawImage(img, 0, 0);
          let r; try { r = x.getImageData(0, 0, 1, 1).data[1]; } catch (e) { r = e.name; }
          let u; try { gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, img); gl.drawArrays(gl.TRIANGLES, 0, 6); u = px(8, 8); } catch (e) { u = e.name; }
          return img.complete + ' ' + img.naturalWidth + ' ' + r + ' ' + u;
        };
        check(di) + ' | ' + check(bi)
        "#);
    assert_eq!(r, "true 2 255 0,255,0,255 | true 2 255 0,255,0,255");
}

/// Retroalimentacion de transformaciones: captura entrelazada y separada, sin rasterizar,
/// consulta de primitivas escritas, buffer demasiado pequeno y salidas que solo existen en el
/// sombreador de vertices (y `gl_Position`).
#[test]
fn transform_feedback_captures() {
    let mut t = gl2();
    let r = t.js(r#"
        const vs = '#version 300 es\nlayout(location = 0) in vec4 a;\nout vec4 sum;\nflat out ivec2 n;\nout float only;\nvoid main() { sum = a + vec4(1.0); n = ivec2(gl_VertexID, -gl_VertexID); only = a.x * 2.0; gl_Position = vec4(a.xy, 0.0, 1.0); }';
        const fs = '#version 300 es\nprecision highp float;\nin vec4 sum;\nout vec4 o;\nvoid main() { o = sum; }';
        const sh = (k, s) => { const x = gl.createShader(k); gl.shaderSource(x, s); gl.compileShader(x); return x; };
        const mk = (names, mode) => {
          const p = gl.createProgram(); gl.attachShader(p, sh(gl.VERTEX_SHADER, vs)); gl.attachShader(p, sh(gl.FRAGMENT_SHADER, fs));
          gl.transformFeedbackVaryings(p, names, mode); gl.linkProgram(p); return p;
        };
        const inb = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, inb);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([1,2,3,4, 5,6,7,8, 9,10,11,12]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 4, gl.FLOAT, false, 0, 0);
        const read = (b, n, T) => { const a = new (T || Float32Array)(n); gl.bindBuffer(gl.TRANSFORM_FEEDBACK_BUFFER, b); gl.getBufferSubData(gl.TRANSFORM_FEEDBACK_BUFFER, 0, a); return Array.from(a).join(','); };
        const out = [];
        // Entrelazada: sum (4), n (2 enteros), only (1) = 28 bytes por vertice.
        const p1 = mk(['sum', 'n', 'only'], gl.INTERLEAVED_ATTRIBS);
        out.push(gl.getProgramParameter(p1, gl.LINK_STATUS) + ' ' + gl.getProgramParameter(p1, gl.TRANSFORM_FEEDBACK_VARYINGS));
        const v = gl.getTransformFeedbackVarying(p1, 1); out.push(v.name + ' ' + (v.type === gl.INT_VEC2) + ' ' + v.size);
        gl.useProgram(p1);
        const ob = gl.createBuffer(); gl.bindBuffer(gl.TRANSFORM_FEEDBACK_BUFFER, ob); gl.bufferData(gl.TRANSFORM_FEEDBACK_BUFFER, 28 * 3, gl.STATIC_READ);
        const tf = gl.createTransformFeedback(); gl.bindTransformFeedback(gl.TRANSFORM_FEEDBACK, tf);
        gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 0, ob);
        const q = gl.createQuery();
        gl.enable(gl.RASTERIZER_DISCARD);
        gl.beginQuery(gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN, q);
        gl.beginTransformFeedback(gl.POINTS); gl.drawArrays(gl.POINTS, 0, 3);
        out.push('activo ' + gl.getParameter(gl.TRANSFORM_FEEDBACK_ACTIVE));
        gl.drawArrays(gl.POINTS, 0, 1); out.push('lleno ' + gl.getError());
        gl.endTransformFeedback(); gl.endQuery(gl.TRANSFORM_FEEDBACK_PRIMITIVES_WRITTEN);
        gl.disable(gl.RASTERIZER_DISCARD);
        gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 0, null);
        const f = new Float32Array(21); gl.bindBuffer(gl.TRANSFORM_FEEDBACK_BUFFER, ob); gl.getBufferSubData(gl.TRANSFORM_FEEDBACK_BUFFER, 0, f);
        const i = new Int32Array(f.buffer);
        out.push([f[0], f[3], i[4], i[5], f[6], f[7], i[11], i[12], f[13], f[20]].join(','));
        // Separada: gl_Position y sum en dos buffers.
        const p2 = mk(['gl_Position', 'sum'], gl.SEPARATE_ATTRIBS);
        gl.useProgram(p2);
        const b0 = gl.createBuffer(), b1 = gl.createBuffer();
        for (const b of [b0, b1]) { gl.bindBuffer(gl.TRANSFORM_FEEDBACK_BUFFER, b); gl.bufferData(gl.TRANSFORM_FEEDBACK_BUFFER, 48, gl.STATIC_READ); }
        gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 0, b0); gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 1, b1);
        gl.beginTransformFeedback(gl.TRIANGLES); gl.drawArrays(gl.TRIANGLES, 0, 3); gl.endTransformFeedback();
        gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 0, null); gl.bindBufferBase(gl.TRANSFORM_FEEDBACK_BUFFER, 1, null);
        out.push(read(b0, 12)); out.push(read(b1, 4));
        out.push('err ' + gl.getError());
        window.q = q;
        out.join(' | ')
        "#);
    assert_eq!(r, "true 3 | n true 1 | activo true | lleno 1282 | 2,5,0,0,2,6,1,-1,10,18 | 1,2,0,1,5,6,0,1,9,10,0,1 | 2,3,4,5 | err 0");
    t.settle();
    t.tick(50);
    t.settle();
    assert_eq!(t.js("gl.getQueryParameter(q, gl.QUERY_RESULT)"), "3");
}

/// Regresion: `blitFramebuffer` con rectangulos en los extremos de `i32` no tira el ejecutor
/// (antes reservaba memoria sin limite y entraba en panico); los anchos que no caben en 32 bits
/// son `INVALID_VALUE`, y lo que cae fuera del origen no se toca.
#[test]
fn blit_extremes_and_clipping() {
    let mut t = gl2();
    let r = t.js(r#"
        const mk = (rgba) => {
          const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
          gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(64).map((_, i) => rgba[i % 4]));
          const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
          gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
          return fb;
        };
        const src = mk([255, 0, 0, 255]), dst = mk([0, 0, 255, 255]);
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER, src); gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, dst);
        const max = 0x7fffffff, out = [];
        gl.blitFramebuffer(0, 0, max, max, 0, 0, 4, 4, gl.COLOR_BUFFER_BIT, gl.NEAREST);
        gl.blitFramebuffer(0, 0, 4, 4, 0, 0, max, max, gl.COLOR_BUFFER_BIT, gl.NEAREST);
        out.push(gl.getError());
        gl.blitFramebuffer(-1, -1, max, max, 0, 0, 4, 4, gl.COLOR_BUFFER_BIT, gl.NEAREST);
        out.push(gl.getError() === gl.INVALID_VALUE);
        // Origen desplazado fuera por la izquierda: la columna 0 del destino se queda azul.
        const d2 = mk([0, 0, 255, 255]);
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER, src); gl.bindFramebuffer(gl.DRAW_FRAMEBUFFER, d2);
        gl.blitFramebuffer(-1, 0, 3, 4, 0, 0, 4, 4, gl.COLOR_BUFFER_BIT, gl.NEAREST);
        gl.bindFramebuffer(gl.READ_FRAMEBUFFER, d2);
        const b = new Uint8Array(16); gl.readPixels(0, 0, 4, 1, gl.RGBA, gl.UNSIGNED_BYTE, b);
        out.push([b[0], b[2], b[4], b[6]].join(','));
        out.push(gl.getError());
        out.join(' ')
        "#);
    assert_eq!(r, "0 true 0,255,255,0 0");
}

/// Regresion: `copyTexSubImage3D` a texturas de luminancia y alfa aplica su formato base, y un
/// cubo entero se muestrea (como matriz de caras).
#[test]
fn copy_to_luminance_and_integer_cube() {
    let mut t = gl2();
    let r = t.js(r#"
        const src = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, src);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([10, 20, 30, 40]));
        const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, src, 0);
        const lum = gl.createTexture(); gl.bindTexture(gl.TEXTURE_3D, lum);
        gl.texParameteri(gl.TEXTURE_3D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texImage3D(gl.TEXTURE_3D, 0, gl.LUMINANCE_ALPHA, 1, 1, 1, 0, gl.LUMINANCE_ALPHA, gl.UNSIGNED_BYTE, null);
        gl.copyTexSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 0, 0, 1, 1);
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nuniform highp sampler3D s;\nout vec4 o;\nvoid main() { o = texture(s, vec3(0.5)); }');
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        const a = px(8, 8);
        const cube = gl.createTexture(); gl.activeTexture(gl.TEXTURE1); gl.bindTexture(gl.TEXTURE_CUBE_MAP, cube);
        gl.texParameteri(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_CUBE_MAP, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        for (let f = 0; f < 6; f++) gl.texImage2D(gl.TEXTURE_CUBE_MAP_POSITIVE_X + f, 0, gl.RGBA8UI, 1, 1, 0, gl.RGBA_INTEGER, gl.UNSIGNED_BYTE, new Uint8Array([f * 10, 0, 0, 0]));
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nuniform highp usamplerCube s;\nout vec4 o;\nvoid main() { o = vec4(float(texture(s, vec3(0.0, 0.0, -1.0)).r) / 255.0, 0.0, 0.0, 1.0); }');
        gl.uniform1i(gl.getUniformLocation(gl.getParameter(gl.CURRENT_PROGRAM), 's'), 1);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        a + ' ' + px(8, 8) + ' ' + gl.getError()
        "#);
    // Luminancia y alfa: (L, L, L, A) del rojo y el alfa copiados; cara -Z del cubo: 50.
    assert_eq!(r, "10,10,10,40 50,0,0,255 0");
}

/// Regresion: el tamano de un lienzo sigue las reglas de HTML para enteros (`64px` es 64).
#[test]
fn canvas_size_attribute_with_units() {
    let mut t = Test::scripted();
    t.services.borrow_mut().webgl = true;
    t.load("<!DOCTYPE html><canvas id=c width='64px' height=' 32 px'></canvas>");
    let r = t.js("const g = c.getContext('webgl2'); [c.width, c.height, g.drawingBufferWidth, g.drawingBufferHeight].join()");
    assert_eq!(r, "64,32,64,32");
}

/// WebGL en un worker: el `OffscreenCanvas` transferido dibuja el `<canvas>` de la pagina y uno
/// propio da `ImageBitmap`. Sin WebGL en el integrador, las interfaces estan en el worker y
/// `getContext` da null.
#[test]
fn webgl_in_worker_and_placeholder() {
    use std::time::{Duration, Instant};
    let mut t = Test::scripted();
    if let Some(s) = t.script.as_mut() {
        s.canvas_noise = false;
    }
    t.services.borrow_mut().webgl = true;
    t.load(
        "<!DOCTYPE html><style>body { margin: 0 }</style><canvas id=c width=40 height=40></canvas><script>
         const src = `onmessage = e => { const g = e.data.canvas.getContext('webgl2');
           g.clearColor(0, 1, 0, 1); g.clear(g.COLOR_BUFFER_BIT);
           const b = new Uint8Array(4); g.readPixels(1, 1, 1, 1, g.RGBA, g.UNSIGNED_BYTE, b);
           const p = new OffscreenCanvas(4, 4); const q = p.getContext('webgl'); q.clearColor(0, 0, 1, 1); q.clear(q.COLOR_BUFFER_BIT);
           setTimeout(() => postMessage({ px: Array.from(b).join(), ok: (g instanceof WebGL2RenderingContext) + ' ' + typeof WebGLTexture, bm: p.transferToImageBitmap() }), 0); };`;
         const w = new Worker(URL.createObjectURL(new Blob([src])));
         const off = c.transferControlToOffscreen();
         w.postMessage({ canvas: off }, [off]);
         w.onmessage = e => { const d = document.createElement('canvas'); d.width = 4; d.height = 4; const z = d.getContext('2d'); z.drawImage(e.data.bm, 0, 0);
           const p = z.getImageData(2, 2, 1, 1).data; document.title = e.data.px + ' ' + e.data.ok + ' ' + Array.from(p).join(); };
         </script>",
    );
    let want = "0,255,0,255 true function 0,0,255,255";
    let end = Instant::now() + Duration::from_secs(30);
    while t.host.titles.last().map(String::as_str) != Some(want) {
        assert!(Instant::now() < end, "{:?} {:?}", t.host.titles, t.host.console);
        t.tick(0);
        std::thread::sleep(Duration::from_millis(2));
    }
    // El fotograma del worker llega al <canvas> de la pagina.
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        t.tick(0);
        let r = raster(&t.paint(), 100, 100);
        if pixel(&r, 100, 20, 20) == (0, 255, 0) {
            break;
        }
        assert!(Instant::now() < end, "{:?}", pixel(&r, 100, 20, 20));
        std::thread::sleep(Duration::from_millis(2));
    }

    let mut t = Test::scripted();
    t.load("<!DOCTYPE html><script>
        const w = new Worker(URL.createObjectURL(new Blob([`postMessage(typeof WebGLRenderingContext + ' ' + new OffscreenCanvas(1, 1).getContext('webgl'))`])));
        w.onmessage = e => { document.title = e.data; };
        </script>");
    let end = Instant::now() + Duration::from_secs(30);
    while t.host.titles.last().map(String::as_str) != Some("function null") {
        assert!(Instant::now() < end, "{:?} {:?}", t.host.titles, t.host.console);
        t.tick(0);
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// La perdida y la recuperacion de un contexto de `OffscreenCanvas` se anuncian en el propio
/// `OffscreenCanvas` (antes no se anunciaban), en el hilo principal y en un worker.
#[test]
fn offscreen_canvas_loss_events() {
    use std::time::{Duration, Instant};
    let mut t = gl2();
    t.js(
        "window.ev = []; window.oc = new OffscreenCanvas(4, 4); window.og = oc.getContext('webgl'); window.lc = og.getExtension('WEBGL_lose_context');
         oc.addEventListener('webglcontextlost', e => { ev.push('lost:' + (e instanceof WebGLContextEvent) + ':' + (e.target === oc)); });
         oc.addEventListener('webglcontextrestored', () => { og.clearColor(0, 1, 0, 1); og.clear(og.COLOR_BUFFER_BIT); const b = new Uint8Array(4); og.readPixels(0, 0, 1, 1, og.RGBA, og.UNSIGNED_BYTE, b); ev.push('restored:' + b.join('-')); });
         lc.loseContext(); 'ok'",
    );
    t.settle();
    assert_eq!(t.js("ev.join() + ' ' + og.isContextLost()"), "lost:true:true true");
    t.js("lc.restoreContext(); 'ok'");
    t.settle();
    assert_eq!(t.js("ev.join() + ' ' + og.isContextLost()"), "lost:true:true,restored:0-255-0-255 false");

    // En un worker, con un `OffscreenCanvas` transferido.
    t.js("const src = `onmessage = e => { const o = e.data; const g = o.getContext('webgl');
           o.addEventListener('webglcontextlost', ev => postMessage('lost:' + (ev instanceof WebGLContextEvent) + ':' + (ev.target === o)));
           g.getExtension('WEBGL_lose_context').loseContext(); };`;
         window.wr = '';
         const w = new Worker(URL.createObjectURL(new Blob([src])));
         w.onmessage = e => { wr = e.data; };
         const c2 = document.createElement('canvas'); const off = c2.transferControlToOffscreen(); w.postMessage(off, [off]); 'ok'");
    // El plazo solo es un tope contra cuelgues de la prueba.
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        t.tick(0);
        let r = t.js("wr");
        if !r.is_empty() {
            assert_eq!(r, "lost:true:true");
            break;
        }
        assert!(Instant::now() < end, "{:?}", t.host.console);
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Con la memoria de WebAssembly (compartida) la vista que se pasa es el monton entero: de ella
/// solo se copia lo que cada llamada lee.
#[test]
fn calls_on_the_wasm_heap_copy_only_what_they_read() {
    let mut t = gl2();
    t.js(r#"
        const heap = new WebAssembly.Memory({ initial: 64, maximum: 64, shared: true }).buffer;
        window.u8 = new Uint8Array(heap); window.f32 = new Float32Array(heap); window.i32 = new Int32Array(heap);
        u8.set([255, 0, 0, 255], 1000); f32.set([0, 1, 0, 1], 500); f32.set([-1, -1, 3, -1, -1, 3], 2000); i32[900] = 7;
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nuniform vec4 c;\nuniform sampler2D s;\nuniform int k;\nout vec4 o;\nvoid main() { o = k == 7 ? texture(s, vec2(0.5)) + c : vec4(1.0); }');
        gl.getError()
        "#);
    let before = rsm_shmem::copied_bytes();
    let r = t.js(r#"
        const p = gl.getParameter(gl.CURRENT_PROGRAM);
        const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, u8, 1000);
        gl.texSubImage2D(gl.TEXTURE_2D, 0, 0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, u8, 1000);
        gl.bufferData(gl.ARRAY_BUFFER, f32, gl.STATIC_DRAW, 2000, 6);
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, f32, 2000, 6);
        gl.uniform4fv(gl.getUniformLocation(p, 'c'), f32, 500, 4);
        gl.uniform1iv(gl.getUniformLocation(p, 'k'), i32, 900, 1);
        gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        px(8, 8) + ' ' + gl.getError()
        "#);
    assert_eq!(r, "255,255,0,255 0");
    let copied = rsm_shmem::copied_bytes() - before;
    assert!(copied < 1024, "{copied} bytes copiados");
}
