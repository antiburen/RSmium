//! Entradas hostiles: el compilador termina sin panics ni desbordar la pila (las pruebas corren
//! en hilos de 2 MiB) y sin gastar memoria dictada por la entrada.
#![forbid(unsafe_code)]

use rsm_webgl::glsl::{Options, Stage, compile, hlsl, link};
use std::rc::Rc;

fn try_all(src: &str) {
    let o = Options { max_draw_buffers: 1, ..Options::default() };
    let _ = compile(src, Stage::Vertex, &o);
    let _ = compile(src, Stage::Fragment, &o);
}

#[test]
fn deep_nesting() {
    for n in [100, 1000, 100_000] {
        try_all(&format!("void main(){{ float x = {}1.0{}; }}", "(".repeat(n), ")".repeat(n)));
        try_all(&format!("void main(){{ {} }}", "{".repeat(n)));
        try_all(&format!("void main(){{ float x = {}1.0; }}", "-".repeat(n)));
        try_all(&format!("void main(){{ bool b = {}true; }}", "!".repeat(n)));
        try_all(&format!("void main(){{ float x = 1.0{}; }}", " + 1.0".repeat(n)));
        try_all(&format!("void main(){{ float x; x{}; }}", " = x".repeat(n)));
        try_all(&format!("void main(){{ {} }}", "if (true) ".repeat(n)));
        try_all(&format!("#if {}1{}\n#endif\nvoid main(){{}}", "(".repeat(n), ")".repeat(n)));
        try_all(&format!("{}void main(){{}}", "#if 1\n".repeat(n)));
    }
}

#[test]
fn macro_bombs() {
    try_all("#define A A\nvoid main(){ A; }");
    try_all("#define A B\n#define B A\nvoid main(){ A; }");
    let mut s = String::from("#define M0 x\n");
    for i in 1..40 {
        s += &format!("#define M{i} M{} M{}\n", i - 1, i - 1);
    }
    s += "void main(){ M39; }";
    try_all(&s);
    try_all("#define F(x) F(F(x))\nvoid main(){ F(1); }");
    try_all("#define F(x, y) x\nvoid main(){ F(1); F(; F(1,2,3); }");
    try_all(&format!("#define X {}\nvoid main(){{}}", "a ".repeat(200_000)));
}

#[test]
fn junk_and_limits() {
    try_all("");
    try_all("\0\0\0");
    try_all("void main(){ /* unterminated");
    try_all("#version 100\n#version 100\nvoid main(){}");
    try_all(&"x".repeat(5 << 20));
    try_all("void main(){ float a[65536]; float b[65537]; }");
    try_all("struct S { float a[65536]; }; struct T { S s[65536]; }; void main(){ T t; }");
    try_all("void main(){ int x = 0x7fffffff + 1; int y = -2147483648 / -1; int z = 1 / 0; }");
    try_all("void main(){ float f = 1e999 * 0.0; }");
    try_all("uniform float u[4096]; void main(){ gl_Position = vec4(u[4095]); }");
    try_all("#line 4294967295\n#line -1\nvoid main(){}");
    try_all("#define f(\nvoid main(){}");
    try_all("#if defined(\n#endif");
    try_all("#if 1 / 0\n#endif");
}

/// Mutaciones de un sombreador valido con un generador fijo: nunca panic, y si enlaza, el
/// traductor tampoco falla de forma inesperada.
#[test]
fn mutations() {
    let vs = "attribute vec4 p; uniform mat4 m[2]; varying vec3 c; struct S { float a; vec2 b[2]; }; uniform S s; float f(float x){ return x * s.b[1].y; } void main(){ for (int i = 0; i < 2; i++) { c += vec3(f(p.x)); } gl_Position = m[1] * p + vec4(s.a); }";
    let fs = "precision mediump float; varying vec3 c; uniform sampler2D t[2]; void main(){ vec4 a = texture2D(t[1], c.xy); gl_FragColor = a * (c.x > 0.5 ? 1.0 : 0.5); }";
    let mut seed: u64 = 0x2545F4914F6CDD1D;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let alphabet = b"(){}[];,.+-*/=<>!&|^?:#0123456789abcxyzfloatvecintstructuniform \n";
    let o = Options { max_draw_buffers: 1, ..Options::default() };
    for _ in 0..3000 {
        let mut a = vs.as_bytes().to_vec();
        let mut b = fs.as_bytes().to_vec();
        for _ in 0..(rnd() % 4 + 1) {
            let t = if rnd() % 2 == 0 { &mut a } else { &mut b };
            let i = (rnd() as usize) % t.len();
            match rnd() % 3 {
                0 => t[i] = alphabet[(rnd() as usize) % alphabet.len()],
                1 => {
                    t.remove(i);
                }
                _ => t.insert(i, alphabet[(rnd() as usize) % alphabet.len()]),
            }
        }
        let (a, b) = (String::from_utf8_lossy(&a).into_owned(), String::from_utf8_lossy(&b).into_owned());
        if let (Ok(v), Ok(f)) = (compile(&a, Stage::Vertex, &o), compile(&b, Stage::Fragment, &o))
            && let Ok(p) = link::link(Rc::new(v), Rc::new(f), &[])
        {
            let _ = hlsl::emit(&p);
        }
    }
}

/// Las peticiones de video del renderer nombran sus propios reproductores; las resueltas (con
/// flujo y fotograma del proceso de GPU) solo las crea el navegador.
#[test]
fn video_requests_round_trip_and_only_the_browser_resolves() {
    use rsm_webgl::gl::remote::Request;
    let all = [
        Request::VideoTexture { player: 3, target: 0x0DE1, level: 0, flip: true },
        Request::VideoPixels { player: 3 },
        Request::VideoTextureAt { stream: 9, frame: 12, target: 0x0DE1, level: 1, flip: false },
        Request::VideoPixelsAt { stream: 9, frame: 12 },
    ];
    for r in &all {
        assert_eq!(&Request::decode(&r.encode()).unwrap(), r);
    }
    assert!(all[0].from_renderer() && all[1].from_renderer());
    assert!(!all[2].from_renderer() && !all[3].from_renderer());
    // Un booleano que no es 0 ni 1: mal formado.
    let mut bad = all[0].encode();
    bad[13] = 2;
    assert!(Request::decode(&bad).is_err());
}

/// La presentacion sin leer y la lectura de lo presentado van y vuelven, y con otro tamano
/// estan mal formadas.
#[test]
fn snapshot_requests_round_trip() {
    use rsm_webgl::gl::remote::Request;
    for r in [Request::Snapshot, Request::Shown { y: 7, h: 300 }] {
        assert_eq!(Request::decode(&r.encode()).unwrap(), r);
        assert!(r.from_renderer());
        let mut long = r.encode();
        long.push(0);
        assert!(Request::decode(&long).is_err());
    }
}
