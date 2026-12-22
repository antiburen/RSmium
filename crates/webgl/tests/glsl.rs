//! Compilador de GLSL ES: casos que deben compilar y casos que deben fallar.
#![forbid(unsafe_code)]

use rsm_webgl::glsl::{Options, Stage, compile};

fn opts() -> Options {
    Options { max_draw_buffers: 1, ..Options::default() }
}
fn ok(stage: Stage, src: &str) {
    if let Err(e) = compile(src, stage, &opts()) {
        panic!("deberia compilar: {e}\n{src}");
    }
}
fn bad(stage: Stage, src: &str) {
    if compile(src, stage, &opts()).is_ok() {
        panic!("deberia fallar:\n{src}");
    }
}
const V: Stage = Stage::Vertex;
const F: Stage = Stage::Fragment;

#[test]
fn basic_shaders() {
    ok(V, "attribute vec4 p; uniform mat4 m; varying vec2 uv; void main(){ gl_Position = m * p; uv = p.xy; }");
    ok(F, "precision mediump float; varying vec2 uv; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, uv); }");
    ok(F, "#version 100\nprecision highp float;\nvoid main(){ gl_FragColor = vec4(1.0, 0.0, 0.0, 1.0); }");
    ok(V, "struct S { float a; vec3 b[2]; }; uniform S s[3]; void main(){ gl_Position = vec4(s[1].b[0], s[2].a); }");
    ok(V, "float f(float x); void main(){ gl_Position = vec4(f(1.0)); } float f(float x){ return x * 2.0; }");
    ok(V, "const int N = 4; uniform vec4 u[N]; void main(){ vec4 s = vec4(0.0); for (int i = 0; i < N; i++) s += u[i]; gl_Position = s; }");
    ok(V, "#define SQ(x) ((x)*(x))\n#if defined(GL_ES) && __VERSION__ == 100\nvoid main(){ gl_Position = vec4(SQ(2.0)); }\n#else\n#error no\n#endif");
    ok(V, "void main(){ mat3 m = mat3(1.0); vec3 v = m[1]; mat2 n = mat2(vec4(1.0)); gl_Position = vec4(v, n[0][1]); }");
    ok(V, "uniform vec4 u[4]; uniform int k; void main(){ gl_Position = u[k]; }");
}

#[test]
fn rejected_shaders() {
    bad(F, "varying vec4 c; void main(){ gl_FragColor = c; }"); // sin precision
    bad(V, "void main(){ int i = 0; while (i < 3) i++; }");
    bad(V, "void main(){ for (int i = 0; i < 4; i++) { i = 2; } }");
    bad(V, "uniform int n; void main(){ for (int i = 0; i < n; i++) {} }");
    bad(V, "void main(){ float a[2]; int k = 1; a[k] = 1.0; }");
    bad(V, "void main(){ vec2 v; v[2] = 1.0; }");
    bad(V, "float webgl_x; void main(){}");
    ok(V, "float a__b; void main(){}");
    bad(V, "float gl_x; void main(){}");
    bad(V, "void f(); void g(){ f(); } void f(){ g(); } void main(){ f(); }");
    bad(V, "void main(){ float x = 1; }");
    bad(V, "void main(){ int x = 5 % 2; }");
    bad(V, "void main(){ gl_Position = vec4(1.0) \"; }");
    bad(V, &format!("void main(){{ float {} = 1.0; }}", "a".repeat(257)));
    bad(V, "struct A{float x;}; struct B{A a;}; struct C{B b;}; struct D{C c;}; struct E{D d;}; void main(){}");
    bad(V, "attribute float a; void main(){ a = 1.0; }");
    bad(F, "precision mediump float; void main(){ gl_FragColor = vec4(1.0); gl_FragData[0] = vec4(1.0); }");
    bad(V, "void main(){}\nvoid main(){}");
    bad(V, "void f(float x); void main(){ f(1.0); }");
    bad(V, "void main(){ dFdx(1.0); }");
    bad(V, "#version 300 es\nvoid main(){}");
    bad(V, "#if 1\nvoid main(){}");
    bad(V, "void main(){ mat2 m = mat2(1.0, 2.0, 3.0, 4.0, 5.0); }");
}
