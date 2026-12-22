//! Pixeles: las ordenes de WebGL se ejecutan en un dispositivo WARP (determinista) y se
//! comprueba lo dibujado.
#![forbid(unsafe_code)]

use rsm_sys::gpu::gl::Driver;
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::{Attrs, Cmd, UKind};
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
    let attrs = Attrs { alpha: true, depth: true, stencil: true, antialias: false, premultiplied_alpha: true, preserve_drawing_buffer: true, webgl2: false };
    e.submit(&enc(&[Cmd::Init { attrs, width: W, height: H }])).unwrap();
    e
}

fn px(e: &mut Executor, x: i32, y: i32) -> [u8; 4] {
    let r = e.read_pixels(x, y, 1, 1).expect("lectura");
    [r.data[0], r.data[1], r.data[2], r.data[3]]
}

fn f32s(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

/// Programa con color por vertice y un uniforme multiplicador.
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
        Cmd::BindAttribLocation(id + 2, 0, "p".into()),
        Cmd::BindAttribLocation(id + 2, 1, "c".into()),
        Cmd::LinkProgram(id + 2),
        Cmd::UseProgram(id + 2),
    ]
}

const VS: &str = "attribute vec2 p; attribute vec4 c; varying vec4 v; void main(){ v = c; gl_Position = vec4(p, 0.0, 1.0); }";
const FS: &str = "precision mediump float; varying vec4 v; uniform float k; void main(){ gl_FragColor = v * k; }";

fn quad_buffer(id: u32, verts: &[f32]) -> Vec<Cmd> {
    vec![
        Cmd::CreateBuffer(id),
        Cmd::BindBuffer(ARRAY_BUFFER, id),
        Cmd::BufferData { target: ARRAY_BUFFER, size: (verts.len() * 4) as u32, data: Some(f32s(verts)), usage: STATIC_DRAW },
    ]
}

#[test]
fn clear_and_read() {
    let mut e = exec();
    e.submit(&enc(&[Cmd::ClearColor([1.0, 0.5, 0.0, 1.0]), Cmd::Clear(COLOR_BUFFER_BIT)])).unwrap();
    assert_eq!(px(&mut e, 3, 3), [255, 128, 0, 255]);
    // Fuera del lienzo: ceros.
    let r = e.read_pixels(-1, -1, 2, 2).unwrap();
    assert_eq!(&r.data[0..4], &[0, 0, 0, 0]);
    assert_eq!(&r.data[12..16], &[255, 128, 0, 255]);
}

#[test]
fn triangle_orientation_and_uniform() {
    let mut e = exec();
    let mut c = program(1, VS, FS);
    // Triangulo abajo a la izquierda (y de GL hacia arriba), rojo.
    c.extend(quad_buffer(10, &[-1.0, -1.0, 1.0, 0.0, 0.0, 1.0, 1.0, -1.0, 1.0, 0.0, 0.0, 1.0, -1.0, 1.0, 1.0, 0.0, 0.0, 1.0]));
    c.extend([
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 24, offset: 0 },
        Cmd::VertexAttribPointer { index: 1, size: 4, ty: FLOAT, normalized: false, stride: 24, offset: 8 },
        Cmd::EnableVertexAttribArray(0),
        Cmd::EnableVertexAttribArray(1),
        Cmd::Uniform { leaf: 0, elem: 0, kind: UKind::Float(1), data: vec![0.5f32.to_bits()] },
        Cmd::ClearColor([0.0, 0.0, 0.0, 1.0]),
        Cmd::Clear(COLOR_BUFFER_BIT),
        Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 3, instances: 0 },
    ]);
    e.submit(&enc(&c)).unwrap();
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    assert_eq!(px(&mut e, 1, 1), [128, 0, 0, 128]); // (0,0) de GL: abajo a la izquierda
    assert_eq!(px(&mut e, 14, 14), [0, 0, 0, 255]);
}

#[test]
fn fan_indices_generic_attrib_and_texture() {
    let mut e = exec();
    let vs = "attribute vec2 p; varying vec2 uv; void main(){ uv = p * 0.5 + 0.5; gl_Position = vec4(p, 0.0, 1.0); }";
    let fs = "precision mediump float; varying vec2 uv; uniform sampler2D t; void main(){ gl_FragColor = texture2D(t, uv); }";
    let mut c = program(1, vs, fs);
    c.extend(quad_buffer(10, &[-1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0]));
    // Textura 2x2: fila 0 (abajo) roja y verde, fila 1 azul y blanca.
    let tex = vec![255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 255, 255, 255, 255, 255, 255];
    c.extend([
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 0, offset: 0 },
        Cmd::EnableVertexAttribArray(0),
        Cmd::CreateTexture(20),
        Cmd::BindTexture(TEXTURE_2D, 20),
        Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: RGBA, width: 2, height: 2, format: RGBA, ty: UNSIGNED_BYTE, data: Some(tex) },
        Cmd::TexParameterI { target: TEXTURE_2D, pname: TEXTURE_MIN_FILTER, value: NEAREST as i32 },
        Cmd::TexParameterI { target: TEXTURE_2D, pname: TEXTURE_MAG_FILTER, value: NEAREST as i32 },
        Cmd::DrawArrays { mode: TRIANGLE_FAN, first: 0, count: 4, instances: 0 },
    ]);
    e.submit(&enc(&c)).unwrap();
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    assert_eq!(px(&mut e, 2, 2), [255, 0, 0, 255]);
    assert_eq!(px(&mut e, 13, 2), [0, 255, 0, 255]);
    assert_eq!(px(&mut e, 2, 13), [0, 0, 255, 255]);
    assert_eq!(px(&mut e, 13, 13), [255, 255, 255, 255]);
    // Incompleta (sin mipmaps con filtro por defecto): negro opaco.
    e.submit(&enc(&[
        Cmd::TexParameterI { target: TEXTURE_2D, pname: TEXTURE_MIN_FILTER, value: NEAREST_MIPMAP_LINEAR as i32 },
        Cmd::DrawArrays { mode: TRIANGLE_FAN, first: 0, count: 4, instances: 0 },
    ]))
    .unwrap();
    assert_eq!(px(&mut e, 2, 2), [0, 0, 0, 255]);
    // generateMipmap la completa.
    e.submit(&enc(&[Cmd::GenerateMipmap(TEXTURE_2D), Cmd::DrawArrays { mode: TRIANGLE_FAN, first: 0, count: 4, instances: 0 }])).unwrap();
    assert_ne!(px(&mut e, 2, 2), [0, 0, 0, 255]);
}

#[test]
fn elements_bytes_and_disabled_attrib() {
    let mut e = exec();
    let mut c = program(1, VS, FS);
    c.extend(quad_buffer(10, &[-1.0, -1.0, 1.0, -1.0, 1.0, 1.0, -1.0, 1.0]));
    c.extend([
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 0, offset: 0 },
        Cmd::EnableVertexAttribArray(0),
        Cmd::VertexAttrib(1, [0.0, 1.0, 0.0, 1.0]),
        Cmd::Uniform { leaf: 0, elem: 0, kind: UKind::Float(1), data: vec![1.0f32.to_bits()] },
        Cmd::CreateBuffer(11),
        Cmd::BindBuffer(ELEMENT_ARRAY_BUFFER, 11),
        Cmd::BufferData { target: ELEMENT_ARRAY_BUFFER, size: 6, data: Some(vec![0, 1, 2, 0, 2, 3]), usage: STATIC_DRAW },
        Cmd::DrawElements { mode: TRIANGLES, count: 6, ty: UNSIGNED_BYTE, offset: 0, instances: 0 },
    ]);
    e.submit(&enc(&c)).unwrap();
    assert_eq!(px(&mut e, 8, 8), [0, 255, 0, 255]);
}

#[test]
fn depth_scissor_clear_and_framebuffer() {
    let mut e = exec();
    // Borrado con tijera: solo la esquina.
    e.submit(&enc(&[
        Cmd::ClearColor([0.0, 0.0, 1.0, 1.0]),
        Cmd::Clear(COLOR_BUFFER_BIT),
        Cmd::Enable(SCISSOR_TEST),
        Cmd::Scissor([0, 0, 4, 4]),
        Cmd::ClearColor([1.0, 0.0, 0.0, 1.0]),
        Cmd::Clear(COLOR_BUFFER_BIT),
        Cmd::Disable(SCISSOR_TEST),
    ]))
    .unwrap();
    assert_eq!(px(&mut e, 1, 1), [255, 0, 0, 255]);
    assert_eq!(px(&mut e, 8, 8), [0, 0, 255, 255]);
    // Dibujo en textura y lectura del framebuffer.
    let mut c = vec![
        Cmd::CreateTexture(30),
        Cmd::BindTexture(TEXTURE_2D, 30),
        Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: RGBA, width: 8, height: 8, format: RGBA, ty: UNSIGNED_BYTE, data: None },
        Cmd::CreateFramebuffer(31),
        Cmd::BindFramebuffer(FRAMEBUFFER, 31),
        Cmd::FramebufferTexture2D { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, textarget: TEXTURE_2D, tex: 30, level: 0 },
        Cmd::Viewport([0, 0, 8, 8]),
        Cmd::ClearColor([0.0, 0.0, 0.0, 0.0]),
        Cmd::Clear(COLOR_BUFFER_BIT),
    ];
    c.extend(program(1, VS, FS));
    c.extend(quad_buffer(10, &[-1.0, -1.0, 0.0, 1.0, 1.0, 1.0, 1.0, -1.0, 0.0, 1.0, 1.0, 1.0, -1.0, 1.0, 0.0, 1.0, 1.0, 1.0]));
    c.extend([
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 24, offset: 0 },
        Cmd::VertexAttribPointer { index: 1, size: 4, ty: FLOAT, normalized: false, stride: 24, offset: 8 },
        Cmd::EnableVertexAttribArray(0),
        Cmd::EnableVertexAttribArray(1),
        Cmd::Uniform { leaf: 0, elem: 0, kind: UKind::Float(1), data: vec![1.0f32.to_bits()] },
        Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 3, instances: 0 },
    ]);
    e.submit(&enc(&c)).unwrap();
    assert!(e.errors.is_empty(), "{:?}", e.errors);
    assert_eq!(px(&mut e, 1, 1), [0, 255, 255, 255]);
    assert_eq!(px(&mut e, 7, 7), [0, 0, 0, 0]);
}

#[test]
fn hostile_streams_lose_the_context() {
    let mut e = exec();
    assert!(e.submit(&[0xff, 1, 2, 3]).is_err());
    assert!(e.is_lost());
    let mut e = exec();
    // Valida en forma pero no en GL: enlazar un buffer que no existe.
    assert!(e.submit(&enc(&[Cmd::BindBuffer(ARRAY_BUFFER, 77)])).is_err());
    let mut e = exec();
    // Dibujo fuera de rango.
    let mut c = program(1, VS, FS);
    c.extend(quad_buffer(10, &[0.0; 4]));
    c.extend([
        Cmd::VertexAttribPointer { index: 0, size: 2, ty: FLOAT, normalized: false, stride: 0, offset: 0 },
        Cmd::EnableVertexAttribArray(0),
        Cmd::DrawArrays { mode: TRIANGLES, first: 0, count: 300, instances: 0 },
    ]);
    assert!(e.submit(&enc(&c)).is_err());
    // Bytes aleatorios: nunca panic.
    let mut seed = 0x9E3779B97F4A7C15u64;
    for _ in 0..300 {
        let mut e = exec();
        let n = (seed % 64) as usize;
        let mut b = Vec::with_capacity(n);
        for _ in 0..n {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            b.push((seed % 80) as u8);
        }
        let _ = e.submit(&b);
    }
}
