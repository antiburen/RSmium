//! Respuestas de `getParameter` de WebGL 1 y 2 a partir del estado, sin el motor de JS: los
//! objetos van por su serie (`ObjKind`) y la API de `rsm-webapi` los convierte en envoltorios.

use crate::caps;
use crate::gl::consts::*;
use crate::gl::consts2::*;
use crate::gl::{self, GlError, State};
use std::rc::Rc;

/// Clase de un objeto que devuelve una consulta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ObjKind {
    Buffer,
    Texture,
    Renderbuffer,
    Framebuffer,
    Program,
    VertexArray,
    Sampler,
    Query,
    TransformFeedback,
}

/// Valor de una consulta.
#[derive(Clone, Debug, PartialEq)]
pub enum Param {
    Null,
    Num(f64),
    Bool(bool),
    Str(String),
    F32(Vec<f32>),
    I32(Vec<i32>),
    U32(Vec<u32>),
    Bools(Vec<bool>),
    /// Objeto por su serie (`None`: ninguno).
    Obj(ObjKind, Option<u64>),
    /// Objeto por su identificador (los que no tienen serie).
    Id(ObjKind, u32),
}

fn bit(b: bool) -> Param {
    Param::Bool(b)
}

impl State {
    /// `getParameter`: valores genericos e iguales en todos los equipos.
    pub fn parameter(&self, p: u32) -> Result<Param, GlError> {
        if self.exts.webgl2
            && let Some(o) = self.parameter2(p)?
        {
            return Ok(o);
        }
        let s = self;
        let e = &s.exts;
        let unit_tex = |slot: usize| s.units[s.active_unit as usize][slot].as_ref().map(|t| t.borrow().track.serial);
        let (rbits, abits, dbits, sbits) = match &s.framebuffer {
            None => (8, if s.attrs.alpha { 8 } else { 0 }, if s.attrs.depth { 24 } else { 0 }, if s.attrs.stencil { 8 } else { 0 }),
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
        Ok(match p {
            ACTIVE_TEXTURE => Param::Num((TEXTURE0 + s.active_unit) as f64),
            ALIASED_LINE_WIDTH_RANGE => Param::F32(caps::ALIASED_LINE_WIDTH_RANGE.to_vec()),
            ALIASED_POINT_SIZE_RANGE => Param::F32(caps::ALIASED_POINT_SIZE_RANGE.to_vec()),
            RED_BITS | GREEN_BITS | BLUE_BITS => Param::Num(rbits as f64),
            ALPHA_BITS => Param::Num(abits as f64),
            DEPTH_BITS => Param::Num(dbits as f64),
            STENCIL_BITS => Param::Num(sbits as f64),
            ARRAY_BUFFER_BINDING => Param::Obj(ObjKind::Buffer, s.array_buffer.as_ref().map(|b| b.borrow().track.serial)),
            ELEMENT_ARRAY_BUFFER_BINDING => Param::Obj(ObjKind::Buffer, s.current_vao().borrow().element.as_ref().map(|b| b.borrow().track.serial)),
            BLEND => bit(s.caps.blend),
            BLEND_COLOR => Param::F32(s.blend_color.to_vec()),
            BLEND_DST_ALPHA => Param::Num(s.blend_func[3] as f64),
            BLEND_DST_RGB => Param::Num(s.blend_func[1] as f64),
            BLEND_EQUATION_ALPHA => Param::Num(s.blend_eq[1] as f64),
            BLEND_EQUATION_RGB => Param::Num(s.blend_eq[0] as f64),
            BLEND_SRC_ALPHA => Param::Num(s.blend_func[2] as f64),
            BLEND_SRC_RGB => Param::Num(s.blend_func[0] as f64),
            COLOR_CLEAR_VALUE => Param::F32(s.clear_color.to_vec()),
            COLOR_WRITEMASK => Param::Bools(s.color_mask.to_vec()),
            COMPRESSED_TEXTURE_FORMATS => Param::U32(Vec::new()),
            CULL_FACE => bit(s.caps.cull_face),
            CULL_FACE_MODE => Param::Num(s.cull_face as f64),
            CURRENT_PROGRAM => Param::Obj(ObjKind::Program, s.program.as_ref().map(|p| p.borrow().track.serial)),
            DEPTH_CLEAR_VALUE => Param::Num(s.clear_depth as f64),
            DEPTH_FUNC => Param::Num(s.depth_func as f64),
            DEPTH_RANGE => Param::F32(s.depth_range.to_vec()),
            DEPTH_TEST => bit(s.caps.depth_test),
            DEPTH_WRITEMASK => bit(s.depth_mask),
            DITHER => bit(s.caps.dither),
            FRAMEBUFFER_BINDING => Param::Obj(ObjKind::Framebuffer, s.framebuffer.as_ref().map(|f| f.borrow().track.serial)),
            FRONT_FACE => Param::Num(s.front_face as f64),
            GENERATE_MIPMAP_HINT => Param::Num(s.hint_mipmap as f64),
            LINE_WIDTH => Param::Num(s.line_width as f64),
            MAX_COMBINED_TEXTURE_IMAGE_UNITS => Param::Num(caps::MAX_COMBINED_TEXTURE_IMAGE_UNITS as f64),
            MAX_CUBE_MAP_TEXTURE_SIZE => Param::Num(caps::MAX_CUBE_MAP_TEXTURE_SIZE as f64),
            MAX_FRAGMENT_UNIFORM_VECTORS => Param::Num(caps::MAX_FRAGMENT_UNIFORM_VECTORS as f64),
            MAX_RENDERBUFFER_SIZE => Param::Num(caps::MAX_RENDERBUFFER_SIZE as f64),
            MAX_TEXTURE_IMAGE_UNITS => Param::Num(caps::MAX_TEXTURE_IMAGE_UNITS as f64),
            MAX_TEXTURE_SIZE => Param::Num(caps::MAX_TEXTURE_SIZE as f64),
            MAX_VARYING_VECTORS => Param::Num(caps::MAX_VARYING_VECTORS as f64),
            MAX_VERTEX_ATTRIBS => Param::Num(caps::MAX_VERTEX_ATTRIBS as f64),
            MAX_VERTEX_TEXTURE_IMAGE_UNITS => Param::Num(caps::MAX_VERTEX_TEXTURE_IMAGE_UNITS as f64),
            MAX_VERTEX_UNIFORM_VECTORS => Param::Num(caps::MAX_VERTEX_UNIFORM_VECTORS as f64),
            MAX_VIEWPORT_DIMS => Param::I32(caps::MAX_VIEWPORT_DIMS.iter().map(|v| *v as i32).collect()),
            PACK_ALIGNMENT => Param::Num(s.pack_alignment as f64),
            POLYGON_OFFSET_FACTOR => Param::Num(s.polygon_offset[0] as f64),
            POLYGON_OFFSET_FILL => bit(s.caps.polygon_offset_fill),
            POLYGON_OFFSET_UNITS => Param::Num(s.polygon_offset[1] as f64),
            RENDERBUFFER_BINDING => Param::Obj(ObjKind::Renderbuffer, s.renderbuffer.as_ref().map(|r| r.borrow().track.serial)),
            RENDERER => Param::Str("WebKit WebGL".into()),
            SAMPLE_ALPHA_TO_COVERAGE => bit(s.caps.sample_alpha_to_coverage),
            SAMPLE_BUFFERS => Param::Num(0.0),
            SAMPLE_COVERAGE => bit(s.caps.sample_coverage),
            SAMPLE_COVERAGE_INVERT => bit(s.sample_coverage.1),
            SAMPLE_COVERAGE_VALUE => Param::Num(s.sample_coverage.0 as f64),
            SAMPLES => Param::Num(0.0),
            SCISSOR_BOX => Param::I32(s.scissor.to_vec()),
            SCISSOR_TEST => bit(s.caps.scissor_test),
            SHADING_LANGUAGE_VERSION => Param::Str("WebGL GLSL ES 1.0 (OpenGL ES GLSL ES 1.0 Chromium)".into()),
            STENCIL_BACK_FAIL => Param::Num(s.stencil[1].fail as f64),
            STENCIL_BACK_FUNC => Param::Num(s.stencil[1].func as f64),
            STENCIL_BACK_PASS_DEPTH_FAIL => Param::Num(s.stencil[1].zfail as f64),
            STENCIL_BACK_PASS_DEPTH_PASS => Param::Num(s.stencil[1].zpass as f64),
            STENCIL_BACK_REF => Param::Num(s.stencil[1].reference as f64),
            STENCIL_BACK_VALUE_MASK => Param::Num(s.stencil[1].value_mask as f64),
            STENCIL_BACK_WRITEMASK => Param::Num(s.stencil[1].write_mask as f64),
            STENCIL_CLEAR_VALUE => Param::Num(s.clear_stencil as f64),
            STENCIL_FAIL => Param::Num(s.stencil[0].fail as f64),
            STENCIL_FUNC => Param::Num(s.stencil[0].func as f64),
            STENCIL_PASS_DEPTH_FAIL => Param::Num(s.stencil[0].zfail as f64),
            STENCIL_PASS_DEPTH_PASS => Param::Num(s.stencil[0].zpass as f64),
            STENCIL_REF => Param::Num(s.stencil[0].reference as f64),
            STENCIL_TEST => bit(s.caps.stencil_test),
            STENCIL_VALUE_MASK => Param::Num(s.stencil[0].value_mask as f64),
            STENCIL_WRITEMASK => Param::Num(s.stencil[0].write_mask as f64),
            SUBPIXEL_BITS => Param::Num(caps::SUBPIXEL_BITS as f64),
            TEXTURE_BINDING_2D => Param::Obj(ObjKind::Texture, unit_tex(0)),
            TEXTURE_BINDING_CUBE_MAP => Param::Obj(ObjKind::Texture, unit_tex(1)),
            UNPACK_ALIGNMENT => Param::Num(s.unpack_alignment as f64),
            UNPACK_COLORSPACE_CONVERSION_WEBGL => Param::Num(s.unpack_colorspace as f64),
            UNPACK_FLIP_Y_WEBGL => bit(s.unpack_flip_y),
            UNPACK_PREMULTIPLY_ALPHA_WEBGL => bit(s.unpack_premultiply),
            VENDOR => Param::Str("WebKit".into()),
            VERSION => Param::Str("WebGL 1.0 (OpenGL ES 2.0 Chromium)".into()),
            VIEWPORT => Param::I32(s.viewport.to_vec()),
            IMPLEMENTATION_COLOR_READ_FORMAT => Param::Num(RGBA as f64),
            IMPLEMENTATION_COLOR_READ_TYPE => Param::Num(match s.read_format() {
                Some((gl::formats::Storage::Rgba32F | gl::formats::Storage::Rgba16F, _)) => FLOAT,
                _ => UNSIGNED_BYTE,
            } as f64),
            FRAGMENT_SHADER_DERIVATIVE_HINT_OES if e.standard_derivatives => Param::Num(s.hint_derivative as f64),
            VERTEX_ARRAY_BINDING_OES if e.vertex_array_object => {
                Param::Obj(ObjKind::VertexArray, s.vao.as_ref().and_then(|v| v.borrow().track.as_ref().map(|t| t.serial)))
            }
            MAX_TEXTURE_MAX_ANISOTROPY_EXT if e.anisotropic => Param::Num(caps::MAX_TEXTURE_MAX_ANISOTROPY as f64),
            MAX_COLOR_ATTACHMENTS_WEBGL if e.draw_buffers => Param::Num(caps::MAX_COLOR_ATTACHMENTS as f64),
            MAX_DRAW_BUFFERS_WEBGL if e.draw_buffers => Param::Num(caps::MAX_DRAW_BUFFERS as f64),
            x if e.draw_buffers && (DRAW_BUFFER0_WEBGL..DRAW_BUFFER0_WEBGL + 8).contains(&x) => {
                let i = (x - DRAW_BUFFER0_WEBGL) as usize;
                Param::Num(match &s.framebuffer {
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
            _ => return Err(GlError::InvalidEnum),
        })
    }

    /// `getParameter` de lo que cambia o anade WebGL 2. `None`: lo resuelve el de WebGL 1.
    fn parameter2(&self, p: u32) -> Result<Option<Param>, GlError> {
        let s = self;
        let ps = |k: u32| Param::Num(s.v2.pixel_store.get(&k).copied().unwrap_or(0) as f64);
        let buf = |t: u32| Param::Obj(ObjKind::Buffer, s.v2.bound.get(&t).map(|b| b.borrow().track.serial));
        Ok(Some(match p {
            VERSION => Param::Str("WebGL 2.0 (OpenGL ES 3.0 Chromium)".into()),
            SHADING_LANGUAGE_VERSION => Param::Str("WebGL GLSL ES 3.00 (OpenGL ES GLSL ES 3.0 Chromium)".into()),
            MAX_3D_TEXTURE_SIZE => Param::Num(caps::MAX_3D_TEXTURE_SIZE as f64),
            MAX_ARRAY_TEXTURE_LAYERS => Param::Num(caps::MAX_ARRAY_TEXTURE_LAYERS as f64),
            MAX_COLOR_ATTACHMENTS => Param::Num(caps::MAX_COLOR_ATTACHMENTS as f64),
            MAX_DRAW_BUFFERS => Param::Num(caps::MAX_DRAW_BUFFERS as f64),
            MAX_COMBINED_UNIFORM_BLOCKS => Param::Num(24.0),
            MAX_VERTEX_UNIFORM_BLOCKS | MAX_FRAGMENT_UNIFORM_BLOCKS => Param::Num(12.0),
            MAX_UNIFORM_BUFFER_BINDINGS => Param::Num(caps::MAX_UNIFORM_BUFFER_BINDINGS as f64),
            MAX_UNIFORM_BLOCK_SIZE => Param::Num(caps::MAX_UNIFORM_BLOCK_SIZE as f64),
            UNIFORM_BUFFER_OFFSET_ALIGNMENT => Param::Num(gl::UNIFORM_BUFFER_OFFSET_ALIGNMENT as f64),
            MAX_VERTEX_UNIFORM_COMPONENTS => Param::Num((caps::MAX_VERTEX_UNIFORM_VECTORS * 4) as f64),
            MAX_FRAGMENT_UNIFORM_COMPONENTS => Param::Num((caps::MAX_FRAGMENT_UNIFORM_VECTORS * 4) as f64),
            MAX_COMBINED_VERTEX_UNIFORM_COMPONENTS => Param::Num((caps::MAX_VERTEX_UNIFORM_VECTORS * 4 + 12 * 16384) as f64),
            MAX_COMBINED_FRAGMENT_UNIFORM_COMPONENTS => Param::Num((caps::MAX_FRAGMENT_UNIFORM_VECTORS * 4 + 12 * 16384) as f64),
            MAX_VARYING_COMPONENTS => Param::Num((caps::MAX_VARYING_VECTORS * 4) as f64),
            MAX_VERTEX_OUTPUT_COMPONENTS => Param::Num(caps::MAX_VERTEX_OUTPUT_COMPONENTS as f64),
            MAX_FRAGMENT_INPUT_COMPONENTS => Param::Num(caps::MAX_FRAGMENT_INPUT_COMPONENTS as f64),
            MIN_PROGRAM_TEXEL_OFFSET => Param::Num(caps::MIN_PROGRAM_TEXEL_OFFSET as f64),
            MAX_PROGRAM_TEXEL_OFFSET => Param::Num(caps::MAX_PROGRAM_TEXEL_OFFSET as f64),
            MAX_SAMPLES => Param::Num(caps::MAX_SAMPLES as f64),
            MAX_ELEMENT_INDEX => Param::Num(4294967295.0),
            MAX_ELEMENTS_INDICES | MAX_ELEMENTS_VERTICES => Param::Num(2147483647.0),
            MAX_SERVER_WAIT_TIMEOUT => Param::Num(0.0),
            MAX_CLIENT_WAIT_TIMEOUT_WEBGL => Param::Num(0.0),
            MAX_TEXTURE_LOD_BIAS => Param::Num(2.0),
            MAX_TRANSFORM_FEEDBACK_INTERLEAVED_COMPONENTS => Param::Num(64.0),
            MAX_TRANSFORM_FEEDBACK_SEPARATE_ATTRIBS => Param::Num(4.0),
            MAX_TRANSFORM_FEEDBACK_SEPARATE_COMPONENTS => Param::Num(4.0),
            PACK_ROW_LENGTH | PACK_SKIP_PIXELS | PACK_SKIP_ROWS | UNPACK_ROW_LENGTH | UNPACK_IMAGE_HEIGHT | UNPACK_SKIP_PIXELS | UNPACK_SKIP_ROWS
            | UNPACK_SKIP_IMAGES => ps(p),
            RASTERIZER_DISCARD => Param::Bool(s.caps.rasterizer_discard),
            FRAGMENT_SHADER_DERIVATIVE_HINT => Param::Num(s.hint_derivative as f64),
            COPY_READ_BUFFER_BINDING => buf(COPY_READ_BUFFER),
            COPY_WRITE_BUFFER_BINDING => buf(COPY_WRITE_BUFFER),
            PIXEL_PACK_BUFFER_BINDING => buf(PIXEL_PACK_BUFFER),
            PIXEL_UNPACK_BUFFER_BINDING => buf(PIXEL_UNPACK_BUFFER),
            UNIFORM_BUFFER_BINDING => buf(UNIFORM_BUFFER),
            TRANSFORM_FEEDBACK_BUFFER_BINDING => buf(TRANSFORM_FEEDBACK_BUFFER),
            TRANSFORM_FEEDBACK_BINDING => match s.v2.tfs.iter().find(|(_, t)| Rc::ptr_eq(t, &s.v2.tf)) {
                Some((id, _)) => Param::Id(ObjKind::TransformFeedback, *id),
                None => Param::Null,
            },
            TRANSFORM_FEEDBACK_ACTIVE => Param::Bool(s.v2.tf.borrow().active),
            TRANSFORM_FEEDBACK_PAUSED => Param::Bool(s.v2.tf.borrow().paused),
            VERTEX_ARRAY_BINDING => Param::Obj(ObjKind::VertexArray, s.vao.as_ref().and_then(|v| v.borrow().track.as_ref().map(|t| t.serial))),
            DRAW_FRAMEBUFFER_BINDING => Param::Obj(ObjKind::Framebuffer, s.framebuffer.as_ref().map(|f| f.borrow().track.serial)),
            READ_FRAMEBUFFER_BINDING => Param::Obj(ObjKind::Framebuffer, s.read_framebuffer.as_ref().map(|f| f.borrow().track.serial)),
            READ_BUFFER => Param::Num(match &s.read_framebuffer {
                None => s.read_buffer,
                Some(f) => f.borrow().read_buffer,
            } as f64),
            SAMPLER_BINDING => Param::Obj(ObjKind::Sampler, s.v2.unit_samplers.get(s.active_unit as usize).cloned().flatten().map(|x| x.borrow().track.serial)),
            TEXTURE_BINDING_3D => Param::Obj(ObjKind::Texture, s.units[s.active_unit as usize][2].as_ref().map(|t| t.borrow().track.serial)),
            TEXTURE_BINDING_2D_ARRAY => Param::Obj(ObjKind::Texture, s.units[s.active_unit as usize][3].as_ref().map(|t| t.borrow().track.serial)),
            x if (DRAW_BUFFER0..DRAW_BUFFER0 + 8).contains(&x) => {
                let i = (x - DRAW_BUFFER0) as usize;
                Param::Num(match &s.framebuffer {
                    None if i == 0 => s.default_draw_buffer,
                    None => NONE,
                    Some(f) => f.borrow().draw_buffers[i],
                } as f64)
            }
            IMPLEMENTATION_COLOR_READ_FORMAT => match s.read_pixels_format() {
                Some((f, _)) => Param::Num(f as f64),
                None => return Err(GlError::InvalidOperation),
            },
            IMPLEMENTATION_COLOR_READ_TYPE => match s.read_pixels_format() {
                Some((_, t)) => Param::Num(t as f64),
                None => return Err(GlError::InvalidOperation),
            },
            _ => return Ok(None),
        }))
    }
}

impl State {
    /// `getTexParameter` de la textura enlazada a `target` en la unidad activa.
    pub fn get_tex_parameter(&self, target: u32, p: u32) -> Result<Param, GlError> {
        let slot = self.tex_slot(target)?;
        let t = self.units[self.active_unit as usize][slot].clone().ok_or(GlError::InvalidOperation)?;
        let t = t.borrow();
        let v2 = self.exts.webgl2;
        Ok(match p {
            TEXTURE_WRAP_R if v2 => Param::Num(t.wrap_r as f64),
            TEXTURE_MIN_LOD if v2 => Param::Num(t.min_lod as f64),
            TEXTURE_MAX_LOD if v2 => Param::Num(t.max_lod as f64),
            TEXTURE_BASE_LEVEL if v2 => Param::Num(t.base_level as f64),
            TEXTURE_MAX_LEVEL if v2 => Param::Num(t.max_level as f64),
            TEXTURE_COMPARE_MODE if v2 => Param::Num(t.compare_mode as f64),
            TEXTURE_COMPARE_FUNC if v2 => Param::Num(t.compare_func as f64),
            TEXTURE_IMMUTABLE_FORMAT if v2 => Param::Bool(t.immutable.is_some()),
            TEXTURE_IMMUTABLE_LEVELS if v2 => Param::Num(t.immutable.unwrap_or(0) as f64),
            TEXTURE_MIN_FILTER => Param::Num(t.min_filter as f64),
            TEXTURE_MAG_FILTER => Param::Num(t.mag_filter as f64),
            TEXTURE_WRAP_S => Param::Num(t.wrap_s as f64),
            TEXTURE_WRAP_T => Param::Num(t.wrap_t as f64),
            TEXTURE_MAX_ANISOTROPY_EXT if self.exts.anisotropic => Param::Num(t.anisotropy as f64),
            _ => return Err(GlError::InvalidEnum),
        })
    }

    /// `getRenderbufferParameter` del renderbuffer enlazado (WebGL 1; WebGL 2 lo amplia).
    pub fn renderbuffer_parameter(&self, target: u32, p: u32) -> Result<Param, GlError> {
        if target != RENDERBUFFER {
            return Err(GlError::InvalidEnum);
        }
        let r = self.renderbuffer.clone().ok_or(GlError::InvalidOperation)?;
        let r = r.borrow();
        let f = r.internal;
        let t: [u8; 6] = match f {
            RGBA4 => [4, 4, 4, 4, 0, 0],
            RGB565 => [5, 6, 5, 0, 0, 0],
            RGB5_A1 => [5, 5, 5, 1, 0, 0],
            DEPTH_COMPONENT16 => [0, 0, 0, 0, 16, 0],
            STENCIL_INDEX8 => [0, 0, 0, 0, 0, 8],
            DEPTH_STENCIL => [0, 0, 0, 0, 24, 8],
            _ => [0; 6],
        };
        let bits = |c: usize| if r.defined { t[c] as f64 } else { 0.0 };
        Ok(Param::Num(match p {
            RENDERBUFFER_WIDTH => r.w as f64,
            RENDERBUFFER_HEIGHT => r.h as f64,
            RENDERBUFFER_INTERNAL_FORMAT => f as f64,
            RENDERBUFFER_RED_SIZE => bits(0),
            RENDERBUFFER_GREEN_SIZE => bits(1),
            RENDERBUFFER_BLUE_SIZE => bits(2),
            RENDERBUFFER_ALPHA_SIZE => bits(3),
            RENDERBUFFER_DEPTH_SIZE => bits(4),
            RENDERBUFFER_STENCIL_SIZE => bits(5),
            _ => return Err(GlError::InvalidEnum),
        }))
    }

    /// `getVertexAttrib`.
    pub fn vertex_attrib(&self, i: u32, p: u32) -> Result<Param, GlError> {
        if i >= caps::MAX_VERTEX_ATTRIBS {
            return Err(GlError::InvalidValue);
        }
        let vao = self.current_vao();
        let v = vao.borrow();
        let a = &v.attribs[i as usize];
        Ok(match p {
            // En WebGL 2 los valores de `vertexAttribI4*` se devuelven con su tipo (bits tal cual).
            CURRENT_VERTEX_ATTRIB => {
                let g = self.generic[i as usize];
                match self.v2.generic_kind[i as usize] {
                    crate::glsl::ir::Scalar::Int if self.exts.webgl2 => Param::I32(g.iter().map(|f| f.to_bits() as i32).collect()),
                    crate::glsl::ir::Scalar::Uint if self.exts.webgl2 => Param::U32(g.iter().map(|f| f.to_bits()).collect()),
                    _ => Param::F32(g.to_vec()),
                }
            }
            VERTEX_ATTRIB_ARRAY_ENABLED => Param::Bool(a.enabled),
            VERTEX_ATTRIB_ARRAY_SIZE => Param::Num(a.size as f64),
            VERTEX_ATTRIB_ARRAY_STRIDE => Param::Num(a.stride as f64),
            VERTEX_ATTRIB_ARRAY_TYPE => Param::Num(a.ty as f64),
            VERTEX_ATTRIB_ARRAY_NORMALIZED => Param::Bool(a.normalized),
            VERTEX_ATTRIB_ARRAY_DIVISOR_ANGLE if self.exts.instanced_arrays => Param::Num(a.divisor as f64),
            VERTEX_ATTRIB_ARRAY_BUFFER_BINDING => Param::Obj(ObjKind::Buffer, a.buffer.as_ref().map(|b| b.borrow().track.serial)),
            _ => return Err(GlError::InvalidEnum),
        })
    }

    /// `getProgramParameter` del programa `id` (si no existe, nada).
    pub fn program_parameter(&self, id: u32, pname: u32) -> Result<Param, GlError> {
        let Some(p) = self.programs.get(&id) else { return Ok(Param::Null) };
        let p = p.borrow();
        let v2 = self.exts.webgl2;
        let linked = |f: &dyn Fn(&crate::glsl::link::Program) -> usize| p.linked.as_ref().map_or(0, |l| f(&l.borrow().prog)) as f64;
        Ok(match pname {
            DELETE_STATUS => Param::Bool(p.deleted),
            LINK_STATUS | VALIDATE_STATUS => Param::Bool(p.link_status),
            ATTACHED_SHADERS => Param::Num((p.vs.is_some() as u32 + p.fs.is_some() as u32) as f64),
            ACTIVE_ATTRIBUTES => Param::Num(linked(&|g| g.attribs.len())),
            ACTIVE_UNIFORMS => Param::Num(linked(&|g| g.active_uniform_vars().len())),
            ACTIVE_UNIFORM_BLOCKS if v2 => Param::Num(linked(&|g| g.blocks.len())),
            // Lo del ultimo enlace correcto.
            TRANSFORM_FEEDBACK_BUFFER_MODE if v2 => {
                Param::Num(if linked(&|g| g.tf_separate as usize) > 0.0 { SEPARATE_ATTRIBS } else { INTERLEAVED_ATTRIBS } as f64)
            }
            TRANSFORM_FEEDBACK_VARYINGS if v2 => Param::Num(linked(&|g| g.tf.len())),
            _ => return Err(GlError::InvalidEnum),
        })
    }

    /// `getShaderParameter` del sombreador `id` (si no existe, nada).
    pub fn shader_parameter(&self, id: u32, pname: u32) -> Result<Param, GlError> {
        let Some(s) = self.shaders.get(&id) else { return Ok(Param::Null) };
        let s = s.borrow();
        Ok(match pname {
            SHADER_TYPE => Param::Num(s.ty as f64),
            DELETE_STATUS => Param::Bool(s.deleted),
            COMPILE_STATUS => Param::Bool(s.compile_status),
            _ => return Err(GlError::InvalidEnum),
        })
    }

    /// `getFramebufferAttachmentParameter` de WebGL 1 (el de WebGL 2 es `attachment_parameter`).
    pub fn attachment_parameter_v1(&self, target: u32, att: u32, p: u32) -> Result<Param, GlError> {
        if target != FRAMEBUFFER {
            return Err(GlError::InvalidEnum);
        }
        let fb = self.framebuffer.clone().ok_or(GlError::InvalidOperation)?;
        let slot = match att {
            DEPTH_ATTACHMENT => gl::ATT_DEPTH,
            STENCIL_ATTACHMENT => gl::ATT_STENCIL,
            DEPTH_STENCIL_ATTACHMENT => gl::ATT_DEPTH_STENCIL,
            x if x >= COLOR_ATTACHMENT0 && x < COLOR_ATTACHMENT0 + if self.exts.draw_buffers { 8 } else { 1 } => (x - COLOR_ATTACHMENT0) as usize,
            _ => return Err(GlError::InvalidEnum),
        };
        let a = fb.borrow().att[slot].clone();
        Ok(match (p, &a) {
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, None) => Param::Num(NONE as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, Some(gl::Attachment::Texture { .. })) => Param::Num(TEXTURE as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_TYPE, Some(gl::Attachment::Renderbuffer(_))) => Param::Num(RENDERBUFFER as f64),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Some(a @ gl::Attachment::Texture { .. })) => Param::Obj(ObjKind::Texture, Some(a.serial())),
            (FRAMEBUFFER_ATTACHMENT_OBJECT_NAME, Some(a)) => Param::Obj(ObjKind::Renderbuffer, Some(a.serial())),
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_LEVEL, Some(gl::Attachment::Texture { level, .. })) => Param::Num(*level as f64),
            (FRAMEBUFFER_ATTACHMENT_TEXTURE_CUBE_MAP_FACE, Some(gl::Attachment::Texture { target, .. })) => {
                Param::Num(if *target == TEXTURE_2D { 0.0 } else { *target as f64 })
            }
            _ => return Err(if a.is_none() { GlError::InvalidOperation } else { GlError::InvalidEnum }),
        })
    }
}

impl State {
    /// `getSamplerParameter` del muestreador `id` (si no existe, nada).
    pub fn sampler_parameter(&self, id: u32, pname: u32) -> Result<Param, GlError> {
        let Some(s) = self.v2.samplers.get(&id) else { return Ok(Param::Null) };
        let s = s.borrow();
        Ok(Param::Num(match pname {
            TEXTURE_MIN_FILTER => s.min_filter as f64,
            TEXTURE_MAG_FILTER => s.mag_filter as f64,
            TEXTURE_WRAP_S => s.wrap_s as f64,
            TEXTURE_WRAP_T => s.wrap_t as f64,
            TEXTURE_WRAP_R => s.wrap_r as f64,
            TEXTURE_MIN_LOD => s.min_lod as f64,
            TEXTURE_MAX_LOD => s.max_lod as f64,
            TEXTURE_COMPARE_MODE => s.compare_mode as f64,
            TEXTURE_COMPARE_FUNC => s.compare_func as f64,
            _ => return Err(GlError::InvalidEnum),
        }))
    }

    /// `getInternalformatParameter`: muestras que admite un formato de renderbuffer.
    pub fn internalformat_parameter(&self, target: u32, internal: u32, pname: u32) -> Result<Param, GlError> {
        if target != RENDERBUFFER || pname != SAMPLES {
            return Err(GlError::InvalidEnum);
        }
        match self.renderbuffer_format(internal) {
            Ok(st) if st.is_integer() => Ok(Param::I32(Vec::new())),
            Ok(_) => Ok(Param::I32(vec![4, 2])),
            Err(_) => Err(GlError::InvalidEnum),
        }
    }

    /// `getActiveUniformBlockParameter` del bloque `i` del programa `id`.
    pub fn uniform_block_parameter(&self, id: u32, i: u32, pname: u32) -> Result<Param, GlError> {
        let l = self.programs.get(&id).and_then(|p| p.borrow().linked.clone()).ok_or(GlError::InvalidOperation)?;
        let lp = l.borrow();
        let b = lp.prog.blocks.get(i as usize).ok_or(GlError::InvalidValue)?;
        let all = lp.prog.active_uniform_vars();
        let idx: Vec<u32> = b.members.iter().filter_map(|m| all.iter().position(|v| v.name == m.var.name).map(|x| x as u32)).collect();
        Ok(match pname {
            UNIFORM_BLOCK_BINDING => Param::Num(*lp.block_bindings.get(i as usize).unwrap_or(&0) as f64),
            UNIFORM_BLOCK_DATA_SIZE => Param::Num(b.data_size as f64),
            UNIFORM_BLOCK_ACTIVE_UNIFORMS => Param::Num(idx.len() as f64),
            UNIFORM_BLOCK_ACTIVE_UNIFORM_INDICES => Param::U32(idx),
            UNIFORM_BLOCK_REFERENCED_BY_VERTEX_SHADER => Param::Bool(b.vs.is_some()),
            UNIFORM_BLOCK_REFERENCED_BY_FRAGMENT_SHADER => Param::Bool(b.fs.is_some()),
            _ => return Err(GlError::InvalidEnum),
        })
    }
}
