//! Lo que necesita WebGL de Direct3D 11 (buffers, texturas de varios formatos, 2D, cubo, 3D y
//! matrices de texturas, vistas, estados, sombreadores de modelo 5 y dibujo), sobre el mismo
//! dispositivo que la composicion ([`super::Device`]). El ejecutor de WebGL ya ha validado todo
//! lo que pide: aqui se vuelven a comprobar tamanos y rangos antes de cada llamada, para que un
//! error del ejecutor no llegue nunca al controlador como acceso fuera de limites. Los metodos
//! COM se llaman por su posicion en la tabla virtual, como en `media::com`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::d3d::D3dCompiler;
use crate::media::com::{ComPtr, com_call, hr_check};
use crate::w32::HRESULT;
use std::cell::Cell;
use std::ffi::c_void;
use std::io;
use std::marker::PhantomData;

pub use super::Driver;

/// Tamano maximo de una fuente HLSL.
pub const MAX_HLSL: usize = 4 << 20;

const D3DCOMPILE_ENABLE_STRICTNESS: u32 = 1 << 11;
const D3DCOMPILE_OPTIMIZATION_LEVEL1: u32 = 0;
const D3DCOMPILE_IEEE_STRICTNESS: u32 = 1 << 13;

/// Etapa del sombreador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Pixel,
}

/// Compila HLSL de modelo 5 con el compilador del sistema. El error lleva el registro del
/// compilador. Sin macros ni `#include`: el compilador no abre archivos.
pub fn compile(source: &str, entry: &str, stage: Stage) -> Result<Vec<u8>, String> {
    if source.len() > MAX_HLSL {
        return Err("HLSL demasiado grande".into());
    }
    if entry.is_empty() || entry.len() > 64 || !entry.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("punto de entrada invalido".into());
    }
    let api = D3dCompiler::get().map_err(|e| e.to_string())?;
    let entry_z = format!("{entry}\0");
    let target: &[u8] = match stage {
        Stage::Vertex => b"vs_5_0\0",
        Stage::Pixel => b"ps_5_0\0",
    };
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: fuente de `len` bytes; nombre, entrada y perfil terminados en NUL; sin macros ni
    // includes; las salidas reciben blobs con una referencia propia.
    let hr = unsafe {
        (api.D3DCompile)(
            source.as_ptr().cast(),
            source.len(),
            c"webgl".as_ptr().cast(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry_z.as_ptr(),
            target.as_ptr(),
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL1 | D3DCOMPILE_IEEE_STRICTNESS,
            0,
            &mut code,
            &mut errors,
        )
    };
    // SAFETY: referencias cedidas por D3DCompile (o nulas).
    let (code, errors) = unsafe { (ComPtr::from_raw(code), ComPtr::from_raw(errors)) };
    let msg = errors.map(|e| clean_log(&String::from_utf8_lossy(blob(&e)))).unwrap_or_default();
    match code {
        Some(c) if hr >= 0 => Ok(blob(&c).to_vec()),
        _ => Err(format!("0x{:08X} {msg}", hr as u32)),
    }
}

/// Registro del compilador sin la ruta del directorio actual (que antepone al nombre).
fn clean_log(s: &str) -> String {
    s.trim_end_matches('\0')
        .lines()
        .map(|l| match l.find("webgl(") {
            Some(i) => &l[i..],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn blob(b: &ComPtr) -> &[u8] {
    // SAFETY: ID3DBlob::GetBufferPointer y GetBufferSize son las posiciones 3 y 4; el blob vive
    // mientras `b` y no cambia de tamano.
    unsafe {
        let p = com_call!(b.as_ptr(), 3, fn() -> *const u8,);
        let n = com_call!(b.as_ptr(), 4, fn() -> usize,);
        if p.is_null() { &[] } else { std::slice::from_raw_parts(p, n) }
    }
}

/// Lado maximo de una textura (Direct3D 11, nivel 11_0).
pub const MAX_SIDE: u32 = 16384;
/// Profundidad maxima de una textura 3D y capas de una matriz de texturas.
pub const MAX_DEPTH: u32 = 2048;
pub const MAX_LAYERS: u32 = 2048;
/// Bytes maximos de un buffer.
pub const MAX_BUFFER: u32 = 1 << 30;
/// Ranuras de textura por etapa y de vertices.
pub const MAX_SLOTS: usize = 16;
/// Ranuras de buffers de constantes por etapa (las de Direct3D 11).
pub const MAX_CBUFFERS: usize = 14;

const FL_11_0: u32 = 0xb000;
const D3D11_USAGE_DEFAULT: u32 = 0;
const D3D11_USAGE_STAGING: u32 = 3;
const D3D11_BIND_VERTEX_BUFFER: u32 = 0x1;
const D3D11_BIND_INDEX_BUFFER: u32 = 0x2;
const D3D11_BIND_CONSTANT_BUFFER: u32 = 0x4;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_BIND_RENDER_TARGET: u32 = 0x20;
const D3D11_BIND_STREAM_OUTPUT: u32 = 0x10;
/// `RasterizedStream` sin rasterizar nada (`D3D11_SO_NO_RASTERIZED_STREAM`).
const SO_NO_RASTERIZED_STREAM: u32 = 0xffff_ffff;
const D3D11_BIND_DEPTH_STENCIL: u32 = 0x40;
const D3D11_CPU_ACCESS_READ: u32 = 0x20000;
const D3D11_RESOURCE_MISC_GENERATE_MIPS: u32 = 0x1;
const D3D11_RESOURCE_MISC_TEXTURECUBE: u32 = 0x4;
const D3D11_MAP_READ: u32 = 1;
const D3D11_CLEAR_DEPTH: u32 = 1;
const D3D11_CLEAR_STENCIL: u32 = 2;
const DXGI_FORMAT_R16_UINT: u32 = 57;
const DXGI_FORMAT_R32_UINT: u32 = 42;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct TEXTURE2D_DESC {
    Width: u32,
    Height: u32,
    MipLevels: u32,
    ArraySize: u32,
    Format: u32,
    SampleCount: u32,
    SampleQuality: u32,
    Usage: u32,
    BindFlags: u32,
    CPUAccessFlags: u32,
    MiscFlags: u32,
}

#[repr(C)]
struct TEXTURE3D_DESC {
    Width: u32,
    Height: u32,
    Depth: u32,
    MipLevels: u32,
    Format: u32,
    Usage: u32,
    BindFlags: u32,
    CPUAccessFlags: u32,
    MiscFlags: u32,
}

#[repr(C)]
struct BUFFER_DESC {
    ByteWidth: u32,
    Usage: u32,
    BindFlags: u32,
    CPUAccessFlags: u32,
    MiscFlags: u32,
    StructureByteStride: u32,
}

#[repr(C)]
struct SUBRESOURCE_DATA {
    pSysMem: *const c_void,
    SysMemPitch: u32,
    SysMemSlicePitch: u32,
}

#[repr(C)]
struct MAPPED {
    pData: *mut c_void,
    RowPitch: u32,
    DepthPitch: u32,
}

#[repr(C)]
struct BOX {
    left: u32,
    top: u32,
    front: u32,
    right: u32,
    bottom: u32,
    back: u32,
}

#[repr(C)]
struct VIEWPORT {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    min: f32,
    max: f32,
}

#[repr(C)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

#[repr(C)]
struct VIEW_DESC {
    Format: u32,
    ViewDimension: u32,
    u: [u32; 4],
}

#[repr(C)]
struct DSV_DESC {
    Format: u32,
    ViewDimension: u32,
    Flags: u32,
    u: [u32; 3],
}

#[repr(C)]
struct INPUT_ELEMENT {
    SemanticName: *const u8,
    SemanticIndex: u32,
    Format: u32,
    InputSlot: u32,
    AlignedByteOffset: u32,
    InputSlotClass: u32,
    InstanceDataStepRate: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RT_BLEND {
    BlendEnable: i32,
    SrcBlend: u32,
    DestBlend: u32,
    BlendOp: u32,
    SrcBlendAlpha: u32,
    DestBlendAlpha: u32,
    BlendOpAlpha: u32,
    RenderTargetWriteMask: u8,
}

#[repr(C)]
struct BLEND_DESC {
    AlphaToCoverageEnable: i32,
    IndependentBlendEnable: i32,
    RenderTarget: [RT_BLEND; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct STENCIL_OP {
    Fail: u32,
    DepthFail: u32,
    Pass: u32,
    Func: u32,
}

#[repr(C)]
struct DEPTH_DESC {
    DepthEnable: i32,
    DepthWriteMask: u32,
    DepthFunc: u32,
    StencilEnable: i32,
    StencilReadMask: u8,
    StencilWriteMask: u8,
    FrontFace: STENCIL_OP,
    BackFace: STENCIL_OP,
}

#[repr(C)]
struct RASTER_DESC {
    FillMode: u32,
    CullMode: u32,
    FrontCounterClockwise: i32,
    DepthBias: i32,
    DepthBiasClamp: f32,
    SlopeScaledDepthBias: f32,
    DepthClipEnable: i32,
    ScissorEnable: i32,
    MultisampleEnable: i32,
    AntialiasedLineEnable: i32,
}

#[repr(C)]
struct SAMPLER_DESC {
    Filter: u32,
    AddressU: u32,
    AddressV: u32,
    AddressW: u32,
    MipLODBias: f32,
    MaxAnisotropy: u32,
    ComparisonFunc: u32,
    BorderColor: [f32; 4],
    MinLOD: f32,
    MaxLOD: f32,
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, what)
}

/// Formato de una textura o un renderbuffer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Format {
    Rgba8,
    Srgb8A8,
    Rgba16F,
    Rgba32F,
    R8,
    Rg8,
    R8Snorm,
    Rg8Snorm,
    Rgba8Snorm,
    R16F,
    Rg16F,
    R32F,
    Rg32F,
    R11G11B10F,
    Rgb10A2,
    Rgb10A2U,
    Rgb9E5,
    R8I,
    R8U,
    Rg8I,
    Rg8U,
    Rgba8I,
    Rgba8U,
    R16I,
    R16U,
    Rg16I,
    Rg16U,
    Rgba16I,
    Rgba16U,
    R32I,
    R32U,
    Rg32I,
    Rg32U,
    Rgba32I,
    Rgba32U,
    /// Profundidad de 16 bits.
    D16,
    /// Profundidad de 24 bits y plantilla de 8.
    D24S8,
    D32F,
    D32FS8,
}

impl Format {
    /// (recurso, vista de lectura, vista de destino, bytes por texel) en DXGI.
    fn info(self) -> (u32, u32, u32, u32) {
        use Format::*;
        match self {
            Rgba8 => (28, 28, 28, 4),
            Srgb8A8 => (27, 29, 29, 4),
            Rgba16F => (10, 10, 10, 8),
            Rgba32F => (2, 2, 2, 16),
            R8 => (61, 61, 61, 1),
            Rg8 => (49, 49, 49, 2),
            R8Snorm => (63, 63, 63, 1),
            Rg8Snorm => (51, 51, 51, 2),
            Rgba8Snorm => (31, 31, 31, 4),
            R16F => (54, 54, 54, 2),
            Rg16F => (34, 34, 34, 4),
            R32F => (41, 41, 41, 4),
            Rg32F => (16, 16, 16, 8),
            R11G11B10F => (26, 26, 26, 4),
            Rgb10A2 => (24, 24, 24, 4),
            Rgb10A2U => (25, 25, 25, 4),
            Rgb9E5 => (67, 67, 67, 4),
            R8I => (64, 64, 64, 1),
            R8U => (62, 62, 62, 1),
            Rg8I => (52, 52, 52, 2),
            Rg8U => (50, 50, 50, 2),
            Rgba8I => (32, 32, 32, 4),
            Rgba8U => (30, 30, 30, 4),
            R16I => (59, 59, 59, 2),
            R16U => (57, 57, 57, 2),
            Rg16I => (38, 38, 38, 4),
            Rg16U => (36, 36, 36, 4),
            Rgba16I => (14, 14, 14, 8),
            Rgba16U => (12, 12, 12, 8),
            R32I => (43, 43, 43, 4),
            R32U => (42, 42, 42, 4),
            Rg32I => (18, 18, 18, 8),
            Rg32U => (17, 17, 17, 8),
            Rgba32I => (4, 4, 4, 16),
            Rgba32U => (3, 3, 3, 16),
            D16 => (53, 56, 55, 2),
            D24S8 => (44, 46, 45, 4),
            D32F => (39, 41, 40, 4),
            D32FS8 => (19, 21, 20, 8),
        }
    }
    pub fn bytes(self) -> u32 {
        self.info().3
    }
    pub fn is_depth(self) -> bool {
        matches!(self, Format::D16 | Format::D24S8 | Format::D32F | Format::D32FS8)
    }
    /// Formato de enteros (no se filtra; se lee con `Load`).
    pub fn is_integer(self) -> bool {
        use Format::*;
        matches!(
            self,
            Rgb10A2U
                | R8I
                | R8U
                | Rg8I
                | Rg8U
                | Rgba8I
                | Rgba8U
                | R16I
                | R16U
                | Rg16I
                | Rg16U
                | Rgba16I
                | Rgba16U
                | R32I
                | R32U
                | Rg32I
                | Rg32U
                | Rgba32I
                | Rgba32U
        )
    }
    /// Se puede dibujar en el (los demas solo se muestrean).
    pub fn renderable(self) -> bool {
        !matches!(self, Format::Rgb9E5 | Format::R8Snorm | Format::Rg8Snorm | Format::Rgba8Snorm)
    }
    fn dxgi(self) -> (u32, u32, u32) {
        let (a, b, c, _) = self.info();
        (a, b, c)
    }
}

/// Formato de un atributo de vertices que Direct3D lee tal cual.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum VertexFormat {
    /// 1 a 4 reales de 32 bits.
    F32(u8),
    /// 1, 2 o 4 reales de 16 bits.
    F16(u8),
    /// Bytes normalizados sin signo (1, 2 o 4).
    U8N(u8),
    I8N(u8),
    U16N(u8),
    I16N(u8),
    /// Enteros de 32 bits (atributos enteros de WebGL 2).
    I32(u8),
    U32(u8),
    I8(u8),
    U8(u8),
    I16(u8),
    U16(u8),
}

impl VertexFormat {
    fn dxgi(self) -> Option<u32> {
        use VertexFormat::*;
        Some(match self {
            F32(1) => 41,
            F32(2) => 16,
            F32(3) => 6,
            F32(4) => 2,
            F16(1) => 54,
            F16(2) => 34,
            F16(4) => 10,
            U8N(1) => 61,
            U8N(2) => 49,
            U8N(4) => 28,
            I8N(1) => 63,
            I8N(2) => 51,
            I8N(4) => 31,
            U16N(1) => 56,
            U16N(2) => 35,
            U16N(4) => 11,
            I16N(1) => 58,
            I16N(2) => 37,
            I16N(4) => 13,
            I32(1) => 43,
            I32(2) => 18,
            I32(3) => 8,
            I32(4) => 4,
            U32(1) => 42,
            U32(2) => 17,
            U32(3) => 7,
            U32(4) => 3,
            I8(1) => 64,
            I8(2) => 52,
            I8(4) => 32,
            U8(1) => 62,
            U8(2) => 50,
            U8(4) => 30,
            I16(1) => 59,
            I16(2) => 38,
            I16(4) => 14,
            U16(1) => 57,
            U16(2) => 36,
            U16(4) => 12,
            _ => return None,
        })
    }
    /// Direct3D lo admite como formato de vertices.
    pub fn supported(self) -> bool {
        self.dxgi().is_some()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BufferKind {
    Vertex,
    Index,
    Constant,
    /// Destino de la salida de flujo (retroalimentacion de transformaciones).
    StreamOut,
}

pub struct Buffer {
    b: ComPtr,
    size: u32,
    kind: BufferKind,
}

impl Buffer {
    pub fn size(&self) -> u32 {
        self.size
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextureDesc {
    pub width: u32,
    pub height: u32,
    pub levels: u32,
    /// Capas: 1, 6 para un cubo o las de una matriz de texturas.
    pub layers: u32,
    pub cube: bool,
    /// Matriz de texturas 2D (`TEXTURE_2D_ARRAY`).
    pub array: bool,
    /// Profundidad de una textura 3D (1 en las demas; 3D siempre que `three_d`).
    pub depth: u32,
    pub three_d: bool,
    pub format: Format,
    /// Se puede dibujar en ella (destino de color o de profundidad).
    pub render: bool,
    /// Se puede muestrear.
    pub sampled: bool,
    pub samples: u32,
}

impl TextureDesc {
    /// Textura 2D de un nivel (casos comunes).
    pub fn plain(width: u32, height: u32, format: Format) -> TextureDesc {
        TextureDesc {
            width,
            height,
            levels: 1,
            layers: 1,
            cube: false,
            array: false,
            depth: 1,
            three_d: false,
            format,
            render: true,
            sampled: true,
            samples: 1,
        }
    }
    /// Lado de un nivel.
    pub fn level_size(&self, level: u32) -> (u32, u32, u32) {
        let d = if self.three_d { (self.depth >> level).max(1) } else { 1 };
        ((self.width >> level).max(1), (self.height >> level).max(1), d)
    }
}

pub struct Texture {
    t: ComPtr,
    desc: TextureDesc,
    mips: bool,
}

impl Texture {
    pub fn desc(&self) -> &TextureDesc {
        &self.desc
    }
    pub(crate) fn raw(&self) -> &ComPtr {
        &self.t
    }
    fn sub(&self, level: u32, layer: u32) -> u32 {
        if self.desc.three_d { level } else { level + layer * self.desc.levels }
    }
}

/// Vista para muestrear.
pub struct Srv(ComPtr);
/// Vista de destino de color.
pub struct Rtv(pub(crate) ComPtr);
/// Vista de profundidad y plantilla.
pub struct Dsv(ComPtr);

pub struct VertexShader {
    s: ComPtr,
    code: Vec<u8>,
}
pub struct PixelShader(ComPtr);
/// Sombreador de geometria nulo que saca a buffers lo que sale del de vertices.
pub struct StreamOutShader(ComPtr);

/// Trozo capturado: `TEXCOORD<index>`, primera componente, cuantas y buffer de destino.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoEntry {
    pub index: u32,
    pub start: u8,
    pub count: u8,
    pub slot: u8,
}

#[repr(C)]
struct SO_DECLARATION_ENTRY {
    Stream: u32,
    SemanticName: *const u8,
    SemanticIndex: u32,
    StartComponent: u8,
    ComponentCount: u8,
    OutputSlot: u8,
}
pub struct InputLayout(ComPtr);
pub struct BlendState(ComPtr);
pub struct DepthState(ComPtr);
pub struct RasterState(ComPtr);
pub struct Sampler(ComPtr);

/// Un elemento de la disposicion de entrada (semantica `ATTR<location>`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputElement {
    pub location: u32,
    pub format: VertexFormat,
    pub slot: u32,
    pub offset: u32,
    /// 0: por vertice; n: por instancia, cambia cada n instancias.
    pub divisor: u32,
}

/// Factores de mezcla (valores de Direct3D 11).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum BlendFactor {
    Zero = 1,
    One = 2,
    SrcColor = 3,
    InvSrcColor = 4,
    SrcAlpha = 5,
    InvSrcAlpha = 6,
    DestAlpha = 7,
    InvDestAlpha = 8,
    DestColor = 9,
    InvDestColor = 10,
    SrcAlphaSat = 11,
    Constant = 14,
    InvConstant = 15,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum BlendOp {
    Add = 1,
    Subtract = 2,
    RevSubtract = 3,
    Min = 4,
    Max = 5,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum Compare {
    Never = 1,
    Less = 2,
    Equal = 3,
    LessEqual = 4,
    Greater = 5,
    NotEqual = 6,
    GreaterEqual = 7,
    Always = 8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum StencilOp {
    Keep = 1,
    Zero = 2,
    Replace = 3,
    IncrSat = 4,
    DecrSat = 5,
    Invert = 6,
    Incr = 7,
    Decr = 8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct BlendDesc {
    pub enable: bool,
    pub src: BlendFactor,
    pub dst: BlendFactor,
    pub op: BlendOp,
    pub src_a: BlendFactor,
    pub dst_a: BlendFactor,
    pub op_a: BlendOp,
    /// Bits R, G, B, A (1, 2, 4, 8).
    pub mask: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StencilFace {
    pub fail: StencilOp,
    pub depth_fail: StencilOp,
    pub pass: StencilOp,
    pub func: Compare,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepthDesc {
    pub depth_test: bool,
    pub depth_write: bool,
    pub depth_func: Compare,
    pub stencil: bool,
    pub read_mask: u8,
    pub write_mask: u8,
    pub front: StencilFace,
    pub back: StencilFace,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cull {
    None,
    Front,
    Back,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RasterDesc {
    pub cull: Cull,
    /// El frente en Direct3D es antihorario.
    pub front_ccw: bool,
    pub depth_bias: i32,
    pub slope_bias: f32,
    pub scissor: bool,
    pub multisample: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Address {
    Wrap,
    Mirror,
    Clamp,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SamplerDesc {
    pub min_linear: bool,
    pub mag_linear: bool,
    /// `None`: sin mipmaps (solo el nivel base).
    pub mip_linear: Option<bool>,
    pub address: [Address; 3],
    pub anisotropy: u32,
    pub min_lod: f32,
    pub max_lod: f32,
    pub compare: Option<Compare>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Topology {
    Points,
    Lines,
    LineStrip,
    Triangles,
    TriangleStrip,
}

/// Llamada de dibujo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    Draw { count: u32, first: u32, instances: u32 },
    Indexed { count: u32, first: u32, instances: u32 },
}

/// Indices: buffer, 32 bits o 16, desplazamiento en bytes.
pub struct IndexBinding<'a> {
    pub buffer: &'a Buffer,
    pub wide: bool,
    pub offset: u32,
}

/// Todo lo que fija una llamada de dibujo. Lo que no se da queda desligado.
pub struct Draw<'a> {
    pub rtvs: &'a [Option<&'a Rtv>],
    pub dsv: Option<&'a Dsv>,
    /// x, y, ancho, alto, profundidad minima y maxima.
    pub viewport: [f32; 6],
    /// x, y, ancho, alto.
    pub scissor: [i32; 4],
    pub blend: &'a BlendState,
    pub blend_factor: [f32; 4],
    pub depth: &'a DepthState,
    pub stencil_ref: u32,
    pub raster: &'a RasterState,
    pub vs: &'a VertexShader,
    pub ps: &'a PixelShader,
    pub layout: Option<&'a InputLayout>,
    /// Buffers de constantes del sombreador de vertices y del de pixeles (`b0` en adelante).
    pub cbuffers: &'a [Option<&'a Buffer>],
    pub ps_cbuffers: &'a [Option<&'a Buffer>],
    pub vs_textures: &'a [(Option<&'a Srv>, Option<&'a Sampler>)],
    pub ps_textures: &'a [(Option<&'a Srv>, Option<&'a Sampler>)],
    /// (buffer, paso, desplazamiento).
    pub vertex_buffers: &'a [Option<(&'a Buffer, u32, u32)>],
    /// Salida de flujo: sombreador y buffers (desde el byte 0).
    pub stream_out: Option<(&'a StreamOutShader, &'a [&'a Buffer])>,
    pub index: Option<IndexBinding<'a>>,
    pub topology: Topology,
    pub call: Call,
}

/// Dispositivo para WebGL: el de la composicion (comparte dispositivo y contexto inmediato) o
/// uno propio. Se puede mover de hilo pero no compartir.
#[derive(Clone)]
pub struct Device {
    dev: ComPtr,
    ctx: ComPtr,
    _not_sync: PhantomData<Cell<()>>,
}

fn null() -> *mut c_void {
    std::ptr::null_mut()
}

impl Device {
    /// Dispositivo propio de nivel 11_0 o superior.
    pub fn new(driver: Driver) -> io::Result<Device> {
        Device::share(&super::Device::create(driver, false)?)
    }

    /// Usa el dispositivo de la composicion. Exige nivel 11_0 (sombreadores de modelo 5 y 32
    /// registros entre etapas).
    pub fn share(d: &super::Device) -> io::Result<Device> {
        if d.feature_level() < FL_11_0 {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "WebGL necesita Direct3D 11_0"));
        }
        Ok(Device { dev: d.device.clone(), ctx: d.context.clone(), _not_sync: PhantomData })
    }

    /// El dispositivo se perdio (reinicio del controlador, GPU retirada).
    pub fn lost(&self) -> bool {
        // SAFETY: GetDeviceRemovedReason es la posicion 39 de ID3D11Device.
        unsafe { com_call!(self.dev.as_ptr(), 39, fn() -> HRESULT,) != 0 }
    }

    // ---- buffers ----

    /// Buffer a cero de `size` bytes.
    pub fn buffer(&self, size: u32, kind: BufferKind) -> io::Result<Buffer> {
        if size == 0 || size > MAX_BUFFER {
            return Err(invalid("tamano de buffer invalido"));
        }
        let size = if kind == BufferKind::Constant { size.div_ceil(16) * 16 } else { size.div_ceil(4) * 4 };
        let bind = match kind {
            BufferKind::Vertex => D3D11_BIND_VERTEX_BUFFER,
            BufferKind::Index => D3D11_BIND_INDEX_BUFFER,
            BufferKind::Constant => D3D11_BIND_CONSTANT_BUFFER,
            BufferKind::StreamOut => D3D11_BIND_STREAM_OUTPUT,
        };
        let d = BUFFER_DESC { ByteWidth: size, Usage: D3D11_USAGE_DEFAULT, BindFlags: bind, CPUAccessFlags: 0, MiscFlags: 0, StructureByteStride: 0 };
        let zeros = vec![0u8; size as usize];
        let init = SUBRESOURCE_DATA { pSysMem: zeros.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
        let mut b = null();
        // SAFETY: CreateBuffer es la posicion 3; datos iniciales de `size` bytes (a cero).
        let b = unsafe {
            ComPtr::from_out(
                com_call!(self.dev.as_ptr(), 3, fn(*const BUFFER_DESC, *const SUBRESOURCE_DATA, *mut *mut c_void) -> HRESULT, &d, &init, &mut b),
                b,
            )?
        };
        Ok(Buffer { b, size, kind })
    }

    /// Escribe `data` en el buffer desde `offset`.
    pub fn write_buffer(&self, b: &Buffer, offset: u32, data: &[u8]) -> io::Result<()> {
        let end = (offset as u64).checked_add(data.len() as u64).ok_or(invalid("rango"))?;
        if end > b.size as u64 {
            return Err(invalid("escritura fuera del buffer"));
        }
        if data.is_empty() {
            return Ok(());
        }
        let bx = BOX { left: offset, top: 0, front: 0, right: end as u32, bottom: 1, back: 1 };
        // Los buffers de constantes se escriben enteros (Direct3D 11.0 no admite caja).
        let pbox: *const BOX = if b.kind == BufferKind::Constant {
            if offset != 0 || data.len() as u32 != b.size {
                return Err(invalid("un buffer de constantes se escribe entero"));
            }
            std::ptr::null()
        } else {
            &bx
        };
        // SAFETY: UpdateSubresource es la posicion 48; la caja esta dentro del buffer y `data`
        // tiene exactamente sus bytes.
        unsafe {
            com_call!(self.ctx.as_ptr(), 48, fn(*mut c_void, u32, *const BOX, *const c_void, u32, u32), b.b.as_ptr(), 0, pbox, data.as_ptr().cast(), 0, 0)
        };
        Ok(())
    }

    /// Copia `size` bytes de `src` (desde `offset`) al principio de `dst` (de constantes).
    pub fn copy_buffer(&self, dst: &Buffer, src: &Buffer, offset: u32, size: u32) -> io::Result<()> {
        let end = (offset as u64).checked_add(size as u64).ok_or(invalid("rango"))?;
        if size == 0 || end > src.size as u64 || size > dst.size || std::ptr::eq(dst, src) || dst.b.as_ptr() == src.b.as_ptr() {
            return Err(invalid("copia fuera de los buffers"));
        }
        let bx = BOX { left: offset, top: 0, front: 0, right: end as u32, bottom: 1, back: 1 };
        // SAFETY: CopySubresourceRegion (46) de buffer a buffer: caja dentro del origen y destino
        // con sitio para ella.
        unsafe {
            com_call!(
                self.ctx.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const BOX),
                dst.b.as_ptr(),
                0,
                0,
                0,
                0,
                src.b.as_ptr(),
                0,
                &bx
            )
        };
        Ok(())
    }

    // ---- texturas ----

    pub fn texture(&self, d: TextureDesc) -> io::Result<Texture> {
        if d.width == 0 || d.height == 0 || d.width > MAX_SIDE || d.height > MAX_SIDE {
            return Err(invalid("tamano de textura invalido"));
        }
        let max_levels = 32 - d.width.max(d.height).max(if d.three_d { d.depth } else { 1 }).leading_zeros();
        let layers_ok = d.layers == 1 || (d.cube && d.layers == 6) || (d.array && d.layers <= MAX_LAYERS);
        let three_ok = !d.three_d
            || (d.depth >= 1
                && d.depth <= MAX_DEPTH
                && d.width <= MAX_DEPTH
                && d.height <= MAX_DEPTH
                && !d.cube
                && !d.array
                && d.layers == 1
                && d.samples == 1);
        if d.levels == 0
            || d.levels > max_levels
            || d.layers == 0
            || !layers_ok
            || !three_ok
            || !matches!(d.samples, 1 | 2 | 4 | 8)
            || (!d.three_d && d.depth != 1)
        {
            return Err(invalid("textura invalida"));
        }
        if d.cube && d.width != d.height {
            return Err(invalid("cubo no cuadrado"));
        }
        let (res, _, _) = d.format.dxgi();
        let mut bind = 0;
        if d.sampled {
            bind |= D3D11_BIND_SHADER_RESOURCE;
        }
        let renderable = d.format.renderable();
        if renderable && (d.render || (d.levels > 1 && !d.format.is_depth())) {
            bind |= if d.format.is_depth() { D3D11_BIND_DEPTH_STENCIL } else { D3D11_BIND_RENDER_TARGET };
        }
        let mips = renderable && d.levels > 1 && !d.format.is_depth() && !d.format.is_integer() && d.sampled && d.samples == 1;
        let mut misc = if d.cube { D3D11_RESOURCE_MISC_TEXTURECUBE } else { 0 };
        if mips {
            misc |= D3D11_RESOURCE_MISC_GENERATE_MIPS;
        }
        let t = if d.three_d {
            let td = TEXTURE3D_DESC {
                Width: d.width,
                Height: d.height,
                Depth: d.depth,
                MipLevels: d.levels,
                Format: res,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                CPUAccessFlags: 0,
                MiscFlags: misc,
            };
            let mut t = null();
            // SAFETY: CreateTexture3D es la posicion 6; sin datos iniciales.
            unsafe {
                ComPtr::from_out(
                    com_call!(self.dev.as_ptr(), 6, fn(*const TEXTURE3D_DESC, *const c_void, *mut *mut c_void) -> HRESULT, &td, std::ptr::null(), &mut t),
                    t,
                )?
            }
        } else {
            let td = TEXTURE2D_DESC {
                Width: d.width,
                Height: d.height,
                MipLevels: d.levels,
                ArraySize: d.layers,
                Format: res,
                SampleCount: d.samples,
                SampleQuality: 0,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: bind,
                CPUAccessFlags: 0,
                MiscFlags: misc,
            };
            self.create_tex(&td)?
        };
        let tex = Texture { t, desc: d, mips };
        self.zero(&tex)?;
        Ok(tex)
    }

    fn create_tex(&self, td: &TEXTURE2D_DESC) -> io::Result<ComPtr> {
        let mut t = null();
        // SAFETY: CreateTexture2D es la posicion 5; sin datos iniciales.
        unsafe {
            ComPtr::from_out(
                com_call!(self.dev.as_ptr(), 5, fn(*const TEXTURE2D_DESC, *const c_void, *mut *mut c_void) -> HRESULT, td, std::ptr::null(), &mut t),
                t,
            )
        }
    }

    /// Pone a cero todos los niveles y capas (nada de memoria de video ajena).
    fn zero(&self, t: &Texture) -> io::Result<()> {
        let d = t.desc;
        let rendered = d.format.renderable() && d.render;
        if d.format.is_depth() || (rendered && d.samples > 1) {
            if rendered {
                for layer in 0..d.layers {
                    if d.format.is_depth() {
                        let v = self.dsv(t, 0, layer)?;
                        self.clear_depth(&v, Some(1.0), Some(0));
                    } else {
                        let v = self.rtv(t, 0, layer)?;
                        self.clear(&v, [0.0; 4]);
                    }
                }
            }
            return Ok(());
        }
        let slices = if d.three_d { 1 } else { d.layers };
        for layer in 0..slices {
            for level in 0..d.levels {
                let (w, h, depth) = d.level_size(level);
                let row = w as usize * d.format.bytes() as usize;
                let zeros = vec![0u8; row * h as usize];
                for z in 0..depth {
                    self.write_texture(t, level, if d.three_d { z } else { layer }, [0, 0, w, h], &zeros, row as u32)?;
                }
            }
        }
        Ok(())
    }

    /// Escribe un rectangulo `[x, y, w, h]` de un nivel y capa (o rodaja `z` de una textura
    /// 3D). `pitch`: bytes por fila.
    pub fn write_texture(&self, t: &Texture, level: u32, layer: u32, rect: [u32; 4], data: &[u8], pitch: u32) -> io::Result<()> {
        let d = t.desc;
        let (lw, lh, ld) = d.level_size(level);
        let slices = if d.three_d { ld } else { d.layers };
        if level >= d.levels || layer >= slices || d.format.is_depth() || d.samples > 1 {
            return Err(invalid("nivel o capa invalidos"));
        }
        let [x, y, w, h] = rect;
        if w == 0 || h == 0 {
            return Ok(());
        }
        if x.checked_add(w).is_none_or(|e| e > lw) || y.checked_add(h).is_none_or(|e| e > lh) {
            return Err(invalid("rectangulo fuera de la textura"));
        }
        let row = w as u64 * d.format.bytes() as u64;
        let need = (pitch as u64) * (h as u64 - 1) + row;
        if (pitch as u64) < row || (data.len() as u64) < need {
            return Err(invalid("datos de textura cortos"));
        }
        let (front, sub) = if d.three_d { (layer, level) } else { (0, t.sub(level, layer)) };
        let bx = BOX { left: x, top: y, front, right: x + w, bottom: y + h, back: front + 1 };
        let slice = pitch.saturating_mul(h);
        // SAFETY: UpdateSubresource (48) con una caja dentro del subrecurso y `need` bytes.
        unsafe {
            com_call!(
                self.ctx.as_ptr(),
                48,
                fn(*mut c_void, u32, *const BOX, *const c_void, u32, u32),
                t.t.as_ptr(),
                sub,
                &bx,
                data.as_ptr().cast(),
                pitch,
                slice
            )
        };
        Ok(())
    }

    /// Genera los mipmaps a partir del nivel 0.
    pub fn generate_mips(&self, t: &Texture, srv: &Srv) -> io::Result<()> {
        if !t.mips {
            return Err(invalid("la textura no admite mipmaps"));
        }
        // SAFETY: GenerateMips es la posicion 54; la vista es de esta textura.
        unsafe { com_call!(self.ctx.as_ptr(), 54, fn(*mut c_void), srv.0.as_ptr()) };
        Ok(())
    }

    /// Copia un rectangulo de un nivel/capa de `src` a `dst` (mismo formato).
    #[allow(clippy::too_many_arguments)]
    pub fn copy_region(
        &self,
        dst: &Texture,
        dst_level: u32,
        dst_layer: u32,
        dx: u32,
        dy: u32,
        src: &Texture,
        src_level: u32,
        src_layer: u32,
        rect: [u32; 4],
    ) -> io::Result<()> {
        let (sd, dd) = (src.desc, dst.desc);
        // Direct3D 11 solo copia entre recursos del mismo tipo (2D con 2D, 3D con 3D).
        if sd.format != dd.format || sd.samples != 1 || dd.samples != 1 || sd.three_d != dd.three_d {
            return Err(invalid("formatos o tipos distintos"));
        }
        let (sw, sh, sdep) = sd.level_size(src_level);
        let (dw, dh, ddep) = dd.level_size(dst_level);
        let s_slices = if sd.three_d { sdep } else { sd.layers };
        let d_slices = if dd.three_d { ddep } else { dd.layers };
        if src_level >= sd.levels || src_layer >= s_slices || dst_level >= dd.levels || dst_layer >= d_slices {
            return Err(invalid("subrecurso invalido"));
        }
        let [x, y, w, h] = rect;
        if w == 0 || h == 0 {
            return Ok(());
        }
        if x.checked_add(w).is_none_or(|e| e > sw)
            || y.checked_add(h).is_none_or(|e| e > sh)
            || dx.checked_add(w).is_none_or(|e| e > dw)
            || dy.checked_add(h).is_none_or(|e| e > dh)
        {
            return Err(invalid("copia fuera de las texturas"));
        }
        let sfront = if sd.three_d { src_layer } else { 0 };
        let dz = if dd.three_d { dst_layer } else { 0 };
        let bx = BOX { left: x, top: y, front: sfront, right: x + w, bottom: y + h, back: sfront + 1 };
        // SAFETY: CopySubresourceRegion es la posicion 46; cajas dentro de los dos subrecursos.
        unsafe {
            com_call!(
                self.ctx.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const BOX),
                dst.t.as_ptr(),
                dst.sub(dst_level, dst_layer),
                dx,
                dy,
                dz,
                src.t.as_ptr(),
                src.sub(src_level, src_layer),
                &bx
            )
        };
        Ok(())
    }

    /// Resuelve una textura multimuestra en otra de una muestra del mismo tamano y formato.
    pub fn resolve(&self, dst: &Texture, src: &Texture) -> io::Result<()> {
        let (sd, dd) = (src.desc, dst.desc);
        if sd.format != dd.format || sd.width != dd.width || sd.height != dd.height || sd.samples == 1 || dd.samples != 1 || sd.format.is_depth() || dd.three_d
        {
            return Err(invalid("resolucion invalida"));
        }
        let (_, f, _) = sd.format.dxgi();
        // SAFETY: ResolveSubresource es la posicion 57; subrecursos 0 de mismo tamano y formato.
        unsafe { com_call!(self.ctx.as_ptr(), 57, fn(*mut c_void, u32, *mut c_void, u32, u32), dst.t.as_ptr(), 0, src.t.as_ptr(), 0, f) };
        Ok(())
    }

    /// Lee un rectangulo de un nivel y capa (o rodaja de una textura 3D): filas seguidas, en el
    /// formato de la textura. Espera a que la GPU termine.
    pub fn read_texture(&self, t: &Texture, level: u32, layer: u32, rect: [u32; 4]) -> io::Result<Vec<u8>> {
        let d = t.desc;
        let (lw, lh, ld) = d.level_size(level);
        let slices = if d.three_d { ld } else { d.layers };
        if level >= d.levels || layer >= slices || d.format.is_depth() || d.samples > 1 {
            return Err(invalid("lectura invalida"));
        }
        let [x, y, w, h] = rect;
        if w == 0 || h == 0 || x.checked_add(w).is_none_or(|e| e > lw) || y.checked_add(h).is_none_or(|e| e > lh) {
            return Err(invalid("rectangulo fuera de la textura"));
        }
        let (res, _, _) = d.format.dxgi();
        let sd = TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: res,
            SampleCount: 1,
            SampleQuality: 0,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ,
            MiscFlags: 0,
        };
        // El destino de la copia es del mismo tipo que el origen (Direct3D 11 no mezcla 2D y 3D).
        let staging = if d.three_d {
            let td = TEXTURE3D_DESC {
                Width: w,
                Height: h,
                Depth: 1,
                MipLevels: 1,
                Format: res,
                Usage: D3D11_USAGE_STAGING,
                BindFlags: 0,
                CPUAccessFlags: D3D11_CPU_ACCESS_READ,
                MiscFlags: 0,
            };
            let mut t = null();
            // SAFETY: CreateTexture3D (6) de staging de una rodaja, sin datos iniciales.
            unsafe {
                ComPtr::from_out(
                    com_call!(self.dev.as_ptr(), 6, fn(*const TEXTURE3D_DESC, *const c_void, *mut *mut c_void) -> HRESULT, &td, std::ptr::null(), &mut t),
                    t,
                )?
            }
        } else {
            self.create_tex(&sd)?
        };
        let front = if d.three_d { layer } else { 0 };
        let bx = BOX { left: x, top: y, front, right: x + w, bottom: y + h, back: front + 1 };
        // SAFETY: CopySubresourceRegion (46) del rectangulo, dentro del origen, al (0,0) del
        // destino, que tiene su tamano.
        unsafe {
            com_call!(
                self.ctx.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const BOX),
                staging.as_ptr(),
                0,
                0,
                0,
                0,
                t.t.as_ptr(),
                t.sub(level, layer),
                &bx
            )
        };
        let mut m = MAPPED { pData: null(), RowPitch: 0, DepthPitch: 0 };
        // SAFETY: Map (14) de lectura del subrecurso 0 de una textura de staging.
        hr_check(unsafe {
            com_call!(self.ctx.as_ptr(), 14, fn(*mut c_void, u32, u32, u32, *mut MAPPED) -> HRESULT, staging.as_ptr(), 0, D3D11_MAP_READ, 0, &mut m)
        })?;
        let row = w as usize * d.format.bytes() as usize;
        let mut out = Vec::with_capacity(row * h as usize);
        if !m.pData.is_null() && m.RowPitch as usize >= row {
            for r in 0..h as usize {
                // SAFETY: la vista mapeada tiene `h` filas de `RowPitch` bytes.
                out.extend_from_slice(unsafe { std::slice::from_raw_parts(m.pData.cast::<u8>().add(r * m.RowPitch as usize), row) });
            }
        }
        // SAFETY: Unmap (15) del Map anterior.
        unsafe { com_call!(self.ctx.as_ptr(), 15, fn(*mut c_void, u32), staging.as_ptr(), 0) };
        if out.len() != row * h as usize {
            return Err(io::Error::other("lectura incompleta"));
        }
        Ok(out)
    }

    /// Lee `size` bytes de un buffer desde `offset`. Espera a que la GPU termine.
    pub fn read_buffer(&self, b: &Buffer, offset: u32, size: u32) -> io::Result<Vec<u8>> {
        let end = (offset as u64).checked_add(size as u64).ok_or(invalid("rango"))?;
        if size == 0 || end > b.size as u64 {
            return Err(invalid("lectura fuera del buffer"));
        }
        let d = BUFFER_DESC {
            ByteWidth: size.div_ceil(4) * 4,
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        let mut s = null();
        // SAFETY: CreateBuffer (3) de staging sin datos iniciales.
        let staging = unsafe {
            ComPtr::from_out(
                com_call!(self.dev.as_ptr(), 3, fn(*const BUFFER_DESC, *const c_void, *mut *mut c_void) -> HRESULT, &d, std::ptr::null(), &mut s),
                s,
            )?
        };
        let bx = BOX { left: offset, top: 0, front: 0, right: end as u32, bottom: 1, back: 1 };
        // SAFETY: CopySubresourceRegion (46) de la caja, dentro del origen, al principio del destino.
        unsafe {
            com_call!(
                self.ctx.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const BOX),
                staging.as_ptr(),
                0,
                0,
                0,
                0,
                b.b.as_ptr(),
                0,
                &bx
            )
        };
        let mut m = MAPPED { pData: null(), RowPitch: 0, DepthPitch: 0 };
        // SAFETY: Map (14) de lectura de un buffer de staging.
        hr_check(unsafe {
            com_call!(self.ctx.as_ptr(), 14, fn(*mut c_void, u32, u32, u32, *mut MAPPED) -> HRESULT, staging.as_ptr(), 0, D3D11_MAP_READ, 0, &mut m)
        })?;
        let out = if m.pData.is_null() {
            Vec::new()
        } else {
            // SAFETY: el buffer mapeado tiene al menos `size` bytes.
            unsafe { std::slice::from_raw_parts(m.pData.cast::<u8>(), size as usize) }.to_vec()
        };
        // SAFETY: Unmap (15) del Map anterior.
        unsafe { com_call!(self.ctx.as_ptr(), 15, fn(*mut c_void, u32), staging.as_ptr(), 0) };
        if out.len() != size as usize {
            return Err(io::Error::other("lectura incompleta"));
        }
        Ok(out)
    }

    // ---- vistas ----

    pub fn srv(&self, t: &Texture) -> io::Result<Srv> {
        let d = t.desc;
        if !d.sampled {
            return Err(invalid("textura no muestreable"));
        }
        let (_, f, _) = d.format.dxgi();
        // Dimensiones: TEXTURE2D 4, TEXTURE2DARRAY 5, TEXTURE2DMS 6, TEXTURE3D 8, TEXTURECUBE 9.
        // Un cubo entero no se puede muestrear: se ve como matriz de 6 caras y se lee con `Load`.
        let vd = if d.cube && d.format.is_integer() {
            VIEW_DESC { Format: f, ViewDimension: 5, u: [0, d.levels, 0, 6] }
        } else if d.cube {
            VIEW_DESC { Format: f, ViewDimension: 9, u: [0, d.levels, 0, 0] }
        } else if d.three_d {
            VIEW_DESC { Format: f, ViewDimension: 8, u: [0, d.levels, 0, 0] }
        } else if d.samples > 1 {
            VIEW_DESC { Format: f, ViewDimension: 6, u: [0; 4] }
        } else if d.array {
            VIEW_DESC { Format: f, ViewDimension: 5, u: [0, d.levels, 0, d.layers] }
        } else {
            VIEW_DESC { Format: f, ViewDimension: 4, u: [0, d.levels, 0, 0] }
        };
        let mut v = null();
        // SAFETY: CreateShaderResourceView es la posicion 7, con una descripcion valida para el recurso.
        let v = unsafe {
            ComPtr::from_out(com_call!(self.dev.as_ptr(), 7, fn(*mut c_void, *const VIEW_DESC, *mut *mut c_void) -> HRESULT, t.t.as_ptr(), &vd, &mut v), v)?
        };
        Ok(Srv(v))
    }

    pub fn rtv(&self, t: &Texture, level: u32, layer: u32) -> io::Result<Rtv> {
        let d = t.desc;
        let (_, _, ld) = d.level_size(level);
        let slices = if d.three_d { ld } else { d.layers };
        if d.format.is_depth() || !d.format.renderable() || level >= d.levels || layer >= slices {
            return Err(invalid("vista de destino invalida"));
        }
        let (_, _, f) = d.format.dxgi();
        // TEXTURE2D 4, TEXTURE2DARRAY 5, TEXTURE2DMS 6, TEXTURE3D 8.
        let vd = if d.samples > 1 {
            VIEW_DESC { Format: f, ViewDimension: 6, u: [0; 4] }
        } else if d.three_d {
            VIEW_DESC { Format: f, ViewDimension: 8, u: [level, layer, 1, 0] }
        } else if d.layers > 1 {
            VIEW_DESC { Format: f, ViewDimension: 5, u: [level, layer, 1, 0] }
        } else {
            VIEW_DESC { Format: f, ViewDimension: 4, u: [level, 0, 0, 0] }
        };
        let mut v = null();
        // SAFETY: CreateRenderTargetView es la posicion 9.
        let v = unsafe {
            ComPtr::from_out(com_call!(self.dev.as_ptr(), 9, fn(*mut c_void, *const VIEW_DESC, *mut *mut c_void) -> HRESULT, t.t.as_ptr(), &vd, &mut v), v)?
        };
        Ok(Rtv(v))
    }

    pub fn dsv(&self, t: &Texture, level: u32, layer: u32) -> io::Result<Dsv> {
        let d = t.desc;
        if !d.format.is_depth() || level >= d.levels || layer >= d.layers || d.three_d {
            return Err(invalid("vista de profundidad invalida"));
        }
        let (_, _, f) = d.format.dxgi();
        let vd = if d.samples > 1 {
            DSV_DESC { Format: f, ViewDimension: 5, Flags: 0, u: [0; 3] }
        } else if d.layers > 1 {
            DSV_DESC { Format: f, ViewDimension: 4, Flags: 0, u: [level, layer, 1] }
        } else {
            DSV_DESC { Format: f, ViewDimension: 3, Flags: 0, u: [level, 0, 0] }
        };
        let mut v = null();
        // SAFETY: CreateDepthStencilView es la posicion 10.
        let v = unsafe {
            ComPtr::from_out(com_call!(self.dev.as_ptr(), 10, fn(*mut c_void, *const DSV_DESC, *mut *mut c_void) -> HRESULT, t.t.as_ptr(), &vd, &mut v), v)?
        };
        Ok(Dsv(v))
    }

    pub fn clear(&self, v: &Rtv, rgba: [f32; 4]) {
        // SAFETY: ClearRenderTargetView es la posicion 50.
        unsafe { com_call!(self.ctx.as_ptr(), 50, fn(*mut c_void, *const f32), v.0.as_ptr(), rgba.as_ptr()) };
    }

    pub fn clear_depth(&self, v: &Dsv, depth: Option<f32>, stencil: Option<u8>) {
        let flags = depth.map_or(0, |_| D3D11_CLEAR_DEPTH) | stencil.map_or(0, |_| D3D11_CLEAR_STENCIL);
        if flags == 0 {
            return;
        }
        // SAFETY: ClearDepthStencilView es la posicion 53.
        unsafe {
            com_call!(self.ctx.as_ptr(), 53, fn(*mut c_void, u32, f32, u8), v.0.as_ptr(), flags, depth.unwrap_or(1.0).clamp(0.0, 1.0), stencil.unwrap_or(0))
        };
    }

    // ---- sombreadores y estados ----

    pub fn vertex_shader(&self, code: &[u8]) -> io::Result<VertexShader> {
        let mut s = null();
        // SAFETY: CreateVertexShader (12) valida el codigo que recibe con su longitud.
        let s = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.dev.as_ptr(),
                    12,
                    fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                    code.as_ptr().cast(),
                    code.len(),
                    null(),
                    &mut s
                ),
                s,
            )?
        };
        Ok(VertexShader { s, code: code.to_vec() })
    }

    /// Salida de flujo de lo que saca `vs` (sus `TEXCOORD`). `strides`: paso de cada buffer.
    /// Sin `rasterize`, no se dibuja nada (`RASTERIZER_DISCARD`).
    pub fn stream_output(&self, vs: &VertexShader, entries: &[SoEntry], strides: &[u32], rasterize: bool) -> io::Result<StreamOutShader> {
        let ok_entry = |e: &SoEntry| e.index < 32 && (1..=4).contains(&e.count) && e.start as u32 + e.count as u32 <= 4 && (e.slot as usize) < strides.len();
        if entries.is_empty() || entries.len() > 128 || strides.is_empty() || strides.len() > 4 || !entries.iter().all(ok_entry) {
            return Err(invalid("salida de flujo invalida"));
        }
        // Cada buffer recibe exactamente lo que dice su paso.
        for (i, s) in strides.iter().enumerate() {
            let used: u32 = entries.iter().filter(|e| e.slot as usize == i).map(|e| e.count as u32 * 4).sum();
            if *s == 0 || *s > 2048 || used != *s {
                return Err(invalid("paso de salida de flujo invalido"));
            }
        }
        let name = b"TEXCOORD\0";
        let decl: Vec<SO_DECLARATION_ENTRY> = entries
            .iter()
            .map(|e| SO_DECLARATION_ENTRY {
                Stream: 0,
                SemanticName: name.as_ptr(),
                SemanticIndex: e.index,
                StartComponent: e.start,
                ComponentCount: e.count,
                OutputSlot: e.slot,
            })
            .collect();
        let raster = if rasterize { 0 } else { SO_NO_RASTERIZED_STREAM };
        let mut s = null();
        // SAFETY: CreateGeometryShaderWithStreamOutput es la posicion 14 de ID3D11Device. Recibe el
        // codigo de un sombreador de vertices ya creado (Direct3D lo admite y valida la
        // declaracion contra su firma de salida); la declaracion, el nombre y los pasos viven
        // durante la llamada y sus longitudes son las de los vectores.
        let s = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.dev.as_ptr(),
                    14,
                    fn(*const c_void, usize, *const SO_DECLARATION_ENTRY, u32, *const u32, u32, u32, *mut c_void, *mut *mut c_void) -> HRESULT,
                    vs.code.as_ptr().cast(),
                    vs.code.len(),
                    decl.as_ptr(),
                    decl.len() as u32,
                    strides.as_ptr(),
                    strides.len() as u32,
                    raster,
                    null(),
                    &mut s
                ),
                s,
            )?
        };
        Ok(StreamOutShader(s))
    }

    pub fn pixel_shader(&self, code: &[u8]) -> io::Result<PixelShader> {
        let mut s = null();
        // SAFETY: CreatePixelShader (15) valida el codigo que recibe con su longitud.
        let s = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.dev.as_ptr(),
                    15,
                    fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                    code.as_ptr().cast(),
                    code.len(),
                    null(),
                    &mut s
                ),
                s,
            )?
        };
        Ok(PixelShader(s))
    }

    /// Disposicion de entrada para `vs`. Las semanticas son `ATTR<location>`.
    pub fn input_layout(&self, vs: &VertexShader, elems: &[InputElement]) -> io::Result<InputLayout> {
        if elems.is_empty() || elems.len() > 32 {
            return Err(invalid("disposicion de entrada invalida"));
        }
        let mut descs = Vec::with_capacity(elems.len());
        for e in elems {
            let f = e.format.dxgi().ok_or(invalid("formato de vertices no admitido"))?;
            if e.slot as usize >= MAX_SLOTS || e.location >= 32 || e.offset > 2048 {
                return Err(invalid("elemento de entrada invalido"));
            }
            descs.push(INPUT_ELEMENT {
                SemanticName: c"ATTR".as_ptr().cast(),
                SemanticIndex: e.location,
                Format: f,
                InputSlot: e.slot,
                AlignedByteOffset: e.offset,
                InputSlotClass: if e.divisor > 0 { 1 } else { 0 },
                InstanceDataStepRate: e.divisor,
            });
        }
        let mut l = null();
        // SAFETY: CreateInputLayout es la posicion 11; descripciones y firma del sombreador
        // validas durante la llamada.
        let l = unsafe {
            ComPtr::from_out(
                com_call!(
                    self.dev.as_ptr(),
                    11,
                    fn(*const INPUT_ELEMENT, u32, *const c_void, usize, *mut *mut c_void) -> HRESULT,
                    descs.as_ptr(),
                    descs.len() as u32,
                    vs.code.as_ptr().cast(),
                    vs.code.len(),
                    &mut l
                ),
                l,
            )?
        };
        Ok(InputLayout(l))
    }

    pub fn blend_state(&self, rts: &[BlendDesc]) -> io::Result<BlendState> {
        if rts.is_empty() || rts.len() > 8 {
            return Err(invalid("mezcla invalida"));
        }
        let mut d = BLEND_DESC { AlphaToCoverageEnable: 0, IndependentBlendEnable: (rts.len() > 1) as i32, RenderTarget: [RT_BLEND::default(); 8] };
        for (i, b) in rts.iter().enumerate() {
            d.RenderTarget[i] = RT_BLEND {
                BlendEnable: b.enable as i32,
                SrcBlend: b.src as u32,
                DestBlend: b.dst as u32,
                BlendOp: b.op as u32,
                SrcBlendAlpha: alpha_factor(b.src_a) as u32,
                DestBlendAlpha: alpha_factor(b.dst_a) as u32,
                BlendOpAlpha: b.op_a as u32,
                RenderTargetWriteMask: b.mask & 0xf,
            };
        }
        let mut s = null();
        // SAFETY: CreateBlendState es la posicion 20.
        let s = unsafe { ComPtr::from_out(com_call!(self.dev.as_ptr(), 20, fn(*const BLEND_DESC, *mut *mut c_void) -> HRESULT, &d, &mut s), s)? };
        Ok(BlendState(s))
    }

    pub fn depth_state(&self, d: &DepthDesc) -> io::Result<DepthState> {
        let face = |f: &StencilFace| STENCIL_OP { Fail: f.fail as u32, DepthFail: f.depth_fail as u32, Pass: f.pass as u32, Func: f.func as u32 };
        let dd = DEPTH_DESC {
            DepthEnable: d.depth_test as i32,
            DepthWriteMask: d.depth_write as u32,
            DepthFunc: d.depth_func as u32,
            StencilEnable: d.stencil as i32,
            StencilReadMask: d.read_mask,
            StencilWriteMask: d.write_mask,
            FrontFace: face(&d.front),
            BackFace: face(&d.back),
        };
        let mut s = null();
        // SAFETY: CreateDepthStencilState es la posicion 21.
        let s = unsafe { ComPtr::from_out(com_call!(self.dev.as_ptr(), 21, fn(*const DEPTH_DESC, *mut *mut c_void) -> HRESULT, &dd, &mut s), s)? };
        Ok(DepthState(s))
    }

    pub fn raster_state(&self, r: &RasterDesc) -> io::Result<RasterState> {
        let rd = RASTER_DESC {
            FillMode: 3,
            CullMode: match r.cull {
                Cull::None => 1,
                Cull::Front => 2,
                Cull::Back => 3,
            },
            FrontCounterClockwise: r.front_ccw as i32,
            DepthBias: r.depth_bias,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: if r.slope_bias.is_finite() { r.slope_bias } else { 0.0 },
            DepthClipEnable: 1,
            ScissorEnable: r.scissor as i32,
            MultisampleEnable: r.multisample as i32,
            AntialiasedLineEnable: 0,
        };
        let mut s = null();
        // SAFETY: CreateRasterizerState es la posicion 22.
        let s = unsafe { ComPtr::from_out(com_call!(self.dev.as_ptr(), 22, fn(*const RASTER_DESC, *mut *mut c_void) -> HRESULT, &rd, &mut s), s)? };
        Ok(RasterState(s))
    }

    pub fn sampler(&self, d: &SamplerDesc) -> io::Result<Sampler> {
        let aniso = d.anisotropy.clamp(1, 16);
        let mut filter = if aniso > 1 {
            0x55
        } else {
            (if d.min_linear { 0x10 } else { 0 }) | (if d.mag_linear { 0x4 } else { 0 }) | (if d.mip_linear == Some(true) { 0x1 } else { 0 })
        };
        if d.compare.is_some() {
            filter |= 0x80;
        }
        let addr = |a: Address| match a {
            Address::Wrap => 1,
            Address::Mirror => 2,
            Address::Clamp => 3,
        };
        let (min_lod, max_lod) = match d.mip_linear {
            None => (0.0, 0.0),
            Some(_) => (d.min_lod.max(0.0), if d.max_lod.is_finite() { d.max_lod.max(0.0) } else { f32::MAX }),
        };
        let sd = SAMPLER_DESC {
            Filter: filter,
            AddressU: addr(d.address[0]),
            AddressV: addr(d.address[1]),
            AddressW: addr(d.address[2]),
            MipLODBias: 0.0,
            MaxAnisotropy: aniso,
            ComparisonFunc: d.compare.map_or(Compare::Never as u32, |c| c as u32),
            BorderColor: [0.0; 4],
            MinLOD: min_lod,
            MaxLOD: max_lod.max(min_lod),
        };
        let mut s = null();
        // SAFETY: CreateSamplerState es la posicion 23.
        let s = unsafe { ComPtr::from_out(com_call!(self.dev.as_ptr(), 23, fn(*const SAMPLER_DESC, *mut *mut c_void) -> HRESULT, &sd, &mut s), s)? };
        Ok(Sampler(s))
    }

    // ---- dibujo ----

    /// Fija todo el estado de `d`, dibuja y deja el contexto sin recursos ligados.
    pub fn draw(&self, d: &Draw<'_>) -> io::Result<()> {
        if d.rtvs.len() > 8
            || d.vs_textures.len() > MAX_SLOTS
            || d.ps_textures.len() > MAX_SLOTS
            || d.vertex_buffers.len() > MAX_SLOTS
            || d.cbuffers.len() > MAX_CBUFFERS
            || d.ps_cbuffers.len() > MAX_CBUFFERS
        {
            return Err(invalid("demasiados recursos"));
        }
        if d.vertex_buffers.iter().flatten().any(|v| v.0.kind != BufferKind::Vertex || v.1 > 2048 || v.2 > v.0.size) {
            return Err(invalid("buffer de vertices invalido"));
        }
        if d.cbuffers.iter().chain(d.ps_cbuffers.iter()).flatten().any(|b| b.kind != BufferKind::Constant) {
            return Err(invalid("buffer de constantes invalido"));
        }
        if let Some((_, so)) = d.stream_out
            && (so.is_empty() || so.len() > 4 || so.iter().any(|b| b.kind != BufferKind::StreamOut))
        {
            return Err(invalid("buffer de salida de flujo invalido"));
        }
        let so_bufs: Vec<*mut c_void> = d.stream_out.map_or(Vec::new(), |(_, so)| so.iter().map(|b| b.b.as_ptr()).collect());
        let so_offsets = [0u32; 4];
        if let Some(ix) = &d.index {
            if ix.buffer.kind != BufferKind::Index || ix.offset > ix.buffer.size {
                return Err(invalid("buffer de indices invalido"));
            }
            if let Call::Indexed { count, first, .. } = d.call {
                let w = if ix.wide { 4u64 } else { 2 };
                let end = ix.offset as u64 + (first as u64 + count as u64) * w;
                if end > ix.buffer.size as u64 {
                    return Err(invalid("indices fuera del buffer"));
                }
            }
        } else if matches!(d.call, Call::Indexed { .. }) {
            return Err(invalid("dibujo indexado sin indices"));
        }
        let c = self.ctx.as_ptr();
        let rtvs: Vec<*mut c_void> = d.rtvs.iter().map(|r| r.map_or(null(), |r| r.0.as_ptr())).collect();
        let dsv = d.dsv.map_or(null(), |v| v.0.as_ptr());
        let vp = VIEWPORT {
            x: d.viewport[0],
            y: d.viewport[1],
            w: d.viewport[2],
            h: d.viewport[3],
            min: d.viewport[4].clamp(0.0, 1.0),
            max: d.viewport[5].clamp(0.0, 1.0),
        };
        let sc = RECT {
            left: d.scissor[0],
            top: d.scissor[1],
            right: d.scissor[0].saturating_add(d.scissor[2].max(0)),
            bottom: d.scissor[1].saturating_add(d.scissor[3].max(0)),
        };
        let cbs: Vec<*mut c_void> = d.cbuffers.iter().map(|b| b.map_or(null(), |b| b.b.as_ptr())).collect();
        let ps_cbs: Vec<*mut c_void> = d.ps_cbuffers.iter().map(|b| b.map_or(null(), |b| b.b.as_ptr())).collect();
        let srvs = |t: &[(Option<&Srv>, Option<&Sampler>)]| -> (Vec<*mut c_void>, Vec<*mut c_void>) {
            (t.iter().map(|x| x.0.map_or(null(), |s| s.0.as_ptr())).collect(), t.iter().map(|x| x.1.map_or(null(), |s| s.0.as_ptr())).collect())
        };
        let (vs_srv, vs_smp) = srvs(d.vs_textures);
        let (ps_srv, ps_smp) = srvs(d.ps_textures);
        let vbs: Vec<*mut c_void> = d.vertex_buffers.iter().map(|v| v.map_or(null(), |v| v.0.b.as_ptr())).collect();
        let strides: Vec<u32> = d.vertex_buffers.iter().map(|v| v.map_or(0, |v| v.1)).collect();
        let offsets: Vec<u32> = d.vertex_buffers.iter().map(|v| v.map_or(0, |v| v.2)).collect();
        let topo = match d.topology {
            Topology::Points => 1u32,
            Topology::Lines => 2,
            Topology::LineStrip => 3,
            Topology::Triangles => 4,
            Topology::TriangleStrip => 5,
        };
        // SAFETY: posiciones de ID3D11DeviceContext: OMSetRenderTargets 33, RSSetViewports 44,
        // RSSetScissorRects 45, OMSetBlendState 35, OMSetDepthStencilState 36, RSSetState 43,
        // VSSetShader 11, PSSetShader 9, IASetInputLayout 17, VSSetConstantBuffers 7,
        // PSSetConstantBuffers 16, VSSetShaderResources 25, VSSetSamplers 26,
        // PSSetShaderResources 8, PSSetSamplers 10, IASetVertexBuffers 18, IASetIndexBuffer 19,
        // IASetPrimitiveTopology 24, Draw 13, DrawIndexed 12, DrawInstanced 21,
        // DrawIndexedInstanced 20, ClearState 110. Todos los objetos viven durante la llamada y
        // los rangos se han comprobado arriba (Direct3D descarta lo que lee fuera de un buffer).
        unsafe {
            com_call!(c, 33, fn(u32, *const *mut c_void, *mut c_void), rtvs.len() as u32, rtvs.as_ptr(), dsv);
            com_call!(c, 44, fn(u32, *const VIEWPORT), 1, &vp);
            com_call!(c, 45, fn(u32, *const RECT), 1, &sc);
            com_call!(c, 35, fn(*mut c_void, *const f32, u32), d.blend.0.as_ptr(), d.blend_factor.as_ptr(), 0xffff_ffff);
            com_call!(c, 36, fn(*mut c_void, u32), d.depth.0.as_ptr(), d.stencil_ref & 0xff);
            com_call!(c, 43, fn(*mut c_void), d.raster.0.as_ptr());
            com_call!(c, 11, fn(*mut c_void, *const *mut c_void, u32), d.vs.s.as_ptr(), std::ptr::null(), 0);
            com_call!(c, 9, fn(*mut c_void, *const *mut c_void, u32), d.ps.0.as_ptr(), std::ptr::null(), 0);
            com_call!(c, 17, fn(*mut c_void), d.layout.map_or(null(), |l| l.0.as_ptr()));
            if !cbs.is_empty() {
                com_call!(c, 7, fn(u32, u32, *const *mut c_void), 0, cbs.len() as u32, cbs.as_ptr());
            }
            if !ps_cbs.is_empty() {
                com_call!(c, 16, fn(u32, u32, *const *mut c_void), 0, ps_cbs.len() as u32, ps_cbs.as_ptr());
            }
            if !vs_srv.is_empty() {
                com_call!(c, 25, fn(u32, u32, *const *mut c_void), 0, vs_srv.len() as u32, vs_srv.as_ptr());
                com_call!(c, 26, fn(u32, u32, *const *mut c_void), 0, vs_smp.len() as u32, vs_smp.as_ptr());
            }
            if !ps_srv.is_empty() {
                com_call!(c, 8, fn(u32, u32, *const *mut c_void), 0, ps_srv.len() as u32, ps_srv.as_ptr());
                com_call!(c, 10, fn(u32, u32, *const *mut c_void), 0, ps_smp.len() as u32, ps_smp.as_ptr());
            }
            if !vbs.is_empty() {
                com_call!(
                    c,
                    18,
                    fn(u32, u32, *const *mut c_void, *const u32, *const u32),
                    0,
                    vbs.len() as u32,
                    vbs.as_ptr(),
                    strides.as_ptr(),
                    offsets.as_ptr()
                );
            }
            if let Some(ix) = &d.index {
                com_call!(c, 19, fn(*mut c_void, u32, u32), ix.buffer.b.as_ptr(), if ix.wide { DXGI_FORMAT_R32_UINT } else { DXGI_FORMAT_R16_UINT }, ix.offset);
            }
            com_call!(c, 24, fn(u32), topo);
            // GSSetShader 23 y SOSetTargets 37 (desde el byte 0; Direct3D no escribe fuera).
            if let Some((gs, _)) = d.stream_out {
                com_call!(c, 23, fn(*mut c_void, *const *mut c_void, u32), gs.0.as_ptr(), std::ptr::null(), 0);
                com_call!(c, 37, fn(u32, *const *mut c_void, *const u32), so_bufs.len() as u32, so_bufs.as_ptr(), so_offsets.as_ptr());
            }
            match d.call {
                Call::Draw { count, first, instances } if instances <= 1 => com_call!(c, 13, fn(u32, u32), count, first),
                Call::Draw { count, first, instances } => com_call!(c, 21, fn(u32, u32, u32, u32), count, instances, first, 0),
                Call::Indexed { count, first, instances } if instances <= 1 => com_call!(c, 12, fn(u32, u32, i32), count, first, 0),
                Call::Indexed { count, first, instances } => com_call!(c, 20, fn(u32, u32, u32, i32, u32), count, instances, first, 0, 0),
            }
            com_call!(c, 110, fn(),);
        }
        Ok(())
    }

    /// Envia al controlador lo pendiente.
    pub fn flush(&self) {
        // SAFETY: Flush es la posicion 111 del contexto.
        unsafe { com_call!(self.ctx.as_ptr(), 111, fn(),) };
    }
}

/// En la mezcla de alfa, Direct3D no admite factores de color: se usan sus equivalentes de alfa.
fn alpha_factor(f: BlendFactor) -> BlendFactor {
    match f {
        BlendFactor::SrcColor => BlendFactor::SrcAlpha,
        BlendFactor::InvSrcColor => BlendFactor::InvSrcAlpha,
        BlendFactor::DestColor => BlendFactor::DestAlpha,
        BlendFactor::InvDestColor => BlendFactor::InvDestAlpha,
        o => o,
    }
}
