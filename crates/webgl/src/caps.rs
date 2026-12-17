//! Limites del contexto. Son los mismos en todos los equipos (los de un Direct3D 11 de nivel
//! 11_0, como Chrome en Windows), para que no sirvan de huella digital: nada depende de la GPU.

pub const MAX_VERTEX_ATTRIBS: u32 = 16;
pub const MAX_VERTEX_UNIFORM_VECTORS: u32 = 4096;
pub const MAX_FRAGMENT_UNIFORM_VECTORS: u32 = 1024;
pub const MAX_VARYING_VECTORS: u32 = 30;
pub const MAX_VERTEX_TEXTURE_IMAGE_UNITS: u32 = 16;
pub const MAX_TEXTURE_IMAGE_UNITS: u32 = 16;
pub const MAX_COMBINED_TEXTURE_IMAGE_UNITS: u32 = 32;
pub const MAX_TEXTURE_SIZE: u32 = 16384;
pub const MAX_CUBE_MAP_TEXTURE_SIZE: u32 = 16384;
pub const MAX_RENDERBUFFER_SIZE: u32 = 16384;
pub const MAX_VIEWPORT_DIMS: [u32; 2] = [32767, 32767];
pub const ALIASED_POINT_SIZE_RANGE: [f32; 2] = [1.0, 1024.0];
pub const ALIASED_LINE_WIDTH_RANGE: [f32; 2] = [1.0, 1.0];
/// `WEBGL_draw_buffers`.
pub const MAX_DRAW_BUFFERS: u32 = 8;
pub const MAX_COLOR_ATTACHMENTS: u32 = 8;
/// `EXT_texture_filter_anisotropic`.
pub const MAX_TEXTURE_MAX_ANISOTROPY: f32 = 16.0;
pub const SUBPIXEL_BITS: u32 = 8;
// WebGL 2.
pub const MAX_3D_TEXTURE_SIZE: u32 = 2048;
pub const MAX_ARRAY_TEXTURE_LAYERS: u32 = 2048;
pub const MAX_VERTEX_OUTPUT_COMPONENTS: u32 = 120;
pub const MAX_FRAGMENT_INPUT_COMPONENTS: u32 = 120;
pub const MIN_PROGRAM_TEXEL_OFFSET: i32 = -8;
pub const MAX_PROGRAM_TEXEL_OFFSET: i32 = 7;
pub const MAX_SAMPLES: u32 = 4;
pub const MAX_UNIFORM_BUFFER_BINDINGS: u32 = 24;
pub const MAX_UNIFORM_BLOCK_SIZE: u32 = 65536;
