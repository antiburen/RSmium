//! Estado de WebGL 2: validacion de las ordenes nuevas y su codificacion.
#![forbid(unsafe_code)]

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
        Cmd2::CreateTransformFeedback(4),
        Cmd2::DeleteTransformFeedback(4),
        Cmd2::BindTransformFeedback(0),
        Cmd2::TransformFeedbackVaryings { program: 2, names: vec!["a".into(), "gl_Position".into()], separate: true },
        Cmd2::BeginTransformFeedback(POINTS),
        Cmd2::EndTransformFeedback,
        Cmd2::PauseTransformFeedback,
        Cmd2::ResumeTransformFeedback,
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
    // `transformFeedbackVaryings` con demasiados nombres: mal formada.
    let mut many = vec![77, 26];
    many.extend_from_slice(&1u32.to_le_bytes());
    many.extend_from_slice(&66u32.to_le_bytes());
    assert!(decode_all(&many).is_err());
}

/// Programa con `out vec4 v` (y `n` sin usar) que captura `names`.
fn tf_program(s: &mut State, id: u32, names: &[&str], separate: bool) {
    let vs = "#version 300 es\nlayout(location = 0) in vec4 a;\nout vec4 v;\nout vec2 n;\nvoid main() { v = a; n = a.xy; gl_Position = a; }";
    let fs = "#version 300 es\nprecision mediump float;\nin vec4 v;\nout vec4 o;\nvoid main() { o = v; }";
    ok(s, Cmd::CreateShader(id + 1, VERTEX_SHADER));
    ok(s, Cmd::ShaderSource(id + 1, vs.into()));
    ok(s, Cmd::CompileShader(id + 1));
    ok(s, Cmd::CreateShader(id + 2, FRAGMENT_SHADER));
    ok(s, Cmd::ShaderSource(id + 2, fs.into()));
    ok(s, Cmd::CompileShader(id + 2));
    ok(s, Cmd::CreateProgram(id));
    ok(s, Cmd::AttachShader(id, id + 1));
    ok(s, Cmd::AttachShader(id, id + 2));
    let names = names.iter().map(|n| n.to_string()).collect();
    ok(s, Cmd::V2(Cmd2::TransformFeedbackVaryings { program: id, names, separate }));
    ok(s, Cmd::LinkProgram(id));
}

fn linked(s: &State, id: u32) -> bool {
    s.programs[&id].borrow().link_status
}

#[test]
fn transform_feedback_link_rules() {
    let mut s = v2();
    tf_program(&mut s, 10, &["v", "n", "gl_Position"], false);
    assert!(linked(&s, 10));
    let l = s.programs[&10].borrow().linked.clone().unwrap();
    assert_eq!(l.borrow().prog.tf.iter().map(|t| t.components).collect::<Vec<_>>(), vec![4, 2, 4]);
    // Inexistente, repetido, subindice de algo que no es matriz, y una mat4 en separado.
    for (id, names) in [(20, vec!["nada"]), (30, vec!["v", "v"]), (40, vec!["v[0]"]), (50, vec!["gl_Bogus"])] {
        tf_program(&mut s, id, &names, false);
        assert!(!linked(&s, id), "{names:?}");
    }
    // Mas de 4 salidas en separado: INVALID_VALUE sin cambiar nada.
    ok(&mut s, Cmd::CreateProgram(60));
    let five = (0..5).map(|i| format!("x{i}")).collect();
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::TransformFeedbackVaryings { program: 60, names: five, separate: true })), GlError::InvalidValue);
}

#[test]
fn transform_feedback_begin_draw_and_end() {
    let mut s = v2();
    tf_program(&mut s, 10, &["v"], false);
    ok(&mut s, Cmd::UseProgram(10));
    ok(&mut s, Cmd::CreateBuffer(1));
    ok(&mut s, Cmd::BindBuffer(ARRAY_BUFFER, 1));
    ok(&mut s, Cmd::BufferData { target: ARRAY_BUFFER, size: 64, data: None, usage: STATIC_DRAW });
    ok(&mut s, Cmd::EnableVertexAttribArray(0));
    ok(&mut s, Cmd::VertexAttribPointer { index: 0, size: 4, ty: FLOAT, normalized: false, stride: 0, offset: 0 });
    ok(&mut s, Cmd::BindBuffer(ARRAY_BUFFER, 0));
    // Sin buffer en el enlace 0 no empieza; con un modo raro, INVALID_ENUM.
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BeginTransformFeedback(POINTS))), GlError::InvalidOperation);
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BeginTransformFeedback(TRIANGLE_STRIP))), GlError::InvalidEnum);
    ok(&mut s, Cmd::CreateBuffer(2));
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: TRANSFORM_FEEDBACK_BUFFER, index: 0, buffer: 2, offset: 0, size: -1 }));
    ok(&mut s, Cmd::BufferData { target: TRANSFORM_FEEDBACK_BUFFER, size: 48, data: None, usage: STATIC_READ });
    // El mismo buffer en dos enlaces: no empieza.
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: TRANSFORM_FEEDBACK_BUFFER, index: 1, buffer: 2, offset: 0, size: -1 }));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BeginTransformFeedback(POINTS))), GlError::InvalidOperation);
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: TRANSFORM_FEEDBACK_BUFFER, index: 1, buffer: 0, offset: 0, size: -1 }));
    ok(&mut s, Cmd::BindBuffer(TRANSFORM_FEEDBACK_BUFFER, 0));
    ok(&mut s, Cmd::V2(Cmd2::BeginTransformFeedback(POINTS)));
    // Mientras captura: otro modo, indices, otro programa o cambiar enlaces, no.
    assert_eq!(err(&mut s, Cmd::DrawArrays { mode: LINES, first: 0, count: 2, instances: 1 }), GlError::InvalidOperation);
    assert_eq!(err(&mut s, Cmd::UseProgram(0)), GlError::InvalidOperation);
    assert_eq!(err(&mut s, Cmd::LinkProgram(10)), GlError::InvalidOperation);
    assert_eq!(
        err(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: TRANSFORM_FEEDBACK_BUFFER, index: 0, buffer: 2, offset: 0, size: -1 })),
        GlError::InvalidOperation
    );
    // 48 bytes = 3 vertices de 16: el primero cabe, el siguiente que se pasa no.
    let d = s.apply(&Cmd::DrawArrays { mode: POINTS, first: 0, count: 2, instances: 1 }).unwrap().unwrap();
    assert_eq!(d.tf.map(|t| (t.vertices, t.offsets[0])), Some((2, 0)));
    assert_eq!(err(&mut s, Cmd::DrawArrays { mode: POINTS, first: 0, count: 2, instances: 1 }), GlError::InvalidOperation);
    let d = s.apply(&Cmd::DrawArrays { mode: POINTS, first: 0, count: 1, instances: 1 }).unwrap().unwrap();
    assert_eq!(d.tf.map(|t| (t.vertices, t.offsets[0])), Some((1, 32)));
    // En pausa se puede cambiar de programa, pero no reanudar con otro.
    ok(&mut s, Cmd::V2(Cmd2::PauseTransformFeedback));
    ok(&mut s, Cmd::UseProgram(0));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::ResumeTransformFeedback)), GlError::InvalidOperation);
    ok(&mut s, Cmd::UseProgram(10));
    ok(&mut s, Cmd::V2(Cmd2::ResumeTransformFeedback));
    ok(&mut s, Cmd::V2(Cmd2::EndTransformFeedback));
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::EndTransformFeedback)), GlError::InvalidOperation);
    ok(&mut s, Cmd::LinkProgram(10));
}

#[test]
fn transform_feedback_objects_and_shared_buffers() {
    let mut s = v2();
    ok(&mut s, Cmd::CreateBuffer(2));
    ok(&mut s, Cmd::BindBuffer(TRANSFORM_FEEDBACK_BUFFER, 2));
    ok(&mut s, Cmd::BufferData { target: TRANSFORM_FEEDBACK_BUFFER, size: 16, data: None, usage: STATIC_DRAW });
    ok(&mut s, Cmd::V2(Cmd2::CreateTransformFeedback(5)));
    ok(&mut s, Cmd::V2(Cmd2::BindTransformFeedback(5)));
    ok(&mut s, Cmd::V2(Cmd2::BindBufferRange { target: TRANSFORM_FEEDBACK_BUFFER, index: 0, buffer: 2, offset: 0, size: -1 }));
    // Tambien en otro enlace (copia): no se puede escribir por ninguno de los dos.
    ok(&mut s, Cmd::BindBuffer(COPY_WRITE_BUFFER, 2));
    assert_eq!(err(&mut s, Cmd::BufferData { target: COPY_WRITE_BUFFER, size: 16, data: None, usage: STATIC_DRAW }), GlError::InvalidOperation);
    assert_eq!(err(&mut s, Cmd::BufferSubData { target: TRANSFORM_FEEDBACK_BUFFER, offset: 0, data: vec![1] }), GlError::InvalidOperation);
    // Con el objeto de por defecto enlazado, si.
    ok(&mut s, Cmd::V2(Cmd2::BindTransformFeedback(0)));
    ok(&mut s, Cmd::BufferSubData { target: COPY_WRITE_BUFFER, offset: 0, data: vec![1] });
    // Los enlaces son del objeto: el de por defecto no tiene ninguno.
    assert!(s.v2.tf.borrow().bindings.iter().all(Option::is_none));
    // Borrar el buffer no lo quita del objeto no enlazado.
    ok(&mut s, Cmd::DeleteBuffer(2));
    ok(&mut s, Cmd::V2(Cmd2::BindTransformFeedback(5)));
    assert!(s.v2.tf.borrow().bindings[0].is_some());
    ok(&mut s, Cmd::V2(Cmd2::DeleteTransformFeedback(5)));
    assert!(s.v2.tf.borrow().bindings[0].is_none(), "se vuelve al de por defecto");
    assert_eq!(err(&mut s, Cmd::V2(Cmd2::BindTransformFeedback(5))), GlError::InvalidOperation);
}

/// Framebuffer con una textura RGBA8 de 4x4 en el color 0.
fn fb_with_texture(s: &mut State, fb: u32, tex: u32, internal: u32) {
    ok(s, Cmd::CreateTexture(tex));
    ok(s, Cmd::BindTexture(TEXTURE_2D, tex));
    let (format, ty) = if internal == RGBA8UI { (RGBA_INTEGER, UNSIGNED_BYTE) } else { (RGBA, UNSIGNED_BYTE) };
    ok(s, Cmd::TexImage2D { target: TEXTURE_2D, level: 0, internal, width: 4, height: 4, format, ty, data: None });
    ok(s, Cmd::CreateFramebuffer(fb));
    ok(s, Cmd::BindFramebuffer(FRAMEBUFFER, fb));
    ok(s, Cmd::FramebufferTexture2D { target: FRAMEBUFFER, attachment: COLOR_ATTACHMENT0, textarget: TEXTURE_2D, tex, level: 0 });
}

#[test]
fn copy_tex_image_formats_and_blit_rules() {
    let mut s = v2();
    fb_with_texture(&mut s, 1, 1, RGBA8);
    ok(&mut s, Cmd::CreateTexture(2));
    ok(&mut s, Cmd::BindTexture(TEXTURE_2D, 2));
    let copy = |internal| Cmd::CopyTexImage2D { target: TEXTURE_2D, level: 0, internal, x: 0, y: 0, width: 3, height: 3 };
    // Con tamano y sin potencia de dos; R8 toma el rojo de RGBA8.
    ok(&mut s, copy(R8));
    ok(&mut s, copy(LUMINANCE));
    // Componentes de otro tamano, enteros desde normalizados o sRGB desde lineal: no.
    assert_eq!(err(&mut s, copy(RGB565)), GlError::InvalidOperation);
    assert_eq!(err(&mut s, copy(RGBA8UI)), GlError::InvalidOperation);
    assert_eq!(err(&mut s, copy(SRGB8_ALPHA8)), GlError::InvalidOperation);
    // Origen y destino de un blit en la misma imagen (o los dos en el lienzo): no.
    let blit = Cmd2::BlitFramebuffer { src: [0, 0, 2, 2], dst: [2, 2, 4, 4], mask: COLOR_BUFFER_BIT, filter: NEAREST };
    assert_eq!(err(&mut s, Cmd::V2(blit.clone())), GlError::InvalidOperation);
    ok(&mut s, Cmd::BindFramebuffer(FRAMEBUFFER, 0));
    assert_eq!(err(&mut s, Cmd::V2(blit.clone())), GlError::InvalidOperation);
    // Anchos que no caben en 32 bits.
    let huge = Cmd2::BlitFramebuffer { src: [-1, 0, i32::MAX, 2], dst: [0, 0, 2, 2], mask: COLOR_BUFFER_BIT, filter: NEAREST };
    assert_eq!(err(&mut s, Cmd::V2(huge)), GlError::InvalidValue);
}

#[test]
fn attachment_parameters_v2() {
    use rsm_webgl::gl::AttParam;
    let mut s = v2();
    // Lienzo: `BACK` si, `COLOR_ATTACHMENT0` no.
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, BACK, FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE), Ok(AttParam::Num(FRAMEBUFFER_DEFAULT as f64)));
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT0, FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE), Err(GlError::InvalidEnum));
    fb_with_texture(&mut s, 1, 1, RGBA8);
    assert!(matches!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT0, FRAMEBUFFER_ATTACHMENT_OBJECT_NAME), Ok(AttParam::Texture(_))));
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT0, FRAMEBUFFER_ATTACHMENT_RED_SIZE), Ok(AttParam::Num(8.0)));
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT0, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE), Ok(AttParam::Num(UNSIGNED_NORMALIZED as f64)));
    // Sin adjunto: tipo NONE, nombre nulo, lo demas INVALID_OPERATION.
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT1, FRAMEBUFFER_ATTACHMENT_OBJECT_NAME), Ok(AttParam::Null));
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, COLOR_ATTACHMENT1, FRAMEBUFFER_ATTACHMENT_RED_SIZE), Err(GlError::InvalidOperation));
    // Profundidad y plantilla en un mismo renderbuffer, adjuntos por separado: tambien cuenta.
    ok(&mut s, Cmd::CreateRenderbuffer(5));
    ok(&mut s, Cmd::BindRenderbuffer(RENDERBUFFER, 5));
    ok(&mut s, Cmd::RenderbufferStorage { target: RENDERBUFFER, internal: DEPTH24_STENCIL8, width: 4, height: 4 });
    ok(&mut s, Cmd::FramebufferRenderbuffer { target: FRAMEBUFFER, attachment: DEPTH_ATTACHMENT, rbtarget: RENDERBUFFER, rb: 5 });
    ok(&mut s, Cmd::FramebufferRenderbuffer { target: FRAMEBUFFER, attachment: STENCIL_ATTACHMENT, rbtarget: RENDERBUFFER, rb: 5 });
    assert!(matches!(s.attachment_parameter(FRAMEBUFFER, DEPTH_STENCIL_ATTACHMENT, FRAMEBUFFER_ATTACHMENT_OBJECT_NAME), Ok(AttParam::Renderbuffer(_))));
    assert_eq!(s.attachment_parameter(FRAMEBUFFER, DEPTH_STENCIL_ATTACHMENT, FRAMEBUFFER_ATTACHMENT_COMPONENT_TYPE), Err(GlError::InvalidOperation));
}
