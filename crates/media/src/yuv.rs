//! Conversion de 4:2:0 de 8 bits (NV12) a BGRA opaco.
//!
//! Aritmetica entera de coma fija de 16 bits, en bucles sin saltos ni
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
const LANES: usize = 16;
/// Bits de fraccion de los coeficientes.
const SHIFT: u32 = 6;

/// Coeficientes de una conversion concreta, en coma fija de 6 bits: asi todo cabe en enteros
/// de 16 bits, que es con lo que un procesador sin AVX2 hace mas pixeles a la vez.
#[derive(Clone, Copy, Debug)]
pub struct Converter {
    y_off: u8,
    /// Con 7 bits de fraccion: se aplica sin signo y se reduce a la mitad.
    cy: u16,
    rv: i16,
    gu: i16,
    gv: i16,
    bu: i16,
}

impl Converter {
    pub fn new(matrix: Matrix, full_range: bool) -> Converter {
        let (cy, y_off) = if full_range { (128, 0) } else { (149, 16) };
        let (rv, gu, gv, bu) = match (matrix, full_range) {
            (Matrix::Bt601, false) => (102, -25, -52, 129),
            (Matrix::Bt709, false) => (115, -14, -34, 135),
            (Matrix::Bt2020, false) => (107, -12, -42, 137),
            (Matrix::Bt601, true) => (90, -22, -46, 113),
            (Matrix::Bt709, true) => (101, -12, -30, 119),
            (Matrix::Bt2020, true) => (94, -11, -37, 120),
        };
        Converter { y_off, cy, rv, gu, gv, bu }
    }

    /// Luminancia ya escalada, con el redondeo del desplazamiento final incluido.
    #[inline(always)]
    fn luma(&self, y: u8) -> i16 {
        // Por debajo del negro nominal se queda en negro: restar sin signo es lo que permite
        // hacer esto con bytes.
        ((u16::from(y.saturating_sub(self.y_off)) * self.cy) >> 1) as i16 + (1 << (SHIFT - 1))
    }

    /// Aportacion de la crominancia a rojo, verde y azul.
    #[inline(always)]
    fn chroma(&self, u: u8, v: u8) -> (i16, i16, i16) {
        let (u, v) = (i16::from(u) - 128, i16::from(v) - 128);
        (self.rv * v, self.gu * u + self.gv * v, self.bu * u)
    }

    #[inline(always)]
    fn channel(l: i16, c: i16) -> u8 {
        (l.saturating_add(c) >> SHIFT).clamp(0, 255) as u8
    }

    #[inline(always)]
    fn pixel(&self, y: u8, (r, g, b): (i16, i16, i16)) -> [u8; 4] {
        let l = self.luma(y);
        [Self::channel(l, b), Self::channel(l, g), Self::channel(l, r), 255]
    }

    /// `LANES` pares de pixeles por pasos separados (crominancia, luminancia, suma y
    /// empaquetado): cada bucle hace una sola cosa sobre vectores de tamano fijo.
    #[inline(always)]
    fn block(&self, y: &[u8; 2 * LANES], uv: &[u8; 2 * LANES], out: &mut [u8; 8 * LANES]) {
        let (mut r, mut g, mut b) = ([0i16; 2 * LANES], [0i16; 2 * LANES], [0i16; 2 * LANES]);
        for i in 0..LANES {
            let c = self.chroma(uv[2 * i], uv[2 * i + 1]);
            (r[2 * i], g[2 * i], b[2 * i]) = c;
            (r[2 * i + 1], g[2 * i + 1], b[2 * i + 1]) = c;
        }
        let mut l = [0i16; 2 * LANES];
        for i in 0..2 * LANES {
            l[i] = self.luma(y[i]);
        }
        let (mut rr, mut gg, mut bb) = ([0u8; 2 * LANES], [0u8; 2 * LANES], [0u8; 2 * LANES]);
        for i in 0..2 * LANES {
            rr[i] = Self::channel(l[i], r[i]);
            gg[i] = Self::channel(l[i], g[i]);
            bb[i] = Self::channel(l[i], b[i]);
        }
        for (i, o) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            *o = [bb[i], gg[i], rr[i], 255];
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
            let c = self.chroma(c[0], c[1]);
            o[..4].copy_from_slice(&self.pixel(yy[0], c));
            o[4..].copy_from_slice(&self.pixel(yy[1], c));
        }
        // Ancho impar: el ultimo pixel usa el ultimo par de crominancia.
        if let (Some(&yl), Some(o)) = (yb.first(), ob.as_chunks_mut::<4>().0.first_mut()) {
            let at = if uv.len() >= pairs * 2 + 2 { Some(pairs * 2) } else { (pairs * 2).checked_sub(2) };
            let c = at.map_or((0, 0, 0), |at| self.chroma(uv[at], uv[at + 1]));
            *o = self.pixel(yl, c);
        }
    }

    /// Convierte dos filas en una de la mitad de ancho: cada pixel de salida es la media de un
    /// bloque de 2x2 con su par de crominancia.
    pub fn half_row(&self, y0: &[u8], y1: &[u8], uv: &[u8], out: &mut [u8]) {
        for (((a, b), c), o) in y0.as_chunks::<2>().0.iter().zip(y1.as_chunks::<2>().0).zip(uv.as_chunks::<2>().0).zip(out.as_chunks_mut::<4>().0) {
            let sum = u16::from(a[0]) + u16::from(a[1]) + u16::from(b[0]) + u16::from(b[1]);
            *o = self.pixel(((sum + 2) >> 2) as u8, self.chroma(c[0], c[1]));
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
        if y.len() < need(y_stride, height, width)
            || uv.len() < need(uv_stride, height.div_ceil(2), width.div_ceil(2) * 2)
            || out.len() < need(out_stride, height, width * 4)
        {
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
        // Dentro del rango nominal de la luminancia; fuera de el se satura a negro o blanco.
        for y in (16..=235u8).step_by(3) {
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
