//! Rasterizador de cobertura por area exacta (acumulacion de areas con signo por celda).
//! Lo usan los glifos y tambien `rsm-gfx` para rellenar paths.

use crate::font::OutlineSink;

/// Regla de relleno.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FillRule {
    #[default]
    NonZero,
    EvenOdd,
}

/// Lado maximo de la superficie de un rasterizador.
pub const MAX_DIM: usize = 1 << 14;
/// Maximo de subdivisiones por curva.
const MAX_SUBDIV: usize = 128;

/// Acumulador de cobertura de `w` x `h` celdas. En `f64`: con cientos de miles de bordes por
/// fila, el redondeo de `f32` dejaba un resto que se extendia por el resto de la fila (fuera de
/// la figura). Los bordes se calculan en `f32`; lo que se suma en las celdas, en `f64`.
#[derive(Default, Clone)]
pub struct Rasterizer {
    w: usize,
    h: usize,
    stride: usize,
    acc: Vec<f64>,
    min_x: usize,
    max_x: usize,
    min_y: usize,
    max_y: usize,
    /// Tolerancia de aplanado en pixeles.
    pub tolerance: f32,
}

impl Rasterizer {
    pub fn new(w: usize, h: usize) -> Rasterizer {
        let mut r = Rasterizer { tolerance: 0.05, ..Default::default() };
        r.reset(w, h);
        r
    }

    /// Prepara para un nuevo relleno de `w` x `h` (limpia lo usado).
    pub fn reset(&mut self, w: usize, h: usize) {
        let w = w.min(MAX_DIM);
        let h = h.min(MAX_DIM);
        let stride = w + 2;
        if stride * h > self.acc.len() || stride != self.stride {
            self.acc.clear();
            self.acc.resize(stride * h, 0.0);
        } else {
            self.clear_used();
        }
        self.w = w;
        self.h = h;
        self.stride = stride;
        self.min_x = usize::MAX;
        self.max_x = 0;
        self.min_y = usize::MAX;
        self.max_y = 0;
        if self.tolerance <= 0.0 {
            self.tolerance = 0.05;
        }
    }

    fn clear_used(&mut self) {
        if self.min_y > self.max_y {
            return;
        }
        let x1 = (self.max_x + 2).min(self.stride);
        for y in self.min_y..=self.max_y.min(self.h.saturating_sub(1)) {
            let row = y * self.stride;
            for v in &mut self.acc[row + self.min_x.min(x1)..row + x1] {
                *v = 0.0;
            }
        }
        self.min_y = usize::MAX;
        self.max_y = 0;
    }

    pub fn width(&self) -> usize {
        self.w
    }
    pub fn height(&self) -> usize {
        self.h
    }

    /// Caja de celdas tocadas: (x0, y0, x1, y1) exclusiva.
    pub fn bounds(&self) -> Option<(usize, usize, usize, usize)> {
        if self.min_y > self.max_y {
            return None;
        }
        Some((self.min_x.min(self.w), self.min_y, (self.max_x + 1).min(self.w), (self.max_y + 1).min(self.h)))
    }

    /// Anade una linea (coordenadas en celdas, y hacia abajo).
    pub fn line(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if !(x0.is_finite() && y0.is_finite() && x1.is_finite() && y1.is_finite()) {
            return;
        }
        let wf = self.w as f32;
        // Recorte horizontal: lo que queda a la izquierda se proyecta en x=0 y lo de la derecha en x=w.
        let (lo, hi) = (x0.min(x1), x0.max(x1));
        if lo >= 0.0 && hi <= wf {
            self.line_clipped(x0, y0, x1, y1);
            return;
        }
        let mut ts = [0.0f32, 1.0, 1.0, 1.0];
        let mut n = 1;
        if x0 != x1 {
            for b in [0.0, wf] {
                let t = (b - x0) / (x1 - x0);
                if t > 0.0 && t < 1.0 {
                    ts[n] = t;
                    n += 1;
                }
            }
        }
        ts[..n].sort_by(|a, b| a.total_cmp(b));
        ts[n] = 1.0;
        for k in 0..n {
            let (ta, tb) = (ts[k], ts[k + 1]);
            if tb <= ta {
                continue;
            }
            let ax = x0 + (x1 - x0) * ta;
            let ay = y0 + (y1 - y0) * ta;
            let bx = x0 + (x1 - x0) * tb;
            let by = y0 + (y1 - y0) * tb;
            let mx = (ax + bx) * 0.5;
            let cx = if mx < 0.0 {
                0.0
            } else if mx > wf {
                wf
            } else {
                -1.0
            };
            if cx >= 0.0 {
                self.line_clipped(cx, ay, cx, by);
            } else {
                self.line_clipped(ax.clamp(0.0, wf), ay, bx.clamp(0.0, wf), by);
            }
        }
    }

    fn line_clipped(&mut self, x0: f32, y0: f32, x1: f32, y1: f32) {
        if (y0 - y1).abs() <= f32::EPSILON {
            return;
        }
        let (dir, x0, y0, x1, y1) = if y0 < y1 { (1.0f32, x0, y0, x1, y1) } else { (-1.0, x1, y1, x0, y0) };
        let hf = self.h as f32;
        if y1 <= 0.0 || y0 >= hf {
            return;
        }
        let dxdy = (x1 - x0) / (y1 - y0);
        let mut x = x0;
        if y0 < 0.0 {
            x -= y0 * dxdy;
        }
        let ystart = y0.max(0.0) as usize;
        let yend = (y1.min(hf).ceil() as usize).min(self.h);
        if ystart >= yend {
            return;
        }
        self.min_y = self.min_y.min(ystart);
        self.max_y = self.max_y.max(yend - 1);
        let stride = self.stride;
        let wmax = self.w + 1;
        for y in ystart..yend {
            let row = y * stride;
            let dy = ((y + 1) as f32).min(y1) - (y as f32).max(y0);
            let xnext = x + dxdy * dy;
            let d = f64::from(dy * dir);
            let (xa, xb) = if x < xnext { (x, xnext) } else { (xnext, x) };
            let xa_floor = xa.floor().max(0.0);
            let xai = (xa_floor as usize).min(wmax - 1);
            let xb_ceil = xb.ceil();
            let xbi = (xb_ceil.max(0.0) as usize).min(wmax);
            self.min_x = self.min_x.min(xai);
            self.max_x = self.max_x.max(xbi.min(self.w));
            if xbi <= xai + 1 {
                let xm = f64::from((0.5 * (x + xnext) - xa_floor).clamp(0.0, 1.0));
                self.acc[row + xai] += d - d * xm;
                self.acc[row + xai + 1] += d * xm;
            } else {
                let s = f64::from(xb - xa).recip();
                let x0f = f64::from(xa - xa_floor);
                let a0 = 0.5 * s * (1.0 - x0f) * (1.0 - x0f);
                let x1f = f64::from(xb - xb_ceil + 1.0);
                let am = 0.5 * s * x1f * x1f;
                self.acc[row + xai] += d * a0;
                if xbi == xai + 2 {
                    self.acc[row + xai + 1] += d * (1.0 - a0 - am);
                } else {
                    let a1 = s * (1.5 - x0f);
                    self.acc[row + xai + 1] += d * (a1 - a0);
                    for xi in xai + 2..xbi - 1 {
                        self.acc[row + xi] += d * s;
                    }
                    let a2 = a1 + (xbi - xai - 3) as f64 * s;
                    self.acc[row + xbi - 1] += d * (1.0 - a2 - am);
                }
                self.acc[row + xbi.min(wmax)] += d * am;
            }
            x = xnext;
        }
    }

    pub fn quad(&mut self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) {
        let ddx = p0.0 - 2.0 * p1.0 + p2.0;
        let ddy = p0.1 - 2.0 * p1.1 + p2.1;
        let dd = (ddx * ddx + ddy * ddy).sqrt();
        let n = ((dd / (8.0 * self.tolerance)).sqrt().ceil() as usize).clamp(1, MAX_SUBDIV);
        let mut prev = p0;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let mt = 1.0 - t;
            let p = (mt * mt * p0.0 + 2.0 * mt * t * p1.0 + t * t * p2.0, mt * mt * p0.1 + 2.0 * mt * t * p1.1 + t * t * p2.1);
            self.line(prev.0, prev.1, p.0, p.1);
            prev = p;
        }
    }

    pub fn cubic(&mut self, p0: (f32, f32), p1: (f32, f32), p2: (f32, f32), p3: (f32, f32)) {
        let d1 = ((p0.0 - 2.0 * p1.0 + p2.0).powi(2) + (p0.1 - 2.0 * p1.1 + p2.1).powi(2)).sqrt();
        let d2 = ((p1.0 - 2.0 * p2.0 + p3.0).powi(2) + (p1.1 - 2.0 * p2.1 + p3.1).powi(2)).sqrt();
        let dd = d1.max(d2);
        let n = ((0.75 * dd / self.tolerance).sqrt().ceil() as usize).clamp(1, MAX_SUBDIV);
        let mut prev = p0;
        for i in 1..=n {
            let t = i as f32 / n as f32;
            let mt = 1.0 - t;
            let a = mt * mt * mt;
            let b = 3.0 * mt * mt * t;
            let c = 3.0 * mt * t * t;
            let d = t * t * t;
            let p = (a * p0.0 + b * p1.0 + c * p2.0 + d * p3.0, a * p0.1 + b * p1.1 + c * p2.1 + d * p3.1);
            self.line(prev.0, prev.1, p.0, p.1);
            prev = p;
        }
    }

    /// Convierte lo acumulado en cobertura 0..255 sobre `out` (fila de `out_stride` bytes,
    /// mismo origen que el rasterizador). Solo escribe la caja tocada y deja el acumulador limpio.
    pub fn accumulate(&mut self, rule: FillRule, out: &mut [u8], out_stride: usize) {
        let Some((x0, y0, _x1, y1)) = self.bounds() else { return };
        let stride = self.stride;
        let w = self.w;
        for y in y0..y1 {
            let row = &mut self.acc[y * stride..y * stride + stride];
            let o = y * out_stride;
            let Some(orow) = out.get_mut(o + x0..o + w) else { continue };
            let mut s = 0.0f64;
            for (a, d) in row[x0..w].iter_mut().zip(orow.iter_mut()) {
                s += *a;
                *a = 0.0;
                let c = match rule {
                    FillRule::NonZero => s.abs().min(1.0),
                    FillRule::EvenOdd => {
                        let t = s.abs() % 2.0;
                        if t > 1.0 { 2.0 - t } else { t }
                    }
                };
                *d = (c * 255.0 + 0.5) as u8;
            }
            for a in &mut row[w..] {
                *a = 0.0;
            }
            for a in &mut row[..x0] {
                *a = 0.0;
            }
        }
        self.min_y = usize::MAX;
        self.max_y = 0;
    }

    /// Como `accumulate` pero devolviendo cobertura en f32 por fila via callback (x0, fila).
    pub fn accumulate_rows(&mut self, rule: FillRule, f: &mut dyn FnMut(usize, usize, &[u8])) {
        let Some((x0, y0, _x1, y1)) = self.bounds() else { return };
        let mut line = vec![0u8; self.w - x0];
        let stride = self.stride;
        let w = self.w;
        for y in y0..y1 {
            let row = &mut self.acc[y * stride..y * stride + stride];
            let mut s = 0.0f64;
            for (a, d) in row[x0..w].iter_mut().zip(line.iter_mut()) {
                s += *a;
                *a = 0.0;
                let c = match rule {
                    FillRule::NonZero => s.abs().min(1.0),
                    FillRule::EvenOdd => {
                        let t = s.abs() % 2.0;
                        if t > 1.0 { 2.0 - t } else { t }
                    }
                };
                *d = (c * 255.0 + 0.5) as u8;
            }
            for a in &mut row[w..] {
                *a = 0.0;
            }
            for a in &mut row[..x0] {
                *a = 0.0;
            }
            f(y, x0, &line);
        }
        self.min_y = usize::MAX;
        self.max_y = 0;
    }
}

/// Adaptador de contornos de fuente al rasterizador con transformacion afin
/// (unidades de fuente con y hacia arriba -> celdas con y hacia abajo).
pub struct OutlineRaster<'a> {
    pub r: &'a mut Rasterizer,
    /// x' = m[0]*x + m[2]*y + m[4]; y' = m[1]*x + m[3]*y + m[5]
    pub m: [f32; 6],
    start: (f32, f32),
    cur: (f32, f32),
    open: bool,
}

impl<'a> OutlineRaster<'a> {
    pub fn new(r: &'a mut Rasterizer, m: [f32; 6]) -> Self {
        OutlineRaster { r, m, start: (0.0, 0.0), cur: (0.0, 0.0), open: false }
    }
    fn tp(&self, x: f32, y: f32) -> (f32, f32) {
        let m = &self.m;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }
    fn finish(&mut self) {
        if self.open && self.cur != self.start {
            self.r.line(self.cur.0, self.cur.1, self.start.0, self.start.1);
        }
        self.open = false;
    }
}

impl OutlineSink for OutlineRaster<'_> {
    fn move_to(&mut self, x: f32, y: f32) {
        self.finish();
        let p = self.tp(x, y);
        self.start = p;
        self.cur = p;
        self.open = true;
    }
    fn line_to(&mut self, x: f32, y: f32) {
        let p = self.tp(x, y);
        self.r.line(self.cur.0, self.cur.1, p.0, p.1);
        self.cur = p;
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        let c = self.tp(x1, y1);
        let p = self.tp(x, y);
        self.r.quad(self.cur, c, p);
        self.cur = p;
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        let c1 = self.tp(x1, y1);
        let c2 = self.tp(x2, y2);
        let p = self.tp(x, y);
        self.r.cubic(self.cur, c1, c2, p);
        self.cur = p;
    }
    fn close(&mut self) {
        self.finish();
    }
}

impl Drop for OutlineRaster<'_> {
    fn drop(&mut self) {
        self.finish();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cientos de miles de bordes por fila (un trazado de un millon de puntos en un lienzo) no
    /// dejan cobertura fuera de la figura: en `f32`, el redondeo de las sumas dejaba un resto que
    /// llegaba hasta el final de la fila.
    #[test]
    fn many_edges_leave_nothing_outside_the_figure() {
        let mut r = Rasterizer::new(200, 4);
        for i in 0..200_000u32 {
            // Cuadrilateros finos e inclinados que se solapan en x < 100, con bordes fraccionarios.
            let x = (i % 97) as f32 + 0.37;
            let k = (i % 13) as f32 * 0.11;
            r.line(x, 0.0, x + 3.0 + k, 4.0);
            r.line(x + 3.0 + k, 4.0, x + 4.3 + k, 4.0);
            r.line(x + 4.3 + k, 4.0, x + 1.3, 0.0);
            r.line(x + 1.3, 0.0, x, 0.0);
        }
        let mut out = vec![0u8; 200 * 4];
        r.accumulate(FillRule::NonZero, &mut out, 200);
        for y in 0..4 {
            assert_eq!(out[y * 200 + 50], 255, "dentro, fila {y}");
            assert!(out[y * 200 + 110..y * 200 + 200].iter().all(|&v| v == 0), "fuera, fila {y}: {:?}", &out[y * 200 + 110..y * 200 + 120]);
        }
    }
}
