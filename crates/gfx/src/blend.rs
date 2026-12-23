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

// Las formulas no se ramifican segun el color: lo que tarda una mezcla no puede decir que habia
// debajo (una imagen de otro origen, un enlace visitado).

/// `a` si `yes`, y si no `b`, calculados los dos.
#[inline(always)]
fn pick(yes: bool, a: f32, b: f32) -> f32 {
    let t = f32::from(u8::from(yes));
    a * t + b * (1.0 - t)
}
fn lum(c: [f32; 3]) -> f32 {
    0.3 * c[0] + 0.59 * c[1] + 0.11 * c[2]
}
fn clip_color(c: [f32; 3]) -> [f32; 3] {
    let l = lum(c);
    let n = c[0].min(c[1]).min(c[2]);
    let x = c[0].max(c[1]).max(c[2]);
    // Lo que se acerca cada canal a la luminancia para no salirse de 0 a 1.
    let low = pick(n < 0.0 && l - n > 1e-6, l / (l - n).max(1e-6), 1.0);
    let high = pick(x > 1.0 && x - l > 1e-6, (1.0 - l) / (x - l).max(1e-6), 1.0);
    let k = low * high;
    c.map(|v| pick(k < 1.0, l + (v - l) * k, v))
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
    c.map(|v| pick(mx - mn <= 1e-6, 0.0, (v - mn) * s / (mx - mn).max(1e-6)))
}

fn hard_light(cb: f32, cs: f32) -> f32 {
    let screen = 2.0 * cs - 1.0;
    pick(cs <= 0.5, cb * 2.0 * cs, cb + screen - cb * screen)
}

fn sep(mode: BlendMode, cb: f32, cs: f32) -> f32 {
    match mode {
        BlendMode::Multiply => cb * cs,
        BlendMode::Screen => cb + cs - cb * cs,
        BlendMode::Overlay => hard_light(cs, cb),
        BlendMode::Darken => cb.min(cs),
        BlendMode::Lighten => cb.max(cs),
        BlendMode::ColorDodge => pick(cb <= 0.0, 0.0, pick(cs >= 1.0, 1.0, (cb / (1.0 - cs).max(1e-6)).min(1.0))),
        BlendMode::ColorBurn => pick(cb >= 1.0, 1.0, pick(cs <= 0.0, 0.0, 1.0 - ((1.0 - cb) / cs.max(1e-6)).min(1.0))),
        BlendMode::HardLight => hard_light(cb, cs),
        BlendMode::SoftLight => {
            let d = pick(cb <= 0.25, ((16.0 * cb - 12.0) * cb + 4.0) * cb, cb.max(0.0).sqrt());
            pick(cs <= 0.5, cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb), cb + (2.0 * cs - 1.0) * (d - cb))
        }
        BlendMode::Difference => (cb - cs).abs(),
        BlendMode::Exclusion => cb + cs - 2.0 * cb * cs,
        _ => cs,
    }
}

/// Mezcla un pixel premultiplicado (BGRA en f32 0..1).
pub fn blend_px(mode: BlendMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    blend_px_in::<true>(mode, s, d)
}

/// [`blend_px`]; sin `SHORT`, sin atajos para lo transparente.
fn blend_px_in<const SHORT: bool>(mode: BlendMode, s: [f32; 4], d: [f32; 4]) -> [f32; 4] {
    let (sa, da) = (s[3], d[3]);
    if mode == BlendMode::PlusLighter {
        return [0, 1, 2, 3].map(|k| (s[k] + d[k]).min(1.0));
    }
    if mode == BlendMode::Normal || SHORT && da <= 0.0 {
        return [0, 1, 2, 3].map(|k| s[k] + d[k] * (1.0 - sa));
    }
    if SHORT && sa <= 0.0 {
        return d;
    }
    // Sin premultiplicar, en orden RGB.
    let (ds, dd) = (sa.max(f32::MIN_POSITIVE), da.max(f32::MIN_POSITIVE));
    let cs = [s[2] / ds, s[1] / ds, s[0] / ds];
    let cb = [d[2] / dd, d[1] / dd, d[0] / dd];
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
    composite::<true>(dst, src, cov, opacity, mode);
}

/// Como [`composite_row`], sin saltarse pixeles ni acortar cuentas segun su valor: para lo que
/// pasa por un filtro, cuyo tiempo no puede depender de lo que hay.
pub(crate) fn composite_row_steady(dst: &mut [u8], src: &[u8], cov: Option<&[u8]>, opacity: u32, mode: BlendMode) {
    composite::<false>(dst, src, cov, opacity, mode);
}

fn composite<const SHORT: bool>(dst: &mut [u8], src: &[u8], cov: Option<&[u8]>, opacity: u32, mode: BlendMode) {
    if mode == BlendMode::Normal && !SHORT && cov.is_none() && opacity == 255 {
        // Sin recorte ni opacidad, el bucle se vectoriza: lo de un filtro cuesta lo mismo sea lo
        // que sea, y poco.
        for (d, s) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0) {
            let inv = 255 - u32::from(s[3]);
            for k in 0..4 {
                d[k] = (u32::from(s[k]) + div255(u32::from(d[k]) * inv)) as u8;
            }
        }
        return;
    }
    if mode == BlendMode::Normal {
        for (i, (d, s)) in dst.as_chunks_mut::<4>().0.iter_mut().zip(src.as_chunks::<4>().0.iter()).enumerate() {
            let mut m = opacity;
            if let Some(c) = cov {
                m = div255(m * c[i] as u32);
            }
            if SHORT && (m == 0 || s[3] == 0) {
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
        if SHORT && (m <= 0.0 || (s[3] == 0 && mode != BlendMode::PlusLighter)) {
            continue;
        }
        let sf = [0, 1, 2, 3].map(|k| s[k] as f32 / 255.0 * m);
        let df = [0, 1, 2, 3].map(|k| d[k] as f32 / 255.0);
        let r = blend_px_in::<SHORT>(mode, sf, df);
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

/// Divisor exacto `(n + win / 2) / win` por multiplicacion: `n` no pasa de `255 * win`.
#[derive(Clone, Copy)]
struct Div {
    half: u32,
    magic: u64,
}

impl Div {
    fn new(win: u32) -> Div {
        // Con `n < 2^17` y `win < 2^10`, el redondeo hacia arriba de `2^32 / win` no llega a
        // mover el cociente: el resultado es el de la division entera.
        Div { half: win / 2, magic: (1u64 << 32).div_ceil(u64::from(win)) }
    }

    #[inline(always)]
    fn apply(self, n: u32) -> u8 {
        ((u64::from(n + self.half) * self.magic) >> 32) as u8
    }
}

/// Pasada horizontal de una caja de radio `r` sobre cada fila (`ch` canales intercalados, fuera
/// de la imagen cuenta como cero).
fn box_rows(src: &[u8], dst: &mut [u8], w: usize, h: usize, ch: usize, r: usize) {
    let div = Div::new((2 * r + 1) as u32);
    let stride = w * ch;
    for (s, d) in src.chunks_exact(stride).zip(dst.chunks_exact_mut(stride)).take(h) {
        if ch == 4 {
            box_line4(s.as_chunks::<4>().0, d.as_chunks_mut::<4>().0, r, div);
        } else {
            for c in 0..ch {
                box_line(s, d, ch, c, r, div);
            }
        }
    }
}

/// Una fila de pixeles de cuatro canales.
fn box_line4(s: &[[u8; 4]], d: &mut [[u8; 4]], r: usize, div: Div) {
    let add = |acc: &mut [u32; 4], p: &[u8; 4]| (0..4).for_each(|k| acc[k] += u32::from(p[k]));
    let mut acc = [0u32; 4];
    for p in s.iter().take(r + 1) {
        add(&mut acc, p);
    }
    for (i, o) in d.iter_mut().enumerate() {
        *o = acc.map(|a| div.apply(a));
        if let Some(p) = s.get(i + r + 1) {
            add(&mut acc, p);
        }
        if i >= r {
            let p = &s[i - r];
            (0..4).for_each(|k| acc[k] -= u32::from(p[k]));
        }
    }
}

/// El canal `c` de una fila con `ch` canales.
fn box_line(s: &[u8], d: &mut [u8], ch: usize, c: usize, r: usize, div: Div) {
    let len = s.len() / ch;
    let at = |i: usize| u32::from(s[i * ch + c]);
    let mut acc = (0..=r.min(len.saturating_sub(1))).map(at).sum::<u32>();
    for i in 0..len {
        d[i * ch + c] = div.apply(acc);
        if i + r + 1 < len {
            acc += at(i + r + 1);
        }
        if i >= r {
            acc -= at(i - r);
        }
    }
}

/// Pasada vertical: se recorre fila a fila con un acumulador por columna, que lee la memoria en
/// orden en vez de saltar una fila entera por pixel.
fn box_cols(src: &[u8], dst: &mut [u8], w: usize, h: usize, ch: usize, r: usize, acc: &mut Vec<u32>) {
    let div = Div::new((2 * r + 1) as u32);
    let stride = w * ch;
    let row = |y: usize| &src[y * stride..(y + 1) * stride];
    acc.clear();
    acc.resize(stride, 0);
    for y in 0..=r.min(h.saturating_sub(1)) {
        acc.iter_mut().zip(row(y)).for_each(|(a, v)| *a += u32::from(*v));
    }
    for (y, out) in dst.chunks_exact_mut(stride).take(h).enumerate() {
        out.iter_mut().zip(acc.iter()).for_each(|(o, a)| *o = div.apply(*a));
        if y + r + 1 < h {
            acc.iter_mut().zip(row(y + r + 1)).for_each(|(a, v)| *a += u32::from(*v));
        }
        if y >= r {
            acc.iter_mut().zip(row(y - r)).for_each(|(a, v)| *a -= u32::from(*v));
        }
    }
}

/// Las tres cajas en los dos ejes. Cada pasada solo conserva lo que cae dentro de la imagen. Con
/// `margin`, la imagen es la de dentro de un marco de una muestra, que se vacia entre pasadas y
/// al final guarda lo que se sale por el borde (para ampliar sin repetir el borde); sus valores
/// son la parte de la ultima columna y la ultima fila que cae dentro (en 256avos): entre pasadas
/// esas muestras se escalan, como si la imagen acabara en mitad del bloque.
fn blur_passes(buf: &mut [u8], w: usize, h: usize, ch: usize, sigma: f32, margin: Option<(u32, u32)>) {
    let mut tmp = vec![0u8; w * h * ch];
    let mut acc = Vec::new();
    let radii: Vec<usize> = boxes(sigma).into_iter().filter(|r| *r > 0).collect();
    let clear_cols = |b: &mut [u8]| {
        for row in b.chunks_exact_mut(w * ch) {
            row[..ch].fill(0);
            row[(w - 1) * ch..].fill(0);
        }
    };
    let clear_rows = |b: &mut [u8]| {
        b[..w * ch].fill(0);
        b[(h - 1) * w * ch..].fill(0);
    };
    let scale = |v: &mut u8, f: u32| *v = ((u32::from(*v) * f + 128) >> 8) as u8;
    for (i, r) in radii.iter().enumerate() {
        let inner = margin.filter(|_| i + 1 < radii.len());
        box_rows(buf, &mut tmp, w, h, ch, *r);
        if let Some((fx, _)) = inner {
            clear_cols(&mut tmp);
            for row in tmp.chunks_exact_mut(w * ch) {
                row[(w - 2) * ch..(w - 1) * ch].iter_mut().for_each(|v| scale(v, fx));
            }
        }
        box_cols(&tmp, buf, w, h, ch, *r, &mut acc);
        if let Some((_, fy)) = inner {
            clear_rows(buf);
            buf[(h - 2) * w * ch..(h - 1) * w * ch].iter_mut().for_each(|v| scale(v, fy));
        }
    }
}

/// Factor de reduccion para un desenfoque de `sigma`: con desenfoques grandes no se pierde nada
/// visible desenfocando a menor resolucion y ampliando despues (como hace Skia), y el coste baja
/// con el cuadrado del factor. Se deja al menos `sigma` 3 a la resolucion reducida.
fn reduction(sigma: f32) -> usize {
    match sigma {
        s if s >= 24.0 => 8,
        s if s >= 12.0 => 4,
        s if s >= 6.0 => 2,
        _ => 1,
    }
}

/// Media de cada bloque de `k`x`k` (lo que cae fuera de la imagen cuenta como cero, igual que en
/// las cajas), con un bloque vacio alrededor: al desenfocar tambien se llena y ampliar los bordes
/// no tiene que repetir la ultima muestra.
fn shrink(buf: &[u8], w: usize, h: usize, ch: usize, k: usize) -> (Vec<u8>, usize, usize) {
    let (sw, sh) = (w.div_ceil(k) + 2, h.div_ceil(k) + 2);
    let mut sum = vec![0u32; sw * ch];
    let mut out = vec![0u8; sw * sh * ch];
    let div = Div::new((k * k) as u32);
    for (sy, o) in out.chunks_exact_mut(sw * ch).enumerate().skip(1).take(sh - 2) {
        sum.iter_mut().for_each(|v| *v = 0);
        for y in (sy - 1) * k..(sy * k).min(h) {
            let row = &buf[y * w * ch..(y + 1) * w * ch];
            for (x, px) in row.chunks_exact(ch).enumerate() {
                let at = (x / k + 1) * ch;
                sum[at..at + ch].iter_mut().zip(px).for_each(|(a, v)| *a += u32::from(*v));
            }
        }
        o.iter_mut().zip(&sum).for_each(|(o, v)| *o = div.apply(*v));
    }
    (out, sw, sh)
}

/// Posiciones de muestreo bilineal para ampliar por `k` una fila con un bloque de margen: indice
/// de la primera muestra y peso de la segunda (0..=256), con los centros de los pixeles alineados.
fn taps(len: usize, k: usize) -> Vec<(usize, u32)> {
    (0..len)
        .map(|x| {
            let f = (x as f32 + 0.5) / k as f32 + 0.5;
            let i = f as usize;
            (i, ((f - i as f32) * 256.0 + 0.5) as u32)
        })
        .collect()
}

/// Amplia `small` (`sw`x`sh`) a `w`x`h` con interpolacion bilineal.
fn grow(small: &[u8], (sw, sh): (usize, usize), buf: &mut [u8], (w, h): (usize, usize), ch: usize, k: usize) {
    let (tx, ty) = (taps(w, k), taps(h, k));
    let next = |i: usize, n: usize| (i + 1).min(n - 1);
    let mut line = vec![0u32; sw * ch];
    for (y, out) in buf.chunks_exact_mut(w * ch).take(h).enumerate() {
        let (i, t) = ty[y];
        let (a, b) = (&small[i * sw * ch..(i + 1) * sw * ch], &small[next(i, sh) * sw * ch..(next(i, sh) + 1) * sw * ch]);
        // Fila intermedia en 8 bits de fraccion.
        line.iter_mut().zip(a.iter().zip(b)).for_each(|(l, (a, b))| *l = u32::from(*a) * (256 - t) + u32::from(*b) * t);
        for (x, px) in out.chunks_exact_mut(ch).enumerate() {
            let (j, u) = tx[x];
            let (p, q) = (j * ch, next(j, sw) * ch);
            for c in 0..ch {
                let v = line[p + c] * (256 - u) + line[q + c] * u;
                px[c] = ((v + (1 << 15)) >> 16) as u8;
            }
        }
    }
}

/// Desenfoque gaussiano aproximado sobre un buffer de `w`x`h` con `ch` canales (1 o 4).
pub fn blur(buf: &mut [u8], w: usize, h: usize, ch: usize, sigma: f32) {
    if sigma.is_nan() || sigma <= 0.0 || w == 0 || h == 0 || ch == 0 || buf.len() < w * h * ch {
        return;
    }
    let sigma = sigma.min(256.0);
    let k = reduction(sigma);
    if k == 1 || w < 2 * k || h < 2 * k {
        return blur_passes(buf, w, h, ch, sigma, None);
    }
    let (mut small, sw, sh) = shrink(buf, w, h, ch, k);
    // Parte de la ultima columna (fila) de bloques que cae dentro de la imagen.
    let part = |n: usize| ((n - (n.div_ceil(k) - 1) * k) * 256 / k) as u32;
    blur_passes(&mut small, sw, sh, ch, sigma / k as f32, Some((part(w), part(h))));
    grow(&small, (sw, sh), buf, (w, h), ch, k);
}

/// Como [`blur`] sobre cuatro canales, con una desviacion en cada eje (sin reducir la
/// resolucion).
pub(crate) fn blur_xy(buf: &mut [u8], w: usize, h: usize, sigma_x: f32, sigma_y: f32) {
    if w == 0 || h == 0 || buf.len() < w * h * 4 {
        return;
    }
    let radii = |s: f32| boxes(if s > 0.0 { s.min(256.0) } else { 0.0 }).into_iter().filter(|r| *r > 0);
    let buf = &mut buf[..w * h * 4];
    let mut tmp = vec![0u8; w * h * 4];
    let mut acc = Vec::new();
    for r in radii(sigma_x) {
        box_rows(buf, &mut tmp, w, h, 4, r);
        buf.copy_from_slice(&tmp);
    }
    for r in radii(sigma_y) {
        box_cols(buf, &mut tmp, w, h, 4, r, &mut acc);
        buf.copy_from_slice(&tmp);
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
                0.2126 + 0.7874 * a,
                0.7152 - 0.7152 * a,
                0.0722 - 0.0722 * a,
                0.0,
                0.0,
                0.2126 - 0.2126 * a,
                0.7152 + 0.2848 * a,
                0.0722 - 0.0722 * a,
                0.0,
                0.0,
                0.2126 - 0.2126 * a,
                0.7152 - 0.7152 * a,
                0.0722 + 0.9278 * a,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ]
        }
        Filter::Sepia(a) => {
            let a = 1.0 - a.clamp(0.0, 1.0);
            [
                0.393 + 0.607 * a,
                0.769 - 0.769 * a,
                0.189 - 0.189 * a,
                0.0,
                0.0,
                0.349 - 0.349 * a,
                0.686 + 0.314 * a,
                0.168 - 0.168 * a,
                0.0,
                0.0,
                0.272 - 0.272 * a,
                0.534 - 0.534 * a,
                0.131 + 0.869 * a,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
            ]
        }
        Filter::Saturate(s) => [
            0.213 + 0.787 * s,
            0.715 - 0.715 * s,
            0.072 - 0.072 * s,
            0.0,
            0.0,
            0.213 - 0.213 * s,
            0.715 + 0.285 * s,
            0.072 - 0.072 * s,
            0.0,
            0.0,
            0.213 - 0.213 * s,
            0.715 - 0.715 * s,
            0.072 + 0.928 * s,
            0.0,
            0.0,
            0.0,
            0.0,
            0.0,
            1.0,
            0.0,
        ],
        Filter::HueRotate(deg) => {
            let (s, c) = deg.to_radians().sin_cos();
            [
                0.213 + c * 0.787 - s * 0.213,
                0.715 - c * 0.715 - s * 0.715,
                0.072 - c * 0.072 + s * 0.928,
                0.0,
                0.0,
                0.213 - c * 0.213 + s * 0.143,
                0.715 + c * 0.285 + s * 0.140,
                0.072 - c * 0.072 - s * 0.283,
                0.0,
                0.0,
                0.213 - c * 0.213 - s * 0.787,
                0.715 - c * 0.715 + s * 0.715,
                0.072 + c * 0.928 + s * 0.072,
                0.0,
                0.0,
                0.0,
                0.0,
                0.0,
                1.0,
                0.0,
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
    if *f == Filter::LuminanceToAlpha {
        // Con el color premultiplicado, su luminancia ya cuenta el alfa.
        for p in buf.as_chunks_mut::<4>().0.iter_mut() {
            let (r, g, b) = (u32::from(p[2]), u32::from(p[1]), u32::from(p[0]));
            *p = [0, 0, 0, ((r * 2126 + g * 7152 + b * 722 + 5000) / 10000) as u8];
        }
        return;
    }
    let Some(m) = color_matrix(f) else { return };
    crate::filter::matrix(buf, &m);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// El desenfoque anterior, a resolucion completa y canal a canal: la referencia.
    fn reference(buf: &mut [u8], w: usize, h: usize, ch: usize, sigma: f32) {
        #[allow(clippy::too_many_arguments)]
        fn pass(src: &[u8], dst: &mut [u8], len: usize, step: usize, ch: usize, r: usize, lines: usize, line_step: usize) {
            let win = (2 * r + 1) as u32;
            let mut acc = vec![0u32; ch];
            for l in 0..lines {
                let base = l * line_step;
                acc.iter_mut().for_each(|a| *a = 0);
                for i in 0..=r.min(len.saturating_sub(1)) {
                    for c in 0..ch {
                        acc[c] += src[base + i * step + c] as u32;
                    }
                }
                for i in 0..len {
                    for c in 0..ch {
                        dst[base + i * step + c] = ((acc[c] + win / 2) / win) as u8;
                    }
                    if i + r + 1 < len {
                        for c in 0..ch {
                            acc[c] += src[base + (i + r + 1) * step + c] as u32;
                        }
                    }
                    if i >= r {
                        for c in 0..ch {
                            acc[c] -= src[base + (i - r) * step + c] as u32;
                        }
                    }
                }
            }
        }
        let mut tmp = vec![0u8; w * h * ch];
        for r in boxes(sigma.min(256.0)) {
            if r == 0 {
                continue;
            }
            pass(buf, &mut tmp, w, ch, ch, r, h, w * ch);
            pass(&tmp, buf, h, w * ch, ch, r, w, ch);
        }
    }

    /// Escena premultiplicada con bordes duros, degradados, texto fino y transparencia.
    fn scene(w: usize, h: usize, ch: usize) -> Vec<u8> {
        let mut v = vec![0u8; w * h * ch];
        let mut seed = 0x9e37_79b9u32;
        for y in 0..h {
            for x in 0..w {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let a: u32 = if (x / 37 + y / 23) % 3 == 0 {
                    0
                } else if x % 7 == 0 {
                    128
                } else {
                    255
                };
                let px = [(x * 255 / w) as u32, (y * 255 / h) as u32, if (x / 9 + y / 9) % 2 == 0 { 230 } else { 20 }, a];
                for c in 0..ch {
                    let v0 = if ch == 1 || c == 3 { a } else { px[c] * a / 255 };
                    let noise = (seed >> (c * 8)) & 7;
                    v[(y * w + x) * ch + c] = (v0.saturating_sub(noise)).min(if ch == 4 && c < 3 { a } else { 255 }) as u8;
                }
            }
        }
        v
    }

    fn compare(w: usize, h: usize, ch: usize, sigma: f32) -> (f64, u8) {
        let src = scene(w, h, ch);
        let (mut a, mut b) = (src.clone(), src);
        reference(&mut a, w, h, ch, sigma);
        blur(&mut b, w, h, ch, sigma);
        let max = a.iter().zip(&b).map(|(x, y)| x.abs_diff(*y)).max().unwrap_or(0);
        let mean = a.iter().zip(&b).map(|(x, y)| f64::from(x.abs_diff(*y))).sum::<f64>() / a.len() as f64;
        (mean, max)
    }

    /// Por debajo del umbral de reduccion el resultado es identico al de antes.
    #[test]
    fn small_blurs_are_unchanged() {
        for ch in [1, 4] {
            for sigma in [0.5, 1.0, 2.5, 4.0, 5.9] {
                for (w, h) in [(1, 1), (3, 50), (97, 61)] {
                    assert_eq!(compare(w, h, ch, sigma), (0.0, 0), "ch {ch} sigma {sigma} {w}x{h}");
                }
            }
        }
    }

    /// Con `sigma` grande se desenfoca a menor resolucion: la diferencia con el desenfoque a
    /// resolucion completa es de menos de dos niveles de 255 de media y de ocho como mucho (en
    /// esta escena con bordes duros y ruido, medido: media de 0,2 a 1,9 y maximo de 1 a 7).
    #[test]
    fn large_blurs_stay_close_to_full_resolution() {
        for ch in [1, 4] {
            for sigma in [6.0, 10.0, 20.0, 40.0, 100.0] {
                for (w, h) in [(13, 300), (320, 200), (401, 129)] {
                    let (mean, max) = compare(w, h, ch, sigma);
                    println!("ch {ch} sigma {sigma} {w}x{h}: media {mean:.3}, maximo {max}");
                    assert!(mean < 2.0 && max <= 8, "ch {ch} sigma {sigma} {w}x{h}: media {mean:.3}, maximo {max}");
                }
            }
        }
    }

    /// Las formulas de la norma, con sus ramas: la referencia de las que no las tienen.
    fn by_the_book(mode: BlendMode, cb: f32, cs: f32) -> f32 {
        use BlendMode as M;
        match mode {
            M::Overlay => by_the_book(M::HardLight, cs, cb),
            M::ColorDodge if cb <= 0.0 => 0.0,
            M::ColorDodge if cs >= 1.0 => 1.0,
            M::ColorDodge => (cb / (1.0 - cs)).min(1.0),
            M::ColorBurn if cb >= 1.0 => 1.0,
            M::ColorBurn if cs <= 0.0 => 0.0,
            M::ColorBurn => 1.0 - ((1.0 - cb) / cs).min(1.0),
            M::HardLight if cs <= 0.5 => cb * 2.0 * cs,
            M::HardLight => cb + (2.0 * cs - 1.0) - cb * (2.0 * cs - 1.0),
            M::SoftLight if cs <= 0.5 => cb - (1.0 - 2.0 * cs) * cb * (1.0 - cb),
            M::SoftLight => {
                let d = if cb <= 0.25 { ((16.0 * cb - 12.0) * cb + 4.0) * cb } else { cb.sqrt() };
                cb + (2.0 * cs - 1.0) * (d - cb)
            }
            _ => sep(mode, cb, cs),
        }
    }

    #[test]
    fn blending_without_branches_gives_the_same_colors() {
        use BlendMode as M;
        let level = |v: u32| v as f32 / 255.0;
        for mode in [M::Overlay, M::ColorDodge, M::ColorBurn, M::HardLight, M::SoftLight] {
            for i in 0..=0xffffu32 {
                let (cb, cs) = (level(i >> 8), level(i & 255));
                let (got, want) = (sep(mode, cb, cs), by_the_book(mode, cb, cs));
                assert!((got - want).abs() < 1.0e-5, "{mode:?} {cb} {cs}: {got} {want}");
            }
        }
        // `ClipColor` y `SetSat`, sobre una rejilla de colores.
        let grid: Vec<[f32; 3]> = (0..216u32).map(|i| [level(i % 6 * 51), level(i / 6 % 6 * 51), level(i / 36 * 51)]).collect();
        for &c in &grid {
            for l in [0.0, 0.1, 0.5, 0.9, 1.0] {
                let (mut want, d) = (c, l - lum(c));
                want = want.map(|v| v + d);
                let (now, n, x) = (lum(want), want[0].min(want[1]).min(want[2]), want[0].max(want[1]).max(want[2]));
                if n < 0.0 && now - n > 1e-6 {
                    want = want.map(|v| now + (v - now) * now / (now - n));
                }
                if x > 1.0 && x - now > 1e-6 {
                    want = want.map(|v| now + (v - now) * (1.0 - now) / (x - now));
                }
                let got = set_lum(c, l);
                assert!((0..3).all(|k| (got[k] - want[k]).abs() < 1.0e-5), "{c:?} {l}: {got:?} {want:?}");
            }
            let (mx, mn) = (c[0].max(c[1]).max(c[2]), c[0].min(c[1]).min(c[2]));
            let want = if mx - mn <= 1e-6 { [0.0; 3] } else { c.map(|v| (v - mn) * 0.6 / (mx - mn)) };
            assert_eq!(set_sat(c, 0.6), want, "{c:?}");
        }
    }

    #[test]
    fn the_steady_composite_paints_the_same() {
        use BlendMode as M;
        let mut dst = scene(64, 64, 4);
        // Premultiplicados de verdad: la escena puede pasar el color del alfa por el ruido.
        dst.as_chunks_mut::<4>().0.iter_mut().for_each(|p| *p = [p[0].min(p[3]), p[1].min(p[3]), p[2].min(p[3]), p[3]]);
        let mut src: Vec<u8> = dst.as_chunks::<4>().0.iter().rev().flatten().copied().collect();
        // Franjas transparentes, que son las que la otra se salta.
        src.as_chunks_mut::<4>().0.iter_mut().step_by(5).for_each(|p| *p = [0; 4]);
        let cov: Vec<u8> = (0..64 * 64).map(|i| [0, 255, 100][i % 3]).collect();
        let modes = [
            M::Normal,
            M::Multiply,
            M::Screen,
            M::Overlay,
            M::Darken,
            M::Lighten,
            M::ColorDodge,
            M::ColorBurn,
            M::HardLight,
            M::SoftLight,
            M::Difference,
            M::Exclusion,
            M::Hue,
            M::Saturation,
            M::Color,
            M::Luminosity,
            M::PlusLighter,
            M::DestinationIn,
            M::SourceOut,
            M::Xor,
        ];
        for mode in modes {
            for (cov, opacity) in [(None, 255), (Some(&cov[..]), 255), (Some(&cov[..]), 128), (None, 0)] {
                let (mut a, mut b) = (dst.clone(), dst.clone());
                composite_row(&mut a, &src, cov, opacity, mode);
                composite_row_steady(&mut b, &src, cov, opacity, mode);
                assert_eq!(a, b, "{mode:?} {opacity}");
            }
        }
    }
}
