//! `WebGL2RenderingContext` desde JavaScript, con un ejecutor WARP en el proceso de pruebas.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn gl2_window() -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    gl2_window_isolated(false)
}

fn gl2_window_isolated(cross_origin_isolated: bool) -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    let shared = std::rc::Rc::new(Shared {
        seed: std::cell::Cell::new(0x9e3779b97f4a7c15),
        webgl: std::cell::Cell::new(true),
        webgl2: std::cell::Cell::new(true),
        ..Default::default()
    });
    let (mut w, s) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), cross_origin_isolated, ..Default::default() },
        shared,
    );
    js(&mut w, "var c = document.createElement('canvas'); c.width = 16; c.height = 16; document.body.appendChild(c); var gl = c.getContext('webgl2');");
    (w, s)
}

const PROGRAM: &str = r#"
// `readPixels` lleva la perturbacion contra huellas (clave aleatoria por sesion): +-1 por canal.
function nearpx(got, want, m) {
  const g = String(got).split(',').map(Number), w = String(want).split(',').map(Number);
  if (g.length !== w.length || g.some((x, i) => Math.abs(x - w[i]) > 1)) throw new Error('nearpx: ' + (m || '') + ' got ' + got + ' want ' + want);
}
function prog(vs, fs) {
  const v = gl.createShader(gl.VERTEX_SHADER); gl.shaderSource(v, vs); gl.compileShader(v);
  assert(gl.getShaderParameter(v, gl.COMPILE_STATUS), gl.getShaderInfoLog(v));
  const f = gl.createShader(gl.FRAGMENT_SHADER); gl.shaderSource(f, fs); gl.compileShader(f);
  assert(gl.getShaderParameter(f, gl.COMPILE_STATUS), gl.getShaderInfoLog(f));
  const p = gl.createProgram(); gl.attachShader(p, v); gl.attachShader(p, f); gl.linkProgram(p);
  assert(gl.getProgramParameter(p, gl.LINK_STATUS), gl.getProgramInfoLog(p));
  gl.useProgram(p); return p;
}
function quad() {
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
}
const VS = '#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }';
function px(x, y) { const b = new Uint8Array(4); gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, b); return Array.from(b).join(','); }
"#;

#[test]
fn context_and_parameters() {
    let (mut w, _) = gl2_window();
    check(
        &mut w,
        r#"
        assert(gl instanceof WebGL2RenderingContext, 'clase');
        eq(c.getContext('webgl2'), gl, 'mismo contexto');
        eq(c.getContext('webgl'), null, 'otra version: null');
        eq(gl.getParameter(gl.VERSION), 'WebGL 2.0 (OpenGL ES 3.0 Chromium)');
        eq(gl.getParameter(gl.SHADING_LANGUAGE_VERSION), 'WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)');
        eq(gl.getParameter(gl.MAX_3D_TEXTURE_SIZE), 2048);
        eq(gl.getParameter(gl.MAX_DRAW_BUFFERS), 8);
        eq(gl.getParameter(gl.UNIFORM_BUFFER_OFFSET_ALIGNMENT), 256);
        eq(gl.INVALID_INDEX, 4294967295);
        eq(gl.TIMEOUT_IGNORED, -1);
        eq(gl.getExtension('OES_vertex_array_object'), null, 'del nucleo');
        assert(gl.getExtension('EXT_color_buffer_float'), 'EXT_color_buffer_float');
        assert(gl.getSupportedExtensions().indexOf('EXT_color_buffer_float') >= 0);
        eq(gl.getError(), gl.NO_ERROR);
        "#,
    );
}

#[test]
fn draws_with_uniform_blocks_and_reads_back() {
    let (mut w, _) = gl2_window();
    let script = format!(
        "{PROGRAM}{}",
        r#"
        const p = prog(VS, '#version 300 es\nprecision highp float;\nlayout(std140) uniform Col { vec4 a; vec4 b; };\nout vec4 o;\nvoid main() { o = a + b; }');
        quad();
        const i = gl.getUniformBlockIndex(p, 'Col');
        eq(i, 0);
        eq(gl.getActiveUniformBlockParameter(p, i, gl.UNIFORM_BLOCK_DATA_SIZE), 32);
        eq(gl.getActiveUniformBlockName(p, i), 'Col');
        const idx = gl.getUniformIndices(p, ['a', 'b']);
        eq(gl.getActiveUniforms(p, idx, gl.UNIFORM_OFFSET).join(), '0,16');
        gl.uniformBlockBinding(p, i, 3);
        const ub = gl.createBuffer();
        gl.bindBufferBase(gl.UNIFORM_BUFFER, 3, ub);
        gl.bufferData(gl.UNIFORM_BUFFER, new Float32Array([1, 0, 0, 0.5, 0, 0, 1, 0.5]), gl.DYNAMIC_DRAW);
        eq(gl.getIndexedParameter(gl.UNIFORM_BUFFER_BINDING, 3), ub);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        eq(gl.getError(), gl.NO_ERROR);
        nearpx(px(8, 8), '255,0,255,255');
        // Sin buffer en su enlace, el dibujo no es valido.
        gl.bindBufferBase(gl.UNIFORM_BUFFER, 3, null);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        eq(gl.getError(), gl.INVALID_OPERATION);
        "#
    );
    check(&mut w, &script);
}

#[test]
fn textures_storage_3d_and_integer_targets() {
    let (mut w, _) = gl2_window();
    let script = format!(
        "{PROGRAM}{}",
        r#"
        // Textura 3D desde datos con UNPACK_ROW_LENGTH y UNPACK_IMAGE_HEIGHT.
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_3D, t);
        gl.texStorage3D(gl.TEXTURE_3D, 1, gl.R8, 1, 1, 2);
        eq(gl.getTexParameter(gl.TEXTURE_3D, gl.TEXTURE_IMMUTABLE_FORMAT), true);
        gl.pixelStorei(gl.UNPACK_ALIGNMENT, 1); gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 2); gl.pixelStorei(gl.UNPACK_IMAGE_HEIGHT, 1);
        gl.texSubImage3D(gl.TEXTURE_3D, 0, 0, 0, 0, 1, 1, 2, gl.RED, gl.UNSIGNED_BYTE, new Uint8Array([0, 9, 255, 9]));
        gl.pixelStorei(gl.UNPACK_ROW_LENGTH, 0); gl.pixelStorei(gl.UNPACK_IMAGE_HEIGHT, 0);
        gl.texParameteri(gl.TEXTURE_3D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texParameteri(gl.TEXTURE_3D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        prog(VS, '#version 300 es\nprecision highp float;\nprecision highp sampler3D;\nuniform sampler3D t;\nout vec4 o;\nvoid main() { o = vec4(texture(t, vec3(0.5, 0.5, 0.75)).r, 0.0, 0.0, 1.0); }');
        quad();
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        eq(gl.getError(), gl.NO_ERROR);
        nearpx(px(3, 3), '255,0,0,255');
        // Destino entero: clearBufferuiv y readPixels con RGBA_INTEGER.
        const it = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, it);
        gl.texStorage2D(gl.TEXTURE_2D, 1, gl.RGBA32UI, 2, 2);
        const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, it, 0);
        eq(gl.checkFramebufferStatus(gl.FRAMEBUFFER), gl.FRAMEBUFFER_COMPLETE);
        gl.clearBufferuiv(gl.COLOR, 0, new Uint32Array([7, 8, 4000000000, 1]));
        eq(gl.getParameter(gl.IMPLEMENTATION_COLOR_READ_FORMAT), gl.RGBA_INTEGER);
        const out = new Uint32Array(4);
        gl.readPixels(1, 1, 1, 1, gl.RGBA_INTEGER, gl.UNSIGNED_INT, out);
        eq(gl.getError(), gl.NO_ERROR);
        eq(Array.from(out).join(), '7,8,4000000000,1');
        gl.readPixels(1, 1, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4));
        eq(gl.getError(), gl.INVALID_OPERATION, 'formato no admitido');
        gl.bindFramebuffer(gl.FRAMEBUFFER, null);
        "#
    );
    check(&mut w, &script);
}

#[test]
fn buffers_copy_and_read_back() {
    let (mut w, _) = gl2_window();
    check(
        &mut w,
        r#"
        const a = gl.createBuffer(), b = gl.createBuffer();
        gl.bindBuffer(gl.COPY_READ_BUFFER, a);
        gl.bufferData(gl.COPY_READ_BUFFER, new Uint8Array([0, 1, 2, 3, 4, 5, 6, 7]), gl.STATIC_DRAW, 2, 4);
        eq(gl.getBufferParameter(gl.COPY_READ_BUFFER, gl.BUFFER_SIZE), 4);
        gl.bindBuffer(gl.COPY_WRITE_BUFFER, b);
        gl.bufferData(gl.COPY_WRITE_BUFFER, 8, gl.STATIC_DRAW);
        gl.copyBufferSubData(gl.COPY_READ_BUFFER, gl.COPY_WRITE_BUFFER, 1, 4, 3);
        const out = new Uint8Array(8);
        gl.getBufferSubData(gl.COPY_WRITE_BUFFER, 0, out);
        eq(gl.getError(), gl.NO_ERROR);
        eq(Array.from(out).join(), '0,0,0,0,3,4,5,0');
        gl.getBufferSubData(gl.COPY_WRITE_BUFFER, 6, out);
        eq(gl.getError(), gl.INVALID_VALUE, 'fuera del buffer');
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, a);
        eq(gl.getError(), gl.NO_ERROR, 'los de copia aun no tienen tipo');
        gl.bindBuffer(gl.ARRAY_BUFFER, a);
        eq(gl.getError(), gl.INVALID_OPERATION, 'ya es de indices');
        "#,
    );
}

#[test]
fn queries_syncs_samplers_and_vertex_arrays() {
    let (mut w, _) = gl2_window();
    check(
        &mut w,
        r#"
        const q = gl.createQuery();
        gl.beginQuery(gl.ANY_SAMPLES_PASSED, q);
        eq(gl.getQuery(gl.ANY_SAMPLES_PASSED, gl.CURRENT_QUERY), q);
        gl.endQuery(gl.ANY_SAMPLES_PASSED);
        eq(gl.getQueryParameter(q, gl.QUERY_RESULT_AVAILABLE), false, 'no en la misma tarea');
        eq(gl.isQuery(q), true);
        const s = gl.fenceSync(gl.SYNC_GPU_COMMANDS_COMPLETE, 0);
        eq(gl.getSyncParameter(s, gl.SYNC_STATUS), gl.UNSIGNALED);
        eq(gl.clientWaitSync(s, 0, 0), gl.TIMEOUT_EXPIRED);
        gl.clientWaitSync(s, 0, 10);
        eq(gl.getError(), gl.INVALID_OPERATION, 'espera mayor que el maximo');
        window.later = [q, s];
        const sm = gl.createSampler();
        gl.samplerParameteri(sm, gl.TEXTURE_WRAP_R, gl.CLAMP_TO_EDGE);
        eq(gl.getSamplerParameter(sm, gl.TEXTURE_WRAP_R), gl.CLAMP_TO_EDGE);
        gl.bindSampler(2, sm);
        gl.activeTexture(gl.TEXTURE2);
        eq(gl.getParameter(gl.SAMPLER_BINDING), sm);
        const v = gl.createVertexArray();
        assert(v instanceof WebGLVertexArrayObject);
        gl.bindVertexArray(v);
        eq(gl.getParameter(gl.VERTEX_ARRAY_BINDING), v);
        gl.beginTransformFeedback(gl.POINTS);
        eq(gl.getError(), gl.INVALID_OPERATION, 'sin retroalimentacion de transformaciones');
        "#,
    );
    // En otra tarea ya estan.
    w.run_tasks(10);
    check(
        &mut w,
        r#"
        const [q, s] = window.later;
        eq(gl.getQueryParameter(q, gl.QUERY_RESULT_AVAILABLE), true);
        eq(gl.getQueryParameter(q, gl.QUERY_RESULT), 0, 'sin dibujos');
        eq(gl.getSyncParameter(s, gl.SYNC_STATUS), gl.SIGNALED);
        eq(gl.clientWaitSync(s, 0, 0), gl.ALREADY_SIGNALED);
        "#,
    );
}

/// Sin activar, WebGL 2 no existe: las paginas siguen con WebGL 1.
#[test]
fn hidden_unless_enabled() {
    let shared = std::rc::Rc::new(Shared { webgl: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, _) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    check(
        &mut w,
        "const c = document.createElement('canvas'); eq(c.getContext('webgl2'), null); eq('WebGL2RenderingContext' in window, false); assert(c.getContext('webgl') instanceof WebGLRenderingContext);",
    );
}

/// Regresion: buffers de pixeles en lectura y subida, lo de fuera del destino sin tocar,
/// combinaciones de `PACK_*` imposibles y muestreadores de un tipo distinto de la textura.
#[test]
fn pixel_buffers_bounds_and_sampler_types() {
    let (mut w, _) = gl2_window();
    let script = format!(
        "{PROGRAM}{}",
        r#"
        gl.clearColor(1, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT);
        // Lectura a un buffer de pixeles, con un pixel fuera del lienzo que no se toca.
        const pb = gl.createBuffer(); gl.bindBuffer(gl.PIXEL_PACK_BUFFER, pb);
        gl.bufferData(gl.PIXEL_PACK_BUFFER, new Uint8Array([9,9,9,9, 9,9,9,9]), gl.STATIC_READ);
        gl.readPixels(15, 0, 2, 1, gl.RGBA, gl.UNSIGNED_BYTE, 0);
        eq(gl.getError(), gl.NO_ERROR);
        const out = new Uint8Array(8); gl.getBufferSubData(gl.PIXEL_PACK_BUFFER, 0, out);
        nearpx(Array.from(out).join(), '255,0,0,255,9,9,9,9');
        gl.readPixels(0, 0, 3, 1, gl.RGBA, gl.UNSIGNED_BYTE, 0);
        eq(gl.getError(), gl.INVALID_OPERATION, 'buffer pequeno');
        gl.bindBuffer(gl.PIXEL_PACK_BUFFER, null);
        // PACK_ROW_LENGTH menor que el ancho mas lo saltado.
        gl.pixelStorei(gl.PACK_ROW_LENGTH, 1); gl.pixelStorei(gl.PACK_SKIP_PIXELS, 1);
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(64));
        eq(gl.getError(), gl.INVALID_OPERATION, 'combinacion imposible');
        gl.pixelStorei(gl.PACK_ROW_LENGTH, 0); gl.pixelStorei(gl.PACK_SKIP_PIXELS, 0);
        // Subida desde un buffer de pixeles y muestreo.
        const ub = gl.createBuffer(); gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, ub);
        gl.bufferData(gl.PIXEL_UNPACK_BUFFER, new Uint8Array([0, 0, 0, 0, 0, 255, 0, 255]), gl.STATIC_DRAW);
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, 4);
        eq(gl.getError(), gl.NO_ERROR);
        gl.bindBuffer(gl.PIXEL_UNPACK_BUFFER, null);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        prog('#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }',
             '#version 300 es\nprecision highp float;\nuniform sampler2D s;\nout vec4 o;\nvoid main() { o = texture(s, vec2(0.5)); }');
        quad();
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        nearpx(px(8, 8), '0,255,0,255');
        // Una textura entera en un muestreador de reales: error al dibujar.
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA8UI, 1, 1, 0, gl.RGBA_INTEGER, gl.UNSIGNED_BYTE, null);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        eq(gl.getError(), gl.INVALID_OPERATION, 'tipo de textura');
        "#
    );
    check(&mut w, &script);
}

/// Todo WebGL admite memoria compartida (`[AllowShared]`): se suben y se leen los bytes de un
/// `SharedArrayBuffer`, sin tratarlo como vacio.
#[test]
fn shared_memory_views_are_uploaded_and_read_back() {
    let (mut w, _) = gl2_window_isolated(true);
    let script = format!(
        "{PROGRAM}{}",
        r#"
        const sab = new SharedArrayBuffer(16);
        const v = new Uint8Array(sab);
        v.set([1, 2, 3, 4, 5, 6, 7, 8]);
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
        const size = () => gl.getBufferParameter(gl.ARRAY_BUFFER, gl.BUFFER_SIZE);
        const read = n => { const o = new Uint8Array(n); gl.getBufferSubData(gl.ARRAY_BUFFER, 0, o); return o.join(); };
        gl.bufferData(gl.ARRAY_BUFFER, v.subarray(0, 8), gl.STATIC_DRAW);
        eq(size(), 8); eq(read(8), '1,2,3,4,5,6,7,8');
        gl.bufferData(gl.ARRAY_BUFFER, sab, gl.STATIC_DRAW);
        eq(size(), 16);
        gl.bufferData(gl.ARRAY_BUFFER, v, gl.STATIC_DRAW, 1, 2);
        eq(size(), 2); eq(read(2), '2,3');
        gl.bufferSubData(gl.ARRAY_BUFFER, 0, v.subarray(4, 6));
        eq(read(2), '5,6');
        // Hacia una vista compartida: solo el hueco pedido.
        const out = new Uint8Array(new SharedArrayBuffer(8));
        gl.getBufferSubData(gl.ARRAY_BUFFER, 0, out.subarray(3, 5));
        eq(out.join(), '0,0,0,5,6,0,0,0');
        // Listas de numeros de una vista compartida (`Float32List`).
        const f = new Float32Array(new SharedArrayBuffer(16));
        f.set([0, 1, 0, 1]);
        gl.clearBufferfv(gl.COLOR, 0, f);
        const px1 = new Uint8Array(new SharedArrayBuffer(12));
        gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, px1.subarray(4, 8));
        nearpx(px1.join(), '0,0,0,0,0,255,0,255,0,0,0,0', 'readPixels en un SharedArrayBuffer');
        // Textura desde una vista compartida.
        const t = gl.createTexture();
        gl.bindTexture(gl.TEXTURE_2D, t);
        const texel = new Uint8Array(new SharedArrayBuffer(4));
        texel.set([255, 0, 0, 255]);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, texel);
        const fb = gl.createFramebuffer();
        gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, t, 0);
        nearpx(px(0, 0), '255,0,0,255', 'textura');
        eq(gl.getError(), gl.NO_ERROR);
        // WebGL 1 lee por otro camino.
        const g1 = document.createElement('canvas').getContext('webgl');
        g1.clearColor(0, 0, 1, 1);
        g1.clear(g1.COLOR_BUFFER_BIT);
        const px0 = new Uint8Array(new SharedArrayBuffer(4));
        g1.readPixels(0, 0, 1, 1, g1.RGBA, g1.UNSIGNED_BYTE, px0);
        nearpx(px0.join(), '0,0,255,255', 'readPixels de WebGL 1');
        eq(g1.getError(), g1.NO_ERROR);
        "#
    );
    check(&mut w, &script);
}

#[test]
fn constants_cannot_be_changed() {
    let (mut w, _) = gl2_window();
    check(
        &mut w,
        r#"
        for (const o of [WebGL2RenderingContext, WebGL2RenderingContext.prototype]) {
            for (const k of ['READ_BUFFER', 'TIMEOUT_IGNORED', 'UNIFORM_BUFFER', 'ARRAY_BUFFER']) {
                const d = Object.getOwnPropertyDescriptor(o, k);
                assert(d.enumerable && !d.writable && !d.configurable, k);
            }
        }
        "#,
    );
}
