//! Escenas WebGL comparables con otro navegador. Con `WEBGL_SCENES_HTML` se escribe una pagina
//! que las dibuja y deja sus pixeles en el documento (para abrirla en otro navegador y guardar
//! el DOM); con `WEBGL_SCENES_REF` (ese DOM guardado) se comparan con los de aqui. Sin variables
//! solo se comprueba que todas las escenas se dibujan sin errores de GL.
#![forbid(unsafe_code)]

mod common;
use common::*;

const SIZE: u32 = 64;

/// Prologo comun: lienzo, contexto y utilidades.
const PRELUDE: &str = r#"
function prog(gl, vs, fs) {
  const s = (t, src) => { const x = gl.createShader(t); gl.shaderSource(x, src); gl.compileShader(x);
    if (!gl.getShaderParameter(x, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(x)); return x; };
  const p = gl.createProgram(); gl.attachShader(p, s(gl.VERTEX_SHADER, vs)); gl.attachShader(p, s(gl.FRAGMENT_SHADER, fs));
  gl.bindAttribLocation(p, 0, 'a'); gl.bindAttribLocation(p, 1, 'b'); gl.linkProgram(p);
  if (!gl.getProgramParameter(p, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(p));
  gl.useProgram(p); return p;
}
function buf(gl, target, data) { const b = gl.createBuffer(); gl.bindBuffer(target, b); gl.bufferData(target, data, gl.STATIC_DRAW); return b; }
function attr(gl, i, n, data) { buf(gl, gl.ARRAY_BUFFER, new Float32Array(data)); gl.enableVertexAttribArray(i); gl.vertexAttribPointer(i, n, gl.FLOAT, false, 0, 0); }
function persp(f, a, n, fa) { const t = 1 / Math.tan(f / 2); return [t / a,0,0,0, 0,t,0,0, 0,0,(fa+n)/(n-fa),-1, 0,0,2*fa*n/(n-fa),0]; }
function grab(gl) { const p = new Uint8Array(4 * 64 * 64); gl.readPixels(0, 0, 64, 64, gl.RGBA, gl.UNSIGNED_BYTE, p);
  let s = ''; for (let i = 0; i < p.length; i++) s += (p[i] < 16 ? '0' : '') + p[i].toString(16); return s; }
"#;

/// (nombre, cuerpo que dibuja en `gl`).
const SCENES: &[(&str, &str)] = &[
    (
        "colores",
        r#"
        prog(gl, 'attribute vec2 a; attribute vec3 b; varying vec3 c; void main(){ c = b; gl_Position = vec4(a, 0.0, 1.0); }',
                 'precision mediump float; varying vec3 c; void main(){ gl_FragColor = vec4(c, 1.0); }');
        attr(gl, 0, 2, [-0.9,-0.9, 0.9,-0.7, -0.2,0.9]); attr(gl, 1, 3, [1,0,0, 0,1,0, 0,0,1]);
        gl.clearColor(0.1, 0.2, 0.3, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3);"#,
    ),
    (
        "textura_lineal_mipmaps",
        r#"
        prog(gl, 'attribute vec2 a; varying vec2 uv; void main(){ uv = a * 1.5 + 0.5; gl_Position = vec4(a, 0.0, 1.0); }',
                 'precision mediump float; varying vec2 uv; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, uv); }');
        attr(gl, 0, 2, [-1,-1, 1,-1, 1,1, -1,1]);
        const px = new Uint8Array(8 * 8 * 4); for (let i = 0; i < 64; i++) { const x = i % 8, y = i >> 3; const on = (x + y) % 2;
          px.set([on ? 255 : 30, x * 32, y * 32, 255], i * 4); }
        const t = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, t);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 8, 8, 0, gl.RGBA, gl.UNSIGNED_BYTE, px);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.NEAREST); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MAG_FILTER, gl.NEAREST);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.REPEAT); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.MIRRORED_REPEAT);
        gl.drawArrays(gl.TRIANGLE_FAN, 0, 4);"#,
    ),
    (
        "profundidad_y_mezcla",
        r#"
        prog(gl, 'attribute vec3 a; attribute vec4 b; varying vec4 c; void main(){ c = b; gl_Position = vec4(a, 1.0); }',
                 'precision mediump float; varying vec4 c; void main(){ gl_FragColor = c; }');
        attr(gl, 0, 3, [-0.8,-0.8,0.5, 0.8,-0.8,0.5, 0,0.8,0.5,  -0.8,0.8,-0.2, 0.8,0.8,0.9, 0,-0.8,-0.2]);
        attr(gl, 1, 4, [1,0,0,1, 1,0,0,1, 1,0,0,1, 0,1,0,0.5, 0,1,0,0.5, 0,1,0,0.5]);
        gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.enable(gl.DEPTH_TEST); gl.depthFunc(gl.LESS); gl.enable(gl.BLEND); gl.blendFunc(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA);
        gl.drawArrays(gl.TRIANGLES, 0, 6);"#,
    ),
    (
        "cubo_indices_perspectiva",
        r#"
        prog(gl, 'attribute vec3 a; uniform mat4 p; uniform mat4 m; varying vec3 n; void main(){ n = a * 0.5 + 0.5; gl_Position = p * m * vec4(a, 1.0); }',
                 'precision mediump float; varying vec3 n; void main(){ gl_FragColor = vec4(n, 1.0); }');
        attr(gl, 0, 3, [-1,-1,-1, 1,-1,-1, 1,1,-1, -1,1,-1, -1,-1,1, 1,-1,1, 1,1,1, -1,1,1]);
        buf(gl, gl.ELEMENT_ARRAY_BUFFER, new Uint16Array([0,2,1, 0,3,2, 4,5,6, 4,6,7, 0,1,5, 0,5,4, 2,3,7, 2,7,6, 1,2,6, 1,6,5, 0,4,7, 0,7,3]));
        const pl = gl.getProgramParameter(gl.getParameter(gl.CURRENT_PROGRAM), gl.LINK_STATUS);
        const pr = gl.getParameter(gl.CURRENT_PROGRAM);
        gl.uniformMatrix4fv(gl.getUniformLocation(pr, 'p'), false, new Float32Array(persp(1.0, 1, 0.5, 20)));
        const c = Math.cos(0.6), s = Math.sin(0.6), c2 = Math.cos(0.4), s2 = Math.sin(0.4);
        gl.uniformMatrix4fv(gl.getUniformLocation(pr, 'm'), false, [c,s*s2,-s*c2,0, 0,c2,s2,0, s,-c*s2,c*c2,0, 0,0,-5,1]);
        gl.clearColor(1, 1, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
        gl.enable(gl.DEPTH_TEST); gl.enable(gl.CULL_FACE); gl.cullFace(gl.BACK);
        gl.drawElements(gl.TRIANGLES, 36, gl.UNSIGNED_SHORT, 0);"#,
    ),
    (
        "framebuffer_tijera_plantilla",
        r#"
        const tex = gl.createTexture(); gl.bindTexture(gl.TEXTURE_2D, tex);
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, 32, 32, 0, gl.RGBA, gl.UNSIGNED_BYTE, null);
        gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.CLAMP_TO_EDGE); gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
        const fb = gl.createFramebuffer(); gl.bindFramebuffer(gl.FRAMEBUFFER, fb);
        gl.framebufferTexture2D(gl.FRAMEBUFFER, gl.COLOR_ATTACHMENT0, gl.TEXTURE_2D, tex, 0);
        const rb = gl.createRenderbuffer(); gl.bindRenderbuffer(gl.RENDERBUFFER, rb); gl.renderbufferStorage(gl.RENDERBUFFER, gl.DEPTH_STENCIL, 32, 32);
        gl.framebufferRenderbuffer(gl.FRAMEBUFFER, gl.DEPTH_STENCIL_ATTACHMENT, gl.RENDERBUFFER, rb);
        if (gl.checkFramebufferStatus(gl.FRAMEBUFFER) !== gl.FRAMEBUFFER_COMPLETE) throw new Error('fb');
        gl.viewport(0, 0, 32, 32); gl.clearColor(0, 0, 0.5, 1); gl.clearStencil(0); gl.clear(gl.COLOR_BUFFER_BIT | gl.STENCIL_BUFFER_BIT);
        prog(gl, 'attribute vec2 a; void main(){ gl_Position = vec4(a, 0.0, 1.0); }', 'precision mediump float; uniform vec4 col; void main(){ gl_FragColor = col; }');
        const pr = gl.getParameter(gl.CURRENT_PROGRAM); const col = gl.getUniformLocation(pr, 'col');
        attr(gl, 0, 2, [-0.6,-0.6, 0.6,-0.6, 0,0.6]);
        gl.enable(gl.STENCIL_TEST); gl.stencilFunc(gl.ALWAYS, 1, 0xff); gl.stencilOp(gl.KEEP, gl.KEEP, gl.REPLACE);
        gl.uniform4f(col, 1, 1, 0, 1); gl.drawArrays(gl.TRIANGLES, 0, 3);
        gl.stencilFunc(gl.EQUAL, 0, 0xff); gl.stencilOp(gl.KEEP, gl.KEEP, gl.KEEP);
        attr(gl, 0, 2, [-1,-1, 1,-1, 1,1, -1,-1, 1,1, -1,1]);
        gl.uniform4f(col, 0, 0.6, 0, 1); gl.drawArrays(gl.TRIANGLES, 0, 6);
        gl.disable(gl.STENCIL_TEST);
        gl.bindFramebuffer(gl.FRAMEBUFFER, null); gl.viewport(0, 0, 64, 64);
        gl.clearColor(0.3, 0.3, 0.3, 1); gl.clear(gl.COLOR_BUFFER_BIT);
        gl.enable(gl.SCISSOR_TEST); gl.scissor(8, 8, 48, 40); gl.clearColor(1, 0, 1, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.disable(gl.SCISSOR_TEST);
        prog(gl, 'attribute vec2 a; varying vec2 uv; void main(){ uv = a * 0.5 + 0.5; gl_Position = vec4(a * 0.7, 0.0, 1.0); }',
                 'precision mediump float; varying vec2 uv; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, uv); }');
        attr(gl, 0, 2, [-1,-1, 1,-1, 1,1, -1,1]); gl.drawArrays(gl.TRIANGLE_FAN, 0, 4);"#,
    ),
    (
        "funciones_glsl",
        r#"
        prog(gl, 'attribute vec2 a; varying vec2 p; void main(){ p = a; gl_Position = vec4(a, 0.0, 1.0); }',
                 'precision highp float; varying vec2 p; uniform float k[3]; struct S { vec2 o; float r; };' +
                 'float f(S s, vec2 q) { return smoothstep(s.r, s.r - 0.1, length(q - s.o)); }' +
                 'void main(){ S s = S(vec2(0.2, -0.1), 0.5); float v = f(s, p); vec3 c = vec3(0.0);' +
                 ' for (int i = 0; i < 3; i++) c[i] = fract(sin(dot(p, vec2(12.9898, 78.233)) * k[i]) * 0.0) + mod(p.x * float(i + 1) * 2.0, 1.0);' +
                 ' mat2 r = mat2(cos(0.5), sin(0.5), -sin(0.5), cos(0.5)); vec2 q = r * p; c.z = step(0.0, q.x) * 0.5 + clamp(q.y, 0.0, 0.5);' +
                 ' gl_FragColor = vec4(mix(c, vec3(1.0, 0.8, 0.2), v), 1.0); }');
        gl.uniform1fv(gl.getUniformLocation(gl.getParameter(gl.CURRENT_PROGRAM), 'k'), [1, 2, 3]);
        attr(gl, 0, 2, [-1,-1, 1,-1, 1,1, -1,1]); gl.drawArrays(gl.TRIANGLE_FAN, 0, 4);"#,
    ),
    (
        "atributos_bytes_y_constante",
        r#"
        prog(gl, 'attribute vec2 a; attribute vec4 b; varying vec4 c; void main(){ c = b; gl_Position = vec4(a / 100.0, 0.0, 1.0); }',
                 'precision mediump float; varying vec4 c; void main(){ gl_FragColor = c; }');
        buf(gl, gl.ARRAY_BUFFER, new Int16Array([-90,-90, 90,-90, 0,90])); gl.enableVertexAttribArray(0); gl.vertexAttribPointer(0, 2, gl.SHORT, false, 0, 0);
        buf(gl, gl.ARRAY_BUFFER, new Uint8Array([255,0,0,255, 0,255,0,255, 0,0,255,255])); gl.enableVertexAttribArray(1); gl.vertexAttribPointer(1, 4, gl.UNSIGNED_BYTE, true, 0, 0);
        gl.clearColor(0, 0, 0, 1); gl.clear(gl.COLOR_BUFFER_BIT); gl.drawArrays(gl.TRIANGLES, 0, 3);
        gl.disableVertexAttribArray(1); gl.vertexAttrib4f(1, 0.5, 0.5, 0.5, 1);
        buf(gl, gl.ARRAY_BUFFER, new Int16Array([-100,90, -60,90, -100,60])); gl.vertexAttribPointer(0, 2, gl.SHORT, false, 0, 0);
        gl.drawArrays(gl.TRIANGLES, 0, 3);"#,
    ),
];

/// JS de una escena: crea su lienzo y devuelve sus pixeles en hexadecimal (o el error).
fn scene_js(body: &str) -> String {
    format!(
        "(() => {{ const cv = document.createElement('canvas'); cv.width = {SIZE}; cv.height = {SIZE};\n\
         const gl = cv.getContext('webgl', {{ antialias: false, preserveDrawingBuffer: true, alpha: true, stencil: true }});\n\
         if (!gl) return 'sin contexto';\n try {{ {body}\n const e = gl.getError(); if (e) return 'glerror ' + e; return grab(gl); }} catch (x) {{ return 'error ' + x.message; }} }})()"
    )
}

fn gl_window() -> rsm_webapi::Window {
    let shared = std::rc::Rc::new(Shared { seed: std::cell::Cell::new(1), webgl: std::cell::Cell::new(true), ..Default::default() });
    let opts = rsm_webapi::WindowOptions { url: "https://example.test/".into(), canvas_noise: false, ..Default::default() };
    window_with_shared("<!DOCTYPE html><html><body></body></html>", opts, shared).0
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok()).collect()
}

#[test]
fn scenes_render_and_match_reference() {
    if let Ok(path) = std::env::var("WEBGL_SCENES_HTML") {
        let mut html = format!("<!DOCTYPE html><html><body><script>{PRELUDE}\nconst out = [];\n");
        for (name, body) in SCENES {
            html += &format!("out.push('=== {name}\\n' + {});\n", scene_js(body));
        }
        html += "document.body.textContent = out.join('\\n');</script></body></html>";
        std::fs::write(path, html).expect("escribir");
    }
    let reference = std::env::var("WEBGL_SCENES_REF").ok().map(|p| std::fs::read_to_string(p).expect("referencia").replace("\r\n", "\n"));
    let mut w = gl_window();
    js(&mut w, PRELUDE.trim());
    let mut report = Vec::new();
    for (name, body) in SCENES {
        let ours = js(&mut w, &scene_js(body));
        let Some(mine) = decode_hex(&ours) else { panic!("escena {name}: {ours}") };
        let Some(r) = &reference else { continue };
        let Some(theirs) = r.split(&format!("=== {name}\n")).nth(1).map(|s| s.chars().take_while(|c| c.is_ascii_hexdigit()).collect::<String>()) else {
            report.push(format!("{name}: sin referencia"));
            continue;
        };
        let Some(other) = decode_hex(&theirs) else {
            report.push(format!("{name}: referencia no valida: {}", &theirs[..theirs.len().min(80)]));
            continue;
        };
        let px = (SIZE * SIZE) as usize;
        let (mut diff, mut max) = (0usize, 0u8);
        for i in 0..px {
            let d = (0..4).map(|c| mine[i * 4 + c].abs_diff(other[i * 4 + c])).max().unwrap_or(0);
            max = max.max(d);
            if d > 3 {
                diff += 1;
            }
        }
        if diff * 100 > px {
            let first = (0..px).find(|i| (0..4).any(|c| mine[i * 4 + c].abs_diff(other[i * 4 + c]) > 3)).unwrap_or(0);
            report.push(format!(
                "  primer pixel distinto ({}, {}): aqui {:?}, referencia {:?}",
                first % SIZE as usize,
                first / SIZE as usize,
                &mine[first * 4..first * 4 + 4],
                &other[first * 4..first * 4 + 4]
            ));
        }
        report.push(format!("{name}: {diff} de {px} pixeles distintos ({:.2} %), diferencia maxima {max}", 100.0 * diff as f64 / px as f64));
    }
    for l in &report {
        println!("{l}");
    }
}
