//! GLSL ES 1.00 y 3.00: preprocesador, analisis con comprobacion de tipos, validacion de las
//! reglas de WebGL (Apendice A de GLSL ES 1.00, identificadores reservados, limites de tamano)
//! y traduccion a HLSL de modelo 4/5 para Direct3D 11.
//!
//! El mismo codigo corre en el renderer (para dar errores a la pagina sin ida y vuelta) y en el
//! proceso de GPU, que no se fia de lo que diga el renderer y vuelve a compilar la fuente.

mod builtins;
pub mod hlsl;
pub mod ir;
pub mod link;
mod parse;
mod pp;

pub use ir::{Shader, Stage, Version};
pub use link::{ActiveVar, LinkError, Program};

/// Limites de seguridad: todo lo que dicta la entrada esta acotado.
pub mod limits {
    /// Bytes de fuente.
    pub const MAX_SOURCE: usize = 1 << 21;
    /// Longitud de un token (WebGL 1: 256; WebGL 2: 1024 para identificadores).
    pub const MAX_TOKEN_LEN: usize = 1024;
    pub const MAX_IDENT_ES1: usize = 256;
    pub const MAX_IDENT_ES3: usize = 1024;
    pub const MAX_TOKENS: usize = 1 << 20;
    pub const MAX_MACROS: usize = 1 << 14;
    pub const MAX_MACRO_PARAMS: usize = 256;
    pub const MAX_MACRO_DEPTH: usize = 64;
    pub const MAX_PP_WORK: usize = 1 << 22;
    pub const MAX_COND_DEPTH: usize = 64;
    /// Anidamiento de expresiones y sentencias.
    pub const MAX_NESTING: usize = 256;
    /// Anidamiento de estructuras (WebGL: 4).
    pub const MAX_STRUCT_NESTING: usize = 4;
    /// Profundidad de llamadas entre funciones de usuario.
    pub const MAX_CALL_DEPTH: usize = 64;
    pub const MAX_VARS: usize = 1 << 16;
    pub const MAX_FUNCS: usize = 1 << 12;
    pub const MAX_STRUCT_FIELDS: usize = 1 << 10;
    /// Elementos de una matriz de elementos.
    pub const MAX_ARRAY: u32 = 1 << 16;
    /// Componentes escalares de una variable local o global (registros temporales).
    pub const MAX_VAR_SCALARS: u64 = 1 << 16;
}

/// Extensiones de GLSL que se conocen. La pagina las activa con `getExtension`.
pub const EXTENSIONS: &[&str] = &["GL_OES_standard_derivatives", "GL_EXT_shader_texture_lod", "GL_EXT_frag_depth", "GL_EXT_draw_buffers"];

fn extension_in_version(e: &str, v: Version) -> bool {
    // En GLSL ES 3.00 estas funciones ya son del nucleo.
    v == Version::Es100 || !EXTENSIONS.contains(&e)
}

/// Error de compilacion con su linea, en el formato de los registros de GL.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error {
    pub line: u32,
    pub message: String,
}

impl Error {
    pub fn at(line: u32, token: &str, msg: &str) -> Error {
        let message = if token.is_empty() { msg.to_string() } else { format!("'{token}' : {msg}") };
        Error { line, message }
    }
    pub fn msg(msg: &str) -> Error {
        Error { line: 0, message: msg.to_string() }
    }
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "ERROR: 0:{}: {}", self.line, self.message)
    }
}

/// Opciones de compilacion que fija el contexto.
#[derive(Clone, Debug, Default)]
pub struct Options {
    /// Contexto WebGL 2 (admite `#version 300 es`).
    pub webgl2: bool,
    /// Extensiones de GLSL activadas por la pagina.
    pub extensions: Vec<&'static str>,
    /// `gl_MaxDrawBuffers` (1 sin `WEBGL_draw_buffers`).
    pub max_draw_buffers: u32,
}

/// Compila (analiza y valida) un sombreador. El error es el registro de informacion.
pub fn compile(src: &str, stage: Stage, opts: &Options) -> Result<Shader, Error> {
    let exts: Vec<&str> = opts.extensions.to_vec();
    let out = pp::run(src, stage == Stage::Fragment, opts.webgl2, &exts)?;
    parse::parse(out, stage, opts)
}
