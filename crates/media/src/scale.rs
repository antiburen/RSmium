//! Coloca un fotograma en un rectangulo de destino de cualquier tamano, fila a fila y solo
//! en la zona que se pide. Interpolacion bilineal; a escala 1 las filas se entregan tal cual.
//!
//! Las filas de origen se piden bajo demanda (ya en BGRA) y se guardan las dos ultimas, que
//! es lo que hace falta para recorrer el destino de arriba abajo.

use crate::shared::{FrameReader, SharedBytes};
use crate::yuv::{Converter, Matrix};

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

/// Pixeles que se miran a la vez para saber si la pagina tapa algo del video.
const BLOCK: usize = 64;

/// O de los alfas: cero si todos los pixeles son transparentes. Sin salidas tempranas, para
/// que el compilador lo vectorice.
fn alpha(px: &[u8]) -> u8 {
    px.as_chunks::<4>().0.iter().fold(0u8, |a, p| a | p[3])
}

/// Compone una fila de video por debajo de una fila ya pintada con alfa premultiplicado:
/// donde lo pintado es transparente queda el video, y donde es opaco, lo pintado.
pub fn under(video: &[u8], over: &[u8], out: &mut [u8]) {
    let n = video.len().min(over.len()).min(out.len()) / 4 * 4;
    out[..n].copy_from_slice(&video[..n]);
    blend(&over[..n], &mut out[..n]);
}

/// Mezcla `over` encima de lo que ya hay en `out`.
fn blend(over: &[u8], out: &mut [u8]) {
    for (o, c) in out.as_chunks_mut::<4>().0.iter_mut().zip(over.as_chunks::<4>().0) {
        let k = 255 - u32::from(c[3]);
        for i in 0..3 {
            o[i] = (u32::from(c[i]) + (u32::from(o[i]) * k + 127) / 255).min(255) as u8;
        }
        o[3] = 255;
    }
}

/// Donde pinta algo la pagina, por bloques de [`BLOCK`] pixeles de cada fila. Una pagina suele
/// tapar el video en unos pocos pixeles (una barra de desplazamiento, unos controles) y dejar el
/// resto transparente; mirarlo en cada fotograma costaria leer la pagina entera, asi que se
/// mira una vez por fila y se olvida cuando la pagina cambia esa fila.
#[derive(Default)]
pub struct Cover {
    width: usize,
    words: usize,
    bits: Vec<u64>,
    known: Vec<bool>,
}

impl Cover {
    /// Olvida todo (la pagina cambio de tamano o de contenido entero).
    pub fn reset(&mut self) {
        self.known.clear();
    }

    /// Olvida las filas `y0..y1`, que la pagina acaba de repintar.
    pub fn forget(&mut self, y0: usize, y1: usize) {
        let end = y1.min(self.known.len());
        if y0 < end {
            self.known[y0..end].fill(false);
        }
    }

    /// Bloques de la fila `y` (que es `row`) donde la pagina no es transparente.
    fn row(&mut self, y: usize, width: usize, row: &[u8]) -> &[u64] {
        if self.width != width || self.known.len() <= y {
            if self.width != width {
                self.known.clear();
            }
            self.width = width;
            self.words = width.div_ceil(BLOCK).div_ceil(64);
            self.known.resize(y + 1, false);
            self.bits.resize(self.known.len() * self.words, 0);
        }
        let bits = &mut self.bits[y * self.words..(y + 1) * self.words];
        if !self.known[y] {
            bits.fill(0);
            for (b, px) in row.chunks(BLOCK * 4).enumerate() {
                if alpha(px) != 0 {
                    bits[b / 64] |= 1 << (b % 64);
                }
            }
            self.known[y] = true;
        }
        bits
    }
}

/// Donde va un fotograma en la pagina.
#[derive(Clone, Copy, Debug)]
pub struct Placement {
    /// Rectangulo del fotograma entero (x, y, ancho y alto), en pixeles de la pagina.
    pub dest: (i32, i32, i32, i32),
    /// Zona que se escribe (x0, y0, x1, y1): dentro de `dest` y de la pagina.
    pub clip: (i32, i32, i32, i32),
}

/// Compone un video por debajo de `over` (la pagina: BGRA premultiplicado, filas de `width`
/// pixeles) en la zona `clip`, y lo escribe en `out` desplazado `origin`. Sin fotograma, negro.
///
/// Cada fila se convierte (y escala) directamente en su destino; despues se mezcla la pagina
/// solo en los bloques donde pinta algo, que dice `cover`.
#[allow(clippy::too_many_arguments)]
pub fn compose<M: SharedBytes>(
    reader: Option<&mut FrameReader<M>>,
    at: &Placement,
    over: &[u8],
    width: usize,
    cover: &mut Cover,
    out: &mut [u8],
    stride: usize,
    origin: (i32, i32),
    line: &mut Vec<u8>,
) {
    let (x0, y0, x1, y1) = at.clip;
    if x1 <= x0 || y1 <= y0 || x0 < at.dest.0 || y0 < at.dest.1 || x0 < 0 || y0 < 0 || x0 + origin.0 < 0 || y0 + origin.1 < 0 {
        return;
    }
    let px = (x1 - x0) as usize;
    let n = px * 4;
    if (x0 - at.dest.0) & 1 == 1 {
        line.clear();
        line.resize(n + 4, 0);
    }
    let mut frame = reader.and_then(|r| {
        let (slot, info) = r.begin()?;
        let l = r.layout();
        let scaler =
            if (l.width as i32, l.height as i32) == (at.dest.2, at.dest.3) { None } else { Some(Scaler::new(l.width as usize, l.height as usize, at.dest)?) };
        Some((r, slot, Converter::new(Matrix::from_code(info.matrix), info.full_range), scaler))
    });
    // Columna del fotograma de la que se parte, a escala 1: si es impar, su par de crominancia
    // empieza un pixel antes.
    let col = (x0 - at.dest.0) as usize;
    let (even, skip) = (col & !1, col & 1);
    for y in y0..y1 {
        let from = (y as usize * width + x0 as usize) * 4;
        let to = (y + origin.1) as usize * stride + (x0 + origin.0) as usize * 4;
        let (Some(o), Some(d)) = (over.get(from..from + n), out.get_mut(to..to + n)) else { continue };
        let drawn = match &mut frame {
            Some((r, slot, conv, None)) => match r.row(*slot, (y - at.dest.1) as usize) {
                Some((luma, chroma)) if even + skip + px <= luma.len() && even <= chroma.len() => {
                    let (luma, chroma) = (&luma[even..even + skip + px], &chroma[even..]);
                    if skip == 0 {
                        conv.row(luma, chroma, d);
                    } else {
                        conv.row(luma, chroma, &mut line[..(skip + px) * 4]);
                        d.copy_from_slice(&line[skip * 4..skip * 4 + n]);
                    }
                    true
                }
                _ => false,
            },
            Some((r, slot, conv, Some(scaler))) => {
                scaler.row(x0, y, d, &mut |row, o| r.row(*slot, row).map(|(luma, chroma)| conv.row(luma, chroma, o)).is_some())
            }
            None => false,
        };
        if !drawn {
            for p in d.as_chunks_mut::<4>().0 {
                *p = [0, 0, 0, 255];
            }
        }
        let row = (y as usize * width) * 4;
        let Some(page_row) = over.get(row..row + width * 4) else { continue };
        let bits = cover.row(y as usize, width, page_row);
        // Bloques de la pagina que tapan algo de [x0, x1).
        let (first, last) = (x0 as usize / BLOCK, (x1 as usize - 1) / BLOCK);
        for b in first..=last {
            if bits[b / 64] & (1 << (b % 64)) == 0 {
                continue;
            }
            let (a, z) = ((b * BLOCK).max(x0 as usize) - x0 as usize, ((b + 1) * BLOCK).min(x1 as usize) - x0 as usize);
            blend(&o[a * 4..z * 4], &mut d[a * 4..z * 4]);
        }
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

    /// Fotograma de `w` x `h` cuya luminancia es la columna (y crominancia neutra), publicado.
    fn published(w: u32, h: u32) -> FrameReader<std::sync::Arc<crate::shared::LocalBytes>> {
        use crate::shared::{CONTROL_LEN, Control, FrameLayout, FrameWriter, LocalBytes};
        let layout = FrameLayout::new(w, h).unwrap();
        let mem = std::sync::Arc::new(LocalBytes::new(layout.total_len()));
        let mut writer = FrameWriter::new(mem.clone(), layout).unwrap();
        let luma: Vec<u8> = (0..w).map(|x| (x * 10) as u8).collect();
        let chroma = vec![128u8; layout.stride()];
        writer.publish(&Control(LocalBytes::new(CONTROL_LEN)), 0, 0, true, |c, _, put| put(if c { &chroma } else { &luma }));
        FrameReader::new(mem, layout).unwrap()
    }

    #[test]
    fn composes_under_the_page_in_place() {
        let (pw, ph) = (200usize, 4usize);
        let mut reader = published(16, 4);
        // Pagina transparente salvo un pixel opaco rojo y uno a medias, lejos del primero.
        let mut over = vec![0u8; pw * ph * 4];
        over[(pw + 5) * 4..(pw + 6) * 4].copy_from_slice(&[0, 0, 255, 255]);
        over[(pw + 7) * 4..(pw + 8) * 4].copy_from_slice(&[0, 0, 0, 128]);
        let (mut out, mut cover, mut line) = (vec![9u8; pw * ph * 4], Cover::default(), Vec::new());
        // Escala 1 desde una columna impar del fotograma: x = 3 de la pagina es su columna 1.
        let at = Placement { dest: (2, 0, 16, 4), clip: (3, 0, 10, 4) };
        compose(Some(&mut reader), &at, &over, pw, &mut cover, &mut out, pw * 4, (0, 0), &mut line);
        let px = |out: &[u8], x: usize, y: usize| <[u8; 4]>::try_from(&out[(y * pw + x) * 4..][..4]).unwrap();
        assert_eq!(px(&out, 3, 0), [10, 10, 10, 255]);
        assert_eq!(px(&out, 9, 3), [70, 70, 70, 255]);
        assert_eq!(px(&out, 2, 0), [9; 4], "fuera de la zona no se toca");
        assert_eq!(px(&out, 10, 0), [9; 4]);
        assert_eq!(px(&out, 5, 1), [0, 0, 255, 255], "lo opaco de la pagina tapa el video");
        assert_eq!(px(&out, 7, 1), [25, 25, 25, 255], "y lo translucido se mezcla");
        // Sin fotograma: negro, con la pagina encima igual.
        compose::<std::sync::Arc<crate::shared::LocalBytes>>(None, &at, &over, pw, &mut cover, &mut out, pw * 4, (0, 0), &mut line);
        assert_eq!(px(&out, 4, 1), [0, 0, 0, 255]);
        assert_eq!(px(&out, 5, 1), [0, 0, 255, 255]);
        // La pagina repinta una fila: se vuelve a mirar.
        over[(pw + 5) * 4..(pw + 6) * 4].fill(0);
        cover.forget(1, 2);
        compose(Some(&mut reader), &at, &over, pw, &mut cover, &mut out, pw * 4, (0, 0), &mut line);
        assert_eq!(px(&out, 5, 1), [30, 30, 30, 255]);
        // Reducido a la mitad y desplazado en el destino.
        let at = Placement { dest: (100, 1, 8, 2), clip: (100, 1, 108, 3) };
        compose(Some(&mut reader), &at, &over, pw, &mut cover, &mut out, pw * 4, (0, 0), &mut line);
        assert_eq!(px(&out, 100, 1)[3], 255);
        assert!(px(&out, 107, 2)[0] > px(&out, 100, 2)[0]);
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
