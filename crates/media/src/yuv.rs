//! Conversion de 4:2:0 de 8 bits (NV12) a BGRA opaco.
//!
//! Aritmetica entera de coma fija con 8 bits de fraccion, en bucles sin saltos ni
//! comprobaciones de limites por pixel para que el compilador los vectorice. La crominancia
//! se repite por vecino mas cercano: cada par UV sirve a un bloque de 2x2 pixeles.

/// Matriz de color del video.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Matrix {
    Bt601 = 0,
    Bt709 = 1,
    Bt2020 = 2,
}

impl Matrix {
    pub fn from_code(c: u32) -> Matrix {
        match c {
            1 => Matrix::Bt709,
            2 => Matrix::Bt2020,
            _ => Matrix::Bt601,
        }
    }
}

/// Pares de pixeles que se convierten a la vez.
const LANES: usize = 8;

#[inline(always)]
fn clip(v: i32) -> u32 {
    (v >> 8).clamp(0, 255) as u32
}

/// Coeficientes de una conversion concreta.
#[derive(Clone, Copy, Debug)]
pub struct Converter {
    y_off: i32,
    cy: i32,
    rv: i32,
    gu: i32,
    gv: i32,
    bu: i32,
}

impl Converter {
    pub fn new(matrix: Matrix, full_range: bool) -> Converter {
        let (cy, y_off) = if full_range { (256, 0) } else { (298, 16) };
        let (rv, gu, gv, bu) = match (matrix, full_range) {
            (Matrix::Bt601, false) => (409, -100, -208, 516),
            (Matrix::Bt709, false) => (459, -55, -136, 541),
            (Matrix::Bt2020, false) => (430, -48, -167, 548),
            (Matrix::Bt601, true) => (359, -88, -183, 454),
            (Matrix::Bt709, true) => (403, -48, -120, 475),
            (Matrix::Bt2020, true) => (377, -42, -146, 481),
        };
        Converter { y_off, cy, rv, gu, gv, bu }
    }

    /// Aportacion de la crominancia a rojo, verde y azul, con el redondeo incluido.
    #[inline(always)]
    fn chroma(&self, u: i32, v: i32) -> (i32, i32, i32) {
        (self.rv * v + 128, self.gu * u + self.gv * v + 128, self.bu * u + 128)
    }

    /// `LANES` pares de pixeles por pasos separados (canales, suma, empaquetado): cada bucle
    /// hace una sola cosa sobre vectores de tamano fijo, que es lo que se vectoriza bien.
    #[inline(always)]
    fn block(&self, y: &[u8; 2 * LANES], uv: &[u8; 2 * LANES], out: &mut [u8; 8 * LANES]) {
        let (mut r, mut g, mut b) = ([0i32; LANES], [0i32; LANES], [0i32; LANES]);
        for i in 0..LANES {
            (r[i], g[i], b[i]) = self.chroma(i32::from(uv[2 * i]) - 128, i32::from(uv[2 * i + 1]) - 128);
        }
        let mut px = [0u32; 2 * LANES];
        for i in 0..2 * LANES {
            let l = (i32::from(y[i]) - self.y_off) * self.cy;
            px[i] = clip(l + b[i / 2]) | (clip(l + g[i / 2]) << 8) | (clip(l + r[i / 2]) << 16) | 0xFF00_0000;
        }
        for (o, p) in out.as_chunks_mut::<4>().0.iter_mut().zip(px) {
            *o = p.to_le_bytes();
        }
    }

    /// Convierte una fila: `y` tiene un byte por pixel, `uv` un par por cada dos pixeles y
    /// `out` cuatro bytes por pixel. Se convierten los pixeles que caben en los tres.
    pub fn row(&self, y: &[u8], uv: &[u8], out: &mut [u8]) {
        let pairs = (y.len() / 2).min(uv.len() / 2).min(out.len() / 8);
        let (ya, yb) = y.split_at(pairs * 2);
        let (oa, ob) = out.split_at_mut(pairs * 8);
        let ca = &uv[..pairs * 2];
        let whole = pairs / LANES * LANES;
        for ((yy, c), o) in ya.as_chunks::<{ 2 * LANES }>().0.iter().zip(ca.as_chunks::<{ 2 * LANES }>().0).zip(oa.as_chunks_mut::<{ 8 * LANES }>().0) {
            self.block(yy, c, o);
        }
        for ((yy, c), o) in ya[whole * 2..].as_chunks::<2>().0.iter().zip(ca[whole * 2..].as_chunks::<2>().0).zip(oa[whole * 8..].as_chunks_mut::<8>().0) {
            let (r, g, b) = self.chroma(i32::from(c[0]) - 128, i32::from(c[1]) - 128);
            for (k, y) in yy.iter().enumerate() {
                let y = (i32::from(*y) - self.y_off) * self.cy;
                o[k * 4..k * 4 + 4].copy_from_slice(&[clip(y + b) as u8, clip(y + g) as u8, clip(y + r) as u8, 255]);
            }
        }
        // Ancho impar: el ultimo pixel usa el ultimo par de crominancia.
        if let (Some(&yl), Some(o), true) = (yb.first(), ob.as_chunks_mut::<4>().0.first_mut(), uv.len() >= pairs * 2 + 2 || pairs > 0) {
            let at = if uv.len() >= pairs * 2 + 2 { pairs * 2 } else { pairs * 2 - 2 };
            let (u, v) = (i32::from(uv[at]) - 128, i32::from(uv[at + 1]) - 128);
            let y0 = (i32::from(yl) - self.y_off) * self.cy;
            o[0] = ((y0 + self.bu * u + 128) >> 8).clamp(0, 255) as u8;
            o[1] = ((y0 + self.gu * u + self.gv * v + 128) >> 8).clamp(0, 255) as u8;
            o[2] = ((y0 + self.rv * v + 128) >> 8).clamp(0, 255) as u8;
            o[3] = 255;
        }
    }

    /// Convierte dos filas en una de la mitad de ancho: cada pixel de salida es la media de un
    /// bloque de 2x2 con su par de crominancia.
    pub fn half_row(&self, y0: &[u8], y1: &[u8], uv: &[u8], out: &mut [u8]) {
        for (((a, b), c), o) in y0.as_chunks::<2>().0.iter().zip(y1.as_chunks::<2>().0).zip(uv.as_chunks::<2>().0).zip(out.as_chunks_mut::<4>().0) {
            let (u, v) = (i32::from(c[0]) - 128, i32::from(c[1]) - 128);
            let sum = i32::from(a[0]) + i32::from(a[1]) + i32::from(b[0]) + i32::from(b[1]);
            let y = (((sum + 2) >> 2) - self.y_off) * self.cy + 128;
            o[0] = ((y + self.bu * u) >> 8).clamp(0, 255) as u8;
            o[1] = ((y + self.gu * u + self.gv * v) >> 8).clamp(0, 255) as u8;
            o[2] = ((y + self.rv * v) >> 8).clamp(0, 255) as u8;
            o[3] = 255;
        }
    }

    /// Convierte un fotograma NV12 completo. Los planos pueden tener filas mas anchas que la
    /// imagen (`*_stride`). Devuelve `false` si algun buffer es demasiado corto.
    #[allow(clippy::too_many_arguments)]
    pub fn nv12(&self, y: &[u8], y_stride: usize, uv: &[u8], uv_stride: usize, width: usize, height: usize, out: &mut [u8], out_stride: usize) -> bool {
        if width == 0 || height == 0 || y_stride < width || uv_stride < width.div_ceil(2) * 2 || out_stride < width * 4 {
            return false;
        }
        let need = |stride: usize, rows: usize, last: usize| (rows - 1) * stride + last;
        if y.len() < need(y_stride, height, width) || uv.len() < need(uv_stride, height.div_ceil(2), width.div_ceil(2) * 2) || out.len() < need(out_stride, height, width * 4) {
            return false;
        }
        for (r, o) in out.chunks_mut(out_stride).take(height).enumerate() {
            let yr = &y[r * y_stride..r * y_stride + width];
            let c = (r / 2) * uv_stride;
            self.row(yr, &uv[c..c + width.div_ceil(2) * 2], &mut o[..width * 4]);
        }
        true
    }
}

/// Entrelaza dos planos de crominancia (I420 o YV12) en una fila UV de NV12.
pub fn interleave(u: &[u8], v: &[u8], out: &mut [u8]) {
    for ((o, a), b) in out.as_chunks_mut::<2>().0.iter_mut().zip(u).zip(v) {
        *o = [*a, *b];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Referencia en coma flotante (BT.601 de rango limitado).
    fn reference(y: u8, u: u8, v: u8) -> [u8; 3] {
        let (y, u, v) = (f64::from(y) - 16.0, f64::from(u) - 128.0, f64::from(v) - 128.0);
        let c = |x: f64| x.round().clamp(0.0, 255.0) as u8;
        [c(1.164 * y + 2.018 * u), c(1.164 * y - 0.391 * u - 0.813 * v), c(1.164 * y + 1.596 * v)]
    }

    #[test]
    fn matches_floating_point_reference() {
        let conv = Converter::new(Matrix::Bt601, false);
        let mut worst = 0i32;
        for y in (0..=255u8).step_by(5) {
            for u in (0..=255u8).step_by(17) {
                for v in (0..=255u8).step_by(17) {
                    let mut out = [0u8; 8];
                    conv.row(&[y, y], &[u, v], &mut out);
                    let want = reference(y, u, v);
                    for k in 0..3 {
                        worst = worst.max((i32::from(out[k]) - i32::from(want[k])).abs());
                        assert_eq!(out[k], out[k + 4]);
                    }
                    assert_eq!((out[3], out[7]), (255, 255));
                }
            }
        }
        assert!(worst <= 2, "error maximo {worst}");
    }

    #[test]
    fn known_colors() {
        let px = |c: &Converter, y, u, v| {
            let mut o = [0u8; 8];
            c.row(&[y, y], &[u, v], &mut o);
            [o[2], o[1], o[0]]
        };
        let limited = Converter::new(Matrix::Bt709, false);
        assert_eq!(px(&limited, 16, 128, 128), [0, 0, 0]);
        assert_eq!(px(&limited, 235, 128, 128), [255, 255, 255]);
        let full = Converter::new(Matrix::Bt601, true);
        assert_eq!(px(&full, 0, 128, 128), [0, 0, 0]);
        assert_eq!(px(&full, 255, 128, 128), [255, 255, 255]);
        // Rojo puro en BT.601 limitado: Y=81, U=90, V=240.
        let red = px(&Converter::new(Matrix::Bt601, false), 81, 90, 240);
        assert!(red[0] > 250 && red[1] < 5 && red[2] < 5, "{red:?}");
    }

    #[test]
    fn whole_frames_with_strides_and_odd_sizes() {
        let conv = Converter::new(Matrix::Bt601, true);
        for (w, h) in [(1usize, 1usize), (2, 2), (3, 3), (5, 2), (16, 9), (17, 7)] {
            let (ys, us) = (w + 3, w.div_ceil(2) * 2 + 2);
            let y = vec![200u8; ys * h];
            let uv = vec![128u8; us * h.div_ceil(2)];
            let mut out = vec![0u8; (w * 4 + 8) * h];
            assert!(conv.nv12(&y, ys, &uv, us, w, h, &mut out, w * 4 + 8), "{w}x{h}");
            for r in 0..h {
                for x in 0..w {
                    assert_eq!(&out[r * (w * 4 + 8) + x * 4..][..4], &[200, 200, 200, 255], "{w}x{h} en {x},{r}");
                }
                // El relleno de la fila no se toca.
                assert_eq!(&out[r * (w * 4 + 8) + w * 4..][..8], &[0; 8]);
            }
        }
        // Buffers cortos: no entra en panico, lo rechaza.
        assert!(!conv.nv12(&[0; 3], 2, &[0; 2], 2, 2, 2, &mut [0; 16], 8));
        assert!(!conv.nv12(&[0; 4], 2, &[0; 2], 2, 2, 2, &mut [0; 15], 8));
        assert!(!conv.nv12(&[], 0, &[], 0, 0, 0, &mut [], 0));
    }

    #[test]
    fn half_rows_average_blocks() {
        let conv = Converter::new(Matrix::Bt601, true);
        let mut out = [0u8; 8];
        conv.half_row(&[10, 20, 100, 100], &[30, 40, 100, 100], &[128; 4], &mut out);
        assert_eq!(out, [25, 25, 25, 255, 100, 100, 100, 255]);
    }

    #[test]
    fn interleaves_planar_chroma() {
        let mut out = [0u8; 6];
        interleave(&[1, 2, 3], &[7, 8, 9], &mut out);
        assert_eq!(out, [1, 7, 2, 8, 3, 9]);
    }
}
