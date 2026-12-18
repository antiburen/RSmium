//! Formatos de textura de WebGL 2: formatos internos con tamano (tabla 3.2 de OpenGL ES 3.0),
//! sus combinaciones de formato y tipo, en que se guardan en la GPU y la conversion de los datos
//! de la pagina a ese almacenamiento.

use crate::gl::GlError;
use crate::gl::consts::*;
use crate::gl::consts2::*;
use crate::gl::formats::{self, Storage};

/// Tipo de los valores de un formato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Class {
    /// Normalizados (con o sin signo) y sRGB.
    Norm,
    Float,
    Int,
    Uint,
    Depth,
}

/// Cuando se puede dibujar en el formato.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Render {
    Yes,
    /// Con `EXT_color_buffer_float`.
    Float,
    No,
}

/// Formato interno con tamano.
#[derive(Clone, Copy, Debug)]
pub struct Sized {
    pub internal: u32,
    pub format: u32,
    pub types: &'static [u32],
    pub storage: Storage,
    pub class: Class,
    pub render: Render,
    /// Se filtra linealmente (los de 32 bits reales, solo con `OES_texture_float_linear`).
    pub filter: bool,
    /// Bits de rojo, verde, azul, alfa, profundidad y plantilla (para `getFramebufferAttachmentParameter`).
    pub bits: [u8; 6],
}

const UB: &[u32] = &[UNSIGNED_BYTE];
const B: &[u32] = &[BYTE];
const HF: &[u32] = &[HALF_FLOAT, FLOAT];
const F: &[u32] = &[FLOAT];
const US: &[u32] = &[UNSIGNED_SHORT];
const S: &[u32] = &[SHORT];
const UI: &[u32] = &[UNSIGNED_INT];
const I: &[u32] = &[INT];

macro_rules! sized {
    ($($i:ident $f:ident $t:expr, $s:ident $c:ident $r:ident $fl:literal [$($b:literal),*];)*) => {
        &[$(Sized { internal: $i, format: $f, types: $t, storage: Storage::$s, class: Class::$c, render: Render::$r, filter: $fl, bits: [$($b),*] }),*]
    };
}

/// Formatos internos con tamano de WebGL 2.
pub const SIZED: &[Sized] = sized! {
    R8 RED UB, R8 Norm Yes true [8, 0, 0, 0, 0, 0];
    R8_SNORM RED B, R8Snorm Norm No true [8, 0, 0, 0, 0, 0];
    R16F RED HF, R16F Float Float true [16, 0, 0, 0, 0, 0];
    R32F RED F, R32F Float Float false [32, 0, 0, 0, 0, 0];
    R8UI RED_INTEGER UB, R8U Uint Yes false [8, 0, 0, 0, 0, 0];
    R8I RED_INTEGER B, R8I Int Yes false [8, 0, 0, 0, 0, 0];
    R16UI RED_INTEGER US, R16U Uint Yes false [16, 0, 0, 0, 0, 0];
    R16I RED_INTEGER S, R16I Int Yes false [16, 0, 0, 0, 0, 0];
    R32UI RED_INTEGER UI, R32U Uint Yes false [32, 0, 0, 0, 0, 0];
    R32I RED_INTEGER I, R32I Int Yes false [32, 0, 0, 0, 0, 0];
    RG8 RG UB, Rg8 Norm Yes true [8, 8, 0, 0, 0, 0];
    RG8_SNORM RG B, Rg8Snorm Norm No true [8, 8, 0, 0, 0, 0];
    RG16F RG HF, Rg16F Float Float true [16, 16, 0, 0, 0, 0];
    RG32F RG F, Rg32F Float Float false [32, 32, 0, 0, 0, 0];
    RG8UI RG_INTEGER UB, Rg8U Uint Yes false [8, 8, 0, 0, 0, 0];
    RG8I RG_INTEGER B, Rg8I Int Yes false [8, 8, 0, 0, 0, 0];
    RG16UI RG_INTEGER US, Rg16U Uint Yes false [16, 16, 0, 0, 0, 0];
    RG16I RG_INTEGER S, Rg16I Int Yes false [16, 16, 0, 0, 0, 0];
    RG32UI RG_INTEGER UI, Rg32U Uint Yes false [32, 32, 0, 0, 0, 0];
    RG32I RG_INTEGER I, Rg32I Int Yes false [32, 32, 0, 0, 0, 0];
    RGB8 RGB UB, Rgba8 Norm Yes true [8, 8, 8, 0, 0, 0];
    SRGB8 RGB UB, Srgb8A8 Norm No true [8, 8, 8, 0, 0, 0];
    RGB565 RGB &[UNSIGNED_BYTE, UNSIGNED_SHORT_5_6_5], Rgba8 Norm Yes true [5, 6, 5, 0, 0, 0];
    RGB8_SNORM RGB B, Rgba8Snorm Norm No true [8, 8, 8, 0, 0, 0];
    R11F_G11F_B10F RGB &[UNSIGNED_INT_10F_11F_11F_REV, HALF_FLOAT, FLOAT], R11G11B10F Float Float true [11, 11, 10, 0, 0, 0];
    RGB9_E5 RGB &[UNSIGNED_INT_5_9_9_9_REV, HALF_FLOAT, FLOAT], Rgb9E5 Float No true [9, 9, 9, 0, 0, 0];
    RGB16F RGB HF, Rgba16F Float No true [16, 16, 16, 0, 0, 0];
    RGB32F RGB F, Rgba32F Float No false [32, 32, 32, 0, 0, 0];
    RGB8UI RGB_INTEGER UB, Rgba8U Uint No false [8, 8, 8, 0, 0, 0];
    RGB8I RGB_INTEGER B, Rgba8I Int No false [8, 8, 8, 0, 0, 0];
    RGB16UI RGB_INTEGER US, Rgba16U Uint No false [16, 16, 16, 0, 0, 0];
    RGB16I RGB_INTEGER S, Rgba16I Int No false [16, 16, 16, 0, 0, 0];
    RGB32UI RGB_INTEGER UI, Rgba32U Uint No false [32, 32, 32, 0, 0, 0];
    RGB32I RGB_INTEGER I, Rgba32I Int No false [32, 32, 32, 0, 0, 0];
    RGBA8 RGBA UB, Rgba8 Norm Yes true [8, 8, 8, 8, 0, 0];
    SRGB8_ALPHA8 RGBA UB, Srgb8A8 Norm Yes true [8, 8, 8, 8, 0, 0];
    RGBA8_SNORM RGBA B, Rgba8Snorm Norm No true [8, 8, 8, 8, 0, 0];
    RGB5_A1 RGBA &[UNSIGNED_BYTE, UNSIGNED_SHORT_5_5_5_1, UNSIGNED_INT_2_10_10_10_REV], Rgba8 Norm Yes true [5, 5, 5, 1, 0, 0];
    RGBA4 RGBA &[UNSIGNED_BYTE, UNSIGNED_SHORT_4_4_4_4], Rgba8 Norm Yes true [4, 4, 4, 4, 0, 0];
    RGB10_A2 RGBA &[UNSIGNED_INT_2_10_10_10_REV], Rgb10A2 Norm Yes true [10, 10, 10, 2, 0, 0];
    RGBA16F RGBA HF, Rgba16F Float Float true [16, 16, 16, 16, 0, 0];
    RGBA32F RGBA F, Rgba32F Float Float false [32, 32, 32, 32, 0, 0];
    RGBA8UI RGBA_INTEGER UB, Rgba8U Uint Yes false [8, 8, 8, 8, 0, 0];
    RGBA8I RGBA_INTEGER B, Rgba8I Int Yes false [8, 8, 8, 8, 0, 0];
    RGB10_A2UI RGBA_INTEGER &[UNSIGNED_INT_2_10_10_10_REV], Rgb10A2U Uint Yes false [10, 10, 10, 2, 0, 0];
    RGBA16UI RGBA_INTEGER US, Rgba16U Uint Yes false [16, 16, 16, 16, 0, 0];
    RGBA16I RGBA_INTEGER S, Rgba16I Int Yes false [16, 16, 16, 16, 0, 0];
    RGBA32I RGBA_INTEGER I, Rgba32I Int Yes false [32, 32, 32, 32, 0, 0];
    RGBA32UI RGBA_INTEGER UI, Rgba32U Uint Yes false [32, 32, 32, 32, 0, 0];
    DEPTH_COMPONENT16 DEPTH_COMPONENT &[UNSIGNED_SHORT, UNSIGNED_INT], Depth16 Depth Yes false [0, 0, 0, 0, 16, 0];
    DEPTH_COMPONENT24 DEPTH_COMPONENT UI, Depth24Stencil8 Depth Yes false [0, 0, 0, 0, 24, 0];
    DEPTH_COMPONENT32F DEPTH_COMPONENT F, Depth32F Depth Yes false [0, 0, 0, 0, 32, 0];
    DEPTH24_STENCIL8 DEPTH_STENCIL &[UNSIGNED_INT_24_8], Depth24Stencil8 Depth Yes false [0, 0, 0, 0, 24, 8];
    DEPTH32F_STENCIL8 DEPTH_STENCIL &[FLOAT_32_UNSIGNED_INT_24_8_REV], Depth32FStencil8 Depth Yes false [0, 0, 0, 0, 32, 8];
};

pub fn sized(internal: u32) -> Option<&'static Sized> {
    SIZED.iter().find(|s| s.internal == internal)
}

/// Formato interno efectivo de un formato sin tamano de WebGL 1 o 2.
pub fn unsized_info(format: u32, ty: u32) -> Option<Sized> {
    let st = formats::storage_of(format, ty);
    let (class, bits) = match (format, ty) {
        (DEPTH_COMPONENT, UNSIGNED_SHORT) => (Class::Depth, [0, 0, 0, 0, 16, 0]),
        (DEPTH_COMPONENT, _) => (Class::Depth, [0, 0, 0, 0, 24, 0]),
        (DEPTH_STENCIL, _) => (Class::Depth, [0, 0, 0, 0, 24, 8]),
        (_, FLOAT | HALF_FLOAT_OES) => (Class::Float, [if ty == FLOAT { 32 } else { 16 }; 6]),
        (RGB, UNSIGNED_SHORT_5_6_5) => (Class::Norm, [5, 6, 5, 0, 0, 0]),
        (RGBA, UNSIGNED_SHORT_4_4_4_4) => (Class::Norm, [4, 4, 4, 4, 0, 0]),
        (RGBA, UNSIGNED_SHORT_5_5_5_1) => (Class::Norm, [5, 5, 5, 1, 0, 0]),
        _ => (Class::Norm, [8, 8, 8, 8, 0, 0]),
    };
    let mut bits = bits;
    if class == Class::Float {
        bits[4] = 0;
        bits[5] = 0;
    }
    match format {
        RGB => bits[3] = 0,
        ALPHA => bits = [0, 0, 0, bits[3], 0, 0],
        LUMINANCE => bits = [bits[0], bits[0], bits[0], 0, 0, 0],
        _ => {}
    }
    Some(Sized { internal: format, format, types: &[], storage: st, class, render: Render::Yes, filter: true, bits })
}

/// Formatos de los datos que acepta `texImage*` en WebGL 2.
pub fn known_format(f: u32) -> bool {
    matches!(
        f,
        RED | RED_INTEGER | RG | RG_INTEGER | RGB | RGB_INTEGER | RGBA | RGBA_INTEGER | ALPHA | LUMINANCE | LUMINANCE_ALPHA | DEPTH_COMPONENT | DEPTH_STENCIL
    )
}

/// Tipos de los datos que acepta `texImage*` en WebGL 2.
pub fn known_type(t: u32) -> bool {
    matches!(
        t,
        UNSIGNED_BYTE
            | BYTE
            | UNSIGNED_SHORT
            | SHORT
            | UNSIGNED_INT
            | INT
            | HALF_FLOAT
            | FLOAT
            | UNSIGNED_SHORT_5_6_5
            | UNSIGNED_SHORT_4_4_4_4
            | UNSIGNED_SHORT_5_5_5_1
            | UNSIGNED_INT_2_10_10_10_REV
            | UNSIGNED_INT_10F_11F_11F_REV
            | UNSIGNED_INT_5_9_9_9_REV
            | UNSIGNED_INT_24_8
            | FLOAT_32_UNSIGNED_INT_24_8_REV
    )
}

/// Valida (formato interno, formato, tipo) de `texImage*`/`texStorage*` de WebGL 2 y da su
/// descripcion. `ty` es `None` en `texStorage*` (solo cuenta el formato interno, con tamano).
pub fn check_v2(internal: u32, format: u32, ty: u32) -> Result<Sized, GlError> {
    if !known_format(format) || !known_type(ty) {
        return Err(GlError::InvalidEnum);
    }
    if let Some(s) = sized(internal) {
        if s.format != format || !s.types.contains(&ty) {
            return Err(GlError::InvalidOperation);
        }
        return Ok(*s);
    }
    let legacy = matches!(
        (internal, ty),
        (RGBA, UNSIGNED_BYTE | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1)
            | (RGB, UNSIGNED_BYTE | UNSIGNED_SHORT_5_6_5)
            | (LUMINANCE_ALPHA | LUMINANCE | ALPHA, UNSIGNED_BYTE)
    );
    if matches!(internal, RGBA | RGB | LUMINANCE_ALPHA | LUMINANCE | ALPHA) {
        if internal != format || !legacy {
            return Err(GlError::InvalidOperation);
        }
        return unsized_info(format, ty).ok_or(GlError::InvalidOperation);
    }
    Err(GlError::InvalidValue)
}

/// Componentes de los datos de un formato de WebGL 2.
pub fn components(format: u32) -> Option<u32> {
    Some(match format {
        RED | RED_INTEGER | ALPHA | LUMINANCE | DEPTH_COMPONENT => 1,
        RG | RG_INTEGER | LUMINANCE_ALPHA => 2,
        RGB | RGB_INTEGER => 3,
        RGBA | RGBA_INTEGER => 4,
        DEPTH_STENCIL => 1,
        _ => return None,
    })
}

/// Bytes por texel de los datos (`format`, `ty`), sin comprobar la combinacion.
pub fn texel_bytes(format: u32, ty: u32) -> Option<u32> {
    Some(match ty {
        UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => 2,
        UNSIGNED_INT_2_10_10_10_REV | UNSIGNED_INT_10F_11F_11F_REV | UNSIGNED_INT_5_9_9_9_REV | UNSIGNED_INT_24_8 => 4,
        FLOAT_32_UNSIGNED_INT_24_8_REV => 8,
        UNSIGNED_BYTE | BYTE => components(format)?,
        UNSIGNED_SHORT | SHORT | HALF_FLOAT | HALF_FLOAT_OES => components(format)? * 2,
        UNSIGNED_INT | INT | FLOAT => components(format)? * 4,
        _ => return None,
    })
}

/// Bytes de `n` texels sin relleno.
pub fn image_bytes(format: u32, ty: u32, n: u64) -> Option<usize> {
    usize::try_from((texel_bytes(format, ty)? as u64).checked_mul(n)?).ok()
}

impl Storage {
    /// Componentes guardados (1 para los empaquetados y de profundidad).
    pub fn comps(self) -> u32 {
        use Storage::*;
        match self {
            R8 | R8Snorm | R16F | R32F | R8I | R8U | R16I | R16U | R32I | R32U => 1,
            Rg8 | Rg8Snorm | Rg16F | Rg32F | Rg8I | Rg8U | Rg16I | Rg16U | Rg32I | Rg32U => 2,
            Rgba8 | Srgb8A8 | Rgba8Snorm | Rgba16F | Rgba32F | Rgba8I | Rgba8U | Rgba16I | Rgba16U | Rgba32I | Rgba32U => 4,
            _ => 1,
        }
    }
    /// Formato de profundidad (y plantilla).
    pub fn is_depth(self) -> bool {
        matches!(self, Storage::Depth16 | Storage::Depth24Stencil8 | Storage::Depth32F | Storage::Depth32FStencil8)
    }
    pub fn has_stencil(self) -> bool {
        matches!(self, Storage::Depth24Stencil8 | Storage::Depth32FStencil8)
    }
    pub fn is_integer(self) -> bool {
        use Storage::*;
        matches!(
            self,
            R8I | R8U
                | R16I
                | R16U
                | R32I
                | R32U
                | Rg8I
                | Rg8U
                | Rg16I
                | Rg16U
                | Rg32I
                | Rg32U
                | Rgba8I
                | Rgba8U
                | Rgba16I
                | Rgba16U
                | Rgba32I
                | Rgba32U
                | Rgb10A2U
        )
    }
    pub fn is_signed_integer(self) -> bool {
        use Storage::*;
        matches!(self, R8I | R16I | R32I | Rg8I | Rg16I | Rg32I | Rgba8I | Rgba16I | Rgba32I)
    }
}

/// f32 a f16 (redondeo al par mas cercano).
pub fn f32_to_f16(v: f32) -> u16 {
    let x = v.to_bits();
    let sign = ((x >> 16) & 0x8000) as u16;
    let exp = ((x >> 23) & 0xff) as i32;
    let man = x & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let mut r = m >> shift;
        let rest = m & ((1 << shift) - 1);
        if rest > half || (rest == half && r & 1 == 1) {
            r += 1;
        }
        return sign | r as u16;
    }
    let mut r = ((e as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && r & 1 == 1) {
        r += 1;
    }
    sign | r as u16
}

/// f16 a f32.
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = match exp {
        0 if man == 0 => sign,
        0 => {
            let mut e = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
        0x1f => sign | 0x7f80_0000 | (man << 13),
        _ => sign | ((exp + 127 - 15) << 23) | (man << 13),
    };
    f32::from_bits(bits)
}

fn pack_r11g11b10(c: [f32; 3]) -> u32 {
    // Mismo exponente que f16 (5 bits): se recortan los bits bajos de la mantisa. Sin signo.
    let h = |v: f32| -> u32 {
        let v = if v.is_nan() { v } else { v.max(0.0) };
        f32_to_f16(v) as u32 & 0x7fff
    };
    (h(c[0]) >> 4) | ((h(c[1]) >> 4) << 11) | ((h(c[2]) >> 5) << 22)
}

fn pack_rgb9e5(c: [f32; 3]) -> u32 {
    const MAX: f32 = 65408.0;
    let cl = |v: f32| if v.is_nan() { 0.0 } else { v.clamp(0.0, MAX) };
    let (r, g, b) = (cl(c[0]), cl(c[1]), cl(c[2]));
    let m = r.max(g).max(b);
    if m == 0.0 {
        return 0;
    }
    let mut e = (m.log2().floor() as i32).max(-16) + 1 + 15;
    let maxs = (m / 2f32.powi(e - 15 - 9) + 0.5).floor();
    if maxs >= 512.0 {
        e += 1;
    }
    let q = |v: f32| ((v / 2f32.powi(e - 15 - 9) + 0.5).floor() as u32).min(511);
    q(r) | (q(g) << 9) | (q(b) << 18) | ((e as u32 & 0x1f) << 27)
}

fn expand8(v: u32, bits: u32) -> u8 {
    let max = (1u32 << bits) - 1;
    ((v * 255 + max / 2) / max) as u8
}

/// Convierte `n` texels sin relleno de (`format`, `ty`) al almacenamiento `st`. `data` debe tener
/// exactamente [`image_bytes`] bytes y la combinacion debe estar validada.
pub fn convert(st: Storage, format: u32, ty: u32, data: &[u8], n: usize) -> Option<Vec<u8>> {
    if data.len() != image_bytes(format, ty, n as u64)? {
        return None;
    }
    // Formatos sin tamano de WebGL 1 (luminancia, alfa, empaquetados de 16 bits): la conversion de siempre.
    if matches!(format, ALPHA | LUMINANCE | LUMINANCE_ALPHA)
        || matches!(ty, UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | HALF_FLOAT_OES)
    {
        return formats::to_storage(format, ty, data, n as u32, 1);
    }
    let out_len = n.checked_mul(st.bytes() as usize)?;
    let mut out = Vec::with_capacity(out_len);
    let u32_at = |i: usize| u32::from_le_bytes([data[i], data[i + 1], data[i + 2], data[i + 3]]);
    match (st, ty) {
        // Empaquetados que se guardan tal cual.
        (Storage::Rgb10A2 | Storage::Rgb10A2U, UNSIGNED_INT_2_10_10_10_REV)
        | (Storage::R11G11B10F, UNSIGNED_INT_10F_11F_11F_REV)
        | (Storage::Rgb9E5, UNSIGNED_INT_5_9_9_9_REV)
        | (Storage::Depth32F, FLOAT)
        | (Storage::Depth32FStencil8, FLOAT_32_UNSIGNED_INT_24_8_REV) => out.extend_from_slice(data),
        (Storage::Rgba8, UNSIGNED_INT_2_10_10_10_REV) => {
            for i in 0..n {
                let v = u32_at(i * 4);
                out.extend_from_slice(&[
                    expand8((v & 0x3ff) >> 5, 5),
                    expand8(((v >> 10) & 0x3ff) >> 5, 5),
                    expand8(((v >> 20) & 0x3ff) >> 5, 5),
                    expand8(v >> 31, 1),
                ]);
            }
        }
        (Storage::R11G11B10F | Storage::Rgb9E5, HALF_FLOAT | FLOAT) => {
            let comp = |i: usize, k: usize| -> f32 {
                if ty == FLOAT {
                    f32::from_le_bytes(data[(i * 3 + k) * 4..(i * 3 + k) * 4 + 4].try_into().unwrap_or([0; 4]))
                } else {
                    f16_to_f32(u16::from_le_bytes([data[(i * 3 + k) * 2], data[(i * 3 + k) * 2 + 1]]))
                }
            };
            for i in 0..n {
                let c = [comp(i, 0), comp(i, 1), comp(i, 2)];
                let v = if st == Storage::Rgb9E5 { pack_rgb9e5(c) } else { pack_r11g11b10(c) };
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        (Storage::Depth16, UNSIGNED_SHORT) => out.extend_from_slice(data),
        (Storage::Depth16, UNSIGNED_INT) => {
            for i in 0..n {
                out.extend_from_slice(&((u32_at(i * 4) >> 16) as u16).to_le_bytes());
            }
        }
        // Direct3D guarda la profundidad en los 24 bits bajos y la plantilla en los altos.
        (Storage::Depth24Stencil8, UNSIGNED_INT) => {
            for i in 0..n {
                out.extend_from_slice(&(u32_at(i * 4) >> 8).to_le_bytes());
            }
        }
        (Storage::Depth24Stencil8, UNSIGNED_INT_24_8) => {
            for i in 0..n {
                let v = u32_at(i * 4);
                out.extend_from_slice(&((v >> 8) | ((v & 0xff) << 24)).to_le_bytes());
            }
        }
        _ => {
            if st.is_depth() || matches!(st, Storage::Rgb10A2 | Storage::Rgb10A2U | Storage::R11G11B10F | Storage::Rgb9E5) {
                return None;
            }
            let sc = components(format)? as usize;
            let dc = st.comps() as usize;
            let half_dst = matches!(st, Storage::R16F | Storage::Rg16F | Storage::Rgba16F);
            let src_size = match ty {
                UNSIGNED_BYTE | BYTE => 1,
                UNSIGNED_SHORT | SHORT | HALF_FLOAT => 2,
                _ => 4,
            };
            let dst_size = st.bytes() as usize / dc;
            if !(src_size == dst_size || (half_dst && ty == FLOAT)) {
                return None;
            }
            // Valor de alfa (o de componente que falta) para cada tipo.
            let one: &[u8] = match (ty, half_dst) {
                (FLOAT, true) | (HALF_FLOAT, _) => &[0x00, 0x3c],
                (FLOAT, false) => &[0, 0, 0x80, 0x3f],
                (UNSIGNED_BYTE, _) if format != RGB_INTEGER => &[255],
                (BYTE, _) if format != RGB_INTEGER => &[127],
                (UNSIGNED_BYTE | BYTE, _) => &[1],
                (UNSIGNED_SHORT | SHORT, _) => &[1, 0],
                _ => &[1, 0, 0, 0],
            };
            let zero = [0u8; 4];
            for i in 0..n {
                for k in 0..dc {
                    if k < sc {
                        let at = (i * sc + k) * src_size;
                        let s = &data[at..at + src_size];
                        if half_dst && ty == FLOAT {
                            let f = f32::from_le_bytes([s[0], s[1], s[2], s[3]]);
                            out.extend_from_slice(&f32_to_f16(f).to_le_bytes());
                        } else {
                            out.extend_from_slice(s);
                        }
                    } else if k == 3 {
                        out.extend_from_slice(one);
                    } else {
                        out.extend_from_slice(&zero[..dst_size]);
                    }
                }
            }
        }
    }
    (out.len() == out_len).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn half_round_trip() {
        for v in [0.0f32, 1.0, -2.5, 0.333, 65504.0, 1e-5, 6.1e-5] {
            let h = f32_to_f16(v);
            let back = f16_to_f32(h);
            assert!((back - v).abs() <= v.abs() * 1e-3 + 1e-7, "{v} -> {h:#x} -> {back}");
        }
        assert_eq!(f32_to_f16(1.0), 0x3c00);
        assert_eq!(f32_to_f16(f32::INFINITY), 0x7c00);
        assert!(f16_to_f32(f32_to_f16(f32::NAN)).is_nan());
    }

    #[test]
    fn rgb9e5_known_values() {
        // 1.0 en los tres: mantisa 256, exponente 16.
        assert_eq!(pack_rgb9e5([1.0, 1.0, 1.0]), 256 | (256 << 9) | (256 << 18) | (16 << 27));
        assert_eq!(pack_rgb9e5([0.0; 3]), 0);
    }

    #[test]
    fn r11g11b10_one() {
        // 1.0: exponente 15, mantisa 0.
        assert_eq!(pack_r11g11b10([1.0, 1.0, 1.0]), (15 << 6) | ((15 << 6) << 11) | ((15 << 5) << 22));
    }

    #[test]
    fn table_and_conversions() {
        assert_eq!(check_v2(RGBA8, RGBA, UNSIGNED_BYTE).unwrap().storage, Storage::Rgba8);
        assert_eq!(check_v2(RGBA8, RGB, UNSIGNED_BYTE).err(), Some(GlError::InvalidOperation));
        assert_eq!(check_v2(0x1234, RGBA, UNSIGNED_BYTE).err(), Some(GlError::InvalidValue));
        assert_eq!(check_v2(RGBA8, 0x1234, UNSIGNED_BYTE).err(), Some(GlError::InvalidEnum));
        assert_eq!(check_v2(RGBA, RGBA, FLOAT).err(), Some(GlError::InvalidOperation));
        // RGB8 se guarda como RGBA con alfa 255.
        assert_eq!(convert(Storage::Rgba8, RGB, UNSIGNED_BYTE, &[1, 2, 3], 1).unwrap(), vec![1, 2, 3, 255]);
        // RGBA16F desde reales de 32 bits.
        let src: Vec<u8> = [1.0f32, 0.5, 0.0, 2.0].iter().flat_map(|f| f.to_le_bytes()).collect();
        let h = convert(Storage::Rgba16F, RGBA, FLOAT, &src, 1).unwrap();
        assert_eq!(h, [0x3c00u16, 0x3800, 0, 0x4000].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        // RGB32UI: alfa entero 1.
        let src: Vec<u8> = [7u32, 8, 9].iter().flat_map(|v| v.to_le_bytes()).collect();
        let o = convert(Storage::Rgba32U, RGB_INTEGER, UNSIGNED_INT, &src, 1).unwrap();
        assert_eq!(o, [7u32, 8, 9, 1].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
        // Profundidad y plantilla de GL (profundidad arriba) a Direct3D (profundidad abajo).
        let o = convert(Storage::Depth24Stencil8, DEPTH_STENCIL, UNSIGNED_INT_24_8, &0xffff_ff05u32.to_le_bytes(), 1).unwrap();
        assert_eq!(u32::from_le_bytes(o.try_into().unwrap()), 0x05ff_ffff);
        // Datos cortos: nada.
        assert!(convert(Storage::R8, RED, UNSIGNED_BYTE, &[1], 2).is_none());
    }
}
