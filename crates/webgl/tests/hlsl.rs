//! Lo que emite el traductor compila con el compilador de HLSL del sistema.
#![forbid(unsafe_code)]

use rsm_sys::gpu::gl::{Stage as DStage, compile as d3d_compile};
use rsm_webgl::glsl::{Options, Stage, compile, hlsl, link};
use std::rc::Rc;

fn opts() -> Options {
    Options { max_draw_buffers: 1, extensions: vec!["GL_OES_standard_derivatives", "GL_EXT_shader_texture_lod"], ..Options::default() }
}

/// Enlaza, traduce y compila; devuelve el HLSL de los dos.
pub fn build(vs: &str, fs: &str) -> (String, String) {
    let v = compile(vs, Stage::Vertex, &opts()).unwrap_or_else(|e| panic!("vs: {e}\n{vs}"));
    let f = compile(fs, Stage::Fragment, &opts()).unwrap_or_else(|e| panic!("fs: {e}\n{fs}"));
    let p = link::link(Rc::new(v), Rc::new(f), &[]).unwrap_or_else(|e| panic!("link: {e}"));
    let out = hlsl::emit(&p).unwrap_or_else(|e| panic!("hlsl: {e}"));
    if let Err(e) = d3d_compile(&out.vs, hlsl::VS_ENTRY, DStage::Vertex) {
        panic!("vs no compila: {e}\n{}", numbered(&out.vs));
    }
    if let Err(e) = d3d_compile(&out.ps, hlsl::PS_ENTRY, DStage::Pixel) {
        panic!("ps no compila: {e}\n{}", numbered(&out.ps));
    }
    (out.vs, out.ps)
}

fn numbered(s: &str) -> String {
    s.lines().enumerate().map(|(i, l)| format!("{:4} {l}\n", i + 1)).collect()
}

const FS_RED: &str = "precision mediump float; void main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }";

#[test]
fn simple_program() {
    build(
        "attribute vec4 p; attribute vec2 t; uniform mat4 m; varying vec2 uv; void main(){ gl_Position = m * p; uv = t; }",
        "precision mediump float; varying vec2 uv; uniform sampler2D s; void main(){ gl_FragColor = texture2D(s, uv); }",
    );
}

#[test]
fn language_features() {
    build(
        r#"
        struct L { vec3 dir; float k[2]; };
        uniform L lights[3];
        uniform mat3 nm;
        uniform int count;
        attribute vec3 pos;
        attribute mat2 rot;
        varying vec3 col;
        varying float arr[2];
        float f(inout float x, out vec2 y) { x += 1.0; y = vec2(x); return x * 2.0; }
        vec3 g(L l) { return l.dir * l.k[1]; }
        void main() {
            vec3 c = vec3(0.0);
            for (int i = 0; i < 3; i++) { c += g(lights[i]) + lights[count].dir; }
            float a = 1.0; vec2 b;
            float r = f(a, b);
            mat3 m = mat3(nm[0], nm[1], vec3(r));
            c = m * c; c *= m; c = c * m;
            bool z = c == vec3(0.0) || (r > 1.0 && a++ < 3.0);
            col = z ? c : -c;
            arr[0] = mod(a, 2.0); arr[1] = atan(a, r) + float(count);
            vec4 v4 = vec4(rot * pos.xy, mat2(1.0)[1]);
            mat4 m4 = mat4(1.0); m4[3] = v4;
            gl_Position = m4 * vec4(c.zyx, 1.0) + vec4(b, 0.0, 0.0);
            gl_PointSize = 1.0;
        }"#,
        r#"
        #extension GL_OES_standard_derivatives : enable
        precision highp float;
        varying vec3 col;
        varying float arr[2];
        uniform samplerCube env;
        uniform sampler2D tex[2];
        struct M { vec4 c; };
        M mk(vec4 v) { return M(v); }
        void main() {
            vec4 acc = vec4(0.0);
            for (int i = 0; i < 2; ++i) acc += texture2D(tex[i], col.xy * arr[i]);
            acc += textureCube(env, col) + texture2DProj(tex[0], col);
            M a = mk(acc), b = mk(vec4(1.0));
            if (a == b) discard;
            float d = dFdx(col.x) + fwidth(col.y);
            vec2 sw = gl_FragCoord.xy * (gl_FrontFacing ? 1.0 : -1.0) + gl_PointCoord;
            gl_FragColor = vec4(acc.rgb * d, sw.x) + vec4(lessThan(acc, vec4(0.5)));
        }"#,
    );
}

#[test]
fn constructors_and_builtins() {
    let (vs, _) = build(
        r#"
        attribute vec4 p;
        uniform vec4 u[4];
        uniform bool flag;
        uniform ivec3 iv;
        void main() {
            vec4 x = vec4(p.xy, vec2(1.0));
            vec3 t = vec3(x);
            mat2 m2 = mat2(x);
            mat3 m3 = mat3(mat4(1.0));
            mat4 m4 = mat4(m3);
            ivec2 i2 = ivec2(t);
            bvec3 bv = bvec3(t);
            float s = float(iv.x) + float(flag) + float(bv.y) + float(i2.y);
            vec4 sum = vec4(0.0);
            for (int i = 0; i < 4; i++) sum += u[i];
            vec3 n = normalize(cross(t, vec3(0.0, 1.0, 0.0)));
            float q = clamp(s, 0.0, 1.0) + step(0.5, s) + smoothstep(0.0, 1.0, s) + mix(0.0, 1.0, s);
            vec2 w = clamp(x.xy, 0.0, 1.0) + max(x.zw, 0.5) + reflect(x.xy, vec2(0.0, 1.0));
            gl_Position = m4 * vec4(n * q, 1.0) + sum + vec4(m2[0], w) + vec4(sign(s), fract(s), pow(abs(s), 2.0), inversesqrt(2.0));
        }"#,
        FS_RED,
    );
    assert!(vs.contains("mul("));
}

#[test]
fn many_varyings_pack() {
    let mut v = String::from("attribute vec4 p;\n");
    let mut f = String::from("precision mediump float;\n");
    for i in 0..20 {
        v += &format!("varying float v{i};\n");
        f += &format!("varying float v{i};\n");
    }
    v += "void main(){ gl_Position = p;";
    f += "void main(){ float s = 0.0;";
    for i in 0..20 {
        v += &format!(" v{i} = p.x * {i}.0;");
        f += &format!(" s += v{i};");
    }
    v += " }";
    f += " gl_FragColor = vec4(s); }";
    build(&v, &f);
}

#[test]
fn struct_ctor_uniform_array_and_vector_index() {
    build(
        "attribute vec2 a; varying vec2 p; void main(){ p = a; gl_Position = vec4(a, 0.0, 1.0); }",
        "precision highp float; varying vec2 p; uniform float k[3]; struct S { vec2 o; float r; };\
         float f(S s, vec2 q) { return smoothstep(s.r, s.r - 0.1, length(q - s.o)); }\
         void main(){ S s = S(vec2(0.2, -0.1), 0.5); float v = f(s, p); vec3 c = vec3(0.0);\
          for (int i = 0; i < 3; i++) c[i] = fract(sin(dot(p, vec2(12.9898, 78.233)) * k[i]) * 0.0) + mod(p.x * float(i + 1) * 2.0, 1.0);\
          mat2 r = mat2(cos(0.5), sin(0.5), -sin(0.5), cos(0.5)); vec2 q = r * p; c.z = step(0.0, q.x) * 0.5 + clamp(q.y, 0.0, 0.5);\
          gl_FragColor = vec4(mix(c, vec3(1.0, 0.8, 0.2), v), 1.0); }",
    );
}

fn build3(vs: &str, fs: &str) -> (String, String) {
    let o = Options { max_draw_buffers: 8, webgl2: true, ..Options::default() };
    let v = compile(vs, Stage::Vertex, &o).unwrap_or_else(|e| panic!("vs: {e}\n{vs}"));
    let f = compile(fs, Stage::Fragment, &o).unwrap_or_else(|e| panic!("fs: {e}\n{fs}"));
    let p = link::link(Rc::new(v), Rc::new(f), &[]).unwrap_or_else(|e| panic!("link: {e}"));
    let out = hlsl::emit(&p).unwrap_or_else(|e| panic!("hlsl: {e}"));
    if let Err(e) = d3d_compile(&out.vs, hlsl::VS_ENTRY, DStage::Vertex) {
        panic!("vs no compila: {e}\n{}", numbered(&out.vs));
    }
    if let Err(e) = d3d_compile(&out.ps, hlsl::PS_ENTRY, DStage::Pixel) {
        panic!("ps no compila: {e}\n{}", numbered(&out.ps));
    }
    (out.vs, out.ps)
}

#[test]
fn glsl_es3_features() {
    build3(
        r#"#version 300 es
        layout(location = 0) in vec3 pos;
        in ivec2 id;
        in uvec4 bits;
        uniform Camera { mat4 view; layout(row_major) mat4 proj; vec3 eye; float time; } cam;
        layout(std140) uniform Lights { vec4 color[4]; mat3 basis; int count; };
        uniform mat2x3 skew;
        flat out int vid;
        flat out uvec2 vbits;
        out vec3 world;
        centroid out vec2 uv;
        float[3] weights(float k) { return float[3](k, k * 2.0, k * 3.0); }
        void main() {
            float w[3] = weights(cam.time);
            vec3 s = skew * vec2(1.0, 2.0);
            int n = 0;
            for (int i = 0; i < count; ++i) { n += i; }
            while (n > 10) { n -= 3; }
            do { n++; } while (n < 2);
            switch (n % 3) { case 0: s.x += 1.0; break; case 1: s.y += 1.0; break; default: s.z = float(n); }
            uint u = bits.x ^ (bits.y << 2u) | ~bits.z;
            vbits = uvec2(u, bits.w >> 1);
            vid = gl_VertexID + gl_InstanceID + id.x;
            world = basis * pos + s + color[1].rgb * w[2] + cam.eye;
            uv = pos.xy;
            gl_Position = cam.proj * cam.view * vec4(pos, 1.0);
        }"#,
        r#"#version 300 es
        precision highp float;
        precision highp sampler3D;
        precision highp sampler2DArray;
        precision highp sampler2DShadow;
        precision highp isampler2D;
        uniform sampler2D tex;
        uniform sampler3D vol;
        uniform sampler2DArray layers;
        uniform sampler2DShadow shadow;
        uniform samplerCube env;
        uniform isampler2D ids;
        flat in int vid;
        flat in uvec2 vbits;
        in vec3 world;
        centroid in vec2 uv;
        layout(location = 0) out vec4 color;
        layout(location = 1) out ivec2 extra;
        void main() {
            vec4 a = texture(tex, uv) + textureLod(tex, uv, 1.0) + textureOffset(tex, uv, ivec2(1, -1)) + texelFetch(tex, ivec2(3, 4), 0);
            vec4 b = texture(vol, world) + texture(layers, vec3(uv, 2.0)) + textureGrad(tex, uv, vec2(0.1), vec2(0.1)) + textureProj(tex, vec3(uv, 2.0));
            float sh = texture(shadow, vec3(uv, 0.5)) + textureProj(shadow, vec4(uv, 0.5, 2.0));
            ivec2 sz = textureSize(tex, 0) + textureSize(layers, 0).xy;
            ivec4 iv = texture(ids, uv) + texelFetch(ids, ivec2(0), 0);
            vec4 e = texture(env, normalize(world));
            float d = dFdx(world.x) + length(fwidth(uv));
            bool nanv = isnan(world.x) || any(isinf(world));
            color = a + b + e + vec4(sh, d, float(sz.x + iv.x + vid), nanv ? 1.0 : 0.0) + vec4(unpackHalf2x16(packHalf2x16(uv)), round(world.x), roundEven(world.y));
            extra = ivec2(vbits) + iv.yz;
            gl_FragDepth = 0.5;
        }"#,
    );
}
