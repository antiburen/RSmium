//! Coloca un fotograma en un rectangulo de destino de cualquier tamano, fila a fila y solo
//! en la zona que se pide. Interpolacion bilineal; a escala 1 las filas se entregan tal cual.
//!
//! Las filas de origen se piden bajo demanda (ya en BGRA) y se guardan las dos ultimas, que
//! es lo que hace falta para recorrer el destino de arriba abajo.

/// Fraccion con 8 bits.
const ONE: u32 = 256;

pub struct Scaler {
    src: (usize, usize),
    /// Rectangulo de destino del fotograma entero: x, y, ancho y alto.
    dest: (i32, i32, i32, i32),
    /// Columna de origen y fraccion para cada columna de destino.
    columns: Vec<(u32, u32)>,
    rows: [(usize, Vec<u8>); 2],
    mixed: Vec<u8>,
}

impl Scaler {
    /// `None` si algun tamano es nulo.
    pub fn new(src_width: usize, src_height: usize, dest: (i32, i32, i32, i32)) -> Option<Scaler> {
        if src_width == 0 || src_height == 0 || dest.2 <= 0 || dest.3 <= 0 || dest.2 > 1 << 15 || dest.3 > 1 << 15 {
            return None;
        }
        let same = dest.2 as usize == src_width;
        let columns = if same { Vec::new() } else { (0..dest.2 as usize).map(|x| place(x, dest.2 as usize, src_width)).collect() };
        let row = || (usize::MAX, vec![0u8; src_width * 4]);
        Some(Scaler { src: (src_width, src_height), dest, columns, rows: [row(), row()], mixed: vec![0; src_width * 4] })
    }

    /// Escribe en `out` (4 bytes por pixel) la fila `y` del destino desde la columna `x`.
    /// `fetch` entrega una fila de origen convertida; si falla, la fila no se escribe.
    pub fn row(&mut self, x: i32, y: i32, out: &mut [u8], fetch: &mut dyn FnMut(usize, &mut [u8]) -> bool) -> bool {
        let (dx, dy) = (x - self.dest.0, y - self.dest.1);
        let n = out.len() / 4;
        if dx < 0 || dy < 0 || dy >= self.dest.3 || dx as usize + n > self.dest.2 as usize {
            return false;
        }
        let (r0, t) = if self.dest.3 as usize == self.src.1 { (dy as u32, 0) } else { place(dy as usize, self.dest.3 as usize, self.src.1) };
        let r1 = (r0 as usize + 1).min(self.src.1 - 1);
        let Some(a) = self.source(r0 as usize, fetch) else { return false };
        let line: &[u8] = if t == 0 || r1 == r0 as usize {
            &self.rows[a].1
        } else {
            let Some(b) = self.source(r1, fetch) else { return false };
            // Si la segunda fila desalojo a la primera, se vuelve a pedir.
            let a = if self.rows[a].0 == r0 as usize { a } else { 1 - b };
            if self.rows[a].0 != r0 as usize && !self.load(a, r0 as usize, fetch) {
                return false;
            }
            let (top, bottom) = (&self.rows[a].1, &self.rows[b].1);
            for ((m, p), q) in self.mixed.iter_mut().zip(top).zip(bottom) {
                *m = ((u32::from(*p) * (ONE - t) + u32::from(*q) * t + ONE / 2) >> 8) as u8;
            }
            &self.mixed
        };
        let dx = dx as usize;
        if self.columns.is_empty() {
            out[..n * 4].copy_from_slice(&line[dx * 4..(dx + n) * 4]);
            return true;
        }
        let last = self.src.0 - 1;
        for (o, &(c, f)) in out.as_chunks_mut::<4>().0.iter_mut().zip(&self.columns[dx..dx + n]) {
            let (i, j) = (c as usize * 4, (c as usize + 1).min(last) * 4);
            for k in 0..4 {
                o[k] = ((u32::from(line[i + k]) * (ONE - f) + u32::from(line[j + k]) * f + ONE / 2) >> 8) as u8;
            }
        }
        true
    }

    /// Posicion en la cache de la fila `r`, cargandola si hace falta.
    fn source(&mut self, r: usize, fetch: &mut dyn FnMut(usize, &mut [u8]) -> bool) -> Option<usize> {
        if let Some(i) = self.rows.iter().position(|x| x.0 == r) {
            return Some(i);
        }
        // Se sustituye la mas antigua: bajando por el destino, la de indice menor.
        let i = if self.rows[0].0 == usize::MAX || (self.rows[1].0 != usize::MAX && self.rows[0].0 < self.rows[1].0) { 0 } else { 1 };
        self.load(i, r, fetch).then_some(i)
    }

    fn load(&mut self, i: usize, r: usize, fetch: &mut dyn FnMut(usize, &mut [u8]) -> bool) -> bool {
        self.rows[i].0 = usize::MAX;
        if !fetch(r, &mut self.rows[i].1) {
            return false;
        }
        self.rows[i].0 = r;
        true
    }
}

/// Muestra de origen (indice y fraccion) para el centro de la muestra `i` de `n` sobre `m`.
fn place(i: usize, n: usize, m: usize) -> (u32, u32) {
    // (i + 0,5) * m / n - 0,5, con 8 bits de fraccion.
    let p = ((2 * i as u64 + 1) * m as u64 * u64::from(ONE) / (2 * n as u64)) as i64 - i64::from(ONE / 2);
    let p = p.clamp(0, (m as i64 - 1) * i64::from(ONE));
    ((p >> 8) as u32, (p & 255) as u32)
}

/// Compone una fila de video por debajo de una fila ya pintada con alfa premultiplicado:
/// donde lo pintado es transparente queda el video, y donde es opaco, lo pintado.
pub fn under(video: &[u8], over: &[u8], out: &mut [u8]) {
    let n = video.len().min(over.len()).min(out.len()) / 4 * 4;
    if over[..n].as_chunks::<4>().0.iter().all(|p| p[3] == 0) {
        out[..n].copy_from_slice(&video[..n]);
        return;
    }
    for ((o, v), c) in out[..n].as_chunks_mut::<4>().0.iter_mut().zip(video.as_chunks::<4>().0).zip(over.as_chunks::<4>().0) {
        let k = 255 - u32::from(c[3]);
        for i in 0..3 {
            o[i] = (u32::from(c[i]) + (u32::from(v[i]) * k + 127) / 255).min(255) as u8;
        }
        o[3] = 255;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Imagen de prueba: el valor de cada pixel es 10 * fila + columna.
    fn fetch(w: usize) -> impl FnMut(usize, &mut [u8]) -> bool {
        move |r, out| {
            for (x, p) in out.as_chunks_mut::<4>().0.iter_mut().enumerate().take(w) {
                *p = [(r * 10 + x) as u8, r as u8, x as u8, 255];
            }
            true
        }
    }

    #[test]
    fn identity_and_partial_rows() {
        let mut s = Scaler::new(8, 4, (100, 50, 8, 4)).unwrap();
        let mut out = [0u8; 12];
        assert!(s.row(103, 52, &mut out, &mut fetch(8)));
        assert_eq!(out, [23, 2, 3, 255, 24, 2, 4, 255, 25, 2, 5, 255]);
        // Fuera del destino no escribe.
        assert!(!s.row(99, 52, &mut out, &mut fetch(8)));
        assert!(!s.row(106, 52, &mut out, &mut fetch(8)));
        assert!(!s.row(103, 54, &mut out, &mut fetch(8)));
        assert!(Scaler::new(0, 4, (0, 0, 8, 4)).is_none());
        assert!(Scaler::new(8, 4, (0, 0, 0, 4)).is_none());
    }

    #[test]
    fn doubles_and_halves_smoothly() {
        let mut up = Scaler::new(4, 4, (0, 0, 8, 8)).unwrap();
        let mut rows = Vec::new();
        for y in 0..8 {
            let mut out = [0u8; 32];
            assert!(up.row(0, y, &mut out, &mut fetch(4)));
            rows.push(out);
        }
        // Monotona en ambos ejes y con los extremos del origen en los bordes.
        assert_eq!(rows[0][0], 0);
        assert_eq!(rows[7][28], 33);
        for r in &rows {
            assert!(r.as_chunks::<4>().0.windows(2).all(|w| w[0][0] <= w[1][0]));
        }
        assert!(rows.windows(2).all(|w| w[0][0] <= w[1][0]));
        let mut down = Scaler::new(8, 8, (0, 0, 4, 4)).unwrap();
        let mut out = [0u8; 16];
        assert!(down.row(0, 1, &mut out, &mut fetch(8)));
        // Centro de los bloques 2x2: fila 2,5 y columnas 0,5, 2,5...
        assert_eq!([out[0], out[4], out[8], out[12]], [26, 28, 30, 32]);
    }

    #[test]
    fn fetch_failures_and_row_reuse() {
        let mut s = Scaler::new(4, 4, (0, 0, 4, 8)).unwrap();
        let mut calls = Vec::new();
        let mut out = [0u8; 16];
        for y in 0..8 {
            let mut f = fetch(4);
            assert!(s.row(0, y, &mut out, &mut |r, o| {
                calls.push(r);
                f(r, o)
            }));
        }
        // Cada fila de origen se convierte una sola vez al bajar.
        assert_eq!(calls, [0, 1, 2, 3]);
        assert!(!Scaler::new(4, 4, (0, 0, 4, 4)).unwrap().row(0, 0, &mut out, &mut |_, _| false));
    }

    #[test]
    fn video_goes_under_what_is_painted() {
        let video = [10u8, 20, 30, 255, 10, 20, 30, 255, 10, 20, 30, 255];
        let mut out = [0u8; 12];
        under(&video, &[0; 12], &mut out);
        assert_eq!(out, video);
        // Transparente, opaco y a medias (premultiplicado).
        under(&video, &[0, 0, 0, 0, 200, 100, 50, 255, 100, 0, 0, 128], &mut out);
        assert_eq!(out, [10, 20, 30, 255, 200, 100, 50, 255, 105, 10, 15, 255]);
    }
}
