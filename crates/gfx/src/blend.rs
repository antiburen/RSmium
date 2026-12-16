//! Composicion BGRA8 premultiplicada: fuente sobre destino con cobertura y recorte,
//! modos de mezcla, filtros de color y desenfoque por cajas.
//!
//! Los bucles de filas trabajan con enteros de 32 bits sin ramas en el caso comun para
//! que el compilador los vectorice.

use crate::list::{BlendMode, Filter};
use crate::paint::scale_px;

#[inline(always)]
fn div255(x: u32) -> u32 {
    (x + 128 + ((x + 128) >> 8)) >> 8
}

/// Rellena con un color premultiplicado sin mezclar.
pub fn fill_row(dst: &mut [u8], c: u32) {
    let b = c.to_le_bytes();
    for d in dst.as_chunks_mut::<4>().0.iter_mut() {
        d.copy_from_slice(&b);
    }
}

/// Fuente sobre destino con color solido y cobertura completa.
pub fn blend_solid(dst: &mut [u8], c: u32) {
    let sa = c >> 24;
    if sa == 255 {
        fill_row(dst, c);
        return;
    }
    if sa == 0 {
        return;
    }
    let s = c.to_le_bytes().map(|v| v as u32);
    let inv = 255 - sa;
    for d in dst.as_chunks_mut::<4>().0.iter_mut() {
        for k in 0..4 {
            d[k] = (s[k] + div255(d[k] as u32 * inv)) as u8;
        }
    }
}

/// Fuente sobre destino con color solido y cobertura por pixel (ya combinada con el recorte).
pub fn blend_solid_mask(dst: &mut [u8], c: u32, cov: &[u8]) {
    let s = c.to_le_bytes().map(|v| v as u32);
    let sa = s[3];
    for (d, &m) in dst.as_chunks_mut::<4>().0.iter_mut().zip(cov) {
        let m = m as u32;
        let a = div255(sa * m);
        let inv = 255 - a;
        for k in 0..4 {
            d[k] = (div255(s[k] * m) + div255(d[k] as u32 * inv)) as u8;
        }
    }
}

/// Fuente sobre destino con fuente por pixel y cobertura opcional.
pub fn blend_row(dst: &mut [u8], src: &[u32], cov: Option<&[u8]>) {
    match cov {
        None => {
            for (d, &s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src) {
                let sb = s.to_le_bytes();
                let inv = 255 - sb[3] as u32;
                for k in 0..4 {
                    d[k] = (sb[k] as u32 + div255(d[k] as u32 * inv)) as u8;
                }
            }
        }
        Some(cv) => {
            for ((d, &s), &m) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src).zip(cv) {
                let s = scale_px(s, m as u32).to_le_bytes();
                let inv = 255 - s[3] as u32;
                for k in 0..4 {
                    d[k] = (s[k] as u32 + div255(d[k] as u32 * inv)) as u8;
                }
            }
        }
    }
}

/// Multiplica dos mascaras: a = a * b / 255.
pub fn mul_mask(a: &mut [u8], b: &[u8]) {
    for (x, &y) in a.iter_mut().zip(b) {
        *x = div255(*x as u32 * y as u32) as u8;
    }
}

fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    let mut c = c;
    if n < 0.0 && l - n > 1e-6 {
        c = c.map(|v| l + (v - l) * l / (l - n));
    }
    if x > 1.0 && x - l > 1e-6 {
        c = c.map(|v| l + (v - l) * (1.0 - l) / (x - l));
    }
    c
}
fn set_lum(c: [f32; 3], l: f32) -> [f32; 3] {
    let d = l - lum(c);
    clip_color(c.map(|v| v + d))
}
fn sat(c: [f32; 3]) -> f32 {
    c[0].max(c[1]).max(c[2]) - c[0].min(c[1]).min(c[2])
}
fn set_sat(c: [f32; 3], s: f32) -> [f32; 3] {
    let mx = c[0].max(c[1]).max(c[2]);
    let mn = c[0].min(c[1]).min(c[2]);
    if mx - mn <= 1e-6 {
        return [0.0; 3];
    }
    c.map(|v| (v - mn) * s / (mx - mn))
}

fn sep(mode: BlendMode, cb: f32, cs: f32) -> f32 {
    match mode {
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => sep(BlendMode::HardLight, cs, cb),
        BlendMode::Darken => cb.min(cs),
        BlendMode::Lighten => cb.max(cs),
        BlendMode::ColorDodge => {
            if cb <= 0.0 {
                0.0
            } else if cs >= 1.0 {
                1.0
            } else {
                (cb / (1.0 - cs)).min(1.0)
            }
        }
        BlendMode::ColorBurn => {
            if cb >= 1.0 {
                1.0
            } else if cs <= 0.0 {
                0.0
            } else {
                1.0 - ((1.0 - cb) / cs).min(1.0)
            }
        }
        BlendMode::HardLight => {
            if cs <= 0.5 {
                cb * 2.0 * cs
            } else {
                let s = 2.0 * cs - 1.0;
                cb + s - cb * s
            }
        }
        BlendMode::SoftLight => {
            if cs <= 0.5 {
                cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb)
            } else {
                let d = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
        }
        BlendMode::Difference => (cb - cs).abs(),
        BlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        _ => cs,
    }
}

/// Mezcla un pixel premultiplicado (BGRA en f32 0..1).
pub fn blend_px(mode: BlendMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    if mode == BlendMode::PlusLighter {
        return [0, 1, 2, 3].map(|k| (s[k] + d[k]).min(1.0));
    }
    if mode == BlendMode::Normal || da <= 0.0 {
        return [0, 1, 2, 3].map(|k| s[k] + d[k] * (1.0 - sa));
    }
    if sa <= 0.0 {
        return d;
    }
    // Sin premultiplicar, en orden RGB.
    let cs = [s[2] / sa, s[1] / sa, s[0] / sa];
    let cb = [d[2] / da, d[1] / da, d[0] / da];
    let b: [f32; 3] = match mode {
        BlendMode::Hue => set_lum(set_sat(cs, sat(cb)), lum(cb)),
        BlendMode::Saturation => set_lum(set_sat(cb, sat(cs)), lum(cb)),
        BlendMode::Color => set_lum(cs, lum(cb)),
        BlendMode::Luminosity => set_lum(cb, lum(cs)),
        m => [sep(m, cb[0], cs[0]), sep(m, cb[1], cs[1]), sep(m, cb[2], cs[2])],
    };
    let ao = sa + da - sa * da;
    let rgb = [0, 1, 2].map(|k| cs[k] * sa * (1.0 - da) + cb[k] * da * (1.0 - sa) + sa * da * b[k].clamp(0.0, 1.0));
    [rgb[2], rgb[1], rgb[0], ao]
}

/// Compone una fila de capa sobre el destino con opacidad, mascara y modo.
pub fn composite_row(dst: &mut [u8], src: &[u8], cov: Option<&[u8]>, opacity: u32, mode: BlendMode) {
    if mode == BlendMode::Normal {
        for (i, (d, s)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()).enumerate() {
            let mut m = opacity;
            if let Some(c) = cov {
                m = div255(m * c[i] as u32);
            }
            if m == 0 || s[3] == 0 {
                continue;
            }
            let sp = scale_px(u32::from_le_bytes([s[0], s[1], s[2], s[3]]), m).to_le_bytes();
            let inv = 255 - sp[3] as u32;
            for k in 0..4 {
                d[k] = (sp[k] as u32 + div255(d[k] as u32 * inv)) as u8;
            }
        }
        return;
    }
    if matches!(mode, BlendMode::DestinationIn | BlendMode::SourceOut | BlendMode::Xor) {
        // Operadores de Porter y Duff que tambien borran lo que la capa no cubre.
        for (i, (d, s)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()).enumerate() {
            let s = s.map(|v| div255(v as u32 * opacity));
            let (sa, da) = (s[3], d[3] as u32);
            let (fs, fd) = match mode {
                BlendMode::DestinationIn => (0, sa),
                BlendMode::SourceOut => (255 - da, 0),
                _ => (255 - da, 255 - sa),
            };
            // Donde el recorte no deja pintar, el fondo se queda como esta.
            let c = cov.map_or(255, |c| c[i] as u32);
            for k in 0..4 {
                let v = (div255(s[k] * fs) + div255(d[k] as u32 * fd)).min(255);
                d[k] = (div255(v * c) + div255(d[k] as u32 * (255 - c))).min(255) as u8;
            }
        }
        return;
    }
    for (i, (d, s)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()).enumerate() {
        let mut m = opacity as f32 / 255.0;
        if let Some(c) = cov {
            m *= c[i] as f32 / 255.0;
        }
        if m <= 0.0 || (s[3] == 0 && mode != BlendMode::PlusLighter) {
            continue;
        }
        let sf = [0, 1, 2, 3].map(|k| s[k] as f32 / 255.0 * m);
        let df = [0, 1, 2, 3].map(|k| d[k] as f32 / 255.0);
        let r = blend_px(mode, sf, df);
        for k in 0..4 {
            d[k] = (r[k].clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        d[0] = d[0].min(d[3]);
        d[1] = d[1].min(d[3]);
        d[2] = d[2].min(d[3]);
    }
}

/// Tamanos de caja para aproximar un gaussiano con tres pasadas.
fn boxes(sigma: f32) -> [usize; 3] {
    let n = 3.0;
    let wi = ((12.0 * sigma * sigma / n) + 1.0).sqrt().floor();
    let wl = if (wi as i64) % 2 == 0 { wi - 1.0 } else { wi };
    let wu = wl + 2.0;
    let mi = ((12.0 * sigma * sigma - n * wl * wl - 4.0 * n * wl - 3.0 * n) / (-4.0 * wl - 4.0)).round();
    let mut r = [0usize; 3];
    for (i, v) in r.iter_mut().enumerate() {
        let w = if (i as f32) < mi { wl } else { wu };
        *v = ((w.max(1.0) as usize) - 1) / 2;
    }
    r
}

/// Desenfoque por cajas de un canal con `ch` canales intercalados.
#[allow(clippy::too_many_arguments)]
fn box_pass(src: &[u8], dst: &mut [u8], len: usize, step: usize, ch: usize, r: usize, lines: usize, line_step: usize) {
    let win = (2 * r + 1) as u32;
    let mut acc = vec![0u32; ch];
    for l in 0..lines {
        let base = l * line_step;
        acc.iter_mut().for_each(|a| *a = 0);
        // Ventana inicial [-r, r] con ceros fuera.
        for i in 0..=r.min(len.saturating_sub(1)) {
            for c in 0..ch {
                acc[c] += src[base + i * step + c] as u32;
            }
        }
        for i in 0..len {
            for c in 0..ch {
                dst[base + i * step + c] = ((acc[c] + win / 2) / win) as u8;
            }
            let add = i + r + 1;
            if add < len {
                for c in 0..ch {
                    acc[c] += src[base + add * step + c] as u32;
                }
            }
            if i >= r {
                let rem = i - r;
                for c in 0..ch {
                    acc[c] -= src[base + rem * step + c] as u32;
                }
            }
        }
    }
}

/// Desenfoque gaussiano aproximado sobre un buffer de `w`x`h` con `ch` canales (1 o 4).
pub fn blur(buf: &mut [u8], w: usize, h: usize, ch: usize, sigma: f32) {
    if sigma.is_nan() || sigma <= 0.0 || w == 0 || h == 0 || buf.len() < w * h * ch {
        return;
    }
    let mut tmp = vec![0u8; w * h * ch];
    for r in boxes(sigma.min(256.0)) {
        if r == 0 {
            continue;
        }
        box_pass(buf, &mut tmp, w, ch, ch, r, h, w * ch);
        box_pass(&tmp, buf, h, w * ch, ch, r, w, ch);
    }
}

/// Matriz de color 4x5 sobre RGBA sin premultiplicar.
fn color_matrix(f: &Filter) -> Option<[f32; 20]> {
    let id = [1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    Some(match *f {
        Filter::Brightness(a) => {
            let mut m = id;
            m[0] = a;
            m[6] = a;
            m[12] = a;
            m
        }
        Filter::Contrast(a) => {
            let mut m = id;
            let o = 0.5 - 0.5 * a;
            m[0] = a;
            m[6] = a;
            m[12] = a;
            m[4] = o;
            m[9] = o;
            m[14] = o;
            m
        }
        Filter::Grayscale(a) => {
            let a = 1.0 - a.clamp(0.0, 1.0);
            [
                0.2126 + 0.7874 * a, 0.7152 - 0.7152 * a, 0.0722 - 0.0722 * a, 0.0, 0.0,
                0.2126 - 0.2126 * a, 0.7152 + 0.2848 * a, 0.0722 - 0.0722 * a, 0.0, 0.0,
                0.2126 - 0.2126 * a, 0.7152 - 0.7152 * a, 0.0722 + 0.9278 * a, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ]
        }
        Filter::Sepia(a) => {
            let a = 1.0 - a.clamp(0.0, 1.0);
            [
                0.393 + 0.607 * a, 0.769 - 0.769 * a, 0.189 - 0.189 * a, 0.0, 0.0,
                0.349 - 0.349 * a, 0.686 + 0.314 * a, 0.168 - 0.168 * a, 0.0, 0.0,
                0.272 - 0.272 * a, 0.534 - 0.534 * a, 0.131 + 0.869 * a, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ]
        }
        Filter::Saturate(s) => [
            0.213 + 0.787 * s, 0.715 - 0.715 * s, 0.072 - 0.072 * s, 0.0, 0.0,
            0.213 - 0.213 * s, 0.715 + 0.285 * s, 0.072 - 0.072 * s, 0.0, 0.0,
            0.213 - 0.213 * s, 0.715 - 0.715 * s, 0.072 + 0.928 * s, 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ],
        Filter::HueRotate(deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            [
                0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928, 0.0, 0.0,
                0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.140, 0.072 - c * 0.072 - s * 0.283, 0.0, 0.0,
                0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072, 0.0, 0.0,
                0.0, 0.0, 0.0, 1.0, 0.0,
            ]
        }
        Filter::Invert(a) => {
            let a = a.clamp(0.0, 1.0);
            let k = 1.0 - 2.0 * a;
            [k, 0.0, 0.0, 0.0, a, 0.0, k, 0.0, 0.0, a, 0.0, 0.0, k, 0.0, a, 0.0, 0.0, 0.0, 1.0, 0.0]
        }
        Filter::Opacity(a) => {
            let mut m = id;
            m[18] = a.clamp(0.0, 1.0);
            m
        }
        _ => return None,
    })
}

/// Aplica un filtro de color a un buffer premultiplicado.
pub fn apply_color_filter(buf: &mut [u8], f: &Filter) {
    let Some(m) = color_matrix(f) else { return };
    for p in buf.as_chunks_mut::<4>().0.iter_mut() {
        let a = p[3] as f32 / 255.0;
        if a <= 0.0 {
            continue;
        }
        let (r, g, b) = (p[2] as f32 / 255.0 / a, p[1] as f32 / 255.0 / a, p[0] as f32 / 255.0 / a);
        let nr = (m[0] * r + m[1] * g + m[2] * b + m[3] * a + m[4]).clamp(0.0, 1.0);
        let ng = (m[5] * r + m[6] * g + m[7] * b + m[8] * a + m[9]).clamp(0.0, 1.0);
        let nb = (m[10] * r + m[11] * g + m[12] * b + m[13] * a + m[14]).clamp(0.0, 1.0);
        let na = (m[15] * r + m[16] * g + m[17] * b + m[18] * a + m[19]).clamp(0.0, 1.0);
        p[0] = (nb * na * 255.0 + 0.5) as u8;
        p[1] = (ng * na * 255.0 + 0.5) as u8;
        p[2] = (nr * na * 255.0 + 0.5) as u8;
        p[3] = (na * 255.0 + 0.5) as u8;
    }
}
