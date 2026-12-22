//! Tipos y utilidades comunes: limites, imagen, premultiplicado, lienzo de animacion.

use crate::Error;

/// Limites de decodificacion; se comprueban antes de reservar memoria.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Pixeles maximos (ancho x alto) del lienzo.
    pub max_pixels: u64,
    /// Bytes maximos de cada buffer RGBA producido (y de los coeficientes de JPEG).
    pub max_bytes: u64,
    /// Lado maximo.
    pub max_dimension: u32,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits { max_pixels: 50_000_000, max_bytes: 256 << 20, max_dimension: 32768 }
    }
}

impl Limits {
    /// Valida un lienzo de `w` x `h` (RGBA8).
    pub fn check(&self, w: u32, h: u32) -> Result<(), Error> {
        if w == 0 || h == 0 {
            return Err(Error::Corrupt("dimensiones nulas"));
        }
        if w > self.max_dimension || h > self.max_dimension {
            return Err(Error::TooLarge);
        }
        let px = w as u64 * h as u64;
        if px > self.max_pixels || px * 4 > self.max_bytes {
            return Err(Error::TooLarge);
        }
        Ok(())
    }
}

/// Imagen decodificada: RGBA8 con alfa premultiplicado, `width * height * 4` bytes.
#[derive(Clone, Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
    /// `false` si la entrada estaba truncada o danada y falta parte de la imagen.
    pub complete: bool,
    /// Gamma del archivo (PNG gAMA, p. ej. 0.45455), sin aplicar.
    pub gamma: Option<f32>,
}

impl Image {
    /// Aplica la gamma del archivo para una pantalla de gamma `display` (p. ej. 2.2).
    /// No hace nada si el archivo no declara gAMA.
    pub fn apply_gamma(&mut self, display: f32) {
        let Some(g) = self.gamma.take() else { return };
        let exp = 1.0 / (g * display);
        let mut lut = [0u8; 256];
        for (i, l) in lut.iter_mut().enumerate() {
            *l = ((i as f32 / 255.0).powf(exp) * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
        }
        for p in self.rgba.chunks_exact_mut(4) {
            let a = p[3] as u32;
            if a == 0 {
                continue;
            }
            for c in &mut p[..3] {
                let s = ((*c as u32 * 255 + a / 2) / a).min(255);
                *c = ((lut[s as usize] as u32 * a + 127) / 255) as u8;
            }
        }
    }
}

#[inline(always)]
pub(crate) fn premul(c: u8, a: u8) -> u8 {
    ((c as u32 * a as u32 + 127) / 255) as u8
}

/// Reserva un buffer de ceros comprobando los limites.
pub(crate) fn alloc_rgba(limits: &Limits, w: u32, h: u32) -> Result<Vec<u8>, Error> {
    limits.check(w, h)?;
    Ok(vec![0u8; w as usize * h as usize * 4])
}

pub(crate) fn be16(d: &[u8], p: usize) -> Option<u32> {
    Some(u16::from_be_bytes([*d.get(p)?, *d.get(p + 1)?]) as u32)
}
pub(crate) fn be32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(p)?, *d.get(p + 1)?, *d.get(p + 2)?, *d.get(p + 3)?]))
}
pub(crate) fn le16(d: &[u8], p: usize) -> Option<u32> {
    Some(u16::from_le_bytes([*d.get(p)?, *d.get(p + 1)?]) as u32)
}
pub(crate) fn le32(d: &[u8], p: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*d.get(p)?, *d.get(p + 1)?, *d.get(p + 2)?, *d.get(p + 3)?]))
}

/// Reduce por promedio de cajas (`denom` >= 2) sobre RGBA premultiplicado.
pub(crate) fn box_downscale(img: Image, denom: u32) -> Image {
    let (w, h) = (img.width, img.height);
    let (nw, nh) = (w.div_ceil(denom), h.div_ceil(denom));
    let mut out = vec![0u8; nw as usize * nh as usize * 4];
    for y in 0..nh {
        for x in 0..nw {
            let mut s = [0u32; 4];
            let mut n = 0u32;
            for yy in (y * denom)..((y + 1) * denom).min(h) {
                for xx in (x * denom)..((x + 1) * denom).min(w) {
                    let p = (yy as usize * w as usize + xx as usize) * 4;
                    for k in 0..4 {
                        s[k] += img.rgba[p + k] as u32;
                    }
                    n += 1;
                }
            }
            let o = (y as usize * nw as usize + x as usize) * 4;
            for k in 0..4 {
                out[o + k] = ((s[k] + n / 2) / n) as u8;
            }
        }
    }
    Image { width: nw, height: nh, rgba: out, complete: img.complete, gamma: img.gamma }
}

/// Destino del pixel (`x`, `y`) de una imagen de `w` x `h` con la orientacion EXIF `o` (2 a 8).
pub(crate) fn orient_dest(o: u8, x: usize, y: usize, w: usize, h: usize) -> (usize, usize) {
    match o {
        2 => (w - 1 - x, y),
        3 => (w - 1 - x, h - 1 - y),
        4 => (x, h - 1 - y),
        5 => (y, x),
        6 => (h - 1 - y, x),
        7 => (h - 1 - y, w - 1 - x),
        _ => (y, w - 1 - x),
    }
}

/// Aplica la orientacion EXIF (1..=8) a un RGBA de `w` x `h`; devuelve el buffer y las nuevas dimensiones.
pub(crate) fn orient(rgba: Vec<u8>, w: u32, h: u32, o: u8) -> (Vec<u8>, u32, u32) {
    if o <= 1 || o > 8 {
        return (rgba, w, h);
    }
    let (w, h) = (w as usize, h as usize);
    let (nw, nh) = if o >= 5 { (h, w) } else { (w, h) };
    let mut out = vec![0u8; rgba.len()];
    for y in 0..h {
        for x in 0..w {
            let (dx, dy) = orient_dest(o, x, y, w, h);
            let s = (y * w + x) * 4;
            let d = (dy * nw + dx) * 4;
            out[d..d + 4].copy_from_slice(&rgba[s..s + 4]);
        }
    }
    (out, nw as u32, nh as u32)
}

/// Lienzo de animacion: compone fotogramas premultiplicados con disposicion y mezcla.
pub(crate) struct Canvas {
    pub w: u32,
    pub h: u32,
    pub px: Vec<u8>,
    saved: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Dispose {
    None,
    Background,
    Previous,
}

impl Canvas {
    pub fn new(w: u32, h: u32, limits: &Limits) -> Result<Canvas, Error> {
        Ok(Canvas { w, h, px: alloc_rgba(limits, w, h)?, saved: Vec::new() })
    }

    pub fn clear(&mut self) {
        self.px.fill(0);
        self.saved.clear();
    }

    /// Guarda el lienzo para una disposicion `Previous` posterior.
    pub fn save(&mut self) {
        self.saved.clear();
        self.saved.extend_from_slice(&self.px);
    }

    pub fn clear_rect(&mut self, x: u32, y: u32, w: u32, h: u32) {
        let x1 = (x + w).min(self.w);
        let y1 = (y + h).min(self.h);
        for yy in y.min(self.h)..y1 {
            let a = (yy as usize * self.w as usize + x as usize) * 4;
            let b = (yy as usize * self.w as usize + x1 as usize) * 4;
            if a < b {
                self.px[a..b].fill(0);
            }
        }
    }

    pub fn restore(&mut self) {
        if self.saved.len() == self.px.len() {
            self.px.copy_from_slice(&self.saved);
        }
    }

    pub fn apply_dispose(&mut self, d: Dispose, x: u32, y: u32, w: u32, h: u32) {
        match d {
            Dispose::None => {}
            Dispose::Background => self.clear_rect(x, y, w, h),
            Dispose::Previous => self.restore(),
        }
    }

    /// Dibuja `frame` (RGBA premultiplicado de `fw` x `fh`) en (x, y). `over`: mezcla sobre el
    /// contenido; si no, sustituye.
    pub fn blit(&mut self, x: u32, y: u32, fw: u32, fh: u32, frame: &[u8], over: bool) {
        for fy in 0..fh {
            let cy = y as u64 + fy as u64;
            if cy >= self.h as u64 {
                break;
            }
            let n = (fw as u64).min((self.w as u64).saturating_sub(x as u64)) as usize;
            if n == 0 {
                break;
            }
            let s = fy as usize * fw as usize * 4;
            let d = (cy as usize * self.w as usize + x as usize) * 4;
            let src = &frame[s..s + n * 4];
            let dst = &mut self.px[d..d + n * 4];
            if !over {
                dst.copy_from_slice(src);
            } else {
                for (dp, sp) in dst.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                    let sa = sp[3] as u32;
                    if sa == 255 {
                        dp.copy_from_slice(sp);
                    } else if sa != 0 {
                        let inv = 255 - sa;
                        for k in 0..4 {
                            dp[k] = (sp[k] as u32 + (dp[k] as u32 * inv + 127) / 255).min(255) as u8;
                        }
                    }
                }
            }
        }
    }
}
