//! Compositor minimo: rectangulos con textura BGRA (alfa premultiplicado) o NV12 (video, con
//! su matriz de color), recortados y mezclados sobre un destino. Es lo que hace el proceso de
//! GPU para formar la ventana: el video debajo y la superficie de la ventana encima.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::d3d::{DXGI_FORMAT_NV12, Device, SAMPLER_DESC, TEXTURE2D_DESC, Texture, VIEWPORT, compile, desc, invalid};
use super::{MAX_TEXTURE_SIDE, ShaderStage};
use crate::media::com::{ComPtr, com_call};
use crate::w32::HRESULT;
use std::ffi::c_void;
use std::io;

const COMPOSE_HLSL: &str = r"
cbuffer C : register(b0) { float4 dst; float4 uv; float4 m0; float4 m1; float4 m2; };
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; };
V vs(uint id : SV_VertexID) {
    float2 c = float2(id & 1, id >> 1);
    V o;
    o.pos = float4(lerp(dst.xy, dst.zw, c), 0, 1);
    o.uv = lerp(uv.xy, uv.zw, c);
    return o;
}
Texture2D t0 : register(t0);
Texture2D t1 : register(t1);
SamplerState s : register(s0);
float4 ps_rgba(V i) : SV_Target { return t0.Sample(s, i.uv); }
float4 ps_opaque(V i) : SV_Target { return float4(t0.Sample(s, i.uv).rgb, 1); }
float4 ps_straight(V i) : SV_Target { float4 c = t0.Sample(s, i.uv); return float4(c.rgb * c.a, c.a); }
float4 ps_color(V i) : SV_Target { return m0; }
float4 ps_nv12(V i) : SV_Target {
    float4 p = float4(t0.Sample(s, i.uv).r, t1.Sample(s, i.uv).rg, 1);
    return float4(saturate(dot(m0, p)), saturate(dot(m1, p)), saturate(dot(m2, p)), 1);
}
";

const DXGI_FORMAT_R8_UNORM: u32 = 61;
const DXGI_FORMAT_R8G8B8A8_UNORM: u32 = 28;
const DXGI_FORMAT_R8G8_UNORM: u32 = 49;
const D3D11_BIND_SHADER_RESOURCE: u32 = 0x8;
const D3D11_BIND_CONSTANT_BUFFER: u32 = 0x4;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    dst: [f32; 4],
    uv: [f32; 4],
    m: [[f32; 4]; 3],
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
struct RASTERIZER_DESC {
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
struct SRV_DESC {
    Format: u32,
    ViewDimension: u32,
    MostDetailedMip: u32,
    MipLevels: u32,
    _pad: [u32; 2],
}

#[repr(C)]
struct RECT {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

/// Textura NV12 propia (un fotograma de video copiado del decodificador). Se puede muestrear.
pub struct VideoTexture {
    pub(crate) tex: ComPtr,
    width: u32,
    height: u32,
    /// P010 (10 bits en los bits altos de 16) en lugar de NV12.
    ten_bit: bool,
}

impl VideoTexture {
    pub fn width(&self) -> u32 {
        self.width
    }
    pub fn height(&self) -> u32 {
        self.height
    }
    pub fn ten_bit(&self) -> bool {
        self.ten_bit
    }
}

pub(super) const DXGI_FORMAT_P010: u32 = 104;
const DXGI_FORMAT_R16_UNORM: u32 = 56;
const DXGI_FORMAT_R16G16_UNORM: u32 = 35;

impl Device {
    /// Textura NV12 que se puede muestrear (lados pares).
    pub fn create_video_texture(&self, width: u32, height: u32) -> io::Result<VideoTexture> {
        self.create_video_texture_as(width, height, false)
    }

    /// Como [`Self::create_video_texture`], en P010 si `ten_bit`.
    pub fn create_video_texture_as(&self, width: u32, height: u32, ten_bit: bool) -> io::Result<VideoTexture> {
        if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE || !width.is_multiple_of(2) || !height.is_multiple_of(2) {
            return Err(invalid("tamano de video invalido"));
        }
        let d = TEXTURE2D_DESC {
            Width: width,
            Height: height,
            MipLevels: 1,
            ArraySize: 1,
            Format: if ten_bit { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 },
            SampleCount: 1,
            SampleQuality: 0,
            Usage: 0,
            BindFlags: D3D11_BIND_SHADER_RESOURCE,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let t = self.new_texture(&d)?;
        Ok(VideoTexture { tex: t.tex, width, height, ten_bit })
    }

    /// Copia el subrecurso `sub` de una textura NV12 de este dispositivo (la matriz de
    /// superficies de un decodificador) en `dst`. Todo en la GPU.
    pub(crate) fn copy_nv12(&self, dst: &VideoTexture, src: &ComPtr, sub: u32) -> io::Result<()> {
        let d = desc(src);
        let want = if dst.ten_bit { DXGI_FORMAT_P010 } else { DXGI_FORMAT_NV12 };
        if d.Format != want || d.Width < dst.width || d.Height < dst.height || sub >= d.ArraySize.max(1) * d.MipLevels.max(1) {
            return Err(invalid("fotograma NV12 no admitido"));
        }
        #[repr(C)]
        struct Box3 {
            l: u32,
            t: u32,
            f: u32,
            r: u32,
            b: u32,
            k: u32,
        }
        let bx = Box3 { l: 0, t: 0, f: 0, r: dst.width, b: dst.height, k: 1 };
        // SAFETY: CopySubresourceRegion (46) del contexto: misma textura de formato NV12, caja
        // dentro del origen (comprobado) y del destino (su tamano).
        unsafe {
            com_call!(
                self.context.as_ptr(),
                46,
                fn(*mut c_void, u32, u32, u32, u32, *mut c_void, u32, *const Box3),
                dst.tex.as_ptr(),
                0,
                0,
                0,
                0,
                src.as_ptr(),
                sub,
                &bx
            )
        };
        Ok(())
    }

    fn view(&self, tex: &ComPtr, format: u32) -> io::Result<ComPtr> {
        // D3D11_SRV_DIMENSION_TEXTURE2D = 4; un nivel desde el 0.
        let d = SRV_DESC { Format: format, ViewDimension: 4, MostDetailedMip: 0, MipLevels: 1, _pad: [0; 2] };
        let mut v = std::ptr::null_mut();
        // SAFETY: CreateShaderResourceView (7) con una descripcion valida para la textura.
        unsafe {
            ComPtr::from_out(com_call!(self.device.as_ptr(), 7, fn(*mut c_void, *const SRV_DESC, *mut *mut c_void) -> HRESULT, tex.as_ptr(), &d, &mut v), v)
        }
    }
}

/// Origen de un rectangulo.
pub enum Source<'a> {
    /// BGRA con alfa premultiplicado.
    Rgba(&'a Texture),
    /// NV12 con la matriz que pasa de (Y, U, V, 1) a RGB, por filas.
    Nv12(&'a VideoTexture, [[f32; 4]; 3]),
    /// Lienzo WebGL (RGBA8 de un nivel, de este dispositivo) con su forma de alfa.
    Gl(&'a super::gl::Texture, GlAlpha),
    /// Un color liso, RGBA con alfa premultiplicado en 0..1.
    Color([f32; 4]),
}

/// Como lleva el alfa un lienzo WebGL (sus atributos `alpha` y `premultipliedAlpha`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GlAlpha {
    /// Sin alfa: se toma su color con alfa 1.
    Opaque,
    /// Alfa premultiplicado (lo normal).
    Premultiplied,
    /// Alfa sin premultiplicar: se premultiplica al componer.
    Straight,
}

/// Rectangulo que se dibuja. Coordenadas en pixeles del destino; `uv` en 0..1 del origen.
pub struct Quad<'a> {
    pub source: Source<'a>,
    pub uv: [f32; 4],
    pub dst: [f32; 4],
    /// Recorte (x, y, ancho, alto) en pixeles del destino.
    pub clip: Option<[i32; 4]>,
    /// Mezcla con alfa premultiplicado; si no, sustituye.
    pub blend: bool,
}

/// Matriz de color de un video (BT.601, BT.709 o BT.2020; rango limitado o completo).
pub fn yuv_matrix(matrix: u8, full_range: bool) -> [[f32; 4]; 3] {
    let (kr, kb) = match matrix {
        1 => (0.2126, 0.0722),
        2 => (0.2627, 0.0593),
        _ => (0.299, 0.114),
    };
    let kg = 1.0 - kr - kb;
    let (ys, yo, cs) = if full_range { (1.0, 0.0, 1.0) } else { (255.0 / 219.0, -16.0 / 255.0, 255.0 / 224.0) };
    // R = Y' + 2(1-kr) V; B = Y' + 2(1-kb) U; G = Y' - (2kb(1-kb)/kg) U - (2kr(1-kr)/kg) V.
    let (rv, bu) = (2.0 * (1.0 - kr) * cs, 2.0 * (1.0 - kb) * cs);
    let (gu, gv) = (-2.0 * kb * (1.0 - kb) / kg * cs, -2.0 * kr * (1.0 - kr) / kg * cs);
    let c = 128.0 / 255.0;
    let off = |a: f32, b: f32| yo * ys - c * (a + b);
    [[ys, 0.0, rv, off(0.0, rv)], [ys, gu, gv, off(gu, gv)], [ys, bu, 0.0, off(bu, 0.0)]]
}

/// Sombreadores y estados del compositor.
pub struct Compositor {
    vs: ComPtr,
    rgba: ComPtr,
    opaque: ComPtr,
    straight: ComPtr,
    color: ComPtr,
    nv12: ComPtr,
    sampler: ComPtr,
    blend: ComPtr,
    raster: ComPtr,
    constants: ComPtr,
}

impl Compositor {
    pub fn new(dev: &Device) -> io::Result<Compositor> {
        let code = |entry: &str, stage| compile(COMPOSE_HLSL, entry, stage).map_err(io::Error::other);
        let (vs_code, rgba_code, nv12_code) = (code("vs", ShaderStage::Vertex)?, code("ps_rgba", ShaderStage::Pixel)?, code("ps_nv12", ShaderStage::Pixel)?);
        let opaque_code = code("ps_opaque", ShaderStage::Pixel)?;
        let (straight_code, color_code) = (code("ps_straight", ShaderStage::Pixel)?, code("ps_color", ShaderStage::Pixel)?);
        let d = dev.device.as_ptr();
        let mut out = [std::ptr::null_mut(); 10];
        let sd = SAMPLER_DESC {
            Filter: 0x15,
            AddressU: 3,
            AddressV: 3,
            AddressW: 3,
            MipLODBias: 0.0,
            MaxAnisotropy: 1,
            ComparisonFunc: 1,
            BorderColor: [0.0; 4],
            MinLOD: 0.0,
            MaxLOD: f32::MAX,
        };
        let rt = || RT_BLEND {
            BlendEnable: 1,
            SrcBlend: 2,
            DestBlend: 6,
            BlendOp: 1,
            SrcBlendAlpha: 2,
            DestBlendAlpha: 6,
            BlendOpAlpha: 1,
            RenderTargetWriteMask: 0xF,
        };
        let bd = BLEND_DESC { AlphaToCoverageEnable: 0, IndependentBlendEnable: 0, RenderTarget: [rt(), rt(), rt(), rt(), rt(), rt(), rt(), rt()] };
        let rd = RASTERIZER_DESC {
            FillMode: 3,
            CullMode: 1,
            FrontCounterClockwise: 0,
            DepthBias: 0,
            DepthBiasClamp: 0.0,
            SlopeScaledDepthBias: 0.0,
            DepthClipEnable: 1,
            ScissorEnable: 1,
            MultisampleEnable: 0,
            AntialiasedLineEnable: 0,
        };
        let bufd = BUFFER_DESC {
            ByteWidth: size_of::<Constants>() as u32,
            Usage: 0,
            BindFlags: D3D11_BIND_CONSTANT_BUFFER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
            StructureByteStride: 0,
        };
        // SAFETY: posiciones de ID3D11Device: CreateVertexShader 12, CreatePixelShader 15,
        // CreateSamplerState 23, CreateBlendState 20, CreateRasterizerState 22, CreateBuffer 3.
        // Descripciones validas en la pila; cada salida recibe una referencia propia.
        unsafe {
            Ok(Compositor {
                vs: ComPtr::from_out(
                    com_call!(
                        d,
                        12,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        vs_code.as_ptr().cast(),
                        vs_code.len(),
                        std::ptr::null_mut(),
                        &mut out[0]
                    ),
                    out[0],
                )?,
                rgba: ComPtr::from_out(
                    com_call!(
                        d,
                        15,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        rgba_code.as_ptr().cast(),
                        rgba_code.len(),
                        std::ptr::null_mut(),
                        &mut out[1]
                    ),
                    out[1],
                )?,
                nv12: ComPtr::from_out(
                    com_call!(
                        d,
                        15,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        nv12_code.as_ptr().cast(),
                        nv12_code.len(),
                        std::ptr::null_mut(),
                        &mut out[2]
                    ),
                    out[2],
                )?,
                opaque: ComPtr::from_out(
                    com_call!(
                        d,
                        15,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        opaque_code.as_ptr().cast(),
                        opaque_code.len(),
                        std::ptr::null_mut(),
                        &mut out[7]
                    ),
                    out[7],
                )?,
                straight: ComPtr::from_out(
                    com_call!(
                        d,
                        15,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        straight_code.as_ptr().cast(),
                        straight_code.len(),
                        std::ptr::null_mut(),
                        &mut out[8]
                    ),
                    out[8],
                )?,
                color: ComPtr::from_out(
                    com_call!(
                        d,
                        15,
                        fn(*const c_void, usize, *mut c_void, *mut *mut c_void) -> HRESULT,
                        color_code.as_ptr().cast(),
                        color_code.len(),
                        std::ptr::null_mut(),
                        &mut out[9]
                    ),
                    out[9],
                )?,
                sampler: ComPtr::from_out(com_call!(d, 23, fn(*const SAMPLER_DESC, *mut *mut c_void) -> HRESULT, &sd, &mut out[3]), out[3])?,
                blend: ComPtr::from_out(com_call!(d, 20, fn(*const BLEND_DESC, *mut *mut c_void) -> HRESULT, &bd, &mut out[4]), out[4])?,
                raster: ComPtr::from_out(com_call!(d, 22, fn(*const RASTERIZER_DESC, *mut *mut c_void) -> HRESULT, &rd, &mut out[5]), out[5])?,
                constants: ComPtr::from_out(
                    com_call!(d, 3, fn(*const BUFFER_DESC, *const c_void, *mut *mut c_void) -> HRESULT, &bufd, std::ptr::null(), &mut out[6]),
                    out[6],
                )?,
            })
        }
    }

    /// Dibuja `quads` en orden sobre `target`, borrandolo antes con `clear` (BGRA premultiplicado
    /// en 0..1) si se da.
    pub fn draw(&self, dev: &Device, target: &Texture, clear: Option<[f32; 4]>, quads: &[Quad<'_>]) -> io::Result<()> {
        let rtv = dev.render_target(target)?;
        self.draw_on(dev, &rtv, target.width(), target.height(), clear, quads)
    }

    /// Dibuja un fotograma de video (NV12) en una vista de destino de WebGL de `width`x`height`
    /// (cualquier formato de color: el sombreador da RGB y alfa 1), todo en la GPU. `flip`
    /// voltea en vertical. Para `texImage2D(video)` sin pasar por la CPU.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_video(
        &self,
        dev: &Device,
        target: &super::gl::Rtv,
        width: u32,
        height: u32,
        tex: &VideoTexture,
        uv: [f32; 4],
        m: [[f32; 4]; 3],
        flip: bool,
    ) -> io::Result<()> {
        if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE {
            return Err(invalid("destino de video invalido"));
        }
        // La vista tiene que ser del mismo dispositivo que la composicion (WebGL lo comparte con
        // `gl::Device::share`; uno propio no sirve).
        if !same_device(dev, &target.0) {
            return Err(invalid("vista de otro dispositivo"));
        }
        let uv = if flip { [uv[0], uv[3], uv[2], uv[1]] } else { uv };
        let q = Quad { source: Source::Nv12(tex, m), uv, dst: [0.0, 0.0, width as f32, height as f32], clip: None, blend: false };
        self.draw_on(dev, &target.0, width, height, None, &[q])
    }

    /// `rtv`: vista de destino de `dev` (la crea `draw` o la comprueba `draw_video`), viva
    /// mientras dura la llamada.
    fn draw_on(&self, dev: &Device, rtv: &ComPtr, width: u32, height: u32, clear: Option<[f32; 4]>, quads: &[Quad<'_>]) -> io::Result<()> {
        let rtv_p = rtv.as_ptr();
        let c = dev.context.as_ptr();
        let (tw, th) = (width as f32, height as f32);
        // Un lienzo WebGL que no se puede muestrear aqui rechaza el dibujo antes de tocar nada.
        if quads.iter().any(|q| matches!(q.source, Source::Gl(t, _) if !gl_layer_usable(dev, t))) {
            return Err(invalid("lienzo WebGL no admitido o de otro dispositivo"));
        }
        if let Some(rgba) = clear {
            // SAFETY: ClearRenderTargetView es la posicion 50.
            unsafe { com_call!(c, 50, fn(*mut c_void, *const f32), rtv_p, rgba.as_ptr()) };
        }
        let vp = VIEWPORT { x: 0.0, y: 0.0, w: tw, h: th, min_depth: 0.0, max_depth: 1.0 };
        let (smp, cb) = (self.sampler.as_ptr(), self.constants.as_ptr());
        let factor = [0.0f32; 4];
        // SAFETY: estado comun: OMSetRenderTargets 33 (con `rtv`, vista viva del mismo dispositivo
        // que el contexto: la referencia la mantiene durante toda la funcion), RSSetViewports 44, RSSetState 43,
        // IASetInputLayout 17, IASetPrimitiveTopology 24 (tira de triangulos), VSSetShader 11,
        // PSSetSamplers 10, VSSetConstantBuffers 7 y PSSetConstantBuffers 16.
        unsafe {
            com_call!(c, 33, fn(u32, *const *mut c_void, *mut c_void), 1, &rtv_p, std::ptr::null_mut());
            com_call!(c, 44, fn(u32, *const VIEWPORT), 1, &vp);
            com_call!(c, 43, fn(*mut c_void), self.raster.as_ptr());
            com_call!(c, 17, fn(*mut c_void), std::ptr::null_mut());
            com_call!(c, 24, fn(u32), 5);
            com_call!(c, 11, fn(*mut c_void, *const *mut c_void, u32), self.vs.as_ptr(), std::ptr::null(), 0);
            com_call!(c, 10, fn(u32, u32, *const *mut c_void), 0, 1, &smp);
            com_call!(c, 7, fn(u32, u32, *const *mut c_void), 0, 1, &cb);
            com_call!(c, 16, fn(u32, u32, *const *mut c_void), 0, 1, &cb);
        }
        for q in quads {
            if !q.dst.iter().chain(&q.uv).all(|v| v.is_finite()) {
                continue;
            }
            let [x, y, w, h] = q.dst;
            let mut k =
                Constants { dst: [x / tw * 2.0 - 1.0, 1.0 - y / th * 2.0, (x + w) / tw * 2.0 - 1.0, 1.0 - (y + h) / th * 2.0], uv: q.uv, m: [[0.0; 4]; 3] };
            let clip = q.clip.unwrap_or([0, 0, width as i32, height as i32]);
            let sc = RECT {
                left: clip[0].max(0),
                top: clip[1].max(0),
                right: clip[0].saturating_add(clip[2]).min(width as i32),
                bottom: clip[1].saturating_add(clip[3]).min(height as i32),
            };
            if sc.right <= sc.left || sc.bottom <= sc.top {
                continue;
            }
            let (views, ps): (Vec<ComPtr>, *mut c_void) = match &q.source {
                Source::Rgba(t) => (vec![dev.view(&t.tex, super::d3d::DXGI_FORMAT_B8G8R8A8_UNORM)?], self.rgba.as_ptr()),
                // Comprobado antes de borrar (`gl_layer_usable`).
                Source::Gl(t, alpha) => {
                    let ps = match alpha {
                        GlAlpha::Opaque => self.opaque.as_ptr(),
                        GlAlpha::Premultiplied => self.rgba.as_ptr(),
                        GlAlpha::Straight => self.straight.as_ptr(),
                    };
                    (vec![dev.view(t.raw(), DXGI_FORMAT_R8G8B8A8_UNORM)?], ps)
                }
                Source::Color(c) => {
                    if !c.iter().all(|v| v.is_finite()) {
                        continue;
                    }
                    k.m[0] = c.map(|v| v.clamp(0.0, 1.0));
                    (Vec::new(), self.color.as_ptr())
                }
                Source::Nv12(t, m) => {
                    k.m = *m;
                    // P010 lleva los 10 bits en la parte alta de 16: como UNORM da el mismo valor
                    // normalizado que NV12, y el mismo sombreador sirve.
                    let (y, uv) = if t.ten_bit { (DXGI_FORMAT_R16_UNORM, DXGI_FORMAT_R16G16_UNORM) } else { (DXGI_FORMAT_R8_UNORM, DXGI_FORMAT_R8G8_UNORM) };
                    (vec![dev.view(&t.tex, y)?, dev.view(&t.tex, uv)?], self.nv12.as_ptr())
                }
            };
            let ptrs: Vec<*mut c_void> = views.iter().map(ComPtr::as_ptr).collect();
            let nulls = [std::ptr::null_mut::<c_void>(); 2];
            // SAFETY: UpdateSubresource 48 sobre el buffer de constantes (tamano exacto),
            // RSSetScissorRects 45, OMSetBlendState 35, PSSetShader 9, PSSetShaderResources 8 y
            // Draw 13 (cuatro vertices de la tira). Al final se desligan las vistas.
            unsafe {
                com_call!(c, 48, fn(*mut c_void, u32, *const c_void, *const c_void, u32, u32), cb, 0, std::ptr::null(), (&raw const k).cast(), 0, 0);
                com_call!(c, 45, fn(u32, *const RECT), 1, &sc);
                com_call!(
                    c,
                    35,
                    fn(*mut c_void, *const f32, u32),
                    if q.blend { self.blend.as_ptr() } else { std::ptr::null_mut() },
                    factor.as_ptr(),
                    0xFFFF_FFFF
                );
                com_call!(c, 9, fn(*mut c_void, *const *mut c_void, u32), ps, std::ptr::null(), 0);
                com_call!(c, 8, fn(u32, u32, *const *mut c_void), 0, ptrs.len() as u32, ptrs.as_ptr());
                com_call!(c, 13, fn(u32, u32), 4, 0);
                com_call!(c, 8, fn(u32, u32, *const *mut c_void), 0, 2, nulls.as_ptr());
            }
        }
        // SAFETY: OMSetRenderTargets (33) sin destinos: no se retiene el de esta llamada.
        unsafe { com_call!(c, 33, fn(u32, *const *mut c_void, *mut c_void), 0, std::ptr::null(), std::ptr::null_mut()) };
        Ok(())
    }
}

/// `t` puede ir como [`Source::Gl`] en una composicion de `dev`: RGBA8 de un nivel, sin
/// multimuestreo, que se puede muestrear y de ese mismo dispositivo.
pub fn gl_layer_usable(dev: &Device, t: &super::gl::Texture) -> bool {
    let d = t.desc();
    d.format == super::gl::Format::Rgba8
        && d.samples == 1
        && d.levels == 1
        && d.layers == 1
        && !d.three_d
        && !d.cube
        && !d.array
        && d.sampled
        && same_device(dev, t.raw())
}

/// `child` (una vista o una textura: un ID3D11DeviceChild) es de `dev`.
fn same_device(dev: &Device, child: &ComPtr) -> bool {
    let mut owner = std::ptr::null_mut();
    // SAFETY: GetDevice es la posicion 3 de ID3D11DeviceChild; deja una referencia que `from_raw`
    // suelta al salir.
    let owner = unsafe {
        com_call!(child.as_ptr(), 3, fn(*mut *mut c_void), &mut owner);
        ComPtr::from_raw(owner)
    };
    owner.as_ref().map(ComPtr::as_ptr) == Some(dev.device.as_ptr())
}
