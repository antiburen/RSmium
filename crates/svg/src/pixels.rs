//! De los bytes de una imagen, o de la lista de dibujo de un SVG, a sus pixeles. Lo usan
//! `<image>` y las imagenes de la pagina.

use rsm_gfx::{Builder, DisplayList, IRect, Image, Transform};
use rsm_image::Limits;
use std::sync::{Arc, Mutex};

/// Lo que se admite al decodificar.
pub const LIMITS: Limits = Limits { max_pixels: 40_000_000, max_bytes: 160 << 20, max_dimension: 32768 };

/// Si unos bytes parecen un archivo SVG.
pub fn looks_like_svg(data: &[u8]) -> bool {
    let head = String::from_utf8_lossy(&data[..data.len().min(1024)]);
    let t = head.trim_start_matches(['\u{feff}', ' ', '\n', '\r', '\t']);
    t.starts_with("<svg") || ((t.starts_with("<?xml") || t.starts_with("<!")) && head.contains("<svg"))
}

/// Decodifica al tamano pedido: primero con la reduccion del formato y despues exacta.
pub fn decode(data: &[u8], natural: (u32, u32), size: (u32, u32)) -> Option<Arc<Image>> {
    let fits = |d: u32| natural.0 / d >= size.0 && natural.1 / d >= size.1;
    let denom = [8u8, 4, 2].into_iter().find(|d| fits(u32::from(*d))).unwrap_or(1);
    let img = rsm_image::decode_scaled(data, &LIMITS, denom).ok()?;
    to_bitmap(&img.rgba, (img.width, img.height), size)
}

/// Pasa de RGBA a BGRA, reduciendo a `size` si es menor.
pub fn to_bitmap(rgba: &[u8], from: (u32, u32), size: (u32, u32)) -> Option<Arc<Image>> {
    let mut px = if size.0 < from.0 && size.1 < from.1 { shrink(rgba, from, size) } else { rgba.to_vec() };
    for p in px.as_chunks_mut::<4>().0 {
        p.swap(0, 2);
    }
    let (w, h) = if size.0 < from.0 && size.1 < from.1 { size } else { from };
    Image::new(w, h, px)
}

/// Reduccion por areas: cada pixel es la media de los que cubre, con sus fracciones.
fn shrink(src: &[u8], from: (u32, u32), to: (u32, u32)) -> Vec<u8> {
    let (sw, sh, w, h) = (from.0 as usize, from.1 as usize, to.0 as usize, to.1 as usize);
    // Por cada posicion de destino: primera de origen y pesos en 1/65536.
    let spans = |s: usize, d: usize| -> Vec<(usize, Vec<u32>)> {
        let k = s as f64 / d as f64;
        (0..d)
            .map(|i| {
                let (a, b) = (i as f64 * k, ((i + 1) as f64 * k).min(s as f64));
                let first = a.floor() as usize;
                let last = (b.ceil() as usize).clamp(first + 1, s);
                let mut w: Vec<u32> = (first..last).map(|j| (((b.min((j + 1) as f64) - a.max(j as f64)).max(0.0) / (b - a)) * 65536.0) as u32).collect();
                // El redondeo se compensa en el primero para que sumen justo uno.
                let sum: u32 = w.iter().sum();
                w[0] += 65536 - sum.min(65536);
                (first, w)
            })
            .collect()
    };
    let (cols, rows) = (spans(sw, w), spans(sh, h));
    let mut out = vec![0u8; w * h * 4];
    let mut line = vec![0u64; w * 4];
    for (y, (first, weights)) in rows.iter().enumerate() {
        line.fill(0);
        for (j, wy) in weights.iter().enumerate() {
            let row = &src[(first + j) * sw * 4..(first + j + 1) * sw * 4];
            for (x, (fx, wx)) in cols.iter().enumerate() {
                let mut acc = [0u32; 4];
                for (i, k) in wx.iter().enumerate() {
                    let p = &row[(fx + i) * 4..(fx + i) * 4 + 4];
                    for c in 0..4 {
                        // 8 bits por 16 de peso: cabe en 32 bits.
                        acc[c] += u32::from(p[c]) * (k >> 2);
                    }
                }
                for c in 0..4 {
                    line[x * 4 + c] += u64::from(acc[c]) * u64::from(*wy);
                }
            }
        }
        for (o, v) in out[y * w * 4..(y + 1) * w * 4].iter_mut().zip(&line) {
            *o = ((v + (1 << 29)) >> 30).min(255) as u8;
        }
    }
    out
}

/// Pinta una lista de tamano `natural` en una imagen de `size` pixeles.
pub fn rasterize(list: &DisplayList, natural: (f32, f32), size: (u32, u32)) -> Option<Arc<Image>> {
    let t = Transform::scale(size.0 as f32 / natural.0.max(1e-3), size.1 as f32 / natural.1.max(1e-3));
    let mut b = Builder::new();
    b.push_transform(t);
    let mut out = b.finish();
    out.fonts = list.fonts.clone();
    out.images = list.images.clone();
    // El constructor cerro la transformacion: su contenido va dentro.
    out.items.splice(1..1, list.items.iter().cloned());
    // Una sola copia reducida del rasterizador basta para los trabajos de un hilo.
    static RASTER: Mutex<Option<rsm_gfx::Renderer>> = Mutex::new(None);
    let mut g = RASTER.lock().unwrap_or_else(|p| p.into_inner());
    let r = g.get_or_insert_with(|| rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 18));
    let stride = size.0 as usize * 4;
    let mut px = vec![0u8; stride * size.1 as usize];
    r.render(&out, &mut px, size.0, size.1, stride, &[IRect::new(0, 0, size.0 as i32, size.1 as i32)]);
    Image::new(size.0, size.1, px)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shrink_keeps_average() {
        // Tablero de 4x4 reducido a 1x1 y a 3x3.
        let src: Vec<u8> = (0..16).flat_map(|i| [if (i + i / 4) % 2 == 0 { 255 } else { 0 }, 100, 0, 255]).collect();
        let one = shrink(&src, (4, 4), (1, 1));
        assert!((126..=129).contains(&one[0]) && one[1] == 100 && one[3] == 255, "{one:?}");
        let three = shrink(&src, (4, 4), (3, 3));
        assert!(three.chunks(4).all(|p| (99..=101).contains(&p[1]) && p[3] >= 254), "{three:?}");
    }

    #[test]
    fn svg_sniffing() {
        assert!(looks_like_svg(b"\n<svg xmlns='x'>"));
        assert!(looks_like_svg(b"<?xml version='1.0'?><svg/>"));
        assert!(!looks_like_svg(b"<html><body>"));
    }
}
