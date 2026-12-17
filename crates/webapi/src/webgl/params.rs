//! `getParameter`: valores genericos e iguales en todos los equipos.

use super::*;

pub(super) fn get_parameter(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> HostResult {
    let d = this(cx, rt, call)?;
    need_n(cx, rt, call, 1, "getParameter")?;
    let p = a_u32(cx, rt, call, 0)?;
    let o = with(cx, d, |g| parameter(g, p)).unwrap_or(Out::Null);
    out(cx, rt, d, o)
}

pub(super) fn bit(b: bool) -> Out {
    Out::Bool(b)
}

pub(super) fn parameter(g: &mut GlCtx, p: u32) -> Out {
    if g.lost {
        return Out::Null;
    }
    if g.st.exts.webgl2
        && let Some(o) = super::v2::parameter2(g, p)
    {
        return o;
    }
    let s = &g.st;
    let e = &s.exts;
    let id = |o: Option<u64>| o;
    let _ = id;
    let unit_tex = |slot: usize| s.units[s.active_unit as usize][slot].as_ref().map(|t| t.borrow().track.serial);
    let find = |kind: GlKind, serial: Option<u64>, g: &GlCtx| -> Out {
        let Some(serial) = serial else { return Out::Null };
        let id = match kind {
            GlKind::Buffer => g.st.buffers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
            GlKind::Texture => g.st.textures.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
            GlKind::Renderbuffer => g.st.renderbuffers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
            GlKind::Framebuffer => g.st.framebuffers.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
            GlKind::Program => g.st.programs.iter().find(|(_, b)| b.borrow().track.serial == serial).map(|x| *x.0),
            GlKind::VertexArray => g.st.vaos.iter().find(|(_, b)| b.borrow().track.as_ref().is_some_and(|t| t.serial == serial)).map(|x| *x.0),
            _ => None,
        };
        id.map_or(Out::Null, |i| Out::Obj(kind, i))
    };
    let (rbits, abits, dbits, sbits) = match &s.framebuffer {
        None => (8, if g.attrs.alpha { 8 } else { 0 }, if g.attrs.depth { 24 } else { 0 }, if g.attrs.stencil { 8 } else { 0 }),
        Some(fb) => {
            let f = fb.borrow();
            let color = f.att[0].as_ref().and_then(|a| a.info());
            let (r, a) = match color {
                Some((_, _, gl::formats::Storage::Rgba32F, _)) => (32, 32),
                Some((_, _, gl::formats::Storage::Rgba16F, _)) => (16, 16),
                Some((_, _, _, RGB | RGB565)) => (8, 0),
                Some(_) => (8, 8),
                None => (0, 0),
            };
            let ds = f.att[gl::ATT_DEPTH_STENCIL].is_some();
            let dep = if ds || f.att[gl::ATT_DEPTH].is_some() { if ds { 24 } else { 16 } } else { 0 };
            let st = if ds || f.att[gl::ATT_STENCIL].is_some() { 8 } else { 0 };
            (r, a, dep, st)
        }
    };
    match p {
        ACTIVE_TEXTURE => Out::Num((TEXTURE0 + s.active_unit) as f64),
        ALIASED_LINE_WIDTH_RANGE => Out::F32(caps::ALIASED_LINE_WIDTH_RANGE.to_vec()),
        ALIASED_POINT_SIZE_RANGE => Out::F32(caps::ALIASED_POINT_SIZE_RANGE.to_vec()),
        RED_BITS | GREEN_BITS | BLUE_BITS => Out::Num(rbits as f64),
        ALPHA_BITS => Out::Num(abits as f64),
        DEPTH_BITS => Out::Num(dbits as f64),
        STENCIL_BITS => Out::Num(sbits as f64),
        ARRAY_BUFFER_BINDING => find(GlKind::Buffer, s.array_buffer.as_ref().map(|b| b.borrow().track.serial), g),
        ELEMENT_ARRAY_BUFFER_BINDING => find(GlKind::Buffer, s.current_vao().borrow().element.as_ref().map(|b| b.borrow().track.serial), g),
        BLEND => bit(s.caps.blend),
        BLEND_COLOR => Out::F32(s.blend_color.to_vec()),
        BLEND_DST_ALPHA => Out::Num(s.blend_func[3] as f64),
        BLEND_DST_RGB => Out::Num(s.blend_func[1] as f64),
        BLEND_EQUATION_ALPHA => Out::Num(s.blend_eq[1] as f64),
        BLEND_EQUATION_RGB => Out::Num(s.blend_eq[0] as f64),
        BLEND_SRC_ALPHA => Out::Num(s.blend_func[2] as f64),
        BLEND_SRC_RGB => Out::Num(s.blend_func[0] as f64),
        COLOR_CLEAR_VALUE => Out::F32(s.clear_color.to_vec()),
        COLOR_WRITEMASK => Out::Bools(s.color_mask.to_vec()),
        COMPRESSED_TEXTURE_FORMATS => Out::U32(Vec::new()),
        CULL_FACE => bit(s.caps.cull_face),
        CULL_FACE_MODE => Out::Num(s.cull_face as f64),
        CURRENT_PROGRAM => find(GlKind::Program, s.program.as_ref().map(|p| p.borrow().track.serial), g),
        DEPTH_CLEAR_VALUE => Out::Num(s.clear_depth as f64),
        DEPTH_FUNC => Out::Num(s.depth_func as f64),
        DEPTH_RANGE => Out::F32(s.depth_range.to_vec()),
        DEPTH_TEST => bit(s.caps.depth_test),
        DEPTH_WRITEMASK => bit(s.depth_mask),
        DITHER => bit(s.caps.dither),
        FRAMEBUFFER_BINDING => find(GlKind::Framebuffer, s.framebuffer.as_ref().map(|f| f.borrow().track.serial), g),
        FRONT_FACE => Out::Num(s.front_face as f64),
        GENERATE_MIPMAP_HINT => Out::Num(s.hint_mipmap as f64),
        LINE_WIDTH => Out::Num(s.line_width as f64),
        MAX_COMBINED_TEXTURE_IMAGE_UNITS => Out::Num(caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS as f64),
        MAX_CUBE_MAP_TEXTURE_SIZE => Out::Num(caps::MAX_CUBE_MAP_TEXTURE_SIZE as f64),
        MAX_FRAGMENT_UNIFORM_VECTORS => Out::Num(caps::MAX_FRAGMENT_UNIFORM_VECTORS as f64),
        MAX_RENDERBUFFER_SIZE => Out::Num(caps::MAX_RENDERBUFFER_SIZE as f64),
        MAX_TEXTURE_IMAGE_UNITS => Out::Num(caps::MAX_TEXTURE_IMAGE_UNITS as f64),
        MAX_TEXTURE_SIZE => Out::Num(caps::MAX_TEXTURE_SIZE as f64),
        MAX_VARYING_VECTORS => Out::Num(caps::MAX_VARYING_VECTORS as f64),
        MAX_VERTEX_ATTRIBS => Out::Num(caps::MAX_VERTEX_ATTRIBS as f64),
        MAX_VERTEX_TEXTURE_IMAGE_UNITS => Out::Num(caps::MAX_VERTEX_TEXTURE_IMAGE_UNITS as f64),
        MAX_VERTEX_UNIFORM_VECTORS => Out::Num(caps::MAX_VERTEX_UNIFORM_VECTORS as f64),
        MAX_VIEWPORT_DIMS => Out::I32(caps::MAX_VIEWPORT_DIMS.iter().map(|v| *v as i32).collect()),
        PACK_ALIGNMENT => Out::Num(s.pack_alignment as f64),
        POLYGON_OFFSET_FACTOR => Out::Num(s.polygon_offset[0] as f64),
        POLYGON_OFFSET_FILL => bit(s.caps.polygon_offset_fill),
        POLYGON_OFFSET_UNITS => Out::Num(s.polygon_offset[1] as f64),
        RENDERBUFFER_BINDING => find(GlKind::Renderbuffer, s.renderbuffer.as_ref().map(|r| r.borrow().track.serial), g),
        RENDERER => Out::Str("WebKit WebGL".into()),
        SAMPLE_ALPHA_TO_COVERAGE => bit(s.caps.sample_alpha_to_coverage),
        SAMPLE_BUFFERS => Out::Num(0.0),
        SAMPLE_COVERAGE => bit(s.caps.sample_coverage),
        SAMPLE_COVERAGE_INVERT => bit(s.sample_coverage.1),
        SAMPLE_COVERAGE_VALUE => Out::Num(s.sample_coverage.0 as f64),
        SAMPLES => Out::Num(0.0),
        SCISSOR_BOX => Out::I32(s.scissor.to_vec()),
        SCISSOR_TEST => bit(s.caps.scissor_test),
        SHADING_LANGUAGE_VERSION => Out::Str("WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".into()),
        STENCIL_BACK_FAIL => Out::Num(s.stencil[1].fail as f64),
        STENCIL_BACK_FUNC => Out::Num(s.stencil[1].func as f64),
        STENCIL_BACK_PASS_DEPTH_FAIL => Out::Num(s.stencil[1].zfail as f64),
        STENCIL_BACK_PASS_DEPTH_PASS => Out::Num(s.stencil[1].zpass as f64),
        STENCIL_BACK_REF => Out::Num(s.stencil[1].reference as f64),
        STENCIL_BACK_VALUE_MASK => Out::Num(s.stencil[1].value_mask as f64),
        STENCIL_BACK_WRITEMASK => Out::Num(s.stencil[1].write_mask as f64),
        STENCIL_CLEAR_VALUE => Out::Num(s.clear_stencil as f64),
        STENCIL_FAIL => Out::Num(s.stencil[0].fail as f64),
        STENCIL_FUNC => Out::Num(s.stencil[0].func as f64),
        STENCIL_PASS_DEPTH_FAIL => Out::Num(s.stencil[0].zfail as f64),
        STENCIL_PASS_DEPTH_PASS => Out::Num(s.stencil[0].zpass as f64),
        STENCIL_REF => Out::Num(s.stencil[0].reference as f64),
        STENCIL_TEST => bit(s.caps.stencil_test),
        STENCIL_VALUE_MASK => Out::Num(s.stencil[0].value_mask as f64),
        STENCIL_WRITEMASK => Out::Num(s.stencil[0].write_mask as f64),
        SUBPIXEL_BITS => Out::Num(caps::SUBPIXEL_BITS as f64),
        TEXTURE_BINDING_2D => find(GlKind::Texture, unit_tex(0), g),
        TEXTURE_BINDING_CUBE_MAP => find(GlKind::Texture, unit_tex(1), g),
        UNPACK_ALIGNMENT => Out::Num(s.unpack_alignment as f64),
        UNPACK_COLORSPACE_CONVERSION_WEBGL => Out::Num(s.unpack_colorspace as f64),
        UNPACK_FLIP_Y_WEBGL => bit(s.unpack_flip_y),
        UNPACK_PREMULTIPLY_ALPHA_WEBGL => bit(s.unpack_premultiply),
        VENDOR => Out::Str("WebKit".into()),
        VERSION => Out::Str("WebGL 1.0 (OpenGL ES 2.0 Chromium)".into()),
        VIEWPORT => Out::I32(s.viewport.to_vec()),
        IMPLEMENTATION_COLOR_READ_FORMAT => Out::Num(RGBA as f64),
        IMPLEMENTATION_COLOR_READ_TYPE => Out::Num(match s.read_format() {
            Some((gl::formats::Storage::Rgba32F | gl::formats::Storage::Rgba16F, _)) => FLOAT,
            _ => UNSIGNED_BYTE,
        } as f64),
        FRAGMENT_SHADER_DERIVATIVE_HINT_OES if e.standard_derivatives => Out::Num(s.hint_derivative as f64),
        VERTEX_ARRAY_BINDING_OES if e.vertex_array_object => {
            find(GlKind::VertexArray, s.vao.as_ref().and_then(|v| v.borrow().track.as_ref().map(|t| t.serial)), g)
        }
        MAX_TEXTURE_MAX_ANISOTROPY_EXT if e.anisotropic => Out::Num(caps::MAX_TEXTURE_MAX_ANISOTROPY as f64),
        MAX_COLOR_ATTACHMENTS_WEBGL if e.draw_buffers => Out::Num(caps::MAX_COLOR_ATTACHMENTS as f64),
        MAX_DRAW_BUFFERS_WEBGL if e.draw_buffers => Out::Num(caps::MAX_DRAW_BUFFERS as f64),
        x if e.draw_buffers && (DRAW_BUFFER0_WEBGL..DRAW_BUFFER0_WEBGL + 8).contains(&x) => {
            let i = (x - DRAW_BUFFER0_WEBGL) as usize;
            Out::Num(match &s.framebuffer {
                None => {
                    if i == 0 {
                        s.default_draw_buffer as f64
                    } else {
                        NONE as f64
                    }
                }
                Some(f) => f.borrow().draw_buffers[i] as f64,
            })
        }
        _ => {
            g.set_error(GlError::InvalidEnum);
            Out::Null
        }
    }
}
