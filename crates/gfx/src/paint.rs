//! Sombreado por filas: color solido, gradientes (lineal, radial de dos circulos, conico)
//! e imagenes (vecino, bilineal y mipmaps).

use crate::geom::{Color, Transform};
use crate::list::{Gradient, GradientKind, Image, ImageQuality, Spread};
use std::sync::Arc;

/// Pintura preparada en espacio de dispositivo.
#[derive(Clone)]
pub enum PPaint {
    Solid(u32),
    Gradient(Arc<PGradient>),
    Image(Arc<PImage>),
}

pub struct PGradient {
    pub kind: GradientKind,
    pub spread: Spread,
    /// Dispositivo -> espacio del gradiente.
    pub inv: Transform,
    pub lut: [u32; 256],
    /// Algun color no opaco.
    pub translucent: bool,
}

pub struct PImage {
    pub image: Arc<Image>,
    /// Dispositivo -> pixeles de la imagen (antes de mipmaps).
    pub inv: Transform,
    pub quality: ImageQuality,
    /// Rectangulo fuente en pixeles de imagen (se recorta el muestreo).
    pub src: (f32, f32, f32, f32),
    pub opacity: u32,
}

#[inline]
pub fn premul_f(c: Color) -> [f32; 4] {
    let a = c.a as f32 / 255.0;
    [c.b as f32 / 255.0 * a, c.g as f32 / 255.0 * a, c.r as f32 / 255.0 * a, a]
}

#[inline]
pub fn pack(c: [f32; 4]) -> u32 {
    let q = |v: f32| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32;
    let a = q(c[3]);
    q(c[0]).min(a) | (q(c[1]).min(a) << 8) | (q(c[2]).min(a) << 16) | (a << 24)
}

/// Tabla de 256 colores premultiplicados interpolados en espacio premultiplicado.
pub fn gradient_lut(stops: &[(f32, Color)]) -> ([u32; 256], bool) {
    let mut lut = [0u32; 256];
    let mut st: Vec<(f32, [f32; 4])> = stops.iter().filter(|s| s.0.is_finite()).map(|s| (s.0, premul_f(s.1))).collect();
    if st.is_empty() {
        return (lut, true);
    }
    // Posiciones monotonas (CSS: una parada menor que la anterior toma su valor).
    let mut maxp = f32::MIN;
    for s in &mut st {
        if s.0 < maxp {
            s.0 = maxp;
        }
        maxp = s.0;
    }
    let translucent = stops.iter().any(|s| s.1.a < 255);
    for (i, l) in lut.iter_mut().enumerate() {
        let t = i as f32 / 255.0;
        let c = if t <= st[0].0 {
            st[0].1
        } else if t >= st[st.len() - 1].0 {
            st[st.len() - 1].1
        } else {
            let mut c = st[st.len() - 1].1;
            for w in st.windows(2) {
                if t >= w[0].0 && t <= w[1].0 {
                    let span = w[1].0 - w[0].0;
                    let f = if span > 0.0 { (t - w[0].0) / span } else { 1.0 };
                    c = [0, 1, 2, 3].map(|k| w[0].1[k] + (w[1].1[k] - w[0].1[k]) * f);
                    break;
                }
            }
            c
        };
        *l = pack(c);
    }
    (lut, translucent)
}

impl PGradient {
    pub fn new(g: &Gradient, ctm: &Transform) -> Option<PGradient> {
        let full = ctm.pre(&g.transform);
        let inv = full.invert()?;
        // Normaliza conicos a un intervalo no vacio.
        let mut kind = g.kind;
        if let GradientKind::Conic { center, start_angle, end_angle } = kind
            && (end_angle - start_angle).abs() < 1e-3
        {
            kind = GradientKind::Conic { center, start_angle, end_angle: start_angle + 360.0 };
        }
        let (lut, translucent) = gradient_lut(&g.stops);
        Some(PGradient { kind, spread: g.spread, inv, lut, translucent })
    }

    #[inline]
    fn spread_t(&self, t: f32) -> Option<f32> {
        if !t.is_finite() {
            return None;
        }
        Some(match self.spread {
            Spread::Pad => t.clamp(0.0, 1.0),
            Spread::Repeat => t - t.floor(),
            Spread::Reflect => {
                let m = t.rem_euclid(2.0);
                if m > 1.0 { 2.0 - m } else { m }
            }
        })
    }

    /// Rellena `out` con los colores de la fila `y` desde `x`.
    pub fn shade(&self, x: i32, y: i32, out: &mut [u32]) {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let (mut gx, mut gy) = self.inv.apply_xy(px, py);
        let (dx, dy) = (self.inv.a, self.inv.b);
        match self.kind {
            GradientKind::Linear { start, end } => {
                let (vx, vy) = (end.x - start.x, end.y - start.y);
                let l2 = vx * vx + vy * vy;
                if l2 <= 1e-12 {
                    let c = self.lut[255];
                    out.iter_mut().for_each(|o| *o = c);
                    return;
                }
                let mut t = ((gx - start.x) * vx + (gy - start.y) * vy) / l2;
                let dt = (dx * vx + dy * vy) / l2;
                if self.spread == Spread::Pad {
                    for o in out.iter_mut() {
                        let i = (t.clamp(0.0, 1.0) * 255.0 + 0.5) as usize;
                        *o = self.lut[i.min(255)];
                        t += dt;
                    }
                } else {
                    for o in out.iter_mut() {
                        *o = self.spread_t(t).map(|t| self.lut[(t * 255.0 + 0.5) as usize & 255]).unwrap_or(0);
                        t += dt;
                    }
                }
            }
            GradientKind::Radial { c0, r0, c1, r1 } => {
                let cdx = c1.x - c0.x;
                let cdy = c1.y - c0.y;
                let dr = r1 - r0;
                let a = cdx * cdx + cdy * cdy - dr * dr;
                let simple = cdx == 0.0 && cdy == 0.0 && r0 == 0.0 && r1 > 0.0;
                for o in out.iter_mut() {
                    let pdx = gx - c0.x;
                    let pdy = gy - c0.y;
                    let t = if simple {
                        Some((pdx * pdx + pdy * pdy).sqrt() / r1)
                    } else {
                        let b = pdx * cdx + pdy * cdy + r0 * dr;
                        let c = pdx * pdx + pdy * pdy - r0 * r0;
                        if a.abs() < 1e-6 {
                            if b.abs() < 1e-9 {
                                None
                            } else {
                                let t = c / (2.0 * b);
                                if r0 + t * dr >= 0.0 { Some(t) } else { None }
                            }
                        } else {
                            let disc = b * b - a * c;
                            if disc < 0.0 {
                                None
                            } else {
                                let s = disc.sqrt();
                                let t1 = (b + s) / a;
                                let t2 = (b - s) / a;
                                let (hi, lo) = if t1 > t2 { (t1, t2) } else { (t2, t1) };
                                if r0 + hi * dr >= 0.0 {
                                    Some(hi)
                                } else if r0 + lo * dr >= 0.0 {
                                    Some(lo)
                                } else {
                                    None
                                }
                            }
                        }
                    };
                    *o = t.and_then(|t| self.spread_t(t)).map(|t| self.lut[(t * 255.0 + 0.5) as usize & 255]).unwrap_or(0);
                    gx += dx;
                    gy += dy;
                }
            }
            GradientKind::Conic { center, start_angle, end_angle } => {
                let span = end_angle - start_angle;
                for o in out.iter_mut() {
                    // 0 grados arriba, sentido horario (y hacia abajo).
                    let ang = (gx - center.x).atan2(-(gy - center.y)).to_degrees();
                    let rel = (ang - start_angle).rem_euclid(360.0);
                    let t = rel / span;
                    *o = self.spread_t(t).map(|t| self.lut[(t * 255.0 + 0.5) as usize & 255]).unwrap_or(0);
                    gx += dx;
                    gy += dy;
                }
            }
        }
    }
}

/// Niveles de mipmap (cada uno la mitad) generados bajo demanda.
fn mips(img: &Image) -> &Vec<(u32, u32, Vec<u8>)> {
    img.mips.get_or_init(|| {
        let mut v: Vec<(u32, u32, Vec<u8>)> = Vec::new();
        let (mut w, mut h) = (img.width, img.height);
        let mut src: Vec<u8> = img.data.to_vec();
        while w > 1 || h > 1 {
            let nw = (w / 2).max(1);
            let nh = (h / 2).max(1);
            let mut d = vec![0u8; (nw * nh * 4) as usize];
            for y in 0..nh {
                for x in 0..nw {
                    let mut acc = [0u32; 4];
                    for (sx, sy) in [(2 * x, 2 * y), (2 * x + 1, 2 * y), (2 * x, 2 * y + 1), (2 * x + 1, 2 * y + 1)] {
                        let sx = sx.min(w - 1);
                        let sy = sy.min(h - 1);
                        let o = ((sy * w + sx) * 4) as usize;
                        for k in 0..4 {
                            acc[k] += src[o + k] as u32;
                        }
                    }
                    let o = ((y * nw + x) * 4) as usize;
                    for k in 0..4 {
                        d[o + k] = ((acc[k] + 2) / 4) as u8;
                    }
                }
            }
            v.push((nw, nh, d.clone()));
            src = d;
            w = nw;
            h = nh;
            if v.len() > 16 {
                break;
            }
        }
        v
    })
}

#[inline]
fn fetch(data: &[u8], w: u32, h: u32, x: i32, y: i32) -> [u32; 4] {
    let x = x.clamp(0, w as i32 - 1) as usize;
    let y = y.clamp(0, h as i32 - 1) as usize;
    let o = (y * w as usize + x) * 4;
    match data.get(o..o + 4) {
        Some(p) => [p[0] as u32, p[1] as u32, p[2] as u32, p[3] as u32],
        None => [0; 4],
    }
}

/// Fila de una imagen sin giro, con la misma interpolacion bilineal que el caso general.
/// `at` es (u inicial, paso, v) en pixeles de la imagen sin reducir.
/// `within` son el primer y el ultimo pixel que se pueden leer en cada eje.
#[allow(clippy::too_many_arguments)]
fn upright_row(data: &[u8], (w, h): (u32, u32), within: ((i32, i32), (i32, i32)), at: (f32, f32, f32), f: f32, (sl, sr): (f32, f32), op: u32, out: &mut [u32]) {
    let ((mut u, du, v), wide) = (at, w as usize * 4);
    let (across, down) = within;
    let row = |y: i64| data.get(y.clamp(down.0.into(), down.1.into()).min(i64::from(h) - 1) as usize * wide..).and_then(|d| d.get(..wide));
    let fixed = |x: f32| (f64::from(x) * 65536.0).floor() as i64;
    let fv = fixed(v * f - 0.5);
    let (Some(top), Some(bottom)) = (row(fv >> 16), row((fv >> 16) + 1)) else { return out.fill(0) };
    let ay = ((fv >> 8) & 255) as u32;
    let start = fixed(u * f - 0.5);
    let step = (f64::from(du * f) * 65536.0).round() as i64;
    let n = out.len();
    // Escala 1 y posicion entera (lo normal en video): se copia.
    if step == 65536 && start & 0xFF00 == 0 && ay == 0 && op == 255 && start >= 0 && u >= sl && u + (n as f32 - 1.0) < sr {
        let x = (start >> 16) as usize * 4;
        if let Some(src) = top.get(x..x + n * 4) {
            for (o, p) in out.iter_mut().zip(src.as_chunks::<4>().0) {
                *o = u32::from_le_bytes(*p);
            }
            return;
        }
    }
    let pixel = |r: &[u8], x: i64| {
        let o = x.clamp(across.0.into(), across.1.into()) as usize * 4;
        r.get(o..o + 4).map_or(0, |p| u32::from_le_bytes([p[0], p[1], p[2], p[3]]))
    };
    // Dos canales por palabra: cada producto cabe en 16 bits.
    let mix = |a: u32, b: u32, t: u32| {
        let even = (a & 0x00FF_00FF) * (256 - t) + (b & 0x00FF_00FF) * t;
        let odd = ((a >> 8) & 0x00FF_00FF) * (256 - t) + ((b >> 8) & 0x00FF_00FF) * t;
        (even, odd)
    };
    let mut x = start;
    for o in out.iter_mut() {
        *o = if u < sl || u >= sr {
            0
        } else {
            let (x0, ax) = (x >> 16, ((x >> 8) & 255) as u32);
            let (te, to) = mix(pixel(top, x0), pixel(top, x0 + 1), ax);
            let (be, bo) = mix(pixel(bottom, x0), pixel(bottom, x0 + 1), ax);
            let join = |a: u32, b: u32, shift: u32| (((a >> shift) & 0xFFFF) * (256 - ay) + ((b >> shift) & 0xFFFF) * ay + (1 << 15)) >> 16;
            let px = join(te, be, 0) | (join(to, bo, 0) << 8) | (join(te, be, 16) << 16) | (join(to, bo, 16) << 24);
            if op < 255 { scale_px(px, op) } else { px }
        };
        u += du;
        x += step;
    }
}

impl PImage {
    pub fn shade(&self, x: i32, y: i32, out: &mut [u32]) {
        let img = &*self.image;
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let (mut u, mut v) = self.inv.apply_xy(px, py);
        let (du, dv) = (self.inv.a, self.inv.b);
        // Factor de reduccion (pixeles de imagen por pixel de dispositivo).
        let sx = (self.inv.a * self.inv.a + self.inv.b * self.inv.b).sqrt();
        let sy = (self.inv.c * self.inv.c + self.inv.d * self.inv.d).sqrt();
        let (sl, st, sr, sb) = self.src;
        // Los niveles reducidos mezclan pixeles vecinos: en un recorte, solo si se reducen los dos ejes.
        let partial = sl > 0.0 || st > 0.0 || sr < img.width as f32 || sb < img.height as f32;
        let scale = if partial { sx.min(sy) } else { sx.max(sy) };
        let (mut data, mut w, mut h, mut f) = (&img.data[..], img.width, img.height, 1.0f32);
        if self.quality == ImageQuality::High && scale > 1.5 {
            let level = (scale.log2().floor() as usize).max(1);
            let m = mips(img);
            if let Some(l) = m.get(level.min(m.len()) - 1) {
                data = &l.2;
                w = l.0;
                h = l.1;
                f = w as f32 / img.width as f32;
            }
        }
        // El filtrado no sale del recorte pedido: los pixeles de fuera no se mezclan.
        let within = |a: f32, b: f32, len: u32| {
            let last = (len as i32 - 1).max(0);
            // Al pixel mas cercano: un recorte que se sale menos de medio no toma el vecino.
            let first = ((a * f).round() as i32).clamp(0, last);
            (first, ((b * f).round() as i32 - 1).clamp(first, last))
        };
        let (across, down) = (within(sl, sr, w), within(st, sb, h));
        let op = self.opacity;
        if dv == 0.0 && self.inv.c == 0.0 && self.quality != ImageQuality::Pixelated {
            // Sin giro: toda la fila sale de las mismas dos filas de la imagen.
            if v < st || v >= sb {
                return out.fill(0);
            }
            return upright_row(data, (w, h), (across, down), (u, du, v), f, (sl, sr), op, out);
        }
        for o in out.iter_mut() {
            if u < sl || v < st || u >= sr || v >= sb {
                *o = 0;
            } else {
                let c = match self.quality {
                    ImageQuality::Pixelated => fetch(data, w, h, (u * f) as i32, (v * f) as i32),
                    _ => {
                        let fu = u * f - 0.5;
                        let fv = v * f - 0.5;
                        let x0 = fu.floor();
                        let y0 = fv.floor();
                        let ax = ((fu - x0) * 256.0) as u32;
                        let ay = ((fv - y0) * 256.0) as u32;
                        let (x0, y0) = (x0 as i32, y0 as i32);
                        let (xa, xb) = (x0.clamp(across.0, across.1), x0.saturating_add(1).clamp(across.0, across.1));
                        let (ya, yb) = (y0.clamp(down.0, down.1), y0.saturating_add(1).clamp(down.0, down.1));
                        let p00 = fetch(data, w, h, xa, ya);
                        let p10 = fetch(data, w, h, xb, ya);
                        let p01 = fetch(data, w, h, xa, yb);
                        let p11 = fetch(data, w, h, xb, yb);
                        let mut c = [0u32; 4];
                        for k in 0..4 {
                            let top = p00[k] * (256 - ax) + p10[k] * ax;
                            let bot = p01[k] * (256 - ax) + p11[k] * ax;
                            c[k] = (top * (256 - ay) + bot * ay + (1 << 15)) >> 16;
                        }
                        c
                    }
                };
                let mut px = c[0] | (c[1] << 8) | (c[2] << 16) | (c[3] << 24);
                if op < 255 {
                    px = scale_px(px, op);
                }
                *o = px;
            }
            u += du;
            v += dv;
        }
    }
}

/// Multiplica un pixel premultiplicado por `s`/255.
#[inline]
pub fn scale_px(p: u32, s: u32) -> u32 {
    let rb = (p & 0x00FF_00FF) * s + 0x0080_0080;
    let rb = ((rb + ((rb >> 8) & 0x00FF_00FF)) >> 8) & 0x00FF_00FF;
    let ag = ((p >> 8) & 0x00FF_00FF) * s + 0x0080_0080;
    let ag = (ag + ((ag >> 8) & 0x00FF_00FF)) & 0xFF00_FF00;
    rb | ag
}

impl PPaint {
    pub fn is_opaque_solid(&self) -> bool {
        matches!(self, PPaint::Solid(c) if c >> 24 == 255)
    }
    pub fn shade(&self, x: i32, y: i32, out: &mut [u32]) {
        match self {
            PPaint::Solid(c) => out.iter_mut().for_each(|o| *o = *c),
            PPaint::Gradient(g) => g.shade(x, y, out),
            PPaint::Image(i) => i.shade(x, y, out),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Ampliar un trozo de una imagen no mezcla los pixeles de fuera del trozo.
    #[test]
    fn filtering_stays_inside_the_source_rect() {
        // Verde en las dos columnas y filas del medio, rojo alrededor.
        let data: Vec<u8> =
            (0..16u32).flat_map(|i| if (1..3).contains(&(i % 4)) && (1..3).contains(&(i / 4)) { [0, 255, 0, 255] } else { [255, 0, 0, 255] }).collect();
        let image = Image::new(4, 4, data).unwrap();
        for c in [0.0f32, 1e-12] {
            let part = PImage {
                image: image.clone(),
                inv: Transform { a: 0.125, b: 0.0, c, d: 0.125, e: 1.0, f: 1.0 },
                quality: ImageQuality::Low,
                src: (1.0, 1.0, 3.0, 3.0),
                opacity: 255,
            };
            for y in 0..16 {
                let mut out = [0u32; 16];
                part.shade(0, y, &mut out);
                assert!(out.iter().all(|p| *p == 0xFF00_FF00), "fila {y}: {out:x?}");
            }
        }
    }

    /// La via rapida de las imagenes sin giro da lo mismo que la general.
    #[test]
    fn upright_rows_match_the_general_sampler() {
        let (w, h) = (37u32, 23u32);
        let data: Vec<u8> = (0..w * h * 4).map(|i| (i.wrapping_mul(2_654_435_761) >> 21) as u8).collect();
        let image = Image::new(w, h, data).unwrap();
        for (scale, dx) in [(1.0f32, 0.0f32), (1.0, 3.25), (0.5, 0.0), (0.37, -2.0), (1.4, 1.5)] {
            for opacity in [255, 100] {
                let make = |c: f32| PImage {
                    image: image.clone(),
                    inv: Transform { a: scale, b: 0.0, c, d: scale, e: dx, f: 0.0 },
                    quality: ImageQuality::Low,
                    src: (0.0, 0.0, w as f32, h as f32),
                    opacity,
                };
                // Una inclinacion inapreciable obliga a usar la via general.
                let (fast, slow) = (make(0.0), make(1e-12));
                for y in 0..30 {
                    let (mut a, mut b) = (vec![0u32; 64], vec![0u32; 64]);
                    fast.shade(0, y, &mut a);
                    slow.shade(0, y, &mut b);
                    for (x, (p, q)) in a.iter().zip(&b).enumerate() {
                        let worst = p.to_le_bytes().iter().zip(q.to_le_bytes()).map(|(m, n)| m.abs_diff(n)).max().unwrap();
                        assert!(worst <= 2, "escala {scale}, desplazamiento {dx}, pixel ({x},{y}): {p:08x} {q:08x}");
                    }
                }
            }
        }
    }
}
