//! El ejecutor: estado de GL propio, recursos de Direct3D por objeto y traduccion de cada
//! orden.

use rsm_sys::gpu::gl as d3d;
use rsm_sys::gpu::gl::{
    Address, BlendDesc, BlendFactor, BlendOp, BufferKind, Call, Compare, Cull, DepthDesc, Device, Driver, Format, RasterDesc, SamplerDesc, StencilFace,
    StencilOp, TextureDesc, Topology, VertexFormat,
};
use rsm_webgl::gl::consts::*;
use rsm_webgl::gl::formats::{self, Storage};
use rsm_webgl::gl::{Attachment, Cmd, DrawInfo, LinkedProgram, Reader, State, TextureObj, TfDraw};
use rsm_webgl::glsl::{hlsl, ir::Kind};
use std::collections::HashMap;

mod v2;

/// El contexto se perdio: orden hostil o dispositivo perdido. No se ejecuta nada mas.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lost(pub String);

/// Pixeles leidos: filas seguidas, abajo primero (orden de GL).
#[derive(Clone, Debug)]
pub struct ReadBack {
    pub width: u32,
    pub height: u32,
    pub storage: Storage,
    pub data: Vec<u8>,
}

/// Textura de una ranura: (serie, clave del muestreador, cubo).
/// (serie, muestreador, tipo de textura: 0 2D, 1 cubo, 2 3D, 3 matriz).
type TexKey = Option<(u64, Option<SamplerKey>, usize)>;
/// Filtros, envolturas (s, t, r), anisotropia, niveles, comparacion y LOD minimo y maximo.
type SamplerKey = (u32, u32, [u32; 3], u32, u32, u32, u32, u32);

struct GpuBuf {
    data: Vec<u8>,
    vb: Option<d3d::Buffer>,
    ib: Option<d3d::Buffer>,
    vb_dirty: bool,
    ib_dirty: bool,
}

struct GpuTex {
    tex: d3d::Texture,
    srv: Option<d3d::Srv>,
    w: u32,
    h: u32,
    levels: u32,
    storage: Storage,
    cube: bool,
    /// Textura 3D o matriz: la capa es la rodaja o el elemento.
    layered: bool,
}

struct GpuProg {
    vs: d3d::VertexShader,
    ps: d3d::PixelShader,
    cb: d3d::Buffer,
    cb_version: Option<u64>,
    layouts: HashMap<Vec<(u32, VertexFormat, u32)>, d3d::InputLayout>,
    /// Salida de flujo para la retroalimentacion, con y sin rasterizar.
    stream_out: HashMap<bool, d3d::StreamOutShader>,
}

struct ClearProg {
    vs: d3d::VertexShader,
    ps: d3d::PixelShader,
    cb: d3d::Buffer,
}

/// Memoria de video de los lienzos por defecto y de sus imagenes presentadas que pueden tener a
/// la vez los contextos de un proceso (los que comparten el presupuesto).
pub const DEFAULT_BUDGET: u64 = 2 << 30;

/// Presupuesto de memoria de video compartido por varios contextos: lo que ocupan sus lienzos por
/// defecto y sus imagenes presentadas. El lienzo por defecto siempre cuenta (no se le niega); la
/// imagen presentada solo se crea si cabe.
#[derive(Debug)]
pub struct Budget {
    limit: u64,
    used: std::sync::atomic::AtomicU64,
}

impl Budget {
    pub fn new(limit: u64) -> std::sync::Arc<Budget> {
        std::sync::Arc::new(Budget { limit, used: std::sync::atomic::AtomicU64::new(0) })
    }

    /// Bytes en uso.
    pub fn used(&self) -> u64 {
        self.used.load(std::sync::atomic::Ordering::Acquire)
    }

    fn charge(&self, n: u64) {
        self.used.fetch_add(n, std::sync::atomic::Ordering::AcqRel);
    }

    /// Cuenta `n` si cabe.
    fn try_charge(&self, n: u64) -> bool {
        use std::sync::atomic::Ordering;
        self.used.try_update(Ordering::AcqRel, Ordering::Acquire, |u| u.checked_add(n).filter(|t| *t <= self.limit)).is_ok()
    }

    fn release(&self, n: u64) {
        use std::sync::atomic::Ordering;
        let _ = self.used.try_update(Ordering::AcqRel, Ordering::Acquire, |u| Some(u.saturating_sub(n)));
    }
}

pub struct Executor {
    dev: Device,
    budget: std::sync::Arc<Budget>,
    /// Bytes contados en `budget`: lienzo por defecto e imagen presentada.
    held: (u64, u64),
    /// La perdida fue por ordenes invalidas (renderer hostil), no por el dispositivo.
    rejected: bool,
    st: State,
    lost: Option<Lost>,
    bufs: HashMap<u64, GpuBuf>,
    texs: HashMap<u64, GpuTex>,
    progs: HashMap<u64, Option<GpuProg>>,
    default_color: Option<GpuTex>,
    default_depth: Option<d3d::Texture>,
    /// Copia del lienzo por defecto de la ultima presentacion sin lectura ([`Executor::snapshot`]):
    /// la compone el proceso de GPU bajo la pagina.
    shown: Option<d3d::Texture>,
    dr_cb: d3d::Buffer,
    /// Texturas negras opacas para unidades sin textura completa, por tipo (2D, cubo, 3D, matriz).
    blacks: Vec<GpuTex>,
    /// Buffers de constantes de los bloques de uniformes: (etapa, ranura).
    ubos: HashMap<(usize, u32), d3d::Buffer>,
    blends: HashMap<Vec<BlendDesc>, d3d::BlendState>,
    depths: HashMap<DepthDesc, d3d::DepthState>,
    rasters: HashMap<(Cull, bool, i32, u32, bool), d3d::RasterState>,
    samplers: HashMap<SamplerKey, d3d::Sampler>,
    clear: Option<ClearProg>,
    /// Errores del traductor o del compilador de HLSL (diagnostico).
    pub errors: Vec<String>,
}

fn lost<T>(m: impl Into<String>) -> Result<T, Lost> {
    Err(Lost(m.into()))
}

fn io<T>(r: std::io::Result<T>) -> Result<T, Lost> {
    r.map_err(|e| Lost(format!("Direct3D: {e}")))
}

/// Texeles normalizados o reales de una lectura a RGBA en `f32`. `None`: formato sin conversion
/// (enteros, profundidad).
fn texels_to_rgba(f: Format, px: &[u8]) -> Option<Vec<[f32; 4]>> {
    let n8 = |b: u8| b as f32 / 255.0;
    let h = |i: usize| rsm_webgl::gl::formats2::f16_to_f32(u16::from_le_bytes([px[i], px[i + 1]]));
    let f4 = |i: usize| f32::from_le_bytes([px[i], px[i + 1], px[i + 2], px[i + 3]]);
    Some(match f {
        Format::Rgba8 | Format::Srgb8A8 => px.as_chunks::<4>().0.iter().map(|c| [n8(c[0]), n8(c[1]), n8(c[2]), n8(c[3])]).collect(),
        Format::Rgba16F => (0..px.len() / 8).map(|i| [h(i * 8), h(i * 8 + 2), h(i * 8 + 4), h(i * 8 + 6)]).collect(),
        Format::Rgba32F => (0..px.len() / 16).map(|i| [f4(i * 16), f4(i * 16 + 4), f4(i * 16 + 8), f4(i * 16 + 12)]).collect(),
        _ => return None,
    })
}

/// Lo que ve el sombreador de un formato base a partir del color copiado.
fn base_swizzle(base: u32, c: [f32; 4]) -> [f32; 4] {
    match base {
        LUMINANCE => [c[0], c[0], c[0], 1.0],
        ALPHA => [0.0, 0.0, 0.0, c[3]],
        LUMINANCE_ALPHA => [c[0], c[0], c[0], c[3]],
        RGB => [c[0], c[1], c[2], 1.0],
        rsm_webgl::gl::consts2::RED => [c[0], 0.0, 0.0, 1.0],
        rsm_webgl::gl::consts2::RG => [c[0], c[1], 0.0, 1.0],
        _ => c,
    }
}

/// RGBA en `f32` al almacenamiento de una textura (8 bits normalizados o reales).
fn rgba_to_storage(st: Storage, c: &[[f32; 4]]) -> Option<Vec<u8>> {
    use rsm_webgl::gl::formats2::convert;
    let u8s: Vec<u8> = c.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect();
    if st == Storage::Rgba8 {
        return Some(u8s);
    }
    let floats: Vec<u8> = c.iter().flat_map(|p| p.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).collect();
    let rgb: Vec<u8> = c.iter().flat_map(|p| p[..3].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).collect();
    match st {
        Storage::R8 | Storage::Rg8 | Storage::Srgb8A8 => convert(st, RGBA, UNSIGNED_BYTE, &u8s, c.len()),
        Storage::R11G11B10F | Storage::Rgb9E5 => convert(st, RGB, FLOAT, &rgb, c.len()),
        s if s.is_integer() || s.is_depth() => None,
        _ => convert(st, RGBA, FLOAT, &floats, c.len()),
    }
}

fn d3d_format(s: Storage) -> Format {
    match s {
        Storage::Rgba8 => Format::Rgba8,
        Storage::Rgba16F => Format::Rgba16F,
        Storage::Rgba32F => Format::Rgba32F,
        Storage::Depth16 => Format::D16,
        Storage::Depth24Stencil8 => Format::D24S8,
        Storage::Depth32F => Format::D32F,
        Storage::Depth32FStencil8 => Format::D32FS8,
        Storage::Srgb8A8 => Format::Srgb8A8,
        Storage::R8 => Format::R8,
        Storage::Rg8 => Format::Rg8,
        Storage::R8Snorm => Format::R8Snorm,
        Storage::Rg8Snorm => Format::Rg8Snorm,
        Storage::Rgba8Snorm => Format::Rgba8Snorm,
        Storage::R16F => Format::R16F,
        Storage::Rg16F => Format::Rg16F,
        Storage::R32F => Format::R32F,
        Storage::Rg32F => Format::Rg32F,
        Storage::R11G11B10F => Format::R11G11B10F,
        Storage::Rgb10A2 => Format::Rgb10A2,
        Storage::Rgb10A2U => Format::Rgb10A2U,
        Storage::Rgb9E5 => Format::Rgb9E5,
        Storage::R8I => Format::R8I,
        Storage::R8U => Format::R8U,
        Storage::Rg8I => Format::Rg8I,
        Storage::Rg8U => Format::Rg8U,
        Storage::Rgba8I => Format::Rgba8I,
        Storage::Rgba8U => Format::Rgba8U,
        Storage::R16I => Format::R16I,
        Storage::R16U => Format::R16U,
        Storage::Rg16I => Format::Rg16I,
        Storage::Rg16U => Format::Rg16U,
        Storage::Rgba16I => Format::Rgba16I,
        Storage::Rgba16U => Format::Rgba16U,
        Storage::R32I => Format::R32I,
        Storage::R32U => Format::R32U,
        Storage::Rg32I => Format::Rg32I,
        Storage::Rg32U => Format::Rg32U,
        Storage::Rgba32I => Format::Rgba32I,
        Storage::Rgba32U => Format::Rgba32U,
    }
}

fn compare(f: u32) -> Compare {
    match f {
        NEVER => Compare::Never,
        LESS => Compare::Less,
        EQUAL => Compare::Equal,
        LEQUAL => Compare::LessEqual,
        GREATER => Compare::Greater,
        NOTEQUAL => Compare::NotEqual,
        GEQUAL => Compare::GreaterEqual,
        _ => Compare::Always,
    }
}

fn stencil_op(o: u32) -> StencilOp {
    match o {
        ZERO => StencilOp::Zero,
        REPLACE => StencilOp::Replace,
        INCR => StencilOp::IncrSat,
        DECR => StencilOp::DecrSat,
        INVERT => StencilOp::Invert,
        INCR_WRAP => StencilOp::Incr,
        DECR_WRAP => StencilOp::Decr,
        _ => StencilOp::Keep,
    }
}

fn blend_factor(f: u32) -> BlendFactor {
    match f {
        ZERO => BlendFactor::Zero,
        SRC_COLOR => BlendFactor::SrcColor,
        ONE_MINUS_SRC_COLOR => BlendFactor::InvSrcColor,
        DST_COLOR => BlendFactor::DestColor,
        ONE_MINUS_DST_COLOR => BlendFactor::InvDestColor,
        SRC_ALPHA => BlendFactor::SrcAlpha,
        ONE_MINUS_SRC_ALPHA => BlendFactor::InvSrcAlpha,
        DST_ALPHA => BlendFactor::DestAlpha,
        ONE_MINUS_DST_ALPHA => BlendFactor::InvDestAlpha,
        CONSTANT_COLOR | CONSTANT_ALPHA => BlendFactor::Constant,
        ONE_MINUS_CONSTANT_COLOR | ONE_MINUS_CONSTANT_ALPHA => BlendFactor::InvConstant,
        SRC_ALPHA_SATURATE => BlendFactor::SrcAlphaSat,
        _ => BlendFactor::One,
    }
}

fn blend_op(e: u32) -> BlendOp {
    match e {
        FUNC_SUBTRACT => BlendOp::Subtract,
        FUNC_REVERSE_SUBTRACT => BlendOp::RevSubtract,
        MIN_EXT => BlendOp::Min,
        MAX_EXT => BlendOp::Max,
        _ => BlendOp::Add,
    }
}

/// Formato directo de Direct3D para un atributo, o `None` si hay que convertirlo a reales.
fn vertex_format(ty: u32, size: u8, normalized: bool) -> Option<VertexFormat> {
    let f = match (ty, normalized) {
        (FLOAT, _) => VertexFormat::F32(size),
        (rsm_webgl::gl::consts2::HALF_FLOAT, _) => VertexFormat::F16(size),
        (UNSIGNED_BYTE, true) => VertexFormat::U8N(size),
        (BYTE, true) => VertexFormat::I8N(size),
        (UNSIGNED_SHORT, true) => VertexFormat::U16N(size),
        (SHORT, true) => VertexFormat::I16N(size),
        _ => return None,
    };
    f.supported().then_some(f)
}

/// Lee una componente de un atributo como real (con normalizacion de GL).
fn component(data: &[u8], at: usize, ty: u32, normalized: bool) -> f32 {
    let g = |n: usize| data.get(at..at + n);
    match ty {
        FLOAT => g(4).map_or(0.0, |b| f32::from_le_bytes([b[0], b[1], b[2], b[3]])),
        rsm_webgl::gl::consts2::HALF_FLOAT => g(2).map_or(0.0, |b| rsm_webgl::gl::formats2::f16_to_f32(u16::from_le_bytes([b[0], b[1]]))),
        UNSIGNED_BYTE => g(1).map_or(0.0, |b| if normalized { b[0] as f32 / 255.0 } else { b[0] as f32 }),
        BYTE => g(1).map_or(0.0, |b| {
            let v = b[0] as i8 as f32;
            if normalized { (v / 127.0).max(-1.0) } else { v }
        }),
        UNSIGNED_SHORT => g(2).map_or(0.0, |b| {
            let v = u16::from_le_bytes([b[0], b[1]]) as f32;
            if normalized { v / 65535.0 } else { v }
        }),
        SHORT => g(2).map_or(0.0, |b| {
            let v = i16::from_le_bytes([b[0], b[1]]) as f32;
            if normalized { (v / 32767.0).max(-1.0) } else { v }
        }),
        _ => 0.0,
    }
}

const CLEAR_HLSL: &str = r"
cbuffer C : register(b0) { float4 color; float4 depth; };
float4 vs(uint id : SV_VertexID) : SV_Position {
    float2 p = float2((id << 1) & 2, id & 2);
    return float4(p * float2(2, -2) + float2(-1, 1), depth.x, 1);
}
struct O { float4 c0 : SV_Target0; float4 c1 : SV_Target1; float4 c2 : SV_Target2; float4 c3 : SV_Target3;
           float4 c4 : SV_Target4; float4 c5 : SV_Target5; float4 c6 : SV_Target6; float4 c7 : SV_Target7; };
O ps() { O o; o.c0 = color; o.c1 = color; o.c2 = color; o.c3 = color; o.c4 = color; o.c5 = color; o.c6 = color; o.c7 = color; return o; }
";

/// Destino de dibujo resuelto.
struct Target {
    rtvs: Vec<Option<d3d::Rtv>>,
    dsv: Option<d3d::Dsv>,
    w: u32,
    h: u32,
    has_depth: bool,
    has_stencil: bool,
    /// El lienzo por defecto sin alfa: el alfa no se escribe.
    no_alpha: bool,
}

impl Drop for Executor {
    fn drop(&mut self) {
        self.budget.release(self.held.0 + self.held.1);
    }
}

impl Executor {
    pub fn new(driver: Driver) -> std::io::Result<Executor> {
        Executor::with_device(Device::new(driver)?)
    }

    /// Como [`Self::with_device`], contando su memoria de video en `budget`.
    pub fn with_budget(dev: Device, budget: std::sync::Arc<Budget>) -> std::io::Result<Executor> {
        let mut e = Executor::with_device(dev)?;
        e.budget = budget;
        Ok(e)
    }

    /// Sobre un dispositivo ya creado (el de la composicion del proceso de GPU).
    pub fn with_device(dev: Device) -> std::io::Result<Executor> {
        let dr_cb = dev.buffer(16, BufferKind::Constant)?;
        let black = |dev: &Device, kind: usize| -> std::io::Result<GpuTex> {
            let cube = kind == 1;
            let layers = if cube { 6 } else { 1 };
            let tex = dev.texture(TextureDesc {
                array: kind == 3,
                depth: 1,
                three_d: kind == 2,
                width: 1,
                height: 1,
                levels: 1,
                layers,
                cube,
                format: Format::Rgba8,
                render: false,
                sampled: true,
                samples: 1,
            })?;
            for l in 0..layers {
                dev.write_texture(&tex, 0, l, [0, 0, 1, 1], &[0, 0, 0, 255], 4)?;
            }
            let srv = dev.srv(&tex)?;
            Ok(GpuTex { tex, srv: Some(srv), w: 1, h: 1, levels: 1, storage: Storage::Rgba8, cube, layered: kind >= 2 })
        };
        let blacks = (0..4).map(|k| black(&dev, k)).collect::<std::io::Result<Vec<_>>>()?;
        Ok(Executor {
            dev,
            budget: Budget::new(DEFAULT_BUDGET),
            held: (0, 0),
            rejected: false,
            st: State::new(),
            lost: None,
            bufs: HashMap::new(),
            texs: HashMap::new(),
            progs: HashMap::new(),
            default_color: None,
            shown: None,
            default_depth: None,
            dr_cb,
            blacks,
            ubos: HashMap::new(),
            blends: HashMap::new(),
            depths: HashMap::new(),
            rasters: HashMap::new(),
            samplers: HashMap::new(),
            clear: None,
            errors: Vec::new(),
        })
    }

    pub fn state(&self) -> &State {
        &self.st
    }

    pub fn is_lost(&self) -> bool {
        self.lost.is_some()
    }

    /// Ejecuta un bloque de ordenes codificadas.
    pub fn submit(&mut self, bytes: &[u8]) -> Result<(), Lost> {
        if let Some(l) = &self.lost {
            return Err(l.clone());
        }
        let mut r = Reader::new(bytes);
        while !r.done() {
            let res = match r.next_cmd() {
                Ok(c) => self.one(&c),
                Err(_) => {
                    self.rejected = true;
                    lost("orden mal formada")
                }
            };
            if let Err(e) = res {
                self.lost = Some(e.clone());
                return Err(e);
            }
        }
        self.check_device()
    }

    /// Ejecuta ordenes ya decodificadas (por ejemplo, reensambladas de varios mensajes).
    pub fn run_cmds(&mut self, cmds: &[Cmd]) -> Result<(), Lost> {
        if let Some(l) = &self.lost {
            return Err(l.clone());
        }
        for c in cmds {
            if let Err(e) = self.one(c) {
                self.lost = Some(e.clone());
                return Err(e);
            }
        }
        self.check_device()
    }

    /// Marca el contexto perdido por ordenes invalidas (por ejemplo, flujo mal formado).
    pub fn mark_lost(&mut self, why: &str) {
        self.rejected = true;
        self.lost.get_or_insert_with(|| Lost(why.into()));
    }

    /// La perdida fue por ordenes invalidas del renderer.
    pub fn rejected(&self) -> bool {
        self.rejected
    }

    fn check_device(&mut self) -> Result<(), Lost> {
        if self.dev.lost() {
            let e = Lost("dispositivo perdido".into());
            self.lost = Some(e.clone());
            return Err(e);
        }
        Ok(())
    }

    fn one(&mut self, c: &Cmd) -> Result<(), Lost> {
        let info = match self.st.apply(c) {
            Ok(i) => i,
            Err(e) => {
                self.rejected = true;
                return lost(format!("orden invalida del renderer ({e:?}): {}", short(c)));
            }
        };
        for s in self.st.take_freed() {
            self.bufs.remove(&s);
            self.texs.remove(&s);
            self.progs.remove(&s);
        }
        self.run(c, info)
    }

    fn run(&mut self, c: &Cmd, info: Option<DrawInfo>) -> Result<(), Lost> {
        match c {
            Cmd::Init { .. } | Cmd::Resize { .. } => self.resize_default()?,
            Cmd::BufferData { target, data, size, .. } => {
                let b = self.bound_buffer(*target);
                let Some((serial, _)) = b else { return Ok(()) };
                let g = self.bufs.entry(serial).or_insert_with(|| GpuBuf { data: Vec::new(), vb: None, ib: None, vb_dirty: true, ib_dirty: true });
                g.data = data.clone().unwrap_or_else(|| vec![0; *size as usize]);
                g.vb = None;
                g.ib = None;
                g.vb_dirty = true;
                g.ib_dirty = true;
            }
            Cmd::BufferSubData { target, offset, data } => {
                let Some((serial, _)) = self.bound_buffer(*target) else { return Ok(()) };
                if let Some(g) = self.bufs.get_mut(&serial) {
                    let end = *offset as usize + data.len();
                    if end <= g.data.len() {
                        g.data[*offset as usize..end].copy_from_slice(data);
                        g.vb_dirty = true;
                        g.ib_dirty = true;
                    }
                }
            }
            Cmd::V2(c2) => self.run_v2(c2)?,
            Cmd::TexImage2D { target, level, width, height, format, ty, data, .. } if self.st.exts.webgl2 => {
                self.upload_v2(*target, *level as u32, [0, 0, 0], [*width as u32, *height as u32, 1], *format, *ty, data.as_deref(), true)?;
            }
            Cmd::TexSubImage2D { target, level, x, y, width, height, format, ty, data } if self.st.exts.webgl2 => {
                self.upload_v2(*target, *level as u32, [*x as u32, *y as u32, 0], [*width as u32, *height as u32, 1], *format, *ty, Some(data), false)?;
            }
            Cmd::TexImage2D { target, level, width, height, format, ty, data, .. } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
                let serial = tex.borrow().track.serial;
                let bytes = match data {
                    Some(d) => formats::to_storage(*format, *ty, d, *width as u32, *height as u32),
                    None => formats::zeros(*format, *ty, *width as u32, *height as u32),
                };
                if let Some(b) = bytes {
                    self.write_level(serial, *level as u32, face(*target), [0, 0, *width as u32, *height as u32], &b)?;
                }
            }
            Cmd::TexSubImage2D { target, level, x, y, width, height, format, ty, data } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
                let serial = tex.borrow().track.serial;
                if let Some(b) = formats::to_storage(*format, *ty, data, *width as u32, *height as u32) {
                    self.write_level(serial, *level as u32, face(*target), [*x as u32, *y as u32, *width as u32, *height as u32], &b)?;
                }
            }
            Cmd::CopyTexImage2D { target, level, x, y, width, height, .. } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
                let serial = tex.borrow().track.serial;
                let z = vec![0u8; *width as usize * *height as usize * 4];
                self.write_level(serial, *level as u32, face(*target), [0, 0, *width as u32, *height as u32], &z)?;
                self.copy_from_read(serial, *level as u32, face(*target), 0, 0, *x, *y, *width, *height)?;
            }
            Cmd::CopyTexSubImage2D { target, level, xoff, yoff, x, y, width, height } => {
                let tex = self.image_tex(*target);
                self.ensure_texture(&tex)?;
                let serial = tex.borrow().track.serial;
                self.copy_from_read(serial, *level as u32, face(*target), *xoff, *yoff, *x, *y, *width, *height)?;
            }
            Cmd::GenerateMipmap(target) => {
                let tex = self.st.tex_slot(*target).ok().and_then(|slot| self.st.units[self.st.active_unit as usize][slot].clone());
                if let Some(t) = tex {
                    self.ensure_texture(&t)?;
                    let serial = t.borrow().track.serial;
                    if let Some(g) = self.texs.get(&serial)
                        && g.levels > 1
                        && let Some(srv) = &g.srv
                    {
                        io(self.dev.generate_mips(&g.tex, srv))?;
                    }
                }
            }
            Cmd::RenderbufferStorage { .. } => {
                let Some(rb) = self.st.renderbuffer.clone() else { return Ok(()) };
                let r = rb.borrow();
                let serial = r.track.serial;
                self.texs.remove(&serial);
                let st = r.storage;
                if r.w > 0 && r.h > 0 {
                    let tex = io(self.dev.texture(TextureDesc {
                        array: false,
                        depth: 1,
                        three_d: false,
                        width: r.w,
                        height: r.h,
                        levels: 1,
                        layers: 1,
                        cube: false,
                        format: d3d_format(st),
                        render: true,
                        sampled: !st_is_depth(st),
                        samples: 1,
                    }))?;
                    let srv = if st_is_depth(st) { None } else { Some(io(self.dev.srv(&tex))?) };
                    self.texs.insert(serial, GpuTex { tex, srv, w: r.w, h: r.h, levels: 1, storage: st, cube: false, layered: false });
                }
            }
            Cmd::FramebufferTexture2D { .. } => {
                if let Some(fb) = self.st.framebuffer.clone() {
                    let texs: Vec<_> = fb
                        .borrow()
                        .att
                        .iter()
                        .flatten()
                        .filter_map(|a| if let Attachment::Texture { tex, .. } = a { Some(tex.clone()) } else { None })
                        .collect();
                    for t in texs {
                        self.ensure_texture(&t)?;
                    }
                }
            }
            Cmd::Clear(mask) => self.clear(*mask)?,
            Cmd::DrawArrays { mode, first, count, .. } => {
                if let Some(i) = info {
                    self.draw(*mode, i, None, *first as u32, *count as u32)?;
                }
            }
            Cmd::DrawElements { mode, count, ty, offset, .. } => {
                if let Some(i) = info {
                    self.draw(*mode, i, Some((*ty, *offset as u32)), 0, *count as u32)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn bound_buffer(&self, target: u32) -> Option<(u64, u32)> {
        let b = match target {
            ARRAY_BUFFER => self.st.array_buffer.clone(),
            ELEMENT_ARRAY_BUFFER => self.st.current_vao().borrow().element.clone(),
            t => self.st.v2.bound.get(&t).cloned(),
        }?;
        let bb = b.borrow();
        Some((bb.track.serial, bb.size))
    }

    fn image_tex(&self, target: u32) -> rsm_webgl::gl::Shared<TextureObj> {
        let slot = match target {
            TEXTURE_2D => 0,
            rsm_webgl::gl::consts2::TEXTURE_3D => 2,
            rsm_webgl::gl::consts2::TEXTURE_2D_ARRAY => 3,
            _ => 1,
        };
        self.st.units[self.st.active_unit as usize][slot].clone().expect("validado: hay textura enlazada")
    }

    /// Crea (o recrea) la textura de Direct3D segun su nivel base.
    fn ensure_texture(&mut self, t: &rsm_webgl::gl::Shared<TextureObj>) -> Result<(), Lost> {
        use rsm_webgl::gl::consts2::{TEXTURE_2D_ARRAY, TEXTURE_3D};
        let tt = t.borrow();
        let serial = tt.track.serial;
        let Some(b) = tt.base() else { return Ok(()) };
        if b.w == 0 || b.h == 0 || b.d == 0 {
            self.texs.remove(&serial);
            return Ok(());
        }
        let storage = b.storage;
        let cube = tt.faces() == 6;
        let three_d = tt.target == Some(TEXTURE_3D);
        let array = tt.target == Some(TEXTURE_2D_ARRAY);
        let side = if three_d { b.w.max(b.h).max(b.d) } else { b.w.max(b.h) };
        let full = 32 - side.leading_zeros();
        let levels = match tt.immutable {
            Some(n) => n.min(full),
            None if self.st.exts.webgl2 => full,
            None if b.w.is_power_of_two() && b.h.is_power_of_two() && !st_is_depth(storage) => full,
            None => 1,
        };
        let layered = three_d || array;
        if let Some(g) = self.texs.get(&serial) {
            let d = g.tex.desc();
            let same_d = if three_d {
                d.depth == b.d
            } else if array {
                d.layers == b.d
            } else {
                true
            };
            if g.w == b.w && g.h == b.h && g.storage == storage && g.cube == cube && g.layered == layered && g.levels == levels && same_d {
                return Ok(());
            }
        }
        if cube && b.w != b.h {
            return Ok(());
        }
        let tex = io(self.dev.texture(TextureDesc {
            array,
            depth: if three_d { b.d } else { 1 },
            three_d,
            width: b.w,
            height: b.h,
            levels,
            layers: if cube {
                6
            } else if array {
                b.d
            } else {
                1
            },
            cube,
            format: d3d_format(storage),
            render: true,
            sampled: true,
            samples: 1,
        }))?;
        let srv = Some(io(self.dev.srv(&tex))?);
        self.texs.insert(serial, GpuTex { tex, srv, w: b.w, h: b.h, levels, storage, cube, layered });
        Ok(())
    }

    fn write_level(&mut self, serial: u64, level: u32, face: u32, rect: [u32; 4], data: &[u8]) -> Result<(), Lost> {
        let Some(g) = self.texs.get(&serial) else { return Ok(()) };
        if level >= g.levels || st_is_depth(g.storage) {
            return Ok(());
        }
        let (lw, lh) = ((g.w >> level).max(1), (g.h >> level).max(1));
        if rect[0] + rect[2] > lw || rect[1] + rect[3] > lh || rect[2] == 0 || rect[3] == 0 {
            return Ok(());
        }
        let pitch = rect[2] * g.storage.bytes();
        io(self.dev.write_texture(&g.tex, level, if g.cube || g.layered { face } else { 0 }, rect, data, pitch))
    }

    #[allow(clippy::too_many_arguments)]
    fn copy_from_read(&mut self, serial: u64, level: u32, face: u32, dx: i32, dy: i32, x: i32, y: i32, w: i32, h: i32) -> Result<(), Lost> {
        let (sw, sh) = self.st.read_size();
        // Recorte del rectangulo de origen al destino de lectura.
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x as i64 + w as i64).min(sw as i64) as i32;
        let y1 = (y as i64 + h as i64).min(sh as i64) as i32;
        if x1 <= x0 || y1 <= y0 {
            return Ok(());
        }
        let Some((src_serial, src_level, src_layer)) = self.read_source() else { return Ok(()) };
        // Formato base del nivel de destino (luminancia, alfa, RGB... se guardan ensanchados).
        let base = self
            .st
            .textures
            .values()
            .find(|t| t.borrow().track.serial == serial)
            .and_then(|t| t.borrow().levels.get(level as usize).and_then(|l| l[if face < 6 { face as usize } else { 0 }].or(l[0])).map(|l| l.format));
        let (dst, src) = (self.texs.get(&serial), self.texture_by_serial(src_serial));
        let (Some(dst), Some(src)) = (dst, src) else { return Ok(()) };
        if level >= dst.levels {
            return Ok(());
        }
        let layer = if dst.cube || dst.layered { face } else { 0 };
        let (dx, dy) = ((dx + x0 - x) as u32, (dy + y0 - y) as u32);
        let rect = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
        let direct = dst.storage == Storage::Rgba8 && src.desc().format == Format::Rgba8 && matches!(base, Some(RGBA) | None);
        if !direct {
            // Por la CPU: se lee, se pasa a RGBA, se aplica el formato base y se guarda.
            let Ok(px) = self.dev.read_texture(src, src_level, src_layer, rect) else { return Ok(()) };
            let Some(rgba) = texels_to_rgba(src.desc().format, &px) else { return Ok(()) };
            let rgba: Vec<[f32; 4]> = rgba.into_iter().map(|c| base_swizzle(base.unwrap_or(RGBA), c)).collect();
            let Some(bytes) = rgba_to_storage(dst.storage, &rgba) else { return Ok(()) };
            let pitch = rect[2] * dst.storage.bytes();
            let _ = self.dev.write_texture(&dst.tex, level, layer, [dx, dy, rect[2], rect[3]], &bytes, pitch);
            return Ok(());
        }
        let _ = io(self.dev.copy_region(&dst.tex, level, layer, dx, dy, src, src_level, src_layer, rect));
        Ok(())
    }

    fn texture_by_serial(&self, s: u64) -> Option<&d3d::Texture> {
        if s == 0 {
            return self.default_color.as_ref().map(|t| &t.tex);
        }
        self.texs.get(&s).map(|t| &t.tex)
    }

    /// Textura de lectura (color 0): serie (0 = lienzo por defecto), nivel y capa.
    fn read_source(&self) -> Option<(u64, u32, u32)> {
        match &self.st.read_framebuffer {
            None => Some((0, 0, 0)),
            Some(fb) => match fb.borrow().att[self.st.fb_read_index(&fb.borrow())?].as_ref()? {
                Attachment::Texture { tex, target, level, layer } => Some((
                    tex.borrow().track.serial,
                    *level,
                    if *target == TEXTURE_2D || (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(target) { face(*target) } else { *layer },
                )),
                Attachment::Renderbuffer(r) => Some((r.borrow().track.serial, 0, 0)),
            },
        }
    }

    fn resize_default(&mut self) -> Result<(), Lost> {
        let (w, h) = (self.st.width, self.st.height);
        self.default_color = None;
        self.default_depth = None;
        // La imagen presentada era del tamano anterior: ya no es lo que se ve.
        self.drop_shown();
        self.budget.release(std::mem::take(&mut self.held.0));
        if w == 0 || h == 0 {
            return Ok(());
        }
        let tex = io(self.dev.texture(TextureDesc {
            array: false,
            depth: 1,
            three_d: false,
            width: w,
            height: h,
            levels: 1,
            layers: 1,
            cube: false,
            format: Format::Rgba8,
            render: true,
            sampled: true,
            samples: 1,
        }))?;
        if !self.st.attrs.alpha {
            let rtv = io(self.dev.rtv(&tex, 0, 0))?;
            self.dev.clear(&rtv, [0.0, 0.0, 0.0, 1.0]);
        }
        self.default_color = Some(GpuTex { tex, srv: None, w, h, levels: 1, storage: Storage::Rgba8, cube: false, layered: false });
        self.held.0 = u64::from(w) * u64::from(h) * 4;
        self.budget.charge(self.held.0);
        if self.st.attrs.depth || self.st.attrs.stencil {
            self.default_depth = Some(io(self.dev.texture(TextureDesc {
                array: false,
                depth: 1,
                three_d: false,
                width: w,
                height: h,
                levels: 1,
                layers: 1,
                cube: false,
                format: Format::D24S8,
                render: true,
                sampled: false,
                samples: 1,
            }))?);
        }
        Ok(())
    }

    fn target(&mut self) -> Result<Option<Target>, Lost> {
        match self.st.framebuffer.clone() {
            None => {
                let Some(c) = &self.default_color else { return Ok(None) };
                let rtv = if self.st.default_draw_buffer == NONE { None } else { Some(io(self.dev.rtv(&c.tex, 0, 0))?) };
                let dsv = match &self.default_depth {
                    Some(d) => Some(io(self.dev.dsv(d, 0, 0))?),
                    None => None,
                };
                Ok(Some(Target {
                    rtvs: vec![rtv],
                    dsv,
                    w: c.w,
                    h: c.h,
                    has_depth: self.st.attrs.depth,
                    has_stencil: self.st.attrs.stencil,
                    no_alpha: !self.st.attrs.alpha,
                }))
            }
            Some(fb) => {
                let f = fb.borrow();
                let (w, h) = self.st.target_size();
                if w == 0 || h == 0 {
                    return Ok(None);
                }
                let mut rtvs = Vec::new();
                let ncolor = if self.st.exts.draw_buffers { 8 } else { 1 };
                for i in 0..ncolor {
                    let att = if f.draw_buffers[i] == NONE { None } else { f.att[i].as_ref() };
                    let v = match att {
                        Some(a) => self.view_rtv(a)?,
                        None => None,
                    };
                    rtvs.push(v);
                }
                while rtvs.len() > 1 && rtvs.last().is_some_and(|r| r.is_none()) {
                    rtvs.pop();
                }
                let ds = f.att[rsm_webgl::gl::ATT_DEPTH_STENCIL]
                    .as_ref()
                    .or(f.att[rsm_webgl::gl::ATT_DEPTH].as_ref())
                    .or(f.att[rsm_webgl::gl::ATT_STENCIL].as_ref());
                let mut dsv = None;
                let (mut has_depth, mut has_stencil) = (false, false);
                if let Some(a) = ds {
                    let serial = a.serial();
                    let (level, layer) = match a {
                        Attachment::Texture { target, level, layer, .. } => (*level, if is_cube_face(*target) { face(*target) } else { *layer }),
                        Attachment::Renderbuffer(_) => (0, 0),
                    };
                    if let Some(g) = self.texs.get(&serial)
                        && st_is_depth(g.storage)
                        && level < g.levels
                    {
                        dsv = Some(io(self.dev.dsv(&g.tex, level, if g.cube || g.layered { layer } else { 0 }))?);
                        let both = f.att[rsm_webgl::gl::ATT_DEPTH_STENCIL].is_some();
                        has_depth = both || f.att[rsm_webgl::gl::ATT_DEPTH].is_some();
                        has_stencil = (both || f.att[rsm_webgl::gl::ATT_STENCIL].is_some()) && g.storage.has_stencil();
                    }
                }
                Ok(Some(Target { rtvs, dsv, w, h, has_depth, has_stencil, no_alpha: false }))
            }
        }
    }

    fn view_rtv(&mut self, a: &Attachment) -> Result<Option<d3d::Rtv>, Lost> {
        let (serial, level, layer) = match a {
            Attachment::Texture { tex, target, level, layer } => {
                self.ensure_texture(tex)?;
                (tex.borrow().track.serial, *level, if *target == TEXTURE_2D || is_cube_face(*target) { face(*target) } else { *layer })
            }
            Attachment::Renderbuffer(r) => (r.borrow().track.serial, 0, 0),
        };
        let Some(g) = self.texs.get(&serial) else { return Ok(None) };
        if st_is_depth(g.storage) || level >= g.levels {
            return Ok(None);
        }
        Ok(Some(io(self.dev.rtv(&g.tex, level, if g.cube || g.layered { layer } else { 0 }))?))
    }

    fn blend_state(&mut self, descs: Vec<BlendDesc>) -> Result<&d3d::BlendState, Lost> {
        if !self.blends.contains_key(&descs) {
            if self.blends.len() > 4096 {
                self.blends.clear();
            }
            let s = io(self.dev.blend_state(&descs))?;
            self.blends.insert(descs.clone(), s);
        }
        Ok(&self.blends[&descs])
    }

    fn clear(&mut self, mask: u32) -> Result<(), Lost> {
        let Some(t) = self.target()? else { return Ok(()) };
        let st = &self.st;
        let (scissor_test, scissor, depth_mask, swm, clear_stencil, clear_depth) =
            (st.caps.scissor_test, st.scissor, st.depth_mask, st.stencil[0].write_mask, st.clear_stencil, st.clear_depth);
        let color = mask & COLOR_BUFFER_BIT != 0;
        let depth = mask & DEPTH_BUFFER_BIT != 0 && t.has_depth;
        let stencil = mask & STENCIL_BUFFER_BIT != 0 && t.has_stencil;
        let full = !st.caps.scissor_test
            || (st.scissor[0] <= 0
                && st.scissor[1] <= 0
                && st.scissor[0] as i64 + st.scissor[2] as i64 >= t.w as i64
                && st.scissor[1] as i64 + st.scissor[3] as i64 >= t.h as i64);
        let cm = st.color_mask;
        let mut cc = st.clear_color;
        if t.no_alpha {
            cc[3] = 1.0;
        }
        let color_full = cm[0] && cm[1] && cm[2] && (cm[3] || t.no_alpha);
        let stencil_full = st.stencil[0].write_mask & 0xff == 0xff;
        if full && (!color || color_full) && (!depth || st.depth_mask) && (!stencil || stencil_full) {
            if color {
                for r in t.rtvs.iter().flatten() {
                    self.dev.clear(r, cc);
                }
            }
            if let Some(d) = &t.dsv {
                self.dev.clear_depth(d, (depth && st.depth_mask).then_some(st.clear_depth), stencil.then_some(st.clear_stencil as u8));
            }
            return Ok(());
        }
        // Con tijera o mascaras: un triangulo que cubre el destino.
        if self.clear.is_none() {
            let vs = d3d::compile(CLEAR_HLSL, "vs", d3d::Stage::Vertex).map_err(Lost)?;
            let ps = d3d::compile(CLEAR_HLSL, "ps", d3d::Stage::Pixel).map_err(Lost)?;
            let cb = io(self.dev.buffer(32, BufferKind::Constant))?;
            self.clear = Some(ClearProg { vs: io(self.dev.vertex_shader(&vs))?, ps: io(self.dev.pixel_shader(&ps))?, cb });
        }
        let mut cbd = Vec::with_capacity(32);
        for v in cc.iter().chain(&[clear_depth, 0.0, 0.0, 0.0]) {
            cbd.extend_from_slice(&v.to_le_bytes());
        }
        let mask_bits = if color { (cm[0] as u8) | (cm[1] as u8) << 1 | (cm[2] as u8) << 2 | ((cm[3] && !t.no_alpha) as u8) << 3 } else { 0 };
        let bd = BlendDesc {
            enable: false,
            src: BlendFactor::One,
            dst: BlendFactor::Zero,
            op: BlendOp::Add,
            src_a: BlendFactor::One,
            dst_a: BlendFactor::Zero,
            op_a: BlendOp::Add,
            mask: mask_bits,
        };
        let n = t.rtvs.len().max(1);
        self.blend_state(vec![bd; n])?;
        let keep = StencilFace {
            fail: StencilOp::Keep,
            depth_fail: StencilOp::Keep,
            pass: if stencil { StencilOp::Replace } else { StencilOp::Keep },
            func: Compare::Always,
        };
        let dd = DepthDesc {
            depth_test: depth,
            depth_write: depth && depth_mask,
            depth_func: Compare::Always,
            stencil,
            read_mask: 0xff,
            write_mask: swm as u8,
            front: keep,
            back: keep,
        };
        let ds = self.depth_state(dd)?;
        let rs = self.raster_state(Cull::None, false, 0, 0.0, scissor_test)?;
        let cp = self.clear.as_ref().expect("creado");
        io(self.dev.write_buffer(&cp.cb, 0, &cbd))?;
        let rtv_refs: Vec<Option<&d3d::Rtv>> = t.rtvs.iter().map(|r| if color { r.as_ref() } else { None }).collect();
        let draw = d3d::Draw {
            rtvs: &rtv_refs,
            dsv: t.dsv.as_ref(),
            viewport: [0.0, 0.0, t.w as f32, t.h as f32, 0.0, 1.0],
            scissor,
            blend: &self.blends[&vec![bd; n]],
            blend_factor: [0.0; 4],
            depth: &self.depths[&ds],
            stencil_ref: clear_stencil as u32,
            raster: &self.rasters[&rs],
            vs: &cp.vs,
            ps: &cp.ps,
            layout: None,
            cbuffers: &[Some(&cp.cb)],
            ps_cbuffers: &[Some(&cp.cb)],
            vs_textures: &[],
            ps_textures: &[],
            vertex_buffers: &[],
            stream_out: None,
            index: None,
            topology: Topology::Triangles,
            call: Call::Draw { count: 3, first: 0, instances: 1 },
        };
        io(self.dev.draw(&draw))
    }

    fn depth_state(&mut self, d: DepthDesc) -> Result<DepthDesc, Lost> {
        if !self.depths.contains_key(&d) {
            if self.depths.len() > 4096 {
                self.depths.clear();
            }
            let s = io(self.dev.depth_state(&d))?;
            self.depths.insert(d, s);
        }
        Ok(d)
    }

    fn raster_state(&mut self, cull: Cull, front_ccw: bool, bias: i32, slope: f32, scissor: bool) -> Result<(Cull, bool, i32, u32, bool), Lost> {
        let key = (cull, front_ccw, bias, slope.to_bits(), scissor);
        if !self.rasters.contains_key(&key) {
            if self.rasters.len() > 4096 {
                self.rasters.clear();
            }
            let s = io(self.dev.raster_state(&RasterDesc { cull, front_ccw, depth_bias: bias, slope_bias: slope, scissor, multisample: false }))?;
            self.rasters.insert(key, s);
        }
        Ok(key)
    }

    /// Muestreador de una textura: el de la unidad (`bindSampler`) si hay, si no sus
    /// parametros. `shadow`: muestreador de sombra (comparacion).
    fn sampler_for(&mut self, t: &TextureObj, unit: Option<usize>, levels: u32, shadow: bool) -> Result<SamplerKey, Lost> {
        let so = unit.and_then(|u| self.st.v2.unit_samplers.get(u).cloned().flatten());
        let (min_f, mag_f, wraps, min_lod, max_lod, cfunc) = match &so {
            Some(s) => {
                let s = s.borrow();
                (s.min_filter, s.mag_filter, [s.wrap_s, s.wrap_t, s.wrap_r], s.min_lod, s.max_lod, s.compare_func)
            }
            None => (t.min_filter, t.mag_filter, [t.wrap_s, t.wrap_t, t.wrap_r], t.min_lod, t.max_lod, t.compare_func),
        };
        let lo = min_lod.max(0.0).max(t.base_level as f32).min(levels.saturating_sub(1) as f32);
        let hi = max_lod.min(t.max_level as f32).min(levels.saturating_sub(1) as f32).max(lo);
        let compare_key = if shadow { cfunc } else { 0 };
        let key: SamplerKey = (min_f, mag_f, wraps, t.anisotropy.to_bits(), levels, compare_key, lo.to_bits(), hi.to_bits());
        if !self.samplers.contains_key(&key) {
            let (min_linear, mip) = match min_f {
                NEAREST => (false, None),
                LINEAR => (true, None),
                NEAREST_MIPMAP_NEAREST => (false, Some(false)),
                LINEAR_MIPMAP_NEAREST => (true, Some(false)),
                NEAREST_MIPMAP_LINEAR => (false, Some(true)),
                _ => (true, Some(true)),
            };
            let addr = |w: u32| match w {
                REPEAT => Address::Wrap,
                MIRRORED_REPEAT => Address::Mirror,
                _ => Address::Clamp,
            };
            let d = SamplerDesc {
                min_linear,
                mag_linear: mag_f == LINEAR,
                mip_linear: mip,
                address: [addr(wraps[0]), addr(wraps[1]), addr(wraps[2])],
                anisotropy: t.anisotropy as u32,
                min_lod: lo,
                max_lod: hi,
                compare: shadow.then(|| compare(cfunc)),
            };
            let s = io(self.dev.sampler(&d))?;
            if self.samplers.len() > 4096 {
                self.samplers.clear();
            }
            self.samplers.insert(key, s);
        }
        Ok(key)
    }

    fn program(&mut self, lp: &LinkedProgram) -> Result<bool, Lost> {
        if let Some(p) = self.progs.get(&lp.serial) {
            return Ok(p.is_some());
        }
        let built = (|| -> Result<GpuProg, String> {
            let out = hlsl::emit(&lp.prog)?;
            let vs = d3d::compile(&out.vs, hlsl::VS_ENTRY, d3d::Stage::Vertex)?;
            let ps = d3d::compile(&out.ps, hlsl::PS_ENTRY, d3d::Stage::Pixel)?;
            let vs = self.dev.vertex_shader(&vs).map_err(|e| e.to_string())?;
            let ps = self.dev.pixel_shader(&ps).map_err(|e| e.to_string())?;
            let cb = self.dev.buffer(lp.prog.regs.max(1) * 16, BufferKind::Constant).map_err(|e| e.to_string())?;
            Ok(GpuProg { vs, ps, cb, cb_version: None, layouts: HashMap::new(), stream_out: HashMap::new() })
        })();
        let ok = match built {
            Ok(p) => Some(p),
            Err(e) => {
                if self.errors.len() < 64 {
                    self.errors.push(e);
                }
                None
            }
        };
        let r = ok.is_some();
        self.progs.insert(lp.serial, ok);
        Ok(r)
    }

    fn gpu_buffer(&mut self, serial: u64, index: bool) -> Result<Option<&d3d::Buffer>, Lost> {
        let Some(g) = self.bufs.get_mut(&serial) else { return Ok(None) };
        if g.data.is_empty() {
            return Ok(None);
        }
        let (slot, dirty, kind) = if index { (&mut g.ib, &mut g.ib_dirty, BufferKind::Index) } else { (&mut g.vb, &mut g.vb_dirty, BufferKind::Vertex) };
        if slot.is_none() {
            *slot = Some(io(self.dev.buffer(g.data.len() as u32, kind))?);
            *dirty = true;
        }
        if *dirty {
            let b = slot.as_ref().expect("creado");
            let mut padded = g.data.clone();
            padded.resize(b.size() as usize, 0);
            io(self.dev.write_buffer(b, 0, &padded))?;
            *dirty = false;
        }
        Ok(slot.as_ref())
    }

    fn draw(&mut self, mode: u32, info: DrawInfo, elements: Option<(u32, u32)>, first: u32, count: u32) -> Result<(), Lost> {
        let Some((lo, hi)) = info.vertices else { return Ok(()) };
        let _ = lo;
        // Sin rasterizar: solo hay algo que hacer si se captura.
        let mut raster = !self.st.caps.rasterizer_discard;
        if !raster && info.tf.is_none() {
            return Ok(());
        }
        let Some(l) = self.st.current_linked() else { return Ok(()) };
        let lp = l.borrow();
        if !self.program(&lp)? {
            return Ok(());
        }
        let ubo_slots = self.update_ubos(&lp)?;
        let Some(t) = self.target()? else { return Ok(()) };
        let st = &self.st;
        // Cara a eliminar.
        let tri = matches!(mode, TRIANGLES | TRIANGLE_STRIP | TRIANGLE_FAN);
        let cull = if st.caps.cull_face {
            match st.cull_face {
                FRONT => Cull::Front,
                BACK => Cull::Back,
                // Las dos caras: no se ve nada, pero la captura ocurre antes.
                _ if tri && info.tf.is_none() => return Ok(()),
                _ if tri => {
                    raster = false;
                    Cull::None
                }
                _ => Cull::None,
            }
        } else {
            Cull::None
        };
        // Atributos.
        let prog = lp.prog.clone();
        let vao = st.current_vao();
        let v = vao.borrow();
        let mut elems: Vec<(u32, VertexFormat, u32)> = Vec::new();
        enum Src {
            Buf(u64, u32, u32),
            Temp(Vec<u8>, u32),
            Generic(u32),
        }
        let mut sources: Vec<(u32, Src)> = Vec::new();
        for a in &prog.attribs {
            let span = match a.var.ty.kind {
                Kind::Mat(c, _) => c as u32,
                _ => 1,
            };
            for loc in a.location..a.location + span {
                let at = &v.attribs[loc as usize];
                if !at.enabled {
                    let f = match a.var.ty.scalar() {
                        Some(rsm_webgl::glsl::ir::Scalar::Int) => VertexFormat::I32(4),
                        Some(rsm_webgl::glsl::ir::Scalar::Uint) => VertexFormat::U32(4),
                        _ => VertexFormat::F32(4),
                    };
                    elems.push((loc, f, 0));
                    sources.push((loc, Src::Generic(loc)));
                    continue;
                }
                let Some(b) = &at.buffer else { return Ok(()) };
                let serial = b.borrow().track.serial;
                if at.integer {
                    let (f, conv) = v2::int_vertex_format(at.ty, at.size);
                    if !conv {
                        elems.push((loc, f, at.divisor));
                        sources.push((loc, Src::Buf(serial, at.eff_stride(), at.offset)));
                    } else {
                        let n = (info.instances.max(1) - 1).checked_div(at.divisor).map_or(hi + 1, |k| k + 1);
                        let data = self.bufs.get(&serial).map(|g| g.data.as_slice()).unwrap_or(&[]);
                        let out = v2::widen_ints(data, at.offset as usize, at.eff_stride() as usize, at.ty, at.size as usize, n as usize);
                        elems.push((loc, f, at.divisor));
                        sources.push((loc, Src::Temp(out, at.size as u32 * 4)));
                    }
                    continue;
                }
                match vertex_format(at.ty, at.size, at.normalized) {
                    Some(f) => {
                        elems.push((loc, f, at.divisor));
                        sources.push((loc, Src::Buf(serial, at.eff_stride(), at.offset)));
                    }
                    None => {
                        // Conversion a reales del rango que se lee.
                        let n = (info.instances.max(1) - 1).checked_div(at.divisor).map_or(hi + 1, |k| k + 1);
                        let data = self.bufs.get(&serial).map(|g| g.data.as_slice()).unwrap_or(&[]);
                        let tb = rsm_webgl::gl::type_bytes(at.ty) as usize;
                        let mut out = Vec::with_capacity(n as usize * at.size as usize * 4);
                        for i in 0..n as usize {
                            let base = at.offset as usize + i * at.eff_stride() as usize;
                            for c in 0..at.size as usize {
                                out.extend_from_slice(&component(data, base + c * tb, at.ty, at.normalized).to_le_bytes());
                            }
                        }
                        elems.push((loc, VertexFormat::F32(at.size), at.divisor));
                        sources.push((loc, Src::Temp(out, at.size as u32 * 4)));
                    }
                }
            }
        }
        let generic_bytes: Vec<u8> = st.generic.iter().flatten().flat_map(|f| f.to_le_bytes()).collect();
        drop(v);
        // Indices y topologia.
        let mut topology = match mode {
            POINTS => Topology::Points,
            LINES => Topology::Lines,
            LINE_STRIP | LINE_LOOP => Topology::LineStrip,
            TRIANGLE_STRIP => Topology::TriangleStrip,
            _ => Topology::Triangles,
        };
        let mut temp_index: Option<(Vec<u8>, bool)> = None;
        let mut index_src: Option<(u64, bool, u32)> = None;
        let mut call = Call::Draw { count, first, instances: info.instances };
        let source_indices = |me: &Self| -> Vec<u32> {
            match elements {
                None => (first..first + count).collect(),
                Some((ty, off)) => {
                    let eb = me.st.current_vao().borrow().element.clone();
                    let Some(eb) = eb else { return Vec::new() };
                    let serial = eb.borrow().track.serial;
                    let data = me.bufs.get(&serial).map(|g| g.data.as_slice()).unwrap_or(&[]);
                    let tb = rsm_webgl::gl::type_bytes(ty) as usize;
                    (0..count as usize)
                        .map(|i| {
                            let p = off as usize + i * tb;
                            match tb {
                                1 => data.get(p).copied().unwrap_or(0) as u32,
                                2 => data.get(p..p + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]) as u32),
                                _ => data.get(p..p + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])),
                            }
                        })
                        .collect()
                }
            }
        };
        if mode == TRIANGLE_FAN || mode == LINE_LOOP {
            let src = source_indices(self);
            let mut list: Vec<u32> = Vec::new();
            if mode == TRIANGLE_FAN {
                for i in 1..src.len().saturating_sub(1) {
                    list.extend_from_slice(&[src[0], src[i], src[i + 1]]);
                }
                topology = Topology::Triangles;
            } else {
                list.extend_from_slice(&src);
                if let Some(f) = src.first()
                    && src.len() > 1
                {
                    list.push(*f);
                }
            }
            if list.is_empty() {
                return Ok(());
            }
            call = Call::Indexed { count: list.len() as u32, first: 0, instances: info.instances };
            temp_index = Some((list.iter().flat_map(|x| x.to_le_bytes()).collect(), true));
        } else if let Some((ty, off)) = elements {
            if ty == UNSIGNED_BYTE {
                let src = source_indices(self);
                temp_index = Some((src.iter().flat_map(|x| (*x as u16).to_le_bytes()).collect(), false));
                call = Call::Indexed { count, first: 0, instances: info.instances };
            } else {
                let eb = self.st.current_vao().borrow().element.clone();
                let Some(eb) = eb else { return Ok(()) };
                let serial = eb.borrow().track.serial;
                index_src = Some((serial, ty == UNSIGNED_INT, off));
                call = Call::Indexed { count, first: 0, instances: info.instances };
            }
        }
        // Buffers de Direct3D (creados antes de tomar referencias).
        let mut temps: Vec<d3d::Buffer> = Vec::new();
        let generic_buf = io(self.dev.buffer(generic_bytes.len() as u32, BufferKind::Vertex))?;
        io(self.dev.write_buffer(&generic_buf, 0, &generic_bytes))?;
        for (_, s) in &sources {
            match s {
                Src::Buf(serial, ..) => {
                    self.gpu_buffer(*serial, false)?;
                }
                Src::Temp(d, _) => {
                    let b = io(self.dev.buffer(d.len().max(4) as u32, BufferKind::Vertex))?;
                    let mut pd = d.clone();
                    pd.resize(b.size() as usize, 0);
                    io(self.dev.write_buffer(&b, 0, &pd))?;
                    temps.push(b);
                }
                Src::Generic(_) => {}
            }
        }
        let temp_ib = match &temp_index {
            Some((d, _)) => {
                let b = io(self.dev.buffer(d.len().max(4) as u32, BufferKind::Index))?;
                let mut pd = d.clone();
                pd.resize(b.size() as usize, 0);
                io(self.dev.write_buffer(&b, 0, &pd))?;
                Some(b)
            }
            None => None,
        };
        if let Some((serial, ..)) = index_src {
            self.gpu_buffer(serial, true)?;
        }
        // Estados.
        let st = &self.st;
        let n_rt = t.rtvs.len().max(1);
        let mut mask = (st.color_mask[0] as u8) | (st.color_mask[1] as u8) << 1 | (st.color_mask[2] as u8) << 2 | (st.color_mask[3] as u8) << 3;
        if t.no_alpha {
            mask &= 0x7;
        }
        let bd = BlendDesc {
            enable: st.caps.blend,
            src: blend_factor(st.blend_func[0]),
            dst: blend_factor(st.blend_func[1]),
            op: blend_op(st.blend_eq[0]),
            src_a: blend_factor(st.blend_func[2]),
            dst_a: blend_factor(st.blend_func[3]),
            op_a: blend_op(st.blend_eq[1]),
            mask,
        };
        let const_alpha = st.blend_func.iter().any(|f| matches!(*f, CONSTANT_ALPHA | ONE_MINUS_CONSTANT_ALPHA));
        let bc = st.blend_color;
        let blend_factor_v = if const_alpha { [bc[3]; 4] } else { bc };
        let face_desc = |f: &rsm_webgl::gl::StencilFace| StencilFace {
            fail: stencil_op(f.fail),
            depth_fail: stencil_op(f.zfail),
            pass: stencil_op(f.zpass),
            func: compare(f.func),
        };
        let stencil_on = st.caps.stencil_test && t.has_stencil;
        // El frente de GL (con la y invertida) se ve al reves en Direct3D.
        let front_ccw = st.front_face == CW;
        let (front, back) = (face_desc(&st.stencil[0]), face_desc(&st.stencil[1]));
        let dd = DepthDesc {
            depth_test: st.caps.depth_test && t.has_depth,
            depth_write: st.depth_mask,
            depth_func: compare(st.depth_func),
            stencil: stencil_on,
            read_mask: st.stencil[0].value_mask as u8,
            write_mask: st.stencil[0].write_mask as u8,
            front,
            back,
        };
        let stencil_ref = st.stencil[0].reference.clamp(0, 255) as u32;
        let (bias, slope) = if st.caps.polygon_offset_fill { (st.polygon_offset[1] as i32, st.polygon_offset[0]) } else { (0, 0.0) };
        let scissor_on = st.caps.scissor_test;
        let scissor = st.scissor;
        let vp = st.viewport;
        let viewport = [vp[0] as f32, vp[1] as f32, vp[2] as f32, vp[3] as f32, st.depth_range[0], st.depth_range[1]];
        let dr = [st.depth_range[0], st.depth_range[1], st.depth_range[1] - st.depth_range[0], 0.0];
        let dr_bytes: Vec<u8> = dr.iter().flat_map(|f| f.to_le_bytes()).collect();
        io(self.dev.write_buffer(&self.dr_cb, 0, &dr_bytes))?;
        let dkey = self.depth_state(dd)?;
        let rkey = self.raster_state(cull, front_ccw, bias, slope, scissor_on)?;
        self.blend_state(vec![bd; n_rt])?;
        // Texturas.
        let mut tex_keys: [Vec<TexKey>; 2] = [Vec::new(), Vec::new()];
        for (leaf, u) in prog.uniforms.iter().enumerate() {
            let Kind::Sampler(s) = u.var.ty.kind else { continue };
            let kind = rsm_webgl::gl::dim_slot(s.dim);
            for (stage, slot) in [(0, u.slot_vs), (1, u.slot_fs)] {
                let Some(slot) = slot else { continue };
                for e in 0..u.var.size {
                    let unit = lp.samplers[leaf][e as usize] as usize;
                    let tex = self.st.units.get(unit).and_then(|x| x[kind].clone());
                    let complete = tex.as_ref().is_some_and(|t| {
                        let tt = t.borrow();
                        if self.st.exts.webgl2 { self.st.texture_usable(&tt, unit, s) } else { tt.sampling_complete(&self.st.exts) }
                    });
                    let entry = match tex {
                        Some(t) if complete => {
                            self.ensure_texture(&t)?;
                            let tt = t.borrow();
                            let serial = tt.track.serial;
                            let levels = self.texs.get(&serial).map_or(1, |g| g.levels.min(tt.complete_levels().max(1)));
                            let skey = self.sampler_for(&tt, Some(unit), levels, s.shadow)?;
                            Some((serial, Some(skey), kind))
                        }
                        _ => Some((0, None, kind)),
                    };
                    let i = (slot + e) as usize;
                    let v = &mut tex_keys[stage];
                    if v.len() <= i {
                        v.resize(i + 1, None);
                    }
                    v[i] = entry;
                }
            }
        }
        let default_sampler_key = {
            let dummy = TextureObj {
                min_filter: NEAREST,
                mag_filter: NEAREST,
                wrap_s: CLAMP_TO_EDGE,
                wrap_t: CLAMP_TO_EDGE,
                wrap_r: CLAMP_TO_EDGE,
                ..TextureObj::new(rsm_webgl_dummy_track())
            };
            self.sampler_for(&dummy, None, 1, false)?
        };
        // Uniformes.
        {
            let gp = self.progs.get_mut(&lp.serial).and_then(|p| p.as_mut()).expect("programa creado");
            if gp.cb_version != Some(lp.version) {
                let mut bytes: Vec<u8> = lp.regs.iter().flat_map(|w| w.to_le_bytes()).collect();
                bytes.resize(gp.cb.size() as usize, 0);
                io(self.dev.write_buffer(&gp.cb, 0, &bytes))?;
                gp.cb_version = Some(lp.version);
            }
        }
        // Disposicion de entrada.
        let layout_key = elems.clone();
        {
            let gp = self.progs.get_mut(&lp.serial).and_then(|p| p.as_mut()).expect("programa creado");
            if !elems.is_empty() && !gp.layouts.contains_key(&layout_key) {
                let ie: Vec<d3d::InputElement> =
                    elems.iter().map(|(loc, f, div)| d3d::InputElement { location: *loc, format: *f, slot: *loc, offset: 0, divisor: *div }).collect();
                let l = io(self.dev.input_layout(&gp.vs, &ie))?;
                gp.layouts.insert(layout_key.clone(), l);
            }
        }
        // Retroalimentacion: buffers temporales de salida de flujo, uno por enlace.
        let so = match &info.tf {
            Some(tf) => self.stream_out_buffers(&prog, tf)?,
            None => Vec::new(),
        };
        if info.tf.is_some() && so.is_empty() {
            return Ok(());
        }
        if info.tf.is_some() && !self.progs.get(&lp.serial).and_then(|p| p.as_ref()).is_some_and(|p| p.stream_out.contains_key(&raster)) {
            let gp = self.progs.get(&lp.serial).and_then(|p| p.as_ref()).expect("programa creado");
            let (entries, strides) = so_layout(&prog);
            let s = io(self.dev.stream_output(&gp.vs, &entries, &strides, raster))?;
            self.progs.get_mut(&lp.serial).and_then(|p| p.as_mut()).expect("programa creado").stream_out.insert(raster, s);
        }
        // Referencias para la llamada.
        let gp = self.progs.get(&lp.serial).and_then(|p| p.as_ref()).expect("programa creado");
        let mut vbs: Vec<Option<(&d3d::Buffer, u32, u32)>> = vec![None; 16];
        let mut ti = 0;
        for (loc, s) in &sources {
            let b = match s {
                Src::Buf(serial, stride, off) => self.bufs.get(serial).and_then(|g| g.vb.as_ref()).map(|b| (b, *stride, *off)),
                Src::Temp(_, stride) => {
                    let b = &temps[ti];
                    ti += 1;
                    Some((b, *stride, 0))
                }
                Src::Generic(l) => Some((&generic_buf, 0, l * 16)),
            };
            match b {
                Some(b) => vbs[*loc as usize] = Some(b),
                None => return Ok(()),
            }
        }
        while vbs.last().is_some_and(|x| x.is_none()) && vbs.len() > 1 {
            vbs.pop();
        }
        let index = match (&temp_ib, &temp_index, index_src) {
            (Some(b), Some((_, wide)), _) => Some(d3d::IndexBinding { buffer: b, wide: *wide, offset: 0 }),
            (_, _, Some((serial, wide, off))) => match self.bufs.get(&serial).and_then(|g| g.ib.as_ref()) {
                Some(b) => Some(d3d::IndexBinding { buffer: b, wide, offset: off }),
                None => return Ok(()),
            },
            _ => None,
        };
        let tex_refs = |keys: &Vec<TexKey>| -> Vec<(Option<&d3d::Srv>, Option<&d3d::Sampler>)> {
            keys.iter()
                .map(|k| match k {
                    Some((serial, Some(sk), _)) if *serial != 0 => {
                        let srv = self.texs.get(serial).and_then(|g| g.srv.as_ref());
                        (srv, self.samplers.get(sk))
                    }
                    Some((_, _, kind)) => {
                        let b = &self.blacks[*kind];
                        (b.srv.as_ref(), self.samplers.get(&default_sampler_key))
                    }
                    None => (None, None),
                })
                .collect()
        };
        let vs_tex = tex_refs(&tex_keys[0]);
        let ps_tex = tex_refs(&tex_keys[1]);
        let rtv_refs: Vec<Option<&d3d::Rtv>> = t.rtvs.iter().map(|r| r.as_ref()).collect();
        let mut stage_cbs: [Vec<Option<&d3d::Buffer>>; 2] = [vec![Some(&gp.cb), Some(&self.dr_cb)], vec![Some(&gp.cb), Some(&self.dr_cb)]];
        for (stage, slot) in &ubo_slots {
            let v = &mut stage_cbs[*stage];
            let i = 2 + *slot as usize;
            if v.len() <= i {
                v.resize(i + 1, None);
            }
            v[i] = self.ubos.get(&(*stage, *slot));
        }
        let gp = self.progs.get(&lp.serial).and_then(|p| p.as_ref()).expect("programa creado");
        let so_refs: Vec<&d3d::Buffer> = so.iter().map(|x| &x.0).collect();
        let stream_out = gp.stream_out.get(&raster).filter(|_| !so_refs.is_empty()).map(|s| (s, so_refs.as_slice()));
        let draw = d3d::Draw {
            rtvs: &rtv_refs,
            dsv: t.dsv.as_ref(),
            viewport,
            scissor: if scissor_on { scissor } else { [0, 0, t.w as i32, t.h as i32] },
            blend: &self.blends[&vec![bd; n_rt]],
            blend_factor: blend_factor_v,
            depth: &self.depths[&dkey],
            stencil_ref,
            raster: &self.rasters[&rkey],
            vs: &gp.vs,
            ps: &gp.ps,
            layout: gp.layouts.get(&layout_key),
            cbuffers: &stage_cbs[0],
            ps_cbuffers: &stage_cbs[1],
            vs_textures: &vs_tex,
            ps_textures: &ps_tex,
            vertex_buffers: &vbs,
            stream_out,
            index,
            topology,
            call,
        };
        io(self.dev.draw(&draw))?;
        drop(so_refs);
        // Lo capturado vuelve a la copia de los buffers (y de ahi a sus buffers de Direct3D).
        for (b, serial, offset) in &so {
            let bytes = io(self.dev.read_buffer(b, 0, b.size()))?;
            if let Some(g) = self.bufs.get_mut(serial) {
                let start = *offset as usize;
                let n = bytes.len().min(g.data.len().saturating_sub(start));
                g.data[start..start + n].copy_from_slice(&bytes[..n]);
                (g.vb_dirty, g.ib_dirty) = (true, true);
            }
        }
        Ok(())
    }

    /// Buffers de salida de flujo de un dibujo con captura: (buffer, serie del buffer de GL,
    /// desplazamiento en el). Vacio si no hay nada que escribir.
    fn stream_out_buffers(&mut self, prog: &rsm_webgl::glsl::link::Program, tf: &TfDraw) -> Result<Vec<(d3d::Buffer, u64, u64)>, Lost> {
        let (_, strides) = so_layout(prog);
        let bindings = self.st.v2.tf.borrow().bindings.clone();
        let mut out = Vec::new();
        for (i, stride) in strides.iter().enumerate().take(tf.slots as usize) {
            let Some(b) = bindings.get(i).cloned().flatten() else { return Ok(Vec::new()) };
            let serial = b.buffer.borrow().track.serial;
            let bytes = tf.vertices.saturating_mul(*stride as u64);
            if bytes == 0 || bytes > u32::MAX as u64 {
                return Ok(Vec::new());
            }
            // Que exista la copia del buffer (los creados sin datos la tienen vacia).
            if let Some(g) = self.bufs.get_mut(&serial)
                && g.data.len() < b.buffer.borrow().size as usize
            {
                g.data.resize(b.buffer.borrow().size as usize, 0);
            }
            let buf = io(self.dev.buffer(bytes as u32, BufferKind::StreamOut))?;
            out.push((buf, serial, tf.offsets[i]));
        }
        Ok(out)
    }

    /// Vista de destino del nivel `level` de la textura enlazada a `target` (2D o cara de cubo)
    /// y su tamano, para copiar alli un fotograma de video. `None` si no hay textura o su
    /// formato no es de color de 8 bits.
    pub fn video_target(&mut self, target: u32, level: u32) -> Result<Option<(d3d::Rtv, u32, u32)>, Lost> {
        if self.lost.is_some() {
            return lost("contexto perdido");
        }
        let slot = match target {
            TEXTURE_2D => 0,
            t if is_cube_face(t) => 1,
            _ => return Ok(None),
        };
        let Some(tex) = self.st.units[self.st.active_unit as usize][slot].clone() else { return Ok(None) };
        let face = if slot == 1 { face(target) } else { 0 };
        let Some(l) = tex.borrow().levels.get(level as usize).and_then(|x| x[face as usize]) else { return Ok(None) };
        if !matches!(l.storage, Storage::Rgba8 | Storage::Srgb8A8) || l.w == 0 || l.h == 0 {
            return Ok(None);
        }
        self.ensure_texture(&tex)?;
        let serial = tex.borrow().track.serial;
        let Some(g) = self.texs.get(&serial) else { return Ok(None) };
        if level >= g.levels {
            return Ok(None);
        }
        let rtv = io(self.dev.rtv(&g.tex, level, if g.cube { face } else { 0 }))?;
        Ok(Some((rtv, l.w, l.h)))
    }

    /// Bytes de un buffer (`getBufferSubData`) tras ejecutar todo lo recibido.
    pub fn buffer_bytes(&self, serial: u64, offset: u32, len: u32) -> Option<Vec<u8>> {
        if self.lost.is_some() {
            return None;
        }
        let g = self.bufs.get(&serial)?;
        let end = (offset as usize).checked_add(len as usize)?;
        g.data.get(offset as usize..end).map(<[u8]>::to_vec)
    }

    /// `readPixels`: rectangulo del destino de lectura en su almacenamiento (lo de fuera, cero).
    pub fn read_pixels(&mut self, x: i32, y: i32, w: u32, h: u32) -> Option<ReadBack> {
        if self.lost.is_some() || w == 0 || h == 0 {
            return None;
        }
        let (serial, level, layer) = self.read_source()?;
        let (tex, storage) = if serial == 0 {
            (&self.default_color.as_ref()?.tex, Storage::Rgba8)
        } else {
            let g = self.texs.get(&serial)?;
            (&g.tex, g.storage)
        };
        let bpp = storage.bytes() as usize;
        let mut out = vec![0u8; (w as usize).checked_mul(h as usize)?.checked_mul(bpp)?];
        let (tw, th) = ((tex.desc().width >> level).max(1) as i64, (tex.desc().height >> level).max(1) as i64);
        let x0 = (x as i64).max(0);
        let y0 = (y as i64).max(0);
        let x1 = (x as i64 + w as i64).min(tw);
        let y1 = (y as i64 + h as i64).min(th);
        if x1 > x0 && y1 > y0 {
            let rect = [x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32];
            let data = self.dev.read_texture(tex, level, layer, rect).ok()?;
            let row = rect[2] as usize * bpp;
            for r in 0..rect[3] as usize {
                let dst_row = (y0 - y as i64) as usize + r;
                let dst = dst_row * w as usize * bpp + (x0 - x as i64) as usize * bpp;
                out[dst..dst + row].copy_from_slice(&data[r * row..(r + 1) * row]);
            }
        }
        Some(ReadBack { width: w, height: h, storage, data: out })
    }

    /// Contenido del lienzo por defecto (RGBA8, abajo primero). Sin `preserveDrawingBuffer` se
    /// borra despues, como al presentar.
    pub fn frame(&mut self) -> Option<ReadBack> {
        let r = self.frame_rows(0, self.st.height);
        self.end_frame();
        r
    }

    /// Filas `[y, y + h)` del lienzo por defecto (recortadas a su alto).
    pub fn frame_rows(&mut self, y: u32, h: u32) -> Option<ReadBack> {
        if self.lost.is_some() {
            return None;
        }
        let (w, th) = (self.st.width, self.st.height);
        let h = h.min(th.saturating_sub(y));
        if w == 0 || h == 0 {
            return None;
        }
        let c = self.default_color.as_ref()?;
        let data = self.dev.read_texture(&c.tex, 0, 0, [0, y, w, h]).ok()?;
        Some(ReadBack { width: w, height: h, storage: Storage::Rgba8, data })
    }

    /// Fin de la presentacion sin leer el lienzo: lo copia a la imagen presentada ([`Self::shown`])
    /// y, sin `preserveDrawingBuffer`, lo borra. Falso si el contexto se perdio o no hubo copia.
    pub fn snapshot(&mut self) -> bool {
        if self.lost.is_some() {
            return false;
        }
        let Some((w, h)) = self.default_color.as_ref().map(|c| (c.w, c.h)) else {
            self.drop_shown();
            return false;
        };
        if self.shown.as_ref().is_none_or(|s| (s.desc().width, s.desc().height) != (w, h)) {
            self.drop_shown();
            // Sin sitio en el presupuesto no hay copia: el lienzo sigue por la lectura de siempre.
            let bytes = u64::from(w) * u64::from(h) * 4;
            if !self.budget.try_charge(bytes) {
                return false;
            }
            self.held.1 = bytes;
            self.shown = self.dev.texture(TextureDesc::plain(w, h, Format::Rgba8)).ok();
        }
        let c = self.default_color.as_ref().map(|c| &c.tex);
        let ok = self.shown.as_ref().zip(c).is_some_and(|(s, c)| self.dev.copy_region(s, 0, 0, 0, 0, c, 0, 0, [0, 0, w, h]).is_ok());
        if !ok {
            self.drop_shown();
        }
        self.end_frame();
        ok
    }

    /// Suelta la imagen presentada y lo que contaba.
    fn drop_shown(&mut self) {
        self.shown = None;
        self.budget.release(std::mem::take(&mut self.held.1));
    }

    /// Imagen de la ultima [`Self::snapshot`] (RGBA8, abajo primero), si el contexto sigue vivo.
    pub fn shown(&self) -> Option<&d3d::Texture> {
        self.shown.as_ref().filter(|_| self.lost.is_none())
    }

    /// Filas `[y, y + h)` de [`Self::shown`] (recortadas a su alto).
    pub fn shown_rows(&mut self, y: u32, h: u32) -> Option<ReadBack> {
        let s = self.shown()?;
        let (w, th) = (s.desc().width, s.desc().height);
        let h = h.min(th.saturating_sub(y));
        if w == 0 || h == 0 {
            return None;
        }
        let data = self.dev.read_texture(s, 0, 0, [0, y, w, h]).ok()?;
        Some(ReadBack { width: w, height: h, storage: Storage::Rgba8, data })
    }

    /// Fin de la presentacion: sin `preserveDrawingBuffer`, el lienzo se borra.
    pub fn end_frame(&mut self) {
        let Some(c) = self.default_color.as_ref() else { return };
        if !self.st.attrs.preserve_drawing_buffer {
            if let Ok(rtv) = self.dev.rtv(&c.tex, 0, 0) {
                self.dev.clear(&rtv, [0.0, 0.0, 0.0, if self.st.attrs.alpha { 0.0 } else { 1.0 }]);
            }
            if let Some(d) = &self.default_depth
                && let Ok(v) = self.dev.dsv(d, 0, 0)
            {
                self.dev.clear_depth(&v, Some(1.0), Some(0));
            }
        }
    }
}

fn rsm_webgl_dummy_track() -> rsm_webgl::gl::Track {
    rsm_webgl::gl::Track::detached()
}

fn st_is_depth(s: Storage) -> bool {
    matches!(s, Storage::Depth16 | Storage::Depth24Stencil8)
}

fn is_cube_face(target: u32) -> bool {
    (TEXTURE_CUBE_MAP_POSITIVE_X..=TEXTURE_CUBE_MAP_NEGATIVE_Z).contains(&target)
}

fn face(target: u32) -> u32 {
    rsm_webgl::gl::face_index(target) as u32
}

fn short(c: &Cmd) -> String {
    let s = format!("{c:?}");
    s.chars().take(120).collect()
}

/// Declaracion de la salida de flujo de un programa: trozos capturados y paso de cada buffer.
fn so_layout(prog: &rsm_webgl::glsl::link::Program) -> (Vec<d3d::SoEntry>, Vec<u32>) {
    let mut entries = Vec::new();
    let mut strides = Vec::new();
    for (k, v) in prog.tf.iter().enumerate() {
        let slot = if prog.tf_separate { k } else { 0 };
        if strides.len() <= slot {
            strides.push(0);
        }
        for e in &v.entries {
            entries.push(d3d::SoEntry { index: e.row, start: e.col, count: e.count, slot: slot as u8 });
            strides[slot] += e.count as u32 * 4;
        }
    }
    (entries, strides)
}
