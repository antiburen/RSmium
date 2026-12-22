//! Conversiones de pixeles y tablas de WebGL que no dependen del DOM ni del motor de JS:
//! desempaquetado de subidas (`UNPACK_*`), imagenes RGBA8 a cada formato y tipo, lecturas al
//! formato de `readPixels`, matrices traspuestas y tipos de GL de los de GLSL. Las usa la API de
//! WebGL de `rsm-webapi`.

use crate::gl::UKind;
use crate::gl::consts::*;
use crate::gl::consts2::*;
use crate::gl::formats::Storage;
use crate::gl::formats2;
use crate::glsl::ir::{Kind, Scalar, Ty};

/// Bytes del origen que lee [`unpack_rows`]: asi se copia solo lo que hace falta.
pub fn rows_len(row: usize, h: usize, align: usize) -> Option<usize> {
    if h == 0 || row == 0 {
        return Some(0);
    }
    (row.div_ceil(align) * align).checked_mul(h - 1)?.checked_add(row)
}

/// Reempaqueta filas con alineacion de `UNPACK_ALIGNMENT` a filas seguidas, volteando si hace
/// falta. `None` si los datos no alcanzan.
pub fn unpack_rows(src: &[u8], row: usize, h: usize, align: usize, flip: bool) -> Option<Vec<u8>> {
    if h == 0 || row == 0 {
        return Some(Vec::new());
    }
    let stride = row.div_ceil(align) * align;
    if src.len() < rows_len(row, h, align)? {
        return None;
    }
    let mut out = Vec::with_capacity(row * h);
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        out.extend_from_slice(&src[sy * stride..sy * stride + row]);
    }
    Some(out)
}

/// RGBA8 sin premultiplicar (filas de arriba abajo) al formato y tipo pedidos, filas de abajo
/// arriba salvo con `UNPACK_FLIP_Y_WEBGL`... Las imagenes del DOM tienen la fila 0 arriba: GL
/// la toma como la fila 0 de la textura (t = 0), igual que los navegadores.
pub fn convert_rgba(rgba: &[u8], w: usize, h: usize, format: u32, ty: u32, flip: bool, premultiply: bool) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
            let a = p[3];
            let pm = |c: u8| if premultiply { ((c as u32 * a as u32 + 127) / 255) as u8 } else { c };
            let (r, g, b) = (pm(p[0]), pm(p[1]), pm(p[2]));
            let lum = r;
            match (format, ty) {
                (RGBA, UNSIGNED_BYTE) => out.extend_from_slice(&[r, g, b, a]),
                (RGB, UNSIGNED_BYTE) => out.extend_from_slice(&[r, g, b]),
                (LUMINANCE_ALPHA, UNSIGNED_BYTE) => out.extend_from_slice(&[lum, a]),
                (LUMINANCE, UNSIGNED_BYTE) => out.push(lum),
                (ALPHA, UNSIGNED_BYTE) => out.push(a),
                (RGB, UNSIGNED_SHORT_5_6_5) => out.extend_from_slice(&((((r as u16) >> 3) << 11 | ((g as u16) >> 2) << 5 | (b as u16) >> 3).to_le_bytes())),
                (RGBA, UNSIGNED_SHORT_4_4_4_4) => {
                    out.extend_from_slice(&((((r as u16) >> 4) << 12 | ((g as u16) >> 4) << 8 | ((b as u16) >> 4) << 4 | (a as u16) >> 4).to_le_bytes()))
                }
                (RGBA, UNSIGNED_SHORT_5_5_5_1) => {
                    out.extend_from_slice(&((((r as u16) >> 3) << 11 | ((g as u16) >> 3) << 6 | ((b as u16) >> 3) << 1 | (a as u16) >> 7).to_le_bytes()))
                }
                (_, FLOAT) => {
                    let c = [r, g, b, a].map(|v| v as f32 / 255.0);
                    let pick: &[f32] = match format {
                        RGBA => &c,
                        RGB => &c[..3],
                        LUMINANCE_ALPHA => &[c[0], c[3]],
                        LUMINANCE => &c[..1],
                        _ => &c[3..],
                    };
                    for v in pick {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                (_, HALF_FLOAT_OES) => {
                    let c = [r, g, b, a].map(|v| half(v as f32 / 255.0));
                    let pick: &[u16] = match format {
                        RGBA => &c,
                        RGB => &c[..3],
                        LUMINANCE_ALPHA => &[c[0], c[3]],
                        LUMINANCE => &c[..1],
                        _ => &c[3..],
                    };
                    for v in pick {
                        out.extend_from_slice(&v.to_le_bytes());
                    }
                }
                _ => return None,
            }
        }
    }
    Some(out)
}

/// `UNPACK_PREMULTIPLY_ALPHA_WEBGL` con los tipos empaquetados de 16 bits (`4_4_4_4`, `5_5_5_1`).
pub fn premultiply_packed(v: &mut [u8], ty: u32) {
    if !matches!(ty, UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1) {
        return;
    }
    for p in v.as_chunks_mut::<2>().0 {
        let x = u16::from_le_bytes([p[0], p[1]]);
        let y = if ty == UNSIGNED_SHORT_4_4_4_4 {
            let a = (x & 0xf) as u32;
            let c = |s: u32| ((((x >> s) & 0xf) as u32 * a + 7) / 15) as u16;
            (c(12) << 12) | (c(8) << 8) | (c(4) << 4) | a as u16
        } else if x & 1 == 0 {
            0
        } else {
            x
        };
        p.copy_from_slice(&y.to_le_bytes());
    }
}

/// Real de 32 bits a 16 (para valores de 0 a 1).
pub fn half(v: f32) -> u16 {
    if v <= 0.0 {
        return 0;
    }
    let bits = v.to_bits();
    let exp = ((bits >> 23) & 0xff) as i32 - 127 + 15;
    let man = (bits >> 13) & 0x3ff;
    if exp <= 0 {
        return 0;
    }
    ((exp as u32) << 10 | man) as u16
}

/// Tipo de vista que exige cada `type` de una subida.
pub fn view_matches(view: &str, ty: u32) -> bool {
    match ty {
        UNSIGNED_BYTE => matches!(view, "Uint8Array" | "Uint8ClampedArray"),
        UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 | UNSIGNED_SHORT => view == "Uint16Array",
        HALF_FLOAT_OES => matches!(view, "Uint16Array" | "Float16Array"),
        FLOAT => view == "Float32Array",
        UNSIGNED_INT | UNSIGNED_INT_24_8_WEBGL => view == "Uint32Array",
        _ => false,
    }
}

/// Matrices dadas por filas (`transpose = true`) a columnas.
pub fn transpose(kind: UKind, list: Vec<u32>) -> Vec<u32> {
    let (c, r) = match kind {
        UKind::Mat(n) => (n as usize, n as usize),
        UKind::MatCR(c, r) => (c as usize, r as usize),
        _ => return list,
    };
    let n = c * r;
    let mut out = list.clone();
    for (m, chunk) in list.chunks_exact(n).enumerate() {
        for col in 0..c {
            for row in 0..r {
                out[m * n + col * r + row] = chunk[row * c + col];
            }
        }
    }
    out
}

/// Vista que exige cada tipo de datos en WebGL 2.
pub fn view_matches2(view: &str, ty: u32) -> bool {
    match ty {
        UNSIGNED_BYTE => matches!(view, "Uint8Array" | "Uint8ClampedArray"),
        BYTE => view == "Int8Array",
        SHORT => view == "Int16Array",
        INT => view == "Int32Array",
        UNSIGNED_SHORT | UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1 => view == "Uint16Array",
        HALF_FLOAT => matches!(view, "Uint16Array" | "Float16Array"),
        UNSIGNED_INT | UNSIGNED_INT_2_10_10_10_REV | UNSIGNED_INT_10F_11F_11F_REV | UNSIGNED_INT_5_9_9_9_REV | UNSIGNED_INT_24_8 => view == "Uint32Array",
        FLOAT => view == "Float32Array",
        _ => false,
    }
}

pub fn elem_bytes(view: &str) -> usize {
    match view {
        "Int16Array" | "Uint16Array" | "Float16Array" => 2,
        "Int32Array" | "Uint32Array" | "Float32Array" => 4,
        "Float64Array" | "BigInt64Array" | "BigUint64Array" => 8,
        _ => 1,
    }
}

/// Parametros de desempaquetado (`UNPACK_*`) de WebGL 2.
pub struct Unpack {
    pub align: usize,
    pub row_length: usize,
    pub image_height: usize,
    pub skip_pixels: usize,
    pub skip_rows: usize,
    pub skip_images: usize,
    pub flip: bool,
    pub premul: bool,
}

/// Bytes del origen que lee [`unpack_box`] (hasta el ultimo texel).
pub fn box_len(tb: usize, w: usize, h: usize, d: usize, u: &Unpack) -> Option<usize> {
    if w == 0 || h == 0 || d == 0 {
        return Some(0);
    }
    let (stride, image, start) = box_layout(tb, w, h, u)?;
    start.checked_add((d - 1).checked_mul(image)?)?.checked_add((h - 1).checked_mul(stride)?)?.checked_add(w * tb)
}

/// Paso de fila, paso de imagen y primer byte.
fn box_layout(tb: usize, w: usize, h: usize, u: &Unpack) -> Option<(usize, usize, usize)> {
    let row_px = if u.row_length > 0 { u.row_length } else { w };
    let img_rows = if u.image_height > 0 { u.image_height } else { h };
    let row_bytes = row_px.checked_mul(tb)?;
    let stride = row_bytes.div_ceil(u.align) * u.align;
    let image = stride.checked_mul(img_rows)?;
    let start = u.skip_images.checked_mul(image)?.checked_add(u.skip_rows.checked_mul(stride)?)?.checked_add(u.skip_pixels.checked_mul(tb)?)?;
    Some((stride, image, start))
}

/// Copia `w x h x d` texels de `src` con los parametros de desempaquetado, sin relleno.
pub fn unpack_box(src: &[u8], tb: usize, w: usize, h: usize, d: usize, u: &Unpack) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || d == 0 {
        return Some(Vec::new());
    }
    if box_len(tb, w, h, d, u)? > src.len() {
        return None;
    }
    let (stride, image, start) = box_layout(tb, w, h, u)?;
    let mut out = Vec::with_capacity(w * h * d * tb);
    for z in 0..d {
        for y in 0..h {
            let sy = if u.flip { h - 1 - y } else { y };
            let at = start + z * image + sy * stride;
            out.extend_from_slice(&src[at..at + w * tb]);
        }
    }
    Some(out)
}

/// WebGL 2 (5.35): la fila (o la imagen en 3D) que se lee cabe en `UNPACK_ROW_LENGTH` (o
/// `UNPACK_IMAGE_HEIGHT`), que valen el ancho (o el alto) si son 0.
pub fn unpack_fits(u: &Unpack, w: i32, h: i32, three: bool) -> bool {
    let (w, h) = (w.max(0) as usize, h.max(0) as usize);
    let row = if u.row_length > 0 { u.row_length } else { w };
    let rows = if u.image_height > 0 { u.image_height } else { h };
    u.skip_pixels + w <= row && (!three || u.skip_rows + h <= rows)
}

/// RGBA8 de una imagen del DOM al formato y tipo pedidos (WebGL 2).
pub fn convert_rgba2(rgba: &[u8], w: usize, h: usize, format: u32, ty: u32, flip: bool, premul: bool) -> Option<Vec<u8>> {
    if matches!(ty, UNSIGNED_SHORT_5_6_5 | UNSIGNED_SHORT_4_4_4_4 | UNSIGNED_SHORT_5_5_5_1)
        || matches!(format, LUMINANCE | LUMINANCE_ALPHA | ALPHA) && ty == UNSIGNED_BYTE
    {
        return convert_rgba(rgba, w, h, format, ty, flip, premul);
    }
    // Empaquetados de 32 bits: se pasa por reales (o enteros de 10 y 2 bits) y se empaqueta.
    if matches!(ty, UNSIGNED_INT_2_10_10_10_REV | UNSIGNED_INT_10F_11F_11F_REV | UNSIGNED_INT_5_9_9_9_REV) {
        let mut out = Vec::with_capacity(w * h * 4);
        let mut floats = Vec::with_capacity(w * h * 12);
        for y in 0..h {
            let sy = if flip { h - 1 - y } else { y };
            for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
                let a = p[3] as u32;
                let pm = |c: u8| if premul { (c as u32 * a + 127) / 255 } else { c as u32 };
                let (r, g, b) = (pm(p[0]), pm(p[1]), pm(p[2]));
                if ty == UNSIGNED_INT_2_10_10_10_REV {
                    let q = |v: u32, max: u32| (v * max + 127) / 255;
                    out.extend_from_slice(&(q(r, 1023) | (q(g, 1023) << 10) | (q(b, 1023) << 20) | (q(a, 3) << 30)).to_le_bytes());
                } else {
                    for c in [r, g, b] {
                        floats.extend_from_slice(&(c as f32 / 255.0).to_le_bytes());
                    }
                }
            }
        }
        if ty == UNSIGNED_INT_2_10_10_10_REV {
            return Some(out);
        }
        let st = if ty == UNSIGNED_INT_10F_11F_11F_REV { Storage::R11G11B10F } else { Storage::Rgb9E5 };
        return formats2::convert(st, RGB, FLOAT, &floats, w * h);
    }
    let pick: &[usize] = match format {
        RED | RED_INTEGER | LUMINANCE => &[0],
        RG | RG_INTEGER => &[0, 1],
        RGB | RGB_INTEGER => &[0, 1, 2],
        RGBA | RGBA_INTEGER => &[0, 1, 2, 3],
        LUMINANCE_ALPHA => &[0, 3],
        ALPHA => &[3],
        _ => return None,
    };
    let mut out = Vec::new();
    for y in 0..h {
        let sy = if flip { h - 1 - y } else { y };
        for p in rgba.get(sy * w * 4..(sy + 1) * w * 4)?.as_chunks::<4>().0 {
            let a = p[3];
            let pm = |c: u8| if premul { ((c as u32 * a as u32 + 127) / 255) as u8 } else { c };
            let c = [pm(p[0]), pm(p[1]), pm(p[2]), a];
            for &k in pick {
                let v = c[k];
                match ty {
                    UNSIGNED_BYTE | BYTE => out.push(v),
                    HALF_FLOAT => out.extend_from_slice(&formats2::f32_to_f16(v as f32 / 255.0).to_le_bytes()),
                    FLOAT => out.extend_from_slice(&(v as f32 / 255.0).to_le_bytes()),
                    UNSIGNED_SHORT | SHORT => out.extend_from_slice(&(v as u16).to_le_bytes()),
                    UNSIGNED_INT | INT => out.extend_from_slice(&(v as u32).to_le_bytes()),
                    _ => return None,
                }
            }
        }
    }
    Some(out)
}

/// Pixeles del almacenamiento `st` (filas seguidas) al formato canonico de `readPixels`.
pub fn storage_to_read(st: Storage, data: &[u8], format: u32, ty: u32) -> Option<Vec<u8>> {
    let bpp = st.bytes() as usize;
    let n = data.len() / bpp;
    let mut out = Vec::new();
    let comps = st.comps() as usize;
    for i in 0..n {
        let p = &data[i * bpp..(i + 1) * bpp];
        match (format, ty) {
            (RGBA, UNSIGNED_BYTE) => match st {
                Storage::Rgba8 | Storage::Srgb8A8 => out.extend_from_slice(p),
                Storage::R8 => out.extend_from_slice(&[p[0], 0, 0, 255]),
                Storage::Rg8 => out.extend_from_slice(&[p[0], p[1], 0, 255]),
                Storage::Rgb10A2 => {
                    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    let c = |s: u32| (((v >> s) & 0x3ff) * 255 / 1023) as u8;
                    out.extend_from_slice(&[c(0), c(10), c(20), ((v >> 30) * 85) as u8]);
                }
                _ => return None,
            },
            (RGBA, UNSIGNED_INT_2_10_10_10_REV) => out.extend_from_slice(p),
            (RGBA_INTEGER, INT | UNSIGNED_INT) => {
                let size = bpp / comps;
                let signed = st.is_signed_integer();
                let mut v = [0u32, 0, 0, 1];
                if st == Storage::Rgb10A2U {
                    let x = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    v = [x & 0x3ff, (x >> 10) & 0x3ff, (x >> 20) & 0x3ff, x >> 30];
                } else {
                    for (k, c) in v.iter_mut().enumerate().take(comps) {
                        let b = &p[k * size..(k + 1) * size];
                        *c = match (size, signed) {
                            (1, true) => b[0] as i8 as i32 as u32,
                            (1, false) => b[0] as u32,
                            (2, true) => i16::from_le_bytes([b[0], b[1]]) as i32 as u32,
                            (2, false) => u16::from_le_bytes([b[0], b[1]]) as u32,
                            _ => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
                        };
                    }
                }
                for c in v {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
            (RGBA, FLOAT) => {
                let mut v = [0.0f32, 0.0, 0.0, 1.0];
                match st {
                    Storage::R16F | Storage::Rg16F | Storage::Rgba16F => {
                        for (k, c) in v.iter_mut().enumerate().take(comps) {
                            *c = formats2::f16_to_f32(u16::from_le_bytes([p[k * 2], p[k * 2 + 1]]));
                        }
                    }
                    Storage::R32F | Storage::Rg32F | Storage::Rgba32F => {
                        for (k, c) in v.iter_mut().enumerate().take(comps) {
                            *c = f32::from_le_bytes([p[k * 4], p[k * 4 + 1], p[k * 4 + 2], p[k * 4 + 3]]);
                        }
                    }
                    Storage::R11G11B10F => {
                        let x = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                        let h = |bits: u32, mant: u32| formats2::f16_to_f32((bits << (10 - mant)) as u16);
                        v = [h(x & 0x7ff, 6), h((x >> 11) & 0x7ff, 6), h((x >> 22) & 0x3ff, 5), 1.0];
                    }
                    _ => return None,
                }
                for c in v {
                    out.extend_from_slice(&c.to_le_bytes());
                }
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Tipo de GL de un tipo de GLSL.
pub fn gl_type(t: Ty) -> u32 {
    match t.kind {
        Kind::Vec(Scalar::Float, 1) => FLOAT,
        Kind::Vec(Scalar::Float, 2) => FLOAT_VEC2,
        Kind::Vec(Scalar::Float, 3) => FLOAT_VEC3,
        Kind::Vec(Scalar::Float, _) => FLOAT_VEC4,
        Kind::Vec(Scalar::Int, 1) => INT,
        Kind::Vec(Scalar::Int, 2) => INT_VEC2,
        Kind::Vec(Scalar::Int, 3) => INT_VEC3,
        Kind::Vec(Scalar::Int, _) => INT_VEC4,
        Kind::Vec(Scalar::Bool, 1) => BOOL,
        Kind::Vec(Scalar::Bool, 2) => BOOL_VEC2,
        Kind::Vec(Scalar::Bool, 3) => BOOL_VEC3,
        Kind::Vec(Scalar::Bool, _) => BOOL_VEC4,
        Kind::Mat(2, _) => FLOAT_MAT2,
        Kind::Mat(3, _) => FLOAT_MAT3,
        Kind::Mat(..) => FLOAT_MAT4,
        Kind::Sampler(s) if s.dim == crate::glsl::ir::Dim::Cube => SAMPLER_CUBE,
        Kind::Sampler(_) => SAMPLER_2D,
        _ => 0,
    }
}

/// Nombre con caracteres fuera del juego de GLSL (WebGL: `INVALID_VALUE`).
pub fn bad_name(s: &str) -> bool {
    !s.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.[] +-/*%<>^|&~=!:;,?#()".contains(&b) || b == b' ' || (9..=13).contains(&b))
}

pub fn f16_to_f32(h: u16) -> f32 {
    let s = (h >> 15) as u32;
    let e = ((h >> 10) & 0x1f) as u32;
    let m = (h & 0x3ff) as u32;
    let bits = if e == 0 {
        if m == 0 {
            s << 31
        } else {
            let mut e = 127 - 15 + 1;
            let mut m = m;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            (s << 31) | ((e as u32) << 23) | ((m & 0x3ff) << 13)
        }
    } else if e == 31 {
        (s << 31) | 0x7f80_0000 | (m << 13)
    } else {
        (s << 31) | ((e + 127 - 15) << 23) | (m << 13)
    };
    f32::from_bits(bits)
}

/// Nombre de un bloque sin el indice de elemento (`B[1]` es el elemento 1 del bloque `B`).
pub fn block_index(prog: &crate::glsl::link::Program, name: &str) -> u32 {
    prog.blocks.iter().position(|b| b.name == name || (b.name.ends_with("[0]") && b.name[..b.name.len() - 3] == *name)).map_or(INVALID_INDEX, |i| i as u32)
}
