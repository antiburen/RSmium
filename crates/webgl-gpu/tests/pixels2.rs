//! Pixeles de WebGL 2 en WARP: GLSL ES 3.00, bloques de uniformes, atributos enteros, texturas
//! 3D y matrices con `texStorage`, muestreadores, `clearBuffer*`, formatos enteros y
//! `blitFramebuffer` con multimuestreo.
#![forbid(unsafe_code)]

use rsm_sys::gpu::gl::Driver;
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::consts2::*;
use rsm_webgl::gl::{Attrs, Cmd, Cmd2};
use rsm_webgl_gpu::Executor;

const W: u32 = 16;
const H: u32 = 16;

fn enc(list: &[Cmd]) -> Vec<u8> {
    let mut v = Vec::new();
    for c in list {
        c.encode(&mut v);
    }
    v
}

fn exec() -> Executor {
    let mut e = Executor::new(Driver::Warp).expect("WARP");
    let attrs = Attrs { alpha: true, depth: true, stencil: true, premultiplied_alpha: true, preserve_drawing_buffer: true, webgl2: true, ..Attrs::default() };
    e.submit(&enc(&[Cmd::Init { attrs, width: W, height: H }])).unwrap();
    e
}

fn run(e: &mut Executor, cmds: Vec<Cmd>) {
    e.submit(&enc(&cmds)).unwrap();
    assert!(!e.is_lost(), "contexto perdido: {:?}", e.errors);
    assert!(e.errors.is_empty(), "{:?}", e.errors);
}

fn px(e: &mut Executor, x: i32, y: i32) -> Vec<u8> {
    let r = e.read_pixels(x, y, 1, 1).expect("lectura");
    r.data
}

fn program(id: u32, vs: &str, fs: &str) -> Vec<Cmd> {
    vec![
        Cmd::CreateShader(id, VERTEX_SHADER),
        Cmd::ShaderSource(id, vs.into()),
        Cmd::CompileShader(id),
        Cmd::CreateShader(id + 1, FRAGMENT_SHADER),
        Cmd::ShaderSource(id + 1, fs.into()),
        Cmd::CompileShader(id + 1),
        Cmd::CreateProgram(id + 2),
        Cmd::AttachShader(id + 2, id),
        Cmd::AttachShader(id + 2, id + 1),
        Cmd::LinkProgram(id + 2),
        Cmd::UseProgram(id + 2),
    ]
}

fn bytes<T: Copy>(v: &[T], f: impl Fn(T) -> [u8; 4]) -> Vec<u8> {
    v.iter().flat_map(|x| f(*x)).collect()
}

/// Cuadrado a pantalla completa (dos triangulos) en `ARRAY_BUFFER` 1, atributo 0.
fn fullscreen() -> Vec<Cmd> {
    let verts = [-1.0f32, -1.0, 1.0, -1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0, 1.0];
    vec![
        Cmd::CreateBuffer(1),
        Cmd::BindBuffer(ARRAY_BUFFER, 1),
        Cmd::BufferData { target: ARRAY_BUFFER, size: 48, data: Some(bytes(&verts, f32::to_le_bytes)), usage: STATIC_DRAW },
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 0, offset: 0 },
        Cmd::EnableVertexAttribArray(0),
    ]
}

const VS: &str = "#version 300 es\nlayout(location = 0) in vec2 p;\nvoid main() { gl_Position = vec4(p, 0.0, 1.0); }";

#[test]
fn uniform_block_and_int_attribute() {
    let mut e = exec();
    let vs = "#version 300 es\nlayout(location = 0) in vec2 p;\nlayout(location = 1) in ivec2 k;\nflat out ivec2 vk;\nvoid main() { vk = k; gl_Position = vec4(p, 0.0, 1.0); }";
    let fs = "#version 300 es\nprecision highp float;\nlayout(std140) uniform Colors { vec4 a; vec4 b[2]; };\nflat in ivec2 vk;\nout vec4 o;\nvoid main() { o = vk.x == 7 ? b[1] : a; }";
    let mut c = program(10, vs, fs);
    c.extend(fullscreen());
    // Atributo entero constante por vertice (7, 0) en el buffer 2.
    let ints: Vec<i32> = (0..6).flat_map(|_| [7, 0]).collect();
    c.extend([
        Cmd::CreateBuffer(2),
        Cmd::BindBuffer(ARRAY_BUFFER, 2),
        Cmd::BufferData { target: ARRAY_BUFFER, size: 48, data: Some(bytes(&ints, i32::to_le_bytes)), usage: STATIC_DRAW },
        Cmd::V2(Cmd2::VertexAttribIPointer { index: 1, size: 2, ty: INT, stride: 0, offset: 0 }),
        Cmd::EnableVertexAttribArray(1),
    ]);
    // Bloque: a = rojo, b[0] = verde, b[1] = azul.
    let block: Vec<f32> = vec![1.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.0, 0.0, 1.0, 1.0];
    c.extend([
        Cmd::CreateBuffer(3),
        Cmd::V2(Cmd2::BindBufferRange { target: UNIFORM_BUFFER, index: 0, buffer: 3, offset: 0, size: -1 }),
        Cmd::BufferData { target: UNIFORM_BUFFER, size: 48, data: Some(bytes(&block, f32::to_le_bytes)), usage: DYNAMIC_DRAW },
        Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 6, instances: 1 },
    ]);
    run(&mut e, c);
    assert_eq!(px(&mut e, 8, 8), vec![0, 0, 255, 255]);
}

#[test]
fn texture_3d_and_array_with_storage() {
    let mut e = exec();
    let fs = "#version 300 es\nprecision highp float;\nprecision highp sampler3D;\nprecision highp sampler2DArray;\nuniform sampler3D t3;\nuniform sampler2DArray ta;\nout vec4 o;\nvoid main() { o = vec4(texture(t3, vec3(0.5, 0.5, 0.75)).r, texture(ta, vec3(0.5, 0.5, 2.0)).g, 0.0, 1.0); }";
    let mut c = program(10, VS, fs);
    c.extend(fullscreen());
    // 3D de 1x1x2 (R8): rodaja 0 = 0, rodaja 1 = 255.
    c.extend([
        Cmd::ActiveTexture(TEXTURE0),
        Cmd::CreateTexture(1),
        Cmd::BindTexture(TEXTURE_3D, 1),
        Cmd::V2(Cmd2::TexStorage { target: TEXTURE_3D, levels: 1, internal: R8, width: 1, height: 1, depth: 2 }),
        Cmd::V2(Cmd2::TexSubImage3D {
            target: TEXTURE_3D,
            level: 0,
            x: 0,
            y: 0,
            z: 0,
            width: 1,
            height: 1,
            depth: 2,
            format: RED,
            ty: UNSIGNED_BYTE,
            data: vec![0, 255],
        }),
        Cmd::TexParameterI { target: TEXTURE_3D, pname: TEXTURE_MIN_FILTER, value: NEAREST as i32 },
        Cmd::TexParameterI { target: TEXTURE_3D, pname: TEXTURE_MAG_FILTER, value: NEAREST as i32 },
    ]);
    // Matriz de 3 capas RG8: la capa 2 tiene verde 200.
    c.extend([
        Cmd::ActiveTexture(TEXTURE0 + 1),
        Cmd::CreateTexture(2),
        Cmd::BindTexture(TEXTURE_2D_ARRAY, 2),
        Cmd::V2(Cmd2::TexImage3D {
            target: TEXTURE_2D_ARRAY,
            level: 0,
            internal: RG8,
            width: 1,
            height: 1,
            depth: 3,
            format: RG,
            ty: UNSIGNED_BYTE,
            data: Some(vec![0, 0, 0, 50, 0, 200]),
        }),
        // Un objeto muestreador con NEAREST hace la textura completa (sin mipmaps).
        Cmd::V2(Cmd2::CreateSampler(1)),
        Cmd::V2(Cmd2::SamplerParameterI { sampler: 1, pname: TEXTURE_MIN_FILTER, value: NEAREST as i32 }),
        Cmd::V2(Cmd2::BindSampler(1, 1)),
    ]);
    // Uniformes de los muestreadores: t3 = 0, ta = 1.
    run(&mut e, c);
    let (t3, ta) = {
        let st = e.state();
        let l = st.current_linked().unwrap();
        let lp = l.borrow();
        let find = |n: &str| lp.prog.uniforms.iter().position(|u| u.base == n).unwrap() as u32;
        (find("t3"), find("ta"))
    };
    run(
        &mut e,
        vec![
            Cmd::Uniform { leaf: t3, elem: 0, kind: rsm_webgl::gl::UKind::Int(1), data: vec![0] },
            Cmd::Uniform { leaf: ta, elem: 0, kind: rsm_webgl::gl::UKind::Int(1), data: vec![1] },
            Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 6, instances: 1 },
        ],
    );
    assert_eq!(px(&mut e, 8, 8), vec![255, 200, 0, 255]);
}

#[test]
fn integer_target_clear_buffer_and_read() {
    let mut e = exec();
    let fs = "#version 300 es\nprecision highp float;\nout uvec4 o;\nvoid main() { o = uvec4(3u, 70000u, 0u, 1u); }";
    let mut c = program(10, VS, fs);
    c.extend(fullscreen());
    c.extend([
        Cmd::CreateTexture(1),
        Cmd::BindTexture(TEXTURE_2D, 1),
        Cmd::V2(Cmd2::TexStorage { target: TEXTURE_2D, levels: 1, internal: RGBA32UI, width: 4, height: 4, depth: 1 }),
        Cmd::CreateFramebuffer(1),
        Cmd::BindFramebuffer(FRAMEBUFFER, 1),
        Cmd::FramebufferTexture2D { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, textarget: TEXTURE_2D, tex: 1, level: 0 },
        Cmd::V2(Cmd2::ClearBuffer { buffer: COLOR, drawbuffer: 0, kind: 2, v: [9, 8, 7, 6] }),
    ]);
    run(&mut e, c);
    let r = e.read_pixels(0, 0, 1, 1).unwrap();
    assert_eq!(r.data, [9u32, 8, 7, 6].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
    run(&mut e, vec![Cmd::Viewport([0, 0, 4, 4]), Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 6, instances: 1 }]);
    let r = e.read_pixels(1, 1, 1, 1).unwrap();
    assert_eq!(r.data, [3u32, 70000, 0, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
}

#[test]
fn multisample_blit_resolves_into_the_canvas() {
    let mut e = exec();
    let fs = "#version 300 es\nprecision highp float;\nout vec4 o;\nvoid main() { o = vec4(0.0, 1.0, 0.0, 1.0); }";
    let mut c = program(10, VS, fs);
    c.extend(fullscreen());
    c.extend([
        Cmd::CreateRenderbuffer(1),
        Cmd::BindRenderbuffer(RENDERBUFFER, 1),
        Cmd::V2(Cmd2::RenderbufferStorageMultisample { target: RENDERBUFFER, samples: 4, internal: RGBA8, width: W as i32, height: H as i32 }),
        Cmd::CreateFramebuffer(1),
        Cmd::BindFramebuffer(FRAMEBUFFER, 1),
        Cmd::FramebufferRenderbuffer { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, rbtarget: RENDERBUFFER, rb: 1 },
        Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 6, instances: 1 },
        Cmd::BindFramebuffer(DRAW_FRAMEBUFFER, 0),
        Cmd::V2(Cmd2::BlitFramebuffer { src: [0, 0, W as i32, H as i32], dst: [0, 0, W as i32, H as i32], mask: COLOR_BUFFER_BIT, filter: NEAREST }),
        Cmd::BindFramebuffer(FRAMEBUFFER, 0),
    ]);
    run(&mut e, c);
    assert_eq!(px(&mut e, 5, 5), vec![0, 255, 0, 255]);
}

#[test]
fn scaled_blit_between_textures() {
    let mut e = exec();
    let mut c = vec![
        Cmd::CreateTexture(1),
        Cmd::BindTexture(TEXTURE_2D, 1),
        Cmd::V2(Cmd2::TexStorage { target: TEXTURE_2D, levels: 1, internal: RGBA8, width: 2, height: 1, depth: 1 }),
        Cmd::TexSubImage2D {
            target: TEXTURE_2D,
            level: 0,
            x: 0,
            y: 0,
            width: 2,
            height: 1,
            format: RGBA,
            ty: UNSIGNED_BYTE,
            data: vec![255, 0, 0, 255, 0, 0, 255, 255],
        },
        Cmd::CreateFramebuffer(1),
        Cmd::BindFramebuffer(READ_FRAMEBUFFER, 1),
        Cmd::FramebufferTexture2D { target: READ_FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, textarget: TEXTURE_2D, tex: 1, level: 0 },
    ];
    // Del rectangulo 2x1 al lienzo entero, volteado en x: rojo a la derecha.
    c.push(Cmd::V2(Cmd2::BlitFramebuffer { src: [0, 0, 2, 1], dst: [W as i32, 0, 0, H as i32], mask: COLOR_BUFFER_BIT, filter: NEAREST }));
    c.push(Cmd::BindFramebuffer(FRAMEBUFFER, 0));
    run(&mut e, c);
    assert_eq!(px(&mut e, 1, 3), vec![0, 0, 255, 255]);
    assert_eq!(px(&mut e, 14, 3), vec![255, 0, 0, 255]);
}
