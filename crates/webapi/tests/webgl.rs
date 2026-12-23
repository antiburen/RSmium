//! `WebGLRenderingContext` desde JavaScript, con un ejecutor WARP en el proceso de pruebas.
#![forbid(unsafe_code)]

mod common;
use common::*;

fn gl_window() -> (rsm_webapi::Window, std::rc::Rc<Shared>) {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(0x9e3779b97f4a7c15), webgl: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, s) = window_with_shared(
        "<!DOCTYPE html><html><head></head><body></body></html>",
        rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() },
        shared,
    );
    js(&mut w, "var c = document.createElement('canvas'); c.width = 16; c.height = 16; document.body.appendChild(c); var gl = c.getContext('webgl');");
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
function px(x, y) { const b = new Uint8Array(4); gl.readPixels(x, y, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, b); return Array.from(b).join(','); }
"#;

/// Sin GPU las interfaces estan, como en Chrome, y es `getContext` quien da null.
#[test]
fn no_backend_no_context() {
    let (mut w, _) = window();
    check(
        &mut w,
        "eq(typeof WebGLRenderingContext, 'function'); const c = document.createElement('canvas'); eq(c.getContext('webgl'), null); eq(c.getContext('webgl2'), null); assert(c.getContext('2d') === null || typeof c.getContext('2d') === 'object');",
    );
}

/// Crear la ventana no llega al proceso de GPU (seria esperarlo antes de la primera pintada): solo
/// lo hace el primer `getContext` de WebGL, una vez por lienzo.
#[test]
fn creating_a_window_does_not_ask_the_gpu() {
    let shared = std::rc::Rc::new(Shared { webgl: std::cell::Cell::new(true), webgl2: std::cell::Cell::new(true), ..Default::default() });
    let (mut w, s) =
        window_with_shared("<!DOCTYPE html><canvas></canvas>", rsm_webapi::WindowOptions { url: "https://example.test/".into(), ..Default::default() }, shared);
    check(
        &mut w,
        "eq(typeof WebGLRenderingContext, 'function'); eq(typeof WebGL2RenderingContext, 'function'); document.querySelector('canvas').getContext('2d');",
    );
    assert_eq!(s.gl_backends.get(), 0);
    check(&mut w, "const c = document.createElement('canvas'); assert(c.getContext('webgl') !== null); eq(c.getContext('webgl'), c.getContext('webgl'));");
    assert_eq!(s.gl_backends.get(), 1);
}

#[test]
fn context_basics_and_generic_parameters() {
    let (mut w, _) = gl_window();
    check(
        &mut w,
        r#"
        assert(gl instanceof WebGLRenderingContext);
        eq(c.getContext('webgl'), gl, 'mismo contexto');
        eq(c.getContext('2d'), null);
        eq(gl.canvas, c);
        eq(gl.drawingBufferWidth, 16);
        eq(gl.getParameter(gl.RENDERER), 'WebKit WebGL');
        eq(gl.getParameter(gl.VENDOR), 'WebKit');
        eq(gl.getExtension('WEBGL_debug_renderer_info'), null);
        eq(gl.getParameter(gl.MAX_TEXTURE_SIZE), 16384);
        eq(gl.getParameter(gl.VIEWPORT).join(), '0,0,16,16');
        eq(gl.getError(), gl.NO_ERROR);
        gl.enable(0x1234); eq(gl.getError(), gl.INVALID_ENUM); eq(gl.getError(), gl.NO_ERROR);
        eq(gl.getContextAttributes().antialias, false);
        assert(gl.getSupportedExtensions().indexOf('OES_vertex_array_object') >= 0);
        const vao = gl.getExtension('OES_vertex_array_object'); assert(vao); eq(gl.getExtension('oes_vertex_array_object'), vao);
        const b = gl.createBuffer(); eq(gl.isBuffer(b), false); gl.bindBuffer(gl.ARRAY_BUFFER, b); eq(gl.isBuffer(b), true);
        eq(gl.getParameter(gl.ARRAY_BUFFER_BINDING), b);
        gl.bindBuffer(gl.ELEMENT_ARRAY_BUFFER, b); eq(gl.getError(), gl.INVALID_OPERATION, 'tipos de buffer');
        gl.deleteBuffer(b); eq(gl.getParameter(gl.ARRAY_BUFFER_BINDING), null); eq(gl.isBuffer(b), false);
        gl.bindBuffer(gl.ARRAY_BUFFER, b); eq(gl.getError(), gl.INVALID_OPERATION, 'borrado');
        throws(() => gl.bindBuffer(gl.ARRAY_BUFFER, {}), 'TypeError');
        throws(() => gl.clear(), 'TypeError');
        "#,
    );
}

#[test]
fn draws_and_reads_pixels() {
    let (mut w, _) = gl_window();
    let src = format!(
        "{PROGRAM}{}",
        r#"
        gl.clearColor(0, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT);
        const c0 = px(5, 5).split(',').map(Number);
        assert(c0[0] <= 1 && c0[1] <= 1 && c0[2] >= 254 && c0[3] === 255, 'borrado ' + c0);
        const p = prog('attribute vec2 a; void main(){ gl_Position = vec4(a, 0.0, 1.0); }',
                       'precision mediump float; uniform vec4 col; void main(){ gl_FragColor = col; }');
        const loc = gl.getUniformLocation(p, 'col'); assert(loc);
        eq(gl.getAttribLocation(p, 'a'), 0);
        const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        gl.uniform4f(loc, 1, 0, 0, 1);
        eq(gl.getUniform(p, loc).join(), '1,0,0,1');
        gl.drawArrays(gl.TRIANGLES, 0, 3);
        eq(gl.getError(), gl.NO_ERROR);
        // Abajo a la izquierda rojo (con la perturbacion, como mucho 1 de diferencia).
        const v = px(1, 1).split(',').map(Number);
        assert(v[0] >= 254 && v[1] <= 1 && v[2] <= 1 && v[3] === 255, 'rojo ' + v);
        const t = px(14, 14).split(',').map(Number);
        assert(t[2] >= 254 && t[0] <= 1, 'azul ' + t);
        // Fuera de rango: INVALID_OPERATION y nada dibujado.
        gl.drawArrays(gl.TRIANGLES, 0, 30); eq(gl.getError(), gl.INVALID_OPERATION);
        gl.uniform1f(loc, 1); eq(gl.getError(), gl.INVALID_OPERATION, 'tipo de uniforme');
        "#
    );
    check(&mut w, &src);
}

#[test]
fn textures_from_arrays_and_image_data() {
    let (mut w, _) = gl_window();
    let src = format!(
        "{PROGRAM}{}",
        r#"
        prog('attribute vec2 a; varying vec2 uv; void main(){ uv = a * 0.5 + 0.5; gl_Position = vec4(a, 0.0, 1.0); }',
             'precision mediump float; varying vec2 uv; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, uv); }');
        const b = gl.createBuffer(); gl.bindBuffer(gl.ARRAY_BUFFER, b);
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, 1,1, -1,1]), gl.STATIC_DRAW);
        gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
        const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
        // RGB con alineacion 4: filas de 6 bytes rellenas a 8.
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGB, 2, 2, 0, gl.RGB, gl.UNSIGNED_BYTE, new Uint8Array([255,0,0, 0,255,0, 0,0, 0,0,255, 255,255,0, 0,0]));
        eq(gl.getError(), gl.NO_ERROR);
        gl.drawArrays(gl.TRIANGLE_FAN, 0, 4);
        const near = (s, w) => s.split(',').map(Number).every((x, i) => Math.abs(x - w[i]) <= 1);
        assert(near(px(2, 2), [255,0,0,255]), px(2,2));
        assert(near(px(13, 13), [255,255,0,255]), px(13,13));
        // Tipo de vista equivocado.
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Float32Array(4)); eq(gl.getError(), gl.INVALID_OPERATION);
        // Datos cortos.
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 4, 4, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(8)); eq(gl.getError(), gl.INVALID_OPERATION);
        // UNPACK_FLIP_Y_WEBGL: la ultima fila pasa a ser la primera.
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, true);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 2, 2, 0, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array([0,0,255,255, 0,0,255,255, 0,255,0,255, 0,255,0,255]));
        eq(gl.getError(), gl.NO_ERROR);
        gl.drawArrays(gl.TRIANGLE_FAN, 0, 4);
        assert(near(px(2, 2), [0,255,0,255]), 'volteada ' + px(2,2));
        "#
    );
    check(&mut w, &src);
}

#[test]
fn lose_and_restore_context() {
    let (mut w, _) = gl_window();
    check(
        &mut w,
        r#"
        window.events = []; window.lc = gl.getExtension('WEBGL_lose_context');
        c.addEventListener('webglcontextlost', e => { events.push('lost'); e.preventDefault(); });
        c.addEventListener('webglcontextrestored', () => events.push('restored'));
        const ext = gl.getExtension('WEBGL_lose_context');
        const b = gl.createBuffer();
        ext.loseContext();
        eq(gl.isContextLost(), true);
        eq(gl.getError(), gl.CONTEXT_LOST_WEBGL); eq(gl.getError(), gl.NO_ERROR);
        eq(gl.createBuffer(), null);
        eq(gl.getParameter(gl.VIEWPORT), null);
        gl.clear(gl.COLOR_BUFFER_BIT); eq(gl.getError(), gl.NO_ERROR);
        "#,
    );
    w.run_tasks(100);
    check(&mut w, "eq(events.join(), 'lost'); eq(gl.getExtension('WEBGL_lose_context'), null); lc.restoreContext();");
    w.run_tasks(100);
    w.run_tasks(100);
    check(&mut w, "eq(events.join(), 'lost,restored'); eq(gl.isContextLost(), false); assert(gl.createBuffer());");
}

/// Regresion: si una orden descubre la perdida a mitad de una tarea (aqui `readPixels`, que
/// devolvia sin anunciarla), el final de la tarea dispara `webglcontextlost` igualmente, y la
/// pagina que lo cancela recupera el contexto.
#[test]
fn loss_found_mid_task_is_announced() {
    let (mut w, s) = gl_window();
    check(
        &mut w,
        "window.events = []; c.addEventListener('webglcontextlost', e => { events.push('lost'); e.preventDefault(); }); c.addEventListener('webglcontextrestored', () => events.push('restored'));",
    );
    s.gl_dead.set(true);
    check(&mut w, "gl.clear(gl.COLOR_BUFFER_BIT); gl.readPixels(0, 0, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, new Uint8Array(4)); eq(gl.isContextLost(), true);");
    // El "proceso de GPU" vuelve antes de que la pagina pida recuperar el contexto.
    s.gl_dead.set(false);
    w.run_tasks(100);
    w.run_tasks(100);
    check(&mut w, "eq(events.join(), 'lost,restored'); eq(gl.isContextLost(), false); assert(gl.createBuffer());");
}

#[test]
fn hostile_arguments_do_not_panic() {
    let (mut w, _) = gl_window();
    check(
        &mut w,
        r#"
        const junk = [undefined, null, NaN, -1, 1e300, -1e300, 0x7fffffff, -0x80000000, 4294967296, {}, [], 'x', true, new Float32Array(3), new Uint8Array(0)];
        const names = Object.getOwnPropertyNames(WebGLRenderingContext.prototype).filter(n => typeof gl[n] === 'function');
        let calls = 0;
        for (const n of names) {
          for (let k = 0; k < 40; k++) {
            const args = []; for (let i = 0; i < 9; i++) args.push(junk[(k * 7 + i * 13 + n.length) % junk.length]);
            try { gl[n].apply(gl, args); } catch (e) {}
            calls++;
          }
        }
        assert(calls > 1000);
        gl.getError();
        "#,
    );
}

const TEXTURED: &str = r#"
function texturedQuad() {
  prog('attribute vec2 p; varying vec2 t; void main(){ t = p * 0.5 + 0.5; gl_Position = vec4(p, 0.0, 1.0); }',
       'precision mediump float; varying vec2 t; uniform sampler2D s; void main(){ gl_FragColor = texture2D(s, t); }');
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1,-1, 1,-1, -1,1, -1,1, 1,-1, 1,1]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);
  const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  return t;
}
"#;

/// Regresion: `UNPACK_PREMULTIPLY_ALPHA_WEBGL` tambien premultiplica los tipos empaquetados.
#[test]
fn premultiplies_packed_uploads() {
    let (mut w, _) = gl_window();
    let script = format!(
        "{PROGRAM}{TEXTURED}{}",
        r#"
        texturedQuad();
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);
        // 4444: rojo 15, alfa 5 -> rojo 5 (85 de 255).
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_SHORT_4_4_4_4, new Uint16Array([0xF005]));
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        nearpx(px(8, 8), '85,0,0,85');
        // 5551 con alfa 0: todo a cero.
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 1, 1, 0, gl.RGBA, gl.UNSIGNED_SHORT_5_5_5_1, new Uint16Array([0xF800]));
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        nearpx(px(8, 8), '0,0,0,0');
        "#
    );
    check(&mut w, &script);
}

/// Regresion: un lienzo WebGL como fuente de `texImage2D` da su dibujo, tambien en una tarea
/// posterior a presentarlo (cuando su buffer de dibujo ya se borro).
#[test]
fn webgl_canvas_is_an_image_source() {
    let (mut w, _) = gl_window();
    js(
        &mut w,
        "var c2 = document.createElement('canvas'); c2.width = 2; c2.height = 2; document.body.appendChild(c2); var g2 = c2.getContext('webgl'); g2.clearColor(0, 1, 0, 1); g2.clear(g2.COLOR_BUFFER_BIT);",
    );
    let script = format!(
        "{PROGRAM}{TEXTURED}{}",
        r#"
        texturedQuad();
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, c2);
        gl.drawArrays(gl.TRIANGLES, 0, 6);
        nearpx(px(8, 8), '0,255,0,255', 'en la misma tarea');
        "#
    );
    check(&mut w, &script);
    w.run_tasks(10);
    check(
        &mut w,
        "gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, c2); gl.drawArrays(gl.TRIANGLES, 0, 6); const b = new Uint8Array(4); gl.readPixels(8, 8, 1, 1, gl.RGBA, gl.UNSIGNED_BYTE, b); const v = Array.from(b); assert(v[0] <= 1 && v[1] >= 254 && v[2] <= 1 && v[3] >= 254, 'tras presentarlo ' + v);",
    );
}

#[test]
fn los_numeros_de_webgl_no_usan_nada_de_la_pagina() {
    let (mut w, _) = gl_window();
    js(&mut w, &std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../engine/tests/common/traps.js")).unwrap());
    js(
        &mut w,
        "var get = gl.getParameter, key = gl.COLOR_CLEAR_VALUE, dims = gl.MAX_VIEWPORT_DIMS, mask = gl.COLOR_WRITEMASK, F = Float32Array, I = Int32Array, a, b, m;",
    );
    js(&mut w, "spy(); a = Ap(get, gl, [key]); b = Ap(get, gl, [dims]); m = Ap(get, gl, [mask]); ''");
    check(
        &mut w,
        "let o = ''; for (let i = 0; i < seen.length; i++) o += seen[i] + ' '; eq(o, ''); assert(a instanceof F && b instanceof I && m.length === 4);",
    );
}
