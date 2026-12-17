//! Estado de WebGL 2: validacion de las ordenes nuevas y su codificacion.

use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::consts2::*;
use rsm_webgl::gl::{Attrs, Cmd, Cmd2, GlError, State, decode_all};

fn v2() -> State {
    let mut s = State::new();
    s.apply(&Cmd::Init { attrs: Attrs { alpha: true, webgl2: true, ..Attrs::default() }, width: 8, height: 8 }).unwrap();
    s
}

fn ok(s: &mut State, c: Cmd) {
    s.apply(&c).unwrap_or_else(|e| panic!("{c:?}: {e:?}"));
}

fn err(s: &mut State, c: Cmd) -> GlError {
    s.apply(&c).expect_err(&format!("{c:?} debia fallar"))
}

#[test]
fn webgl1_rejects_v2_commands() {
    let mut s = State::new();
    s.apply(&Cmd::Init { attrs: Attrs::default(), width: 4, height: 4 }).unwrap();
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::CreateSampler(1))), GlError::InvalidOperation);
    ok(&mut s, Cmd::CreateTexture(1));
    assert_eq!(err(&mut s, Cmd::BindTexture(TEXTURE_3D, 1)), GlError::InvalidEnum);
}

#[test]
fn textures_3d_arrays_and_storage() {
    let mut s = v2();
    ok(&mut s, Cmd::CreateTexture(1));
    ok(&mut s, Cmd::BindTexture(TEXTURE_3D, 1));
    let img = Cmd2::TexImage3D {
        target: TEXTURE_3D,
        level: 0,
        internal: RGBA8,
        width: 2,
        height: 2,
        depth: 2,
        format: RGBA,
        ty: UNSIGNED_BYTE,
        data: Some(vec![0; 32]),
    };
    ok(&mut s, Cmd::V2(img.clone()));
    // Datos que no cuadran con el tamano.
    let short = Cmd2::TexImage3D {
        target: TEXTURE_3D,
        level: 0,
        internal: RGBA8,
        width: 2,
        height: 2,
        depth: 2,
        format: RGBA,
        ty: UNSIGNED_BYTE,
        data: Some(vec![0; 31]),
    };
    assert_eq!(err(&mut s, Cmd::V2(short)), GlError::InvalidValue);
    // Formato de profundidad en 3D: no.
    let depth = Cmd2::TexImage3D {
        target: TEXTURE_3D,
        level: 0,
        internal: DEPTH_COMPONENT32F,
        width: 2,
        height: 2,
        depth: 2,
        format: DEPTH_COMPONENT,
        ty: FLOAT,
        data: None,
    };
    assert_eq!(err(&mut s, Cmd::V2(depth)), GlError::InvalidOperation);
    let sub = Cmd2::TexSubImage3D {
        target: TEXTURE_3D,
        level: 0,
        x: 1,
        y: 1,
        z: 1,
        width: 1,
        height: 1,
        depth: 1,
        format: RGBA,
        ty: UNSIGNED_BYTE,
        data: vec![0; 4],
    };
    ok(&mut s, Cmd::V2(sub));
    let out = Cmd2::TexSubImage3D {
        target: TEXTURE_3D,
        level: 0,
        x: 1,
        y: 1,
        z: 2,
        width: 1,
        height: 1,
        depth: 1,
        format: RGBA,
        ty: UNSIGNED_BYTE,
        data: vec![0; 4],
    };
    assert_eq!(err(&mut s, Cmd::V2(out)), GlError::InvalidValue);

    // texStorage: inmutable, niveles completos.
    ok(&mut s, Cmd::CreateTexture(2));
    ok(&mut s, Cmd::BindTexture(TEXTURE_2D, 2));
    let st = Cmd2::TexStorage { target: TEXTURE_2D, levels: 3, internal: RGBA16F, width: 4, height: 4, depth: 1 };
    ok(&mut s, Cmd::V2(st.clone()));
    assert_eq!(err(&mut s, Cmd::V2(st)), GlError::InvalidOperation);
    let t = s.textures[&2].clone();
    assert_eq!(t.borrow().immutable, Some(3));
    assert_eq!(t.borrow().levels[2][0].map(|l| (l.w, l.h)), Some((1, 1)));
    let again = Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: RGBA, width: 1, height: 1, format: RGBA, ty: UNSIGNED_BYTE, data: None };
    assert_eq!(err(&mut s, again), GlError::InvalidOperation);
    // Demasiados niveles.
    ok(&mut s, Cmd::CreateTexture(3));
    ok(&mut s, Cmd::BindTexture(TEXTURE_2D_ARRAY, 3));
    let many = Cmd2::TexStorage { target: TEXTURE_2D_ARRAY, levels: 4, internal: R8, width: 4, height: 4, depth: 9 };
    assert_eq!(err(&mut s, Cmd::V2(many)), GlError::InvalidOperation);
    ok(&mut s, Cmd::V2(Cmd2::TexStorage { target: TEXTURE_2D_ARRAY, levels: 3, internal: R8, width: 4, height: 4, depth: 9 }));
    // Formato sin tamano en texStorage: enumeracion invalida.
    ok(&mut s, Cmd::CreateTexture(4));
    ok(&mut s, Cmd::BindTexture(TEXTURE_2D, 4));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::TexStorage { target: TEXTURE_2D, levels: 1, internal: RGBA, width: 4, height: 4, depth: 1 })), GlError::InvalidEnum);
    // texImage2D con formato con tamano y tipo que no le corresponde.
    let bad = Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: RGBA8, width: 1, height: 1, format: RGBA, ty: FLOAT, data: None };
    assert_eq!(err(&mut s, bad), GlError::InvalidOperation);
    let good =
        Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal: R32UI, width: 3, height: 1, format: RED_INTEGER, ty: UNSIGNED_INT, data: Some(vec![0; 12]) };
    ok(&mut s, good);
}

#[test]
fn samplers_and_uniform_buffers() {
    let mut s = v2();
    ok(&mut s, Cmd::V2(Cmd2::CreateSampler(7)));
    ok(&mut s, Cmd::V2(Cmd2::BindSampler(3, 7)));
    ok(&mut s, Cmd::V2(Cmd2::SamplerParameterI { sampler: 7, pname: TEXTURE_COMPARE_MODE, value: COMPARE_REF_TO_TEXTURE as i32 }));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::SamplerParameterI { sampler: 7, pname: TEXTURE_WRAP_R, value: 5 })), GlError::InvalidEnum);
    ok(&mut s, Cmd::V2(Cmd2::DeleteSampler(7)));
    assert!(s.v2.unit_samplers[3].is_none());

    ok(&mut s, Cmd::CreateBuffer(1));
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: UNIFORM_BUFFER, index: 2, buffer: 1, offset: 0, size: -1 }));
    ok(&mut s, Cmd::BufferData { target: UNIFORM_BUFFER, size: 512, data: None, usage: DYNAMIC_DRAW });
    // Desplazamiento sin alinear.
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: UNIFORM_BUFFER, index: 2, buffer: 1, offset: 4, size: 16 })), GlError::InvalidValue);
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: UNIFORM_BUFFER, index: 2, buffer: 1, offset: 256, size: 64 }));
    assert_eq!(s.v2.uniform_bindings[2].as_ref().map(|b| b.available()), Some(64));
    // Un buffer de uniformes no puede ser de indices.
    assert_eq!(err(&mut s, Cmd::BindBuffer(ELEMENT_ARRAY_BUFFER, 1)), GlError::InvalidOperation);
    // Borrar el buffer lo quita de los enlaces.
    ok(&mut s, Cmd::DeleteBuffer(1));
    assert!(s.v2.uniform_bindings[2].is_none());
}

#[test]
fn copy_between_index_buffers_keeps_the_shadow() {
    let mut s = v2();
    ok(&mut s, Cmd::CreateBuffer(1));
    ok(&mut s, Cmd::CreateBuffer(2));
    ok(&mut s, Cmd::BindBuffer(COPY_READ_BUFFER, 1));
    ok(&mut s, Cmd::BufferData { target: COPY_READ_BUFFER, size: 4, data: Some(vec![1, 0, 9, 0]), usage: STATIC_DRAW });
    ok(&mut s, Cmd::BindBuffer(COPY_WRITE_BUFFER, 2));
    ok(&mut s, Cmd::BufferData { target: COPY_WRITE_BUFFER, size: 4, data: None, usage: STATIC_DRAW });
    ok(&mut s, Cmd::V2(Cmd2::CopyBufferSubData { read: COPY_READ_BUFFER, write: COPY_WRITE_BUFFER, read_offset: 0, write_offset: 0, size: 4 }));
    ok(&mut s, Cmd::BindBuffer(ELEMENT_ARRAY_BUFFER, 2));
    assert_eq!(s.buffers[&2].borrow().shadow, vec![1, 0, 9, 0]);
    // Solapado en el mismo buffer.
    let overlap = Cmd2::CopyBufferSubData { read: COPY_READ_BUFFER, write: COPY_READ_BUFFER, read_offset: 0, write_offset: 1, size: 2 };
    assert_eq!(err(&mut s, Cmd::V2(overlap)), GlError::InvalidValue);
}

#[test]
fn framebuffers_read_draw_and_multisample() {
    let mut s = v2();
    ok(&mut s, Cmd::CreateRenderbuffer(1));
    ok(&mut s, Cmd::BindRenderbuffer(RENDERBUFFER, 1));
    ok(&mut s, Cmd::V2(Cmd2::RenderbufferStorageMultisample { target: RENDERBUFFER, samples: 4, internal: RGBA8, width: 4, height: 4 }));
    assert_eq!(
        err(&mut s, Cmd::V2(Cmd2::RenderbufferStorageMultisample { target: RENDERBUFFER, samples: 4, internal: RGBA8UI, width: 4, height: 4 })),
        GlError::InvalidOperation
    );
    ok(&mut s, Cmd::CreateFramebuffer(1));
    ok(&mut s, Cmd::BindFramebuffer(DRAW_FRAMEBUFFER, 1));
    assert!(s.read_framebuffer.is_none() && s.framebuffer.is_some());
    ok(&mut s, Cmd::FramebufferRenderbuffer { target: DRAW_FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, rbtarget: RENDERBUFFER, rb: 1 });
    assert_eq!(s.fb_status(), FRAMEBUFFER_COMPLETE);
    // Una textura de una muestra junto al de 4: multimuestreo incompleto.
    ok(&mut s, Cmd::CreateTexture(1));
    ok(&mut s, Cmd::BindTexture(TEXTURE_2D, 1));
    ok(&mut s, Cmd::V2(Cmd2::TexStorage { target: TEXTURE_2D, levels: 1, internal: RGBA8, width: 4, height: 4, depth: 1 }));
    ok(&mut s, Cmd::FramebufferTexture2D { target: DRAW_FRAMEBUFFER, attachment: COLOR_ATTACHMENT1, textarget: TEXTURE_2D, tex: 1, level: 0 });
    assert_eq!(s.fb_status(), FRAMEBUFFER_INCOMPLETE_MULTISAMPLE);
    // readBuffer del lienzo: BACK o NONE.
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::ReadBuffer(COLOR_ATTACHMENT0))), GlError::InvalidOperation);
    ok(&mut s, Cmd::V2(Cmd2::ReadBuffer(NONE)));
    assert_eq!(s.check_read_pixels(1, 1, RGBA, UNSIGNED_BYTE), Err(GlError::InvalidOperation));
    ok(&mut s, Cmd::V2(Cmd2::ReadBuffer(BACK)));
    assert_eq!(s.check_read_pixels(1, 1, RGBA, UNSIGNED_BYTE), Ok(()));
    assert_eq!(s.check_read_pixels(1, 1, RGBA, FLOAT), Err(GlError::InvalidOperation));
}

#[test]
fn queries_one_per_target() {
    let mut s = v2();
    ok(&mut s, Cmd::V2(Cmd2::CreateQuery(1)));
    ok(&mut s, Cmd::V2(Cmd2::CreateQuery(2)));
    ok(&mut s, Cmd::V2(Cmd2::BeginQuery(ANY_SAMPLES_PASSED, 1)));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BeginQuery(ANY_SAMPLES_PASSED_CONSERVATIVE, 2))), GlError::InvalidOperation);
    ok(&mut s, Cmd::V2(Cmd2::EndQuery(ANY_SAMPLES_PASSED)));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BeginQuery(ANY_SAMPLES_PASSED_CONSERVATIVE, 1))), GlError::InvalidOperation);
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::EndQuery(ANY_SAMPLES_PASSED))), GlError::InvalidOperation);
}

#[test]
fn every_v2_command_round_trips() {
    let all = vec![
        Cmd2::TexImage3D {
            target: TEXTURE_3D,
            level: 1,
            internal: RGBA8,
            width: 2,
            height: 3,
            depth: 4,
            format: RGBA,
            ty: UNSIGNED_BYTE,
            data: Some(vec![1, 2, 3]),
        },
        Cmd2::TexSubImage3D { target: TEXTURE_2D_ARRAY, level: 0, x: 1, y: 2, z: 3, width: 4, height: 5, depth: 6, format: RED, ty: FLOAT, data: vec![9] },
        Cmd2::TexStorage { target: TEXTURE_2D, levels: 3, internal: RGBA8, width: 4, height: 4, depth: 1 },
        Cmd2::CopyTexSubImage3D { target: TEXTURE_3D, level: 0, xoff: 1, yoff: 2, zoff: 3, x: -4, y: 5, width: 6, height: 7 },
        Cmd2::CreateSampler(1),
        Cmd2::DeleteSampler(1),
        Cmd2::BindSampler(2, 3),
        Cmd2::SamplerParameterI { sampler: 1, pname: TEXTURE_MIN_FILTER, value: -3 },
        Cmd2::SamplerParameterF { sampler: 1, pname: TEXTURE_MAX_LOD, value: 2.5 },
        Cmd2::BindBufferRange { target: UNIFORM_BUFFER, index: 1, buffer: 2, offset: 256, size: -1 },
        Cmd2::UniformBlockBinding { program: 1, block: 2, binding: 3 },
        Cmd2::CopyBufferSubData { read: COPY_READ_BUFFER, write: COPY_WRITE_BUFFER, read_offset: 1, write_offset: 2, size: 3 },
        Cmd2::VertexAttribIPointer { index: 1, size: 2, ty: INT, stride: 8, offset: 16 },
        Cmd2::VertexAttribI { index: 1, v: [1, 2, 3, u32::MAX], signed: true },
        Cmd2::ClearBuffer { buffer: COLOR, drawbuffer: 1, kind: 2, v: [1, 2, 3, 4] },
        Cmd2::BlitFramebuffer { src: [0, 1, 2, 3], dst: [4, -5, 6, 7], mask: COLOR_BUFFER_BIT, filter: LINEAR },
        Cmd2::RenderbufferStorageMultisample { target: RENDERBUFFER, samples: 4, internal: RGBA8, width: 2, height: 2 },
        Cmd2::FramebufferTextureLayer { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, tex: 1, level: 0, layer: 3 },
        Cmd2::ReadBuffer(BACK),
        Cmd2::CreateQuery(1),
        Cmd2::DeleteQuery(1),
        Cmd2::BeginQuery(ANY_SAMPLES_PASSED, 1),
        Cmd2::EndQuery(ANY_SAMPLES_PASSED),
    ];
    let mut bytes = Vec::new();
    for c in &all {
        Cmd::V2(c.clone()).encode(&mut bytes);
    }
    let back = decode_all(&bytes).unwrap();
    assert_eq!(back, all.into_iter().map(Cmd::V2).collect::<Vec<_>>());
    // Una orden de WebGL 2 desconocida o cortada es un flujo mal formado.
    assert!(decode_all(&[77, 200]).is_err());
    assert!(decode_all(&[77, 0, 1, 2]).is_err());
}
