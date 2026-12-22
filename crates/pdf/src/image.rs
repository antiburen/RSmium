//! Imagenes (ISO 32000-1, 8.9 y 11.6.5): XObjects de imagen e imagenes en linea a RGBA, con
//! `/Decode`, mascaras de bits (`/ImageMask`), mascaras por color y por imagen (`/Mask`) y mascaras
//! suaves (`/SMask`). DCT va por `rsm-image`; JPX, JBIG2 y CCITT no estan en v1 y se pintan como
//! un hueco gris.
//!
//! Las dimensiones se comprueban contra `Limits::max_image_pixels` antes de reservar nada, y una
//! imagen mas grande que [`MAX_OUTPUT_PIXELS`] se reduce al convertirla. Datos cortos dan ceros
//! (como los lectores reales), nunca un panico.

use crate::Error;
use crate::color::ColorSpace;
use crate::document::Document;
use crate::filters::{Decoded, ImageCodec};
use crate::function::BitReader;
use crate::object::{Dict, Object};

/// Pixeles de la imagen que se entrega al pintor; por encima se reduce por un factor entero.
pub const MAX_OUTPUT_PIXELS: u64 = 1 << 24;
/// Lado maximo de una imagen (lo que acepta `rsm-gfx`).
pub const MAX_SIDE: u32 = 32768;
/// Colores distintos que se recuerdan al convertir una imagen de un espacio caro.
pub const MAX_COLOR_CACHE: usize = 65536;
/// Casillas de la cache de colores de correspondencia directa: `1 << COLOR_SLOT_BITS`.
pub const COLOR_SLOT_BITS: u32 = 16;
/// Pasos que cuesta cada color calculado de un espacio caro, ademas de su funcion: leer las
/// componentes, escalarlas y guardar el resultado (medido con DeviceN de 16 tintas).
pub const COLOR_STEPS: u64 = 64;
/// Pasos por pixel de la imagen que se entrega: decodificar y convertir sus muestras y, al
/// rasterizarla, sus mipmaps (medido: unos 8 ns por pixel lo primero y 4 lo segundo).
pub const PIXEL_STEPS: u64 = 3;
/// Lo mismo en un JPEG, que ademas se cobra por bloques (unos 8 ns por pixel al decodificar uno
/// real y 4 los mipmaps).
pub const JPEG_PIXEL_STEPS: u64 = 2;
/// Pasos por pixel de mas con muestras de 16 bits o en Lab (unos 20 ns mas).
pub const WIDE_PIXEL_STEPS: u64 = 2;
/// Pasos de cada bloque de 8 x 8 de un JPEG: decodificarlo, transformarlo y reservar sus
/// coeficientes (medido: unos 90 ns), mas uno por cada scan que lo recorre (unos 10 ns; los
/// progresivos pueden traer miles de scans casi vacios).
pub const JPEG_BLOCK_STEPS: u64 = 9;

/// Imagen RGBA8 sin premultiplicar.
#[derive(Clone, Debug, PartialEq)]
pub struct Raster {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Por que no se pudo pintar una imagen y se pinta un hueco.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Missing {
    /// Codec fuera de v1 (JPX, JBIG2, CCITT).
    Codec,
}

/// Dimensiones validadas de una imagen.
fn dims(d: &Dict, doc: &Document) -> Result<(u32, u32), Error> {
    let w = d.int("Width").unwrap_or(0);
    let h = d.int("Height").unwrap_or(0);
    if w <= 0 || h <= 0 || w > MAX_SIDE as i64 * 16 || h > MAX_SIDE as i64 * 16 {
        return Err(Error::Syntax("dimensiones de imagen", 0));
    }
    if (w as u64).saturating_mul(h as u64) > doc.limits().max_image_pixels {
        return Err(Error::Limit("pixeles de una imagen"));
    }
    Ok((w as u32, h as u32))
}

/// Factor de reduccion para no pasar de [`MAX_OUTPUT_PIXELS`] ni de [`MAX_SIDE`].
fn reduction(w: u32, h: u32) -> u32 {
    let mut f = 1u32;
    while (w.div_ceil(f) as u64 * h.div_ceil(f) as u64) > MAX_OUTPUT_PIXELS || w.div_ceil(f) > MAX_SIDE || h.div_ceil(f) > MAX_SIDE {
        f += 1;
    }
    f
}

/// Diccionario de imagen con los valores que importan resueltos.
fn resolved(doc: &Document, d: &Dict) -> Result<Dict, Error> {
    let mut out = Dict::default();
    for (k, v) in &d.0 {
        let v = match k.as_slice() {
            // Se resuelven al usarse (pueden ser streams grandes).
            b"SMask" | b"Mask" | b"ColorSpace" | b"CS" => v.clone(),
            _ => doc.resolve(v)?,
        };
        out.0.push((k.clone(), v));
    }
    Ok(out)
}

/// Decodifica una imagen. `fill` es el color (RGBA 0..1) de las mascaras de bits.
pub fn decode(doc: &Document, dict: &Dict, data: Decoded, res: Option<&Dict>, fill: [f32; 4]) -> Result<Result<Raster, Missing>, Error> {
    let d = resolved(doc, dict)?;
    let (w, h) = dims(&d, doc)?;
    let is_mask = d.get("ImageMask").and_then(Object::as_bool).unwrap_or(false);
    let decode_arr: Option<Vec<f64>> = d.get("Decode").and_then(Object::as_array).map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect());
    if let Some((codec, _)) = &data.image
        && *codec != ImageCodec::Dct
    {
        return Ok(Err(Missing::Codec));
    }
    let f = reduction(w, h);
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    let per_pixel = if matches!(data.image, Some((ImageCodec::Dct, _))) { JPEG_PIXEL_STEPS } else { PIXEL_STEPS };
    doc.budget().steps(ow as u64 * oh as u64 * per_pixel)?;
    // El RGBA que se entrega (y la copia que hace quien lo pinta) es memoria de la pagina.
    doc.budget().decoded(ow as usize * oh as usize * 8)?;
    let mut out = if is_mask {
        let inverted = decode_arr.as_ref().is_some_and(|a| a.first() == Some(&1.0));
        let bits = stencil(&data.data, w, h, f);
        let c = fill.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8);
        let mut rgba = vec![0u8; bits.len() * 4];
        for (i, &b) in bits.iter().enumerate() {
            // Muestra 0 pinta (con Decode por defecto).
            if (b == 0) != inverted {
                rgba[i * 4..i * 4 + 4].copy_from_slice(&c);
            }
        }
        Raster { width: ow, height: oh, rgba }
    } else {
        let cs_obj = d.get("ColorSpace").cloned();
        let cs = match &cs_obj {
            Some(o) => ColorSpace::parse(doc, o, res)?,
            // Sin espacio: solo valido en JPX; DCT trae el suyo.
            None => ColorSpace::Gray,
        };
        if let Some((ImageCodec::Dct, _)) = &data.image {
            let mut r = jpeg(doc, &data.data, f)?;
            if cs.ncomps() == 1 && decode_arr.as_ref().is_some_and(|a| a.first() == Some(&1.0)) {
                for p in r.rgba.as_chunks_mut::<4>().0 {
                    p[0] = 255 - p[0];
                    p[1] = 255 - p[1];
                    p[2] = 255 - p[2];
                }
            }
            r
        } else {
            let bpc = d.int("BitsPerComponent").unwrap_or(8);
            if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
                return Err(Error::Syntax("/BitsPerComponent", 0));
            }
            let bpc = bpc as u32;
            let decode = decode_arr.filter(|a| a.len() >= 2 * cs.ncomps()).unwrap_or_else(|| cs.default_decode(bpc));
            let mut r = samples(doc, &data.data, w, h, f, bpc, &cs, &decode)?;
            // Mascara por color: muestras crudas dentro de los rangos -> transparente.
            if let Some(Object::Array(ranges)) = d.get("Mask").map(|m| doc.resolve(m)).transpose()? {
                color_key(&mut r, &data.data, w, h, f, bpc, cs.ncomps(), &ranges);
            }
            r
        }
    };
    if !is_mask {
        // `/SMask` manda sobre `/Mask`.
        if let Some(sm) = d.get("SMask") {
            let sm = doc.resolve(sm)?;
            if let Some(s) = sm.as_stream()
                && let Some(a) = alpha_of(doc, &s.dict, doc.stream_data(s)?, ow, oh, false)?
            {
                apply_alpha(&mut out, &a);
            }
        } else if let Some(m) = d.get("Mask") {
            let m = doc.resolve(m)?;
            if let Some(s) = m.as_stream()
                && let Some(a) = alpha_of(doc, &s.dict, doc.stream_data(s)?, ow, oh, true)?
            {
                apply_alpha(&mut out, &a);
            }
        }
    }
    Ok(Ok(out))
}

fn apply_alpha(r: &mut Raster, a: &[u8]) {
    for (p, &v) in r.rgba.as_chunks_mut::<4>().0.iter_mut().zip(a) {
        p[3] = ((p[3] as u32 * v as u32 + 127) / 255) as u8;
    }
}

/// Alfa de una mascara (suave, o de bits si `stencil`) reescalada a `ow` x `oh`.
fn alpha_of(doc: &Document, dict: &Dict, data: Decoded, ow: u32, oh: u32, is_stencil: bool) -> Result<Option<Vec<u8>>, Error> {
    let d = resolved(doc, dict)?;
    let (w, h) = dims(&d, doc)?;
    let decode: Option<Vec<f64>> = d.get("Decode").and_then(Object::as_array).map(|a| a.iter().map(|x| x.as_f64().unwrap_or(0.0)).collect());
    let f = reduction(w, h);
    let (mw, mh) = (w.div_ceil(f), h.div_ceil(f));
    doc.budget().steps(mw as u64 * mh as u64 * PIXEL_STEPS + ow as u64 * oh as u64 / 2)?;
    let gray: Vec<u8> = if is_stencil {
        let inverted = decode.as_ref().is_some_and(|a| a.first() == Some(&1.0));
        // En `/Mask` de stream, la muestra 1 enmascara (no pinta) salvo Decode invertido.
        stencil(&data.data, w, h, f).into_iter().map(|b| if (b == 0) != inverted { 255 } else { 0 }).collect()
    } else {
        let r = match &data.image {
            Some((ImageCodec::Dct, _)) => jpeg(doc, &data.data, f)?,
            Some(_) => return Ok(None),
            None => {
                let bpc = d.int("BitsPerComponent").unwrap_or(8);
                if !matches!(bpc, 1 | 2 | 4 | 8 | 16) {
                    return Ok(None);
                }
                let dec = decode.filter(|a| a.len() >= 2).unwrap_or_else(|| vec![0.0, 1.0]);
                samples(doc, &data.data, w, h, f, bpc as u32, &ColorSpace::Gray, &dec)?
            }
        };
        r.rgba.as_chunks::<4>().0.iter().map(|p| p[0]).collect()
    };
    // Vecino mas cercano a las dimensiones de la imagen.
    let mut out = vec![255u8; ow as usize * oh as usize];
    for y in 0..oh as usize {
        let sy = (y * mh as usize / oh as usize).min(mh as usize - 1);
        for x in 0..ow as usize {
            let sx = (x * mw as usize / ow as usize).min(mw as usize - 1);
            out[y * ow as usize + x] = gray.get(sy * mw as usize + sx).copied().unwrap_or(255);
        }
    }
    Ok(Some(out))
}

/// Bits de una mascara de 1 bit, reducida por `f` (se toma la muestra de arriba a la izquierda).
fn stencil(data: &[u8], w: u32, h: u32, f: u32) -> Vec<u8> {
    let (w, h, f) = (w as usize, h as usize, f as usize);
    let row = w.div_ceil(8);
    let (ow, oh) = (w.div_ceil(f), h.div_ceil(f));
    let mut out = Vec::with_capacity(ow * oh);
    for oy in 0..oh {
        let y = oy * f;
        for ox in 0..ow {
            let x = ox * f;
            let byte = data.get(y * row + x / 8).copied().unwrap_or(0);
            out.push((byte >> (7 - x % 8)) & 1);
        }
    }
    out
}

/// JPEG por `rsm-image`, reducido si hace falta.
fn jpeg(doc: &Document, data: &[u8], f: u32) -> Result<Raster, Error> {
    let (blocks, scans) = jpeg_work(data);
    // Recorrer los marcadores; cada bloque se decodifica y transforma una vez y se visita en cada
    // scan; sus coeficientes (64 de 16 bits) se guardan para toda la imagen.
    let mut b = doc.budget();
    b.steps(data.len() as u64 / 16)?;
    b.steps(blocks.saturating_mul(JPEG_BLOCK_STEPS).saturating_add(blocks.saturating_mul(scans)))?;
    b.decoded(usize::try_from(blocks.saturating_mul(128)).unwrap_or(usize::MAX))?;
    drop(b);
    let limits = rsm_image::Limits { max_pixels: MAX_OUTPUT_PIXELS * 64, max_bytes: 1 << 30, max_dimension: MAX_SIDE * 16 };
    let denom = match f {
        1 => 1,
        2 => 2,
        3 | 4 => 4,
        _ => 8,
    };
    let img = rsm_image::decode_scaled(data, &limits, denom).map_err(|_| Error::Syntax("JPEG", 0))?;
    let (w, h) = (img.width, img.height);
    if w == 0 || h == 0 {
        return Err(Error::Syntax("JPEG", 0));
    }
    // Si aun excede (factor > 8), se reduce por muestreo.
    let g = reduction(w, h);
    if g == 1 {
        return Ok(Raster { width: w, height: h, rgba: img.rgba });
    }
    let (ow, oh) = (w.div_ceil(g), h.div_ceil(g));
    let mut rgba = Vec::with_capacity(ow as usize * oh as usize * 4);
    for y in 0..oh {
        for x in 0..ow {
            let i = ((y * g) as usize * w as usize + (x * g) as usize) * 4;
            rgba.extend_from_slice(img.rgba.get(i..i + 4).unwrap_or(&[0, 0, 0, 255]));
        }
    }
    Ok(Raster { width: ow, height: oh, rgba })
}

/// Muestras crudas a RGBA, con `/Decode` y el espacio de color, reducidas por `f`.
#[allow(clippy::too_many_arguments)]
fn samples(doc: &Document, data: &[u8], w: u32, h: u32, f: u32, bpc: u32, cs: &ColorSpace, decode: &[f64]) -> Result<Raster, Error> {
    let n = cs.ncomps();
    if n == 0 {
        return Err(Error::Syntax("imagen con espacio Pattern", 0));
    }
    let (wu, hu, fu) = (w as usize, h as usize, f as usize);
    let (ow, oh) = (wu.div_ceil(fu), hu.div_ceil(fu));
    let row_bits = wu * n * bpc as usize;
    let row_bytes = row_bits.div_ceil(8);
    let max = ((1u64 << bpc) - 1) as f64;
    let mut rgba = vec![255u8; ow * oh * 4];
    let to8 = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
    let dmap = |k: usize, raw: u32| -> f64 { decode[2 * k] + raw as f64 * (decode[2 * k + 1] - decode[2 * k]) / max };
    // Tabla por valor crudo cuando el espacio tiene un componente y pocos bits.
    let lut: Option<Vec<[u8; 3]>> = (n == 1 && bpc <= 8).then(|| (0..=max as u32).map(|v| cs.to_rgb(&[dmap(0, v)]).map(to8)).collect());
    doc.charge_functions()?;
    let fast = matches!(cs, ColorSpace::Rgb | ColorSpace::Cmyk) && bpc == 8 && decode.chunks(2).take(n).all(|p| p == [0.0, 1.0]);
    if bpc == 16 || matches!(cs, ColorSpace::Lab { .. }) {
        doc.budget().steps((ow * oh) as u64 * WIDE_PIXEL_STEPS)?;
    }
    // Cache de colores de espacios caros (DeviceN, Lab) por valor crudo. Con hasta 16
    // componentes (de 8 bits como mucho) la clave cabe en un entero de 128 bits y la cache es
    // de correspondencia directa: cada clave tiene una casilla y una colision solo obliga a
    // calcular otra vez el color, que se cobra. Con mas, un mapa con la lista de valores. Con
    // mas de cuatro componentes cada pixel se cobra entero (un paso) y, sin clave de 128 bits,
    // un paso por cada cuatro componentes: leerlos, buscar su lista y compararla cuesta lo suyo.
    let bits = if bpc == 16 { 8 } else { bpc as usize };
    let packed = n * bits <= 128;
    let mut slots: Vec<(u128, [u8; 3], bool)> = Vec::new();
    let mut wider: std::collections::HashMap<Box<[u32]>, [u8; 3]> = std::collections::HashMap::new();
    let mut comps = vec![0f64; n];
    let mut raw = vec![0u32; n];
    for oy in 0..oh {
        let y = oy * fu;
        let line = data.get(y * row_bytes..).unwrap_or(&[]);
        if !fast && lut.is_none() && n > 4 {
            let per_pixel = if packed { 1 } else { (n as u64).div_ceil(4) };
            doc.budget().steps(ow as u64 * per_pixel)?;
        }
        for ox in 0..ow {
            let x = ox * fu;
            let o = (oy * ow + ox) * 4;
            let px: [u8; 3] = if fast {
                let i = x * n;
                let g = |k: usize| line.get(i + k).copied().unwrap_or(0);
                match cs {
                    ColorSpace::Rgb => [g(0), g(1), g(2)],
                    _ => {
                        let k = 255 - g(3) as u32;
                        let c = |v: u8| ((255 - v as u32) * k / 255) as u8;
                        [c(g(0)), c(g(1)), c(g(2))]
                    }
                }
            } else {
                if bpc == 8 {
                    // Un byte por componente: sin leer bit a bit.
                    let i = x * n;
                    for (k, r) in raw.iter_mut().enumerate() {
                        *r = line.get(i + k).copied().unwrap_or(0) as u32;
                    }
                } else {
                    let mut br = BitReader { data: line, pos: x * n * bpc as usize };
                    for r in raw.iter_mut() {
                        *r = if bpc == 16 { br.read(16) >> 8 } else { br.read(bpc) };
                    }
                }
                if let Some(l) = &lut {
                    l[raw[0] as usize]
                } else {
                    let key = if packed { raw.iter().fold(0u128, |a, &v| (a << bits) | v as u128) } else { 0 };
                    let slot = (((key as u64) ^ ((key >> 64) as u64)).wrapping_mul(0x9e37_79b9_7f4a_7c15) >> (64 - COLOR_SLOT_BITS)) as usize;
                    let hit = if packed { slots.get(slot).filter(|s| s.2 && s.0 == key).map(|s| s.1) } else { wider.get(raw.as_slice()).copied() };
                    match hit {
                        Some(c) => c,
                        None => {
                            let m = if bpc == 16 { 255.0 } else { max };
                            for k in 0..n {
                                comps[k] = decode[2 * k] + raw[k] as f64 * (decode[2 * k + 1] - decode[2 * k]) / m;
                            }
                            let c = cs.to_rgb(&comps).map(to8);
                            // Cada color calculado se cobra: lo que cueste su funcion y su entrada.
                            doc.charge_functions()?;
                            doc.budget().steps(COLOR_STEPS)?;
                            if packed {
                                if slots.is_empty() {
                                    slots = vec![(0, [0; 3], false); 1 << COLOR_SLOT_BITS];
                                }
                                slots[slot] = (key, c, true);
                            } else if wider.len() < MAX_COLOR_CACHE {
                                wider.insert(raw.clone().into_boxed_slice(), c);
                            }
                            c
                        }
                    }
                }
            };
            rgba[o..o + 3].copy_from_slice(&px);
        }
    }
    Ok(Raster { width: ow as u32, height: oh as u32, rgba })
}

/// `/Mask` como array de rangos de muestras crudas.
#[allow(clippy::too_many_arguments)]
fn color_key(r: &mut Raster, data: &[u8], w: u32, h: u32, f: u32, bpc: u32, n: usize, ranges: &[Object]) {
    if ranges.len() < 2 * n || bpc > 16 {
        return;
    }
    let rg: Vec<i64> = ranges.iter().map(|o| o.as_int().unwrap_or(-1)).collect();
    let (wu, fu) = (w as usize, f as usize);
    let row_bytes = (wu * n * bpc as usize).div_ceil(8);
    let (ow, oh) = (r.width as usize, r.height as usize);
    let _ = h;
    for oy in 0..oh {
        let line = data.get(oy * fu * row_bytes..).unwrap_or(&[]);
        for ox in 0..ow {
            let mut br = BitReader { data: line, pos: ox * fu * n * bpc as usize };
            let inside = (0..n).all(|k| {
                let v = br.read(bpc) as i64;
                v >= rg[2 * k] && v <= rg[2 * k + 1]
            });
            if inside {
                r.rgba[(oy * ow + ox) * 4 + 3] = 0;
            }
        }
    }
}

/// Bloques de 8 x 8 de un JPEG (todos sus componentes) y sus scans, recorriendo los marcadores
/// sin decodificar. Lo que no se entiende cuenta cero: el decodificador lo rechaza.
fn jpeg_work(d: &[u8]) -> (u64, u64) {
    let be16 = |p: usize| d.get(p..p + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize);
    let (mut blocks, mut scans) = (0u64, 0u64);
    let mut p = 2usize;
    while p + 4 <= d.len() {
        if d[p] != 0xff {
            p += 1;
            continue;
        }
        let m = d[p + 1];
        if m == 0xff || m == 0 || m == 0x01 || (0xd0..=0xd8).contains(&m) {
            p += if m == 0xff { 1 } else { 2 };
            continue;
        }
        if m == 0xd9 {
            break;
        }
        let Some(len) = be16(p + 2) else { break };
        let seg = d.get(p + 4..(p + 2 + len).min(d.len())).unwrap_or(&[]);
        if matches!(m, 0xc0..=0xc2) && seg.len() >= 6 {
            let (h, w, n) = (u16::from_be_bytes([seg[1], seg[2]]) as u64, u16::from_be_bytes([seg[3], seg[4]]) as u64, seg[5] as usize);
            let comps: Vec<(u64, u64)> =
                seg[6..].chunks(3).take(n).filter(|c| c.len() == 3).map(|c| (((c[1] >> 4) as u64).max(1), ((c[1] & 15) as u64).max(1))).collect();
            let (hmax, vmax) = comps.iter().fold((1, 1), |a, c| (a.0.max(c.0), a.1.max(c.1)));
            blocks = comps.iter().map(|&(hs, vs)| (w * hs).div_ceil(hmax).div_ceil(8) * (h * vs).div_ceil(vmax).div_ceil(8)).sum();
        }
        p += 2 + len.max(2);
        if m == 0xda {
            scans += 1;
            // Datos del scan: hasta el siguiente marcador que no sea relleno ni de reinicio.
            while p + 1 < d.len() && !(d[p] == 0xff && d[p + 1] != 0 && !(0xd0..=0xd7).contains(&d[p + 1])) {
                p += 1;
            }
        }
    }
    (blocks, scans)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reduction_keeps_images_bounded() {
        assert_eq!(reduction(100, 100), 1);
        assert_eq!(reduction(4096, 4096), 1);
        assert_eq!(reduction(4097, 4096), 2);
        assert_eq!(reduction(100_000, 10), 4);
        let f = reduction(1 << 19, 1 << 19);
        assert!((1u64 << 19).div_ceil(f as u64).pow(2) <= MAX_OUTPUT_PIXELS);
    }

    #[test]
    fn stencil_bits() {
        // 3x2, 1 bit: filas de un byte.
        let bits = stencil(&[0b1010_0000, 0b0100_0000], 3, 2, 1);
        assert_eq!(bits, vec![1, 0, 1, 0, 1, 0]);
        // Datos cortos: ceros.
        assert_eq!(stencil(&[], 2, 1, 1), vec![0, 0]);
    }
}
