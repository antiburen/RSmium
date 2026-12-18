//! Estado de GL de WebGL con toda su validacion, el mismo en los dos extremos: el renderer
//! aplica cada llamada para saber si da error (y solo envia las que no), y el proceso de GPU
//! aplica cada orden recibida y, si alguna falla, trata al renderer como hostil.

pub mod cmd;
pub mod consts;
pub mod formats;
pub mod remote;
pub(crate) mod state;

// Lo de WebGL 2 vive en su propio modulo; se ve tambien desde aqui con las mismas rutas.
pub use crate::gl2::{cmd2, consts2, formats2};

pub use crate::gl2::state2::*;
pub use cmd::{Attrs, Cmd, Malformed, Reader, UKind, decode_all};
pub use cmd2::Cmd2;
pub use state::*;

/// Error de GL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlError {
    InvalidEnum,
    InvalidValue,
    InvalidOperation,
    InvalidFramebufferOperation,
    OutOfMemory,
}

impl GlError {
    pub fn code(self) -> u32 {
        match self {
            GlError::InvalidEnum => consts::INVALID_ENUM,
            GlError::InvalidValue => consts::INVALID_VALUE,
            GlError::InvalidOperation => consts::INVALID_OPERATION,
            GlError::InvalidFramebufferOperation => consts::INVALID_FRAMEBUFFER_OPERATION,
            GlError::OutOfMemory => consts::OUT_OF_MEMORY,
        }
    }
}

/// Extensiones de WebGL 1 que se ofrecen, en el orden de `getSupportedExtensions`.
pub const EXTENSIONS: &[&str] = &[
    "ANGLE_instanced_arrays",
    "EXT_blend_minmax",
    "EXT_color_buffer_half_float",
    "EXT_frag_depth",
    "EXT_shader_texture_lod",
    "EXT_texture_filter_anisotropic",
    "OES_element_index_uint",
    "OES_standard_derivatives",
    "OES_texture_float",
    "OES_texture_float_linear",
    "OES_texture_half_float",
    "OES_texture_half_float_linear",
    "OES_vertex_array_object",
    "WEBGL_color_buffer_float",
    "WEBGL_depth_texture",
    "WEBGL_draw_buffers",
    "WEBGL_lose_context",
];

/// Extensiones de WebGL 2 que se ofrecen, en el orden de `getSupportedExtensions`.
pub const EXTENSIONS2: &[&str] = &[
    "EXT_color_buffer_float",
    "EXT_color_buffer_half_float",
    "EXT_float_blend",
    "EXT_texture_filter_anisotropic",
    "OES_texture_float_linear",
    "WEBGL_lose_context",
];

/// Extensiones activadas.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Exts {
    pub instanced_arrays: bool,
    pub blend_minmax: bool,
    pub color_buffer_half_float: bool,
    pub frag_depth: bool,
    pub shader_texture_lod: bool,
    pub anisotropic: bool,
    pub element_index_uint: bool,
    pub standard_derivatives: bool,
    pub texture_float: bool,
    pub texture_float_linear: bool,
    pub texture_half_float: bool,
    pub texture_half_float_linear: bool,
    pub vertex_array_object: bool,
    pub color_buffer_float: bool,
    pub depth_texture: bool,
    pub draw_buffers: bool,
    pub lose_context: bool,
    /// Contexto de WebGL 2 (lo del nucleo esta siempre activo).
    pub webgl2: bool,
    /// `EXT_color_buffer_float` (WebGL 2).
    pub color_buffer_float2: bool,
    /// `EXT_float_blend`.
    pub float_blend: bool,
}

impl Exts {
    /// Lo que WebGL 2 tiene en el nucleo y en WebGL 1 son extensiones.
    pub fn webgl2_core() -> Exts {
        Exts {
            webgl2: true,
            instanced_arrays: true,
            blend_minmax: true,
            frag_depth: true,
            shader_texture_lod: true,
            element_index_uint: true,
            standard_derivatives: true,
            texture_float: true,
            texture_half_float: true,
            texture_half_float_linear: true,
            vertex_array_object: true,
            depth_texture: true,
            draw_buffers: true,
            ..Exts::default()
        }
    }

    /// Extensiones que se ofrecen en este contexto.
    pub fn offered(&self) -> &'static [&'static str] {
        if self.webgl2 { EXTENSIONS2 } else { EXTENSIONS }
    }

    /// Activa una extension por su nombre (sin distinguir mayusculas). Falso si no existe.
    pub fn enable(&mut self, name: &str) -> bool {
        let Some(n) = self.offered().iter().find(|e| e.eq_ignore_ascii_case(name)) else { return false };
        match *n {
            "EXT_color_buffer_float" => self.color_buffer_float2 = true,
            "EXT_float_blend" => self.float_blend = true,
            "ANGLE_instanced_arrays" => self.instanced_arrays = true,
            "EXT_blend_minmax" => self.blend_minmax = true,
            "EXT_color_buffer_half_float" => self.color_buffer_half_float = true,
            "EXT_frag_depth" => self.frag_depth = true,
            "EXT_shader_texture_lod" => self.shader_texture_lod = true,
            "EXT_texture_filter_anisotropic" => self.anisotropic = true,
            "OES_element_index_uint" => self.element_index_uint = true,
            "OES_standard_derivatives" => self.standard_derivatives = true,
            "OES_texture_float" => self.texture_float = true,
            "OES_texture_float_linear" => self.texture_float_linear = true,
            "OES_texture_half_float" => self.texture_half_float = true,
            "OES_texture_half_float_linear" => self.texture_half_float_linear = true,
            "OES_vertex_array_object" => self.vertex_array_object = true,
            "WEBGL_color_buffer_float" => self.color_buffer_float = true,
            "WEBGL_depth_texture" => self.depth_texture = true,
            "WEBGL_draw_buffers" => self.draw_buffers = true,
            "WEBGL_lose_context" => self.lose_context = true,
            _ => return false,
        }
        true
    }

    /// Opciones del compilador de GLSL que dependen de las extensiones.
    pub fn glsl_options(&self) -> crate::glsl::Options {
        let mut e = Vec::new();
        if self.webgl2 {
            // Las extensiones de sombreadores de WebGL 1 son del nucleo de GLSL ES 3.00.
            return crate::glsl::Options { webgl2: true, extensions: e, max_draw_buffers: crate::caps::MAX_DRAW_BUFFERS };
        }
        if self.standard_derivatives {
            e.push("GL_OES_standard_derivatives");
        }
        if self.shader_texture_lod {
            e.push("GL_EXT_shader_texture_lod");
        }
        if self.frag_depth {
            e.push("GL_EXT_frag_depth");
        }
        if self.draw_buffers {
            e.push("GL_EXT_draw_buffers");
        }
        crate::glsl::Options { webgl2: self.webgl2, extensions: e, max_draw_buffers: if self.draw_buffers { crate::caps::MAX_DRAW_BUFFERS } else { 1 } }
    }
}
