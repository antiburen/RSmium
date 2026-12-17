//! Formatos de textura de WebGL 1: combinaciones validas, bytes por texel y conversion al
//! formato en que se guardan en la GPU (RGBA de 8 bits, o de reales de 16/32 bits).

use super::consts::*;
use super::{Exts, GlError};

/// Formato de almacenamiento en la GPU.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Storage {
    Rgba8,
    Rgba16F,
    Rgba32F,
    Depth16,
    Depth24Stencil8,
    // Los de WebGL 2 (ver `formats2`).
    Srgb8A8,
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
    Depth32F,
    Depth32FStencil8,
}

impl Storage {
    pub fn bytes(self) -> u32 {
        use Storage::*;
        match self {
            R8 | R8Snorm | R8I | R8U => 1,
            Depth16 | Rg8 | Rg8Snorm | R16F | Rg8I | Rg8U | R16I | R16U => 2,
            Rgba8 | Srgb8A8 | Rgba8Snorm | Depth24Stencil8 | Depth32F | Rg16F | R32F | R11G11B10F | Rgb10A2 | Rgb10A2U | Rgb9E5 | Rgba8I | Rgba8U | Rg16I
            | Rg16U | R32I | R32U => 4,
            Rgba16F | Rg32F | Rgba16I | Rgba16U | Rg32I | Rg32U | Depth32FStencil8 => 8,
            Rgba32F | Rgba32I | Rgba32U => 16,
        }
    }
}

/// Componentes de un formato sin empaquetar.
pub fn components(format: u32) -> Option<u32> {
    Some(match format {
        ALPHA | LUMINANCE | DEPTH_COMPONENT => 1,
        LUMINANCE_ALPHA | DEPTH_STENCIL => 2,
        RGB => 3,
        RGBA => 4,
        _ => return None,
    })
}

/// Comprueba `format` y `type` de `texImage2D`: enumeracion desconocida o no activada
/// (`INVALID_ENUM`) o combinacion invalida (`INVALID_OPERATION`).
pub fn check_format_type(format: u32, ty: u32, exts: &Exts) -> Result<(), GlError> {
    let fmt_ok = match format {
        ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA => true,
        DEPTH_COMPONENT | DEPTH_STENCIL => exts.depth_texture,
        _ => false,
    };
    let ty_ok = match ty {
        UNSIGNED_BYTE | UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => true,
        FLOAT => exts.texture_float,
        HALF_FLOAT_OES => exts.texture_half_float,
        UNSIGNED_SHORT | UNSIGNED_INT | UNSIGNED_INT_24_8_WEBGL => exts.depth_texture,
        _ => false,
    };
    if !fmt_ok || !ty_ok {
        return Err(GlError::InvalidEnum);
    }
    if texel_bytes(format, ty).is_none() {
        return Err(GlError::InvalidOperation);
    }
    Ok(())
}

/// Bytes por texel de la combinacion, o `None` si no es valida.
pub fn texel_bytes(format: u32, ty: u32) -> Option<u32> {
    Some(match (format, ty) {
        (ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA, UNSIGNED_BYTE) => components(format)?,
        (RGB, UNSIGNED_SHORT_5_6_5) | (RGBA, UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1) => 2,
        (ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA, FLOAT) => components(format)? * 4,
        (ALPHA | LUMINANCE | LUMINANCE_ALPHA | RGB | RGBA, HALF_FLOAT_OES) => components(format)? * 2,
        (DEPTH_COMPONENT, UNSIGNED_SHORT) => 2,
        (DEPTH_COMPONENT, UNSIGNED_INT) => 4,
        (DEPTH_STENCIL, UNSIGNED_INT_24_8_WEBGL) => 4,
        _ => return None,
    })
}

pub fn storage_of(format: u32, ty: u32) -> Storage {
    match (format, ty) {
        (DEPTH_COMPONENT, UNSIGNED_SHORT) => Storage::Depth16,
        (DEPTH_COMPONENT | DEPTH_STENCIL, _) => Storage::Depth24Stencil8,
        (_, FLOAT) => Storage::Rgba32F,
        (_, HALF_FLOAT_OES) => Storage::Rgba16F,
        _ => Storage::Rgba8,
    }
}

/// Bytes de una imagen `w` x `h` sin relleno, sin desbordar.
pub fn image_bytes(format: u32, ty: u32, w: u32, h: u32) -> Option<usize> {
    (texel_bytes(format, ty)? as usize).checked_mul(w as usize)?.checked_mul(h as usize)
}

fn expand(v: u16, bits: u32) -> u8 {
    let max = (1u32 << bits) - 1;
    ((v as u32 * 255 + max / 2) / max) as u8
}

const HALF_ONE: u16 = 0x3C00;

/// Convierte texels sin relleno de `format`/`ty` al almacenamiento de la GPU. `data` debe tener
/// exactamente [`image_bytes`] bytes.
pub fn to_storage(format: u32, ty: u32, data: &[u8], w: u32, h: u32) -> Option<Vec<u8>> {
    let n = (w as usize).checked_mul(h as usize)?;
    if data.len() != image_bytes(format, ty, w, h)? {
        return None;
    }
    let st = storage_of(format, ty);
    let mut out = Vec::with_capacity(n.checked_mul(st.bytes() as usize)?);
    match (st, ty) {
        (Storage::Rgba8, UNSIGNED_BYTE) => {
            let c = components(format)? as usize;
            for p in data.chunks_exact(c) {
                let px = match format {
                    ALPHA => [0, 0, 0, p[0]],
                    LUMINANCE => [p[0], p[0], p[0], 255],
                    LUMINANCE_ALPHA => [p[0], p[0], p[0], p[1]],
                    RGB => [p[0], p[1], p[2], 255],
                    _ => [p[0], p[1], p[2], p[3]],
                };
                out.extend_from_slice(&px);
            }
        }
        (Storage::Rgba8, _) => {
            for p in data.as_chunks::<2>().0 {
                let v = u16::from_le_bytes([p[0], p[1]]);
                let px = match ty {
                    UNSIGNED_SHORT_5_6_5 => [expand(v >> 11, 5), expand((v >> 5) & 0x3f, 6), expand(v & 0x1f, 5), 255],
                    UNSIGNED_SHORT_4_4_4_4 => [expand(v >> 12, 4), expand((v >> 8) & 0xf, 4), expand((v >> 4) & 0xf, 4), expand(v & 0xf, 4)],
                    _ => [expand(v >> 11, 5), expand((v >> 6) & 0x1f, 5), expand((v >> 1) & 0x1f, 5), if v & 1 != 0 { 255 } else { 0 }],
                };
                out.extend_from_slice(&px);
            }
        }
        (Storage::Rgba32F, _) => {
            let c = components(format)? as usize;
            let one = 1.0f32.to_le_bytes();
            let zero = [0u8; 4];
            for p in data.chunks_exact(c * 4) {
                let g = |i: usize| -> [u8; 4] { [p[i * 4], p[i * 4 + 1], p[i * 4 + 2], p[i * 4 + 3]] };
                let px: [[u8; 4]; 4] = match format {
                    ALPHA => [zero, zero, zero, g(0)],
                    LUMINANCE => [g(0), g(0), g(0), one],
                    LUMINANCE_ALPHA => [g(0), g(0), g(0), g(1)],
                    RGB => [g(0), g(1), g(2), one],
                    _ => [g(0), g(1), g(2), g(3)],
                };
                for c in px {
                    out.extend_from_slice(&c);
                }
            }
        }
        (Storage::Rgba16F, _) => {
            let c = components(format)? as usize;
            let one = HALF_ONE.to_le_bytes();
            let zero = [0u8; 2];
            for p in data.chunks_exact(c * 2) {
                let g = |i: usize| -> [u8; 2] { [p[i * 2], p[i * 2 + 1]] };
                let px: [[u8; 2]; 4] = match format {
                    ALPHA => [zero, zero, zero, g(0)],
                    LUMINANCE => [g(0), g(0), g(0), one],
                    LUMINANCE_ALPHA => [g(0), g(0), g(0), g(1)],
                    RGB => [g(0), g(1), g(2), one],
                    _ => [g(0), g(1), g(2), g(3)],
                };
                for c in px {
                    out.extend_from_slice(&c);
                }
            }
        }
        _ => return None,
    }
    Some(out)
}

/// Texels a cero en el almacenamiento (para niveles sin datos).
pub fn zeros(format: u32, ty: u32, w: u32, h: u32) -> Option<Vec<u8>> {
    let st = storage_of(format, ty);
    let n = (w as usize).checked_mul(h as usize)?.checked_mul(st.bytes() as usize)?;
    Some(vec![0u8; n])
}

/// Formatos internos de `renderbufferStorage` en WebGL 1.
pub fn renderbuffer_storage(internal: u32, exts: &Exts) -> Option<Storage> {
    Some(match internal {
        RGBA4 | RGB565 | RGB5_A1 => Storage::Rgba8,
        DEPTH_COMPONENT16 => Storage::Depth16,
        STENCIL_INDEX8 | DEPTH_STENCIL => Storage::Depth24Stencil8,
        RGBA32F_EXT if exts.color_buffer_float => Storage::Rgba32F,
        RGBA16F_EXT if exts.color_buffer_half_float => Storage::Rgba16F,
        _ => return None,
    })
}
