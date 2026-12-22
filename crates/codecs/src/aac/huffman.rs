//! Codigos de Huffman de AAC con tablas de busqueda de dos niveles, construidas una vez a partir
//! de [`super::tables`] (cada libro va en el orden de sus palabras de codigo, asi que la palabra
//! de cada simbolo es la suma de los huecos de los anteriores).
//!
//! La hoja de un libro espectral lleva ya los valores de la tupla desempaquetados.
use super::tables::{Book, SCALE, SPECTRAL};
use crate::mp3::bits::Bits;
use std::sync::OnceLock;

/// Bits que se miran en el primer nivel.
const ROOT: u32 = 9;
const LEAF: u32 = 1 << 31;

/// Entrada: hoja (`LEAF | bits << 24 | carga`) o salto a otra tabla (`inicio << 5 | bits`).
pub(super) struct Lut {
    t: Vec<u32>,
}

impl Lut {
    /// `codes`: (palabra, longitud, carga), en orden creciente de palabra y sin huecos.
    fn new(codes: &[(u32, u8, u32)]) -> Lut {
        let mut t = vec![0; 1 << ROOT];
        let mut i = 0;
        while i < codes.len() {
            let (code, len, payload) = codes[i];
            let len = u32::from(len);
            if len <= ROOT {
                let first = (code << (ROOT - len)) as usize;
                t[first..first + (1 << (ROOT - len))].fill(LEAF | (len << 24) | payload);
                i += 1;
                continue;
            }
            // Las que comparten los primeros `ROOT` bits van seguidas.
            let top = code >> (len - ROOT);
            let end = i + codes[i..].iter().take_while(|c| u32::from(c.1) > ROOT && c.0 >> (u32::from(c.1) - ROOT) == top).count();
            let width = codes[i..end].iter().map(|c| u32::from(c.1) - ROOT).max().unwrap_or(1);
            let start = t.len();
            t.resize(start + (1 << width), 0);
            for &(code, len, payload) in &codes[i..end] {
                let rem = u32::from(len) - ROOT;
                let first = start + ((code & ((1 << rem) - 1)) << (width - rem)) as usize;
                t[first..first + (1 << (width - rem))].fill(LEAF | (rem << 24) | payload);
            }
            t[top as usize] = ((start as u32) << 5) | width;
            i = end;
        }
        Lut { t }
    }

    /// Carga (24 bits) de la siguiente palabra. Los libros son completos: toda entrada tiene hoja.
    /// Pasado el final del flujo lee ceros.
    #[inline]
    pub(super) fn decode(&self, r: &mut Bits) -> u32 {
        let mut e = self.t[r.peek(ROOT) as usize];
        if e & LEAF == 0 {
            r.skip(ROOT);
            e = self.t[(e >> 5) as usize + r.peek(e & 31) as usize];
        }
        r.skip((e >> 24) & 31);
        e & 0x00FF_FFFF
    }
}

/// Las palabras de un libro, con `payload(simbolo)` como carga.
fn codes(book: Book, payload: impl Fn(u16) -> u32) -> Vec<(u32, u8, u32)> {
    let top = book.iter().map(|b| b.1).max().unwrap_or(1);
    let mut acc = 0u32;
    book.iter()
        .map(|&(symbol, len)| {
            let code = acc >> (top - len);
            acc += 1 << (top - len);
            (code, len, payload(symbol))
        })
        .collect()
}

/// Valores de la tupla `index` del libro espectral `cb` (1 a 11), de 4 u 8 bits cada uno.
fn tuple(cb: usize, index: u16) -> u32 {
    let i = i32::from(index);
    if cb <= 4 {
        // Cuadruplas en base 3; los libros 1 y 2 tienen signo.
        let off = if cb <= 2 { 1 } else { 0 };
        let v = [i / 27, i / 9 % 3, i / 3 % 3, i % 3];
        return v.iter().enumerate().fold(0, |a, (k, &x)| a | (((x - off) as u32 & 15) << (4 * k)));
    }
    // Pares: base y desplazamiento de cada libro.
    let (base, off) = match cb {
        5 | 6 => (9, 4),
        7 | 8 => (8, 0),
        9 | 10 => (13, 0),
        _ => (17, 0),
    };
    ((i / base - off) as u32 & 255) | (((i % base - off) as u32 & 255) << 8)
}

/// Los libros espectrales 1 a 11 (indice 0 a 10).
pub(super) fn spectral() -> &'static [Lut; 11] {
    static T: OnceLock<[Lut; 11]> = OnceLock::new();
    T.get_or_init(|| std::array::from_fn(|i| Lut::new(&codes(SPECTRAL[i], |s| tuple(i + 1, s)))))
}

/// El libro de factores de escala: la carga es la diferencia mas 60.
pub(super) fn scale() -> &'static Lut {
    static T: OnceLock<Lut> = OnceLock::new();
    T.get_or_init(|| Lut::new(&codes(SCALE, u32::from)))
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    /// (palabra, longitud) de cada simbolo de un libro, para el codificador de prueba.
    pub(in super::super) fn by_symbol(book: Book) -> Vec<(u32, u8)> {
        let mut out = vec![(0, 0); book.len()];
        for (code, len, symbol) in codes(book, u32::from) {
            out[symbol as usize] = (code, len);
        }
        out
    }

    #[test]
    fn every_book_is_complete_and_decodes_back() {
        for (b, book) in SPECTRAL.iter().copied().chain([SCALE]).enumerate() {
            // Codigo completo (igualdad de Kraft) y cada simbolo una vez.
            let top = book.iter().map(|c| c.1).max().unwrap();
            assert_eq!(book.iter().map(|c| 1u64 << (top - c.1)).sum::<u64>(), 1 << top, "libro {b}");
            let words = by_symbol(book);
            assert!(words.iter().all(|w| w.1 > 0), "libro {b}");
            let lut = if b == 11 { scale() } else { &spectral()[b] };
            for (symbol, &(code, len)) in words.iter().enumerate() {
                // La palabra, seguida de unos: se consume justo ella.
                let v = (u64::from(code) << (64 - len)) | (u64::MAX >> len);
                let data = v.to_be_bytes();
                let mut r = Bits::new(&data);
                let got = lut.decode(&mut r);
                let want = if b == 11 { symbol as u32 } else { tuple(b + 1, symbol as u16) };
                assert_eq!((got, r.pos()), (want, usize::from(len)), "libro {b} simbolo {symbol}");
            }
        }
    }

    /// Los valores de la norma que se conocen sin la tabla: la tupla de ceros tiene la palabra mas
    /// corta de los libros 1, 2, 3, 5 y 7, y la diferencia cero la del libro de escalas.
    #[test]
    fn shortest_words_are_the_zero_tuples() {
        for (b, zero) in [(1usize, 40usize), (2, 40), (3, 0), (5, 40), (7, 0)] {
            assert_eq!(by_symbol(SPECTRAL[b - 1])[zero].0, 0, "libro {b}");
            assert_eq!(tuple(b, zero as u16), 0, "libro {b}");
        }
        assert_eq!(by_symbol(SCALE)[60], (0, 1));
    }
}
