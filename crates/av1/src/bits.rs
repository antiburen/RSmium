//! Lector de bits de la cabecera (descriptores `f(n)`, `su(n)`, `ns(n)`, `le(n)`, `leb128()` y
//! `uvlc()` de la seccion 4.10 de la especificacion).

use crate::Error;

pub(crate) struct BitReader<'a> {
    data: &'a [u8],
    /// Posicion en bits.
    pos: usize,
}

impl<'a> BitReader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> BitReader<'a> {
        BitReader { data, pos: 0 }
    }

    pub(crate) fn bit(&mut self) -> Result<u32, Error> {
        let byte = *self.data.get(self.pos >> 3).ok_or(Error::Truncated)?;
        let b = (byte >> (7 - (self.pos & 7))) & 1;
        self.pos += 1;
        Ok(u32::from(b))
    }

    pub(crate) fn flag(&mut self) -> Result<bool, Error> {
        Ok(self.bit()? == 1)
    }

    /// `f(n)` con `n <= 32`.
    pub(crate) fn f(&mut self, n: u32) -> Result<u32, Error> {
        debug_assert!(n <= 32);
        let mut x: u64 = 0;
        for _ in 0..n {
            x = (x << 1) | u64::from(self.bit()?);
        }
        Ok(x as u32)
    }

    /// `su(n)`: entero con signo de `n` bits.
    pub(crate) fn su(&mut self, n: u32) -> Result<i32, Error> {
        let value = i64::from(self.f(n)?);
        let sign_mask = 1i64 << (n - 1);
        let v = if value & sign_mask != 0 { value - 2 * sign_mask } else { value };
        Ok(v as i32)
    }

    /// `ns(n)`: entero no simetrico en `0..n`.
    pub(crate) fn ns(&mut self, n: u32) -> Result<u32, Error> {
        if n <= 1 {
            return Ok(0);
        }
        let w = floor_log2(n) + 1;
        let m = (1u32 << w) - n;
        let v = self.f(w - 1)?;
        if v < m {
            return Ok(v);
        }
        let extra = self.bit()?;
        Ok((v << 1) - m + extra)
    }

    /// `le(n)`: entero de `n` bytes en little-endian.
    pub(crate) fn le(&mut self, n: u32) -> Result<u64, Error> {
        let mut t: u64 = 0;
        for i in 0..n {
            t |= u64::from(self.f(8)?) << (i * 8);
        }
        Ok(t)
    }

    /// `leb128()`.
    pub(crate) fn leb128(&mut self) -> Result<u64, Error> {
        let mut value: u64 = 0;
        for i in 0..8 {
            let byte = self.f(8)?;
            value |= u64::from(byte & 0x7f) << (i * 7);
            if byte & 0x80 == 0 {
                if value > u64::from(u32::MAX) {
                    return Err(Error::Corrupt("leb128 fuera de rango"));
                }
                return Ok(value);
            }
        }
        Err(Error::Corrupt("leb128 demasiado largo"))
    }

    /// `uvlc()`.
    pub(crate) fn uvlc(&mut self) -> Result<u32, Error> {
        let mut leading = 0u32;
        loop {
            if self.bit()? == 1 {
                break;
            }
            leading += 1;
            if leading >= 32 {
                return Ok(u32::MAX);
            }
        }
        let value = self.f(leading)?;
        Ok(value + ((1u32 << leading) - 1))
    }

    /// `byte_alignment()`: salta hasta el siguiente byte.
    pub(crate) fn byte_align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    pub(crate) fn byte_position(&self) -> usize {
        self.pos >> 3
    }
}

pub(crate) fn floor_log2(x: u32) -> u32 {
    debug_assert!(x > 0);
    31 - x.leading_zeros()
}

pub(crate) fn ceil_log2(x: u32) -> u32 {
    if x < 2 { 0 } else { floor_log2(x - 1) + 1 }
}
