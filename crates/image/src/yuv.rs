//! De YUV (lo que entrega un decodificador de video) a RGBA8, segun la matriz y el rango de CICP
//! (ITU-T H.273): BT.601, BT.709, BT.2020, FCC, SMPTE 240M, YCgCo e identidad (GBR), en rango
//! completo o limitado, de 8 a 12 bits, en 4:2:0, 4:2:2, 4:4:4 o monocromo. La croma se
//! interpola de forma bilineal con las muestras centradas. Sin gestion de color: primarios y
//! funcion de transferencia no cambian los valores (como los muestra hoy el resto de imagenes).

use crate::Error;

/// Senalizacion de color (ITU-T H.273).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Cicp {
    pub primaries: u16,
    pub transfer: u16,
    pub matrix: u16,
    pub full_range: bool,
}

impl Cicp {
    /// Lo que vale en AVIF sin `colr` ni nada en el flujo: sRGB con matriz BT.601 y rango
    /// completo.
    pub const AVIF_DEFAULT: Cicp = Cicp { primaries: 1, transfer: 13, matrix: 6, full_range: true };
}

/// Imagen decodificada en planos, una muestra `u16` por valor (de 8 a 12 bits).
#[derive(Clone, Debug)]
pub(crate) struct Planes {
    pub width: u32,
    pub height: u32,
    pub depth: u8,
    pub mono: bool,
    /// Croma a mitad de resolucion en horizontal y en vertical.
    pub sub_x: bool,
    pub sub_y: bool,
    /// Rango completo segun el propio flujo.
    pub full_range: bool,
    /// Color que declara el propio flujo, si lo declara.
    pub cicp: Option<Cicp>,
    pub y: Vec<u16>,
    pub u: Vec<u16>,
    pub v: Vec<u16>,
}

impl Planes {
    pub fn chroma_size(&self) -> (u32, u32) {
        ((self.width + self.sub_x as u32) >> self.sub_x as u32, (self.height + self.sub_y as u32) >> self.sub_y as u32)
    }

    /// Los planos tienen el tamano que dicen (un decodificador con un fallo no hace leer fuera).
    pub fn check(&self) -> Result<(), Error> {
        let n = self.width as usize * self.height as usize;
        let (cw, ch) = self.chroma_size();
        let c = if self.mono { 0 } else { cw as usize * ch as usize };
        if !(8..=12).contains(&self.depth) || self.y.len() != n || self.u.len() != c || self.v.len() != c {
            return Err(Error::Corrupt("planos de otro tamano"));
        }
        Ok(())
    }
}

/// Muestra de croma interpolada en `x` (coordenada de luma) a lo largo de una fila.
#[inline]
fn chroma_x(row: &[u16], x: u32, sub: bool) -> f32 {
    if !sub {
        return row[x as usize] as f32;
    }
    let k = (x >> 1) as usize;
    let last = row.len() - 1;
    // Muestras centradas: la par cae a un cuarto de la anterior, la impar a un cuarto de la siguiente.
    let other = if x & 1 == 0 { k.saturating_sub(1) } else { (k + 1).min(last) };
    0.75 * row[k] as f32 + 0.25 * row[other] as f32
}

/// Croma interpolada en (x, y) de luma.
#[inline]
fn chroma(plane: &[u16], cw: u32, ch: u32, x: u32, y: u32, sub_x: bool, sub_y: bool) -> f32 {
    let at = |cy: u32| {
        let s = cy as usize * cw as usize;
        chroma_x(&plane[s..s + cw as usize], x, sub_x)
    };
    if !sub_y {
        return at(y);
    }
    let k = y >> 1;
    let other = if y & 1 == 0 { k.saturating_sub(1) } else { (k + 1).min(ch - 1) };
    0.75 * at(k) + 0.25 * at(other)
}

/// Kr y Kb de cada matriz; `None` para identidad y YCgCo, que van aparte.
fn coefficients(matrix: u16) -> Option<(f32, f32)> {
    Some(match matrix {
        0 | 8 => return None,
        1 => (0.2126, 0.0722),
        4 => (0.30, 0.11),
        7 => (0.212, 0.087),
        9 | 10 => (0.2627, 0.0593),
        // 5, 6 y las que no sabemos (sin especificar, reservadas o derivadas de los primarios):
        // BT.601, lo que suponen tambien los demas navegadores cuando no se dice.
        _ => (0.299, 0.114),
    })
}

#[inline]
fn to8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Escribe `p` en `rgba` (lienzo de `w` x `h`) con su esquina en (x0, y0), recortando lo que se
/// sale; el alfa queda opaco.
pub(crate) fn to_rgba(p: &Planes, matrix: u16, full: bool, rgba: &mut [u8], w: u32, h: u32, x0: u32, y0: u32) -> Result<(), Error> {
    p.check()?;
    let scale = (1u32 << (p.depth - 8)) as f32;
    let max = ((1u32 << p.depth) - 1) as f32;
    let mid = (1u32 << (p.depth - 1)) as f32;
    // Luma y croma normalizadas: Y en 0..1, croma en -0,5..0,5.
    let (y_off, y_range, c_range) = if full { (0.0, max, max) } else { (16.0 * scale, 219.0 * scale, 224.0 * scale) };
    let (cw, ch) = p.chroma_size();
    let kr_kb = coefficients(matrix);
    let vis_w = p.width.min(w.saturating_sub(x0));
    let vis_h = p.height.min(h.saturating_sub(y0));
    for y in 0..vis_h {
        for x in 0..vis_w {
            let yy = (p.y[(y * p.width + x) as usize] as f32 - y_off) / y_range;
            let (r, g, b) = if p.mono {
                (yy, yy, yy)
            } else {
                let cb = chroma(&p.u, cw, ch, x, y, p.sub_x, p.sub_y);
                let cr = chroma(&p.v, cw, ch, x, y, p.sub_x, p.sub_y);
                match (kr_kb, matrix) {
                    (Some((kr, kb)), _) => {
                        let (cb, cr) = ((cb - mid) / c_range, (cr - mid) / c_range);
                        let r = yy + 2.0 * (1.0 - kr) * cr;
                        let b = yy + 2.0 * (1.0 - kb) * cb;
                        let g = (yy - kr * r - kb * b) / (1.0 - kr - kb);
                        (r, g, b)
                    }
                    // YCgCo: U es Cg y V es Co.
                    (None, 8) => {
                        let (cg, co) = ((cb - mid) / c_range, (cr - mid) / c_range);
                        let t = yy - cg;
                        (t + co, yy + cg, t - co)
                    }
                    // Identidad: Y es G, U es B y V es R.
                    _ => (((cr - y_off) / y_range), yy, ((cb - y_off) / y_range)),
                }
            };
            let d = (((y0 + y) * w + x0 + x) * 4) as usize;
            rgba[d] = to8(r);
            rgba[d + 1] = to8(g);
            rgba[d + 2] = to8(b);
            rgba[d + 3] = 255;
        }
    }
    Ok(())
}

/// Escribe la luma de `p` como alfa de `rgba`, con su rango.
pub(crate) fn alpha_into(p: &Planes, rgba: &mut [u8], w: u32, h: u32, x0: u32, y0: u32) -> Result<(), Error> {
    p.check()?;
    let scale = (1u32 << (p.depth - 8)) as f32;
    let max = ((1u32 << p.depth) - 1) as f32;
    let (off, range) = if p.full_range { (0.0, max) } else { (16.0 * scale, 219.0 * scale) };
    let vis_w = p.width.min(w.saturating_sub(x0));
    let vis_h = p.height.min(h.saturating_sub(y0));
    for y in 0..vis_h {
        for x in 0..vis_w {
            let a = (p.y[(y * p.width + x) as usize] as f32 - off) / range;
            rgba[(((y0 + y) * w + x0 + x) * 4 + 3) as usize] = to8(a);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planes(w: u32, h: u32, depth: u8, sub: (bool, bool), y: u16, u: u16, v: u16) -> Planes {
        let mut p = Planes {
            width: w,
            height: h,
            depth,
            mono: false,
            sub_x: sub.0,
            sub_y: sub.1,
            full_range: true,
            cicp: None,
            y: vec![y; (w * h) as usize],
            u: vec![],
            v: vec![],
        };
        let (cw, ch) = p.chroma_size();
        p.u = vec![u; (cw * ch) as usize];
        p.v = vec![v; (cw * ch) as usize];
        p
    }

    fn px(p: &Planes, matrix: u16, full: bool) -> [u8; 4] {
        let mut out = vec![0u8; (p.width * p.height * 4) as usize];
        to_rgba(p, matrix, full, &mut out, p.width, p.height, 0, 0).unwrap();
        [out[0], out[1], out[2], out[3]]
    }

    /// Valores de referencia calculados a mano con las formulas de H.273.
    #[test]
    fn matrices_and_ranges() {
        // Gris medio, negro y blanco en rango completo y limitado.
        assert_eq!(px(&planes(2, 2, 8, (true, true), 128, 128, 128), 6, true), [128, 128, 128, 255]);
        assert_eq!(px(&planes(2, 2, 8, (true, true), 16, 128, 128), 6, false), [0, 0, 0, 255]);
        assert_eq!(px(&planes(2, 2, 8, (true, true), 235, 128, 128), 6, false), [255, 255, 255, 255]);
        // Rojo puro en BT.601 completo: Y = 76,245, Cb = 84,97, Cr = 255,5 (redondeados).
        assert_eq!(px(&planes(1, 1, 8, (false, false), 76, 85, 255), 6, true), [254, 0, 0, 255]);
        // El mismo rojo en BT.709: Y = 54,2, Cb = 98,7, Cr = 255,5.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 54, 99, 255), 1, true), [254, 0, 0, 255]);
        // 10 bits: los mismos valores por 4 dan lo mismo.
        assert_eq!(px(&planes(2, 2, 10, (true, false), 64, 512, 512), 6, false), [0, 0, 0, 255]);
        assert_eq!(px(&planes(2, 2, 10, (true, false), 940, 512, 512), 6, false), [255, 255, 255, 255]);
        assert_eq!(px(&planes(1, 1, 12, (false, false), 2048, 2048, 2048), 9, true), [128, 128, 128, 255]);
        // Identidad (GBR): Y es G, U es B, V es R.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 10, 20, 30), 0, true), [30, 10, 20, 255]);
        // YCgCo: Y=128, Cg=128, Co=128 es gris.
        assert_eq!(px(&planes(1, 1, 8, (false, false), 128, 128, 128), 8, true), [128, 128, 128, 255]);
    }

    #[test]
    fn monochrome_and_alpha() {
        let mut p = planes(2, 1, 8, (false, false), 200, 0, 0);
        p.mono = true;
        p.u.clear();
        p.v.clear();
        assert_eq!(px(&p, 6, true), [200, 200, 200, 255]);
        let mut out = vec![0u8; 8];
        let mut a = p.clone();
        a.y = vec![16, 235];
        a.full_range = false;
        alpha_into(&a, &mut out, 2, 1, 0, 0).unwrap();
        assert_eq!((out[3], out[7]), (0, 255));
    }

    /// La croma a mitad de resolucion se interpola: el borde entre dos colores queda suave y
    /// las muestras de los extremos conservan su valor.
    #[test]
    fn chroma_upsampling() {
        let mut p = planes(4, 1, 8, (true, false), 128, 128, 128);
        p.v = vec![128, 255];
        let mut out = vec![0u8; 16];
        to_rgba(&p, 0, true, &mut out, 4, 1, 0, 0).unwrap();
        let r: Vec<u8> = out.chunks(4).map(|c| c[0]).collect();
        assert_eq!(r, [128, 160, 223, 255]);
    }

    #[test]
    fn wrong_plane_sizes_are_rejected() {
        let mut p = planes(3, 3, 8, (true, true), 0, 0, 0);
        p.u.pop();
        let mut out = vec![0u8; 36];
        assert!(to_rgba(&p, 6, true, &mut out, 3, 3, 0, 0).is_err());
        let mut p = planes(3, 3, 8, (true, true), 0, 0, 0);
        p.depth = 16;
        assert!(to_rgba(&p, 6, true, &mut out, 3, 3, 0, 0).is_err());
    }

    /// Una tesela que se sale del lienzo se recorta.
    #[test]
    fn clipped_at_the_canvas_edge() {
        let p = planes(4, 4, 8, (false, false), 255, 128, 128);
        let mut out = vec![0u8; 3 * 3 * 4];
        to_rgba(&p, 6, true, &mut out, 3, 3, 2, 2).unwrap();
        assert_eq!(out.chunks(4).filter(|c| c[3] == 255).count(), 1);
    }
}
