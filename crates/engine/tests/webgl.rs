//! WebGL a traves del motor (con lienzo 2D, `ImageData` e `ImageBitmap` de verdad), con un
//! ejecutor WARP en el propio proceso.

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
