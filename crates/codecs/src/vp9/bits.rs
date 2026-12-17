//! Lectores de bits de VP9: el directo de la cabecera sin comprimir (seccion 9.1) y el
//! decodificador booleano (seccion 9.2).

/// Bits sin codificar, del mas significativo al menos significativo de cada byte.
pub struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, pos: 0 }
    }

    /// Lee un bit; pasado el final devuelve 0 (la cabecera se valida aparte).
    #[inline]
    pub fn bit(&mut self) -> u32 {
        let byte = self.data.get(self.pos >> 3).copied().unwrap_or(0);
        let b = (byte >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        u32::from(b)
    }

    pub fn f(&mut self, n: u32) -> u32 {
        let mut x = 0u32;
        for _ in 0..n {
            x = (x << 1) | self.bit();
        }
        x
    }

    /// `s(n)`: magnitud de n bits y signo.
    pub fn s(&mut self, n: u32) -> i32 {
        let v = self.f(n) as i32;
        if self.bit() == 1 { -v } else { v }
    }

    pub fn position(&self) -> usize {
        self.pos
    }

    pub fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8
    }

    /// Avanza hasta el siguiente byte.
    pub fn byte_align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }
}

const WINDOW: i32 = 64;

/// Decodificador booleano con una ventana de 64 bits.
#[derive(Clone)]
pub struct BoolDecoder<'a> {
    data: &'a [u8],
    pos: usize,
    value: u64,
    /// Bits validos en `value` por debajo de los 8 de la cabeza.
    count: i32,
    range: u32,
}

impl<'a> BoolDecoder<'a> {
    /// `init_bool`: falla si no hay datos o el bit marcador no es 0.
    pub fn new(data: &'a [u8]) -> Option<BoolDecoder<'a>> {
        if data.is_empty() {
            return None;
        }
        let mut d = BoolDecoder { data, pos: 0, value: 0, count: -8, range: 255 };
        d.fill();
        if d.read(128) {
            return None;
        }
        Some(d)
    }

    #[inline]
    fn fill(&mut self) {
        let mut shift = WINDOW - 8 - (self.count + 8);
        // Caso normal: los bytes que caben, de una sola lectura de 8.
        if shift >= 0
            && let Some(b) = self.data.get(self.pos..).and_then(|d| d.first_chunk::<8>())
        {
            let n = (shift >> 3) + 1;
            let be = u64::from_be_bytes(*b);
            self.value |= (be >> (64 - 8 * n)) << (shift - 8 * (n - 1));
            self.count += 8 * n;
            self.pos += n as usize;
            return;
        }
        while shift >= 0 {
            let byte = if self.pos < self.data.len() {
                let b = self.data[self.pos];
                self.pos += 1;
                b
            } else {
                // Pasado el final se leen ceros (la especificacion lo prohibe, no se finge nada).
                self.pos += 1;
                0
            };
            self.value |= u64::from(byte) << shift;
            self.count += 8;
            shift -= 8;
            if self.pos > self.data.len() + 16 {
                // Muy pasado el final: se deja de contar para no desbordar nada.
                self.count = 0x4000;
                break;
            }
        }
    }

    #[inline(always)]
    pub fn read(&mut self, prob: u8) -> bool {
        let split = 1 + (((self.range - 1) * u32::from(prob)) >> 8);
        if self.count < 0 {
            self.fill();
        }
        let bigsplit = u64::from(split) << (WINDOW - 8);
        let bit = if self.value >= bigsplit {
            self.range -= split;
            self.value -= bigsplit;
            true
        } else {
            self.range = split;
            false
        };
        let shift = self.range.leading_zeros() as i32 - 24;
        self.range <<= shift;
        self.value <<= shift;
        self.count -= shift;
        bit
    }

    #[inline]
    pub fn read_bit(&mut self) -> bool {
        self.read(128)
    }

    /// `L(n)`: n bits de probabilidad 1/2.
    pub fn literal(&mut self, n: u32) -> u32 {
        let mut x = 0;
        for _ in 0..n {
            x = (x << 1) | u32::from(self.read_bit());
        }
        x
    }

    /// Decodifica un arbol con la probabilidad de cada nodo.
    #[inline]
    pub fn tree(&mut self, tree: &[i8], probs: impl Fn(usize) -> u8) -> usize {
        let mut n = 0usize;
        loop {
            let b = usize::from(self.read(probs(n >> 1)));
            let next = tree[n + b];
            if next <= 0 {
                return (-next) as usize;
            }
            n = next as usize;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_does_not_panic() {
        for data in [&[0u8][..], &[0x7F, 0xFF, 0x12][..], &[0x00; 40][..]] {
            if let Some(mut d) = BoolDecoder::new(data) {
                for i in 0..10_000u32 {
                    let _ = d.read((i % 255 + 1) as u8);
                }
                let _ = d.literal(16);
            }
        }
        let mut b = BitReader::new(&[0b1010_0000]);
        assert_eq!(b.f(3), 0b101);
        assert_eq!(b.f(8), 0);
        assert!(b.overrun());
    }
}
