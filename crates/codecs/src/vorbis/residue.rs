//! Residuos de Vorbis (seccion 8): tipos 0, 1 y 2.

use super::Error;
use super::bits::Bits;
use super::codebook::Codebook;

/// Valores de residuo sumados por unidad de trabajo.
const RESIDUE_VALUES_PER_UNIT: usize = 4;

pub(super) struct Residue {
    kind: u16,
    begin: usize,
    end: usize,
    partition_size: usize,
    classifications: usize,
    classbook: usize,
    /// Libro de cada clasificacion y pasada (-1: ninguno).
    books: Vec<[i16; 8]>,
}

impl Residue {
    pub(super) fn parse(r: &mut Bits, books: &[Codebook]) -> Result<Residue, Error> {
        let kind = r.read(16) as u16;
        if kind > 2 {
            return Err(Error::InvalidSetup);
        }
        let begin = r.read(24) as usize;
        let end = r.read(24) as usize;
        let partition_size = r.read(24) as usize + 1;
        let classifications = r.read(6) as usize + 1;
        let classbook = r.read(8) as usize;
        let cascade: Vec<u32> = (0..classifications)
            .map(|_| {
                let low = r.read(3);
                let high = if r.bit() { r.read(5) } else { 0 };
                high << 3 | low
            })
            .collect();
        let mut list = Vec::with_capacity(classifications);
        for c in cascade {
            let mut b = [-1i16; 8];
            for (j, slot) in b.iter_mut().enumerate() {
                if c & (1 << j) != 0 {
                    let n = r.read(8) as usize;
                    if n >= books.len() || !books[n].has_values() {
                        return Err(Error::InvalidSetup);
                    }
                    *slot = n as i16;
                }
            }
            list.push(b);
        }
        if r.eop() || classbook >= books.len() {
            return Err(Error::InvalidSetup);
        }
        // Como libvorbis: cada palabra del libro de clases tiene que caber en sus entradas
        // (`classifications^dims <= entries`); asi una palabra no da mas de 24 clases que leer.
        if classifications > 1 {
            let mut acc = 1usize;
            for _ in 0..books[classbook].dims {
                acc = acc.saturating_mul(classifications);
                if acc > books[classbook].entries {
                    return Err(Error::InvalidSetup);
                }
            }
        }
        Ok(Residue { kind, begin, end, partition_size, classifications, classbook, books: list })
    }

    /// Los libros de vectores que usa.
    pub(super) fn books(&self) -> impl Iterator<Item = usize> {
        self.books.iter().flatten().filter_map(|&b| usize::try_from(b).ok())
    }

    /// Decodifica los vectores de residuo de `vs` (`n/2` valores cada uno, a cero), los de
    /// `skip[i]` no se leen. El fin de paquete deja lo leido hasta ahi (seccion 8.6.2). `tmp`
    /// tiene sitio para el vector mas largo de los libros.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn decode(
        &self,
        r: &mut Bits,
        books: &[Codebook],
        vs: &mut [&mut [f32]],
        skip: &[bool],
        scratch: &mut Vec<f32>,
        tmp: &mut [f32],
        work: &mut usize,
    ) -> Result<(), Error> {
        let half = vs.first().map_or(0, |v| v.len());
        if self.kind == 2 {
            if skip.iter().all(|&s| s) {
                return Ok(());
            }
            let ch = vs.len();
            scratch.clear();
            scratch.resize(half * ch, 0.0);
            *work += scratch.len() / RESIDUE_VALUES_PER_UNIT;
            self.decode_one(r, books, &mut [&mut scratch[..]], &[false], 1, tmp, work)?;
            deinterleave(scratch, vs);
            return Ok(());
        }
        self.decode_one(r, books, vs, skip, self.kind, tmp, work)
    }

    #[allow(clippy::too_many_arguments)]
    fn decode_one(
        &self,
        r: &mut Bits,
        books: &[Codebook],
        vs: &mut [&mut [f32]],
        skip: &[bool],
        format: u16,
        tmp: &mut [f32],
        work: &mut usize,
    ) -> Result<(), Error> {
        let size = vs.first().map_or(0, |v| v.len());
        let begin = self.begin.min(size);
        let end = self.end.min(size);
        if end <= begin {
            return Ok(());
        }
        let parts = (end - begin) / self.partition_size;
        if parts == 0 {
            return Ok(());
        }
        let cb = &books[self.classbook];
        let per_word = cb.dims;
        let ch = vs.len();
        let mut classes = vec![0u8; ch * parts];
        for pass in 0..8 {
            let mut p = 0;
            while p < parts {
                if pass == 0 {
                    for j in 0..ch {
                        if skip[j] {
                            continue;
                        }
                        let Some(mut word) = cb.decode(r) else { return Ok(()) };
                        *work += 1;
                        // Las cifras de la palabra, de la ultima a la primera; las que quedan a
                        // cero ya lo estan (con una sola clasificacion, todas).
                        let mut i = per_word;
                        while word != 0 && i > 0 && self.classifications > 1 {
                            super::tick(1);
                            i -= 1;
                            if p + i < parts {
                                classes[j * parts + p + i] = (word % self.classifications) as u8;
                            }
                            word /= self.classifications;
                        }
                    }
                }
                for _ in 0..per_word {
                    if p >= parts {
                        break;
                    }
                    for j in 0..ch {
                        if skip[j] {
                            continue;
                        }
                        let b = self.books[classes[j * parts + p] as usize][pass];
                        if b < 0 {
                            continue;
                        }
                        let book = &books[b as usize];
                        let at = begin + p * self.partition_size;
                        let v = &mut vs[j][at..at + self.partition_size];
                        let t = &mut tmp[..book.dims];
                        // Cada pasada suma la particion entera (como mucho), con una palabra por vector.
                        *work += self.partition_size / RESIDUE_VALUES_PER_UNIT + 1 + self.partition_size / book.dims;
                        if !partition(r, book, v, t, format) {
                            return Ok(());
                        }
                    }
                    p += 1;
                }
            }
        }
        Ok(())
    }
}

/// Reparte el vector intercalado del tipo 2: `vs[c][i] = v[i * canales + c]`. Sin dividir por
/// valor, que era una decima parte de la decodificacion.
pub(super) fn deinterleave(v: &[f32], vs: &mut [&mut [f32]]) {
    if let [l, r] = vs {
        for ((l, r), p) in l.iter_mut().zip(r.iter_mut()).zip(v.as_chunks::<2>().0) {
            [*l, *r] = *p;
        }
        return;
    }
    let ch = vs.len();
    for (c, out) in vs.iter_mut().enumerate() {
        for (x, frame) in out.iter_mut().zip(v.chunks_exact(ch)) {
            *x = frame[c];
        }
    }
}

/// Suma a cada tramo de `D` valores de `v` el vector de una palabra, ya calculado en la tabla del
/// libro (`D` sus dimensiones): lo mismo que [`partition`], sin copiarlo ni recorrerlo con un
/// contador que solo se sabe al ejecutar.
fn add_rows<const D: usize>(r: &mut Bits, book: &Codebook, v: &mut [f32]) -> bool {
    for chunk in v.as_chunks_mut::<D>().0 {
        let Some(row) = book.decode(r).and_then(|e| book.row(e)).and_then(|row| row.first_chunk::<D>()) else { return false };
        super::tick(D);
        for j in 0..D {
            chunk[j] += row[j];
        }
    }
    true
}

/// Una particion (seccion 8.6.3 y 8.6.4); false en fin de paquete.
pub(super) fn partition(r: &mut Bits, book: &Codebook, v: &mut [f32], tmp: &mut [f32], format: u16) -> bool {
    let dims = book.dims;
    if format == 0 {
        let step = v.len() / dims;
        for j in 0..step {
            let Some(e) = book.decode(r) else { return false };
            book.vector(e, tmp);
            for (k, t) in tmp.iter().enumerate() {
                v[j + k * step] += t;
            }
        }
    } else if book.has_table() && matches!(dims, 1 | 2 | 4 | 8) {
        return match dims {
            1 => add_rows::<1>(r, book, v),
            2 => add_rows::<2>(r, book, v),
            4 => add_rows::<4>(r, book, v),
            _ => add_rows::<8>(r, book, v),
        };
    } else {
        // Como Chrome, solo vectores enteros: si la particion no es multiplo de las dimensiones,
        // lo que sobra queda a cero (la norma lee uno mas y descarta lo que no cabe).
        for chunk in v.chunks_exact_mut(dims) {
            let Some(e) = book.decode(r) else { return false };
            book.vector(e, tmp);
            for (x, t) in chunk.iter_mut().zip(tmp.iter()) {
                *x += t;
            }
        }
    }
    true
}
