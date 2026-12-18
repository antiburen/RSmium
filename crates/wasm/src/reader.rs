//! Lector del formato binario: enteros LEB128, flotantes, nombres y vectores, todo con comprobacion de
//! limites. Ningun metodo hace panico: los errores llevan el desplazamiento dentro del modulo.

use crate::Error;

/// Cursor sobre una porcion de los bytes del modulo; `base` es su desplazamiento dentro del modulo.
#[derive(Clone)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    base: usize,
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8], base: usize) -> Reader<'a> {
        Reader { data, pos: 0, base }
    }

    /// Desplazamiento actual dentro del modulo.
    pub(crate) fn offset(&self) -> usize {
        self.base + self.pos
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.pos >= self.data.len()
    }

    pub(crate) fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }

    pub(crate) fn malformed(&self, msg: &'static str) -> Error {
        Error::malformed(self.offset(), msg)
    }

    pub(crate) fn invalid(&self, msg: &'static str) -> Error {
        Error::invalid(self.offset(), msg)
    }

    pub(crate) fn u8(&mut self) -> Result<u8, Error> {
        match self.data.get(self.pos) {
            Some(&b) => {
                self.pos += 1;
                Ok(b)
            }
            None => Err(self.malformed("unexpected end")),
        }
    }

    pub(crate) fn peek(&self) -> Option<u8> {
        self.data.get(self.pos).copied()
    }

    pub(crate) fn bytes(&mut self, n: usize) -> Result<&'a [u8], Error> {
        if n > self.remaining() {
            return Err(self.malformed("unexpected end"));
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    /// Sub-lector de `n` bytes (una seccion o un cuerpo de funcion).
    pub(crate) fn sub(&mut self, n: usize) -> Result<Reader<'a>, Error> {
        let base = self.offset();
        let s = self.bytes(n)?;
        Ok(Reader::new(s, base))
    }

    fn leb_unsigned(&mut self, bits: u32) -> Result<u64, Error> {
        let mut result: u64 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.u8().map_err(|_| self.malformed("unexpected end of LEB128 integer"))?;
            let low = (b & 0x7f) as u64;
            if shift + 7 > bits {
                // Ultimo byte posible: los bits que sobran deben ser cero y no puede seguir.
                let used = bits - shift;
                if b & 0x80 != 0 {
                    return Err(self.malformed("integer representation too long"));
                }
                if used < 7 && (low >> used) != 0 {
                    return Err(self.malformed("integer too large"));
                }
                result |= low << shift;
                return Ok(result);
            }
            result |= low << shift;
            if b & 0x80 == 0 {
                return Ok(result);
            }
            shift += 7;
        }
    }

    fn leb_signed(&mut self, bits: u32) -> Result<i64, Error> {
        let mut result: i64 = 0;
        let mut shift = 0u32;
        loop {
            let b = self.u8().map_err(|_| self.malformed("unexpected end of LEB128 integer"))?;
            let low = (b & 0x7f) as i64;
            if shift + 7 >= bits {
                // Ultimo byte posible: los bits que sobran deben repetir el signo.
                if b & 0x80 != 0 {
                    return Err(self.malformed("integer representation too long"));
                }
                let used = bits - shift; // 1..=7
                let rest = (b & 0x7f) >> (used - 1); // signo y bits sobrantes
                let all = 0x7f >> (used - 1);
                if rest != 0 && rest != all {
                    return Err(self.malformed("integer too large"));
                }
                result |= low << shift;
                let total = shift + 7;
                if total < 64 {
                    result = (result << (64 - total)) >> (64 - total);
                }
                return Ok(sign_extend(result, bits));
            }
            result |= low << shift;
            shift += 7;
            if b & 0x80 == 0 {
                if shift < 64 && (b & 0x40) != 0 {
                    result |= -1i64 << shift;
                }
                return Ok(result);
            }
        }
    }

    pub(crate) fn u32(&mut self) -> Result<u32, Error> {
        Ok(self.leb_unsigned(32)? as u32)
    }

    pub(crate) fn u64(&mut self) -> Result<u64, Error> {
        self.leb_unsigned(64)
    }

    pub(crate) fn s32(&mut self) -> Result<i32, Error> {
        Ok(self.leb_signed(32)? as i32)
    }

    pub(crate) fn s33(&mut self) -> Result<i64, Error> {
        self.leb_signed(33)
    }

    pub(crate) fn s64(&mut self) -> Result<i64, Error> {
        self.leb_signed(64)
    }

    pub(crate) fn f32_bits(&mut self) -> Result<u32, Error> {
        let b = self.bytes(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn f64_bits(&mut self) -> Result<u64, Error> {
        let b = self.bytes(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }

    pub(crate) fn v128(&mut self) -> Result<[u8; 16], Error> {
        let b = self.bytes(16)?;
        let mut a = [0u8; 16];
        a.copy_from_slice(b);
        Ok(a)
    }

    pub(crate) fn name(&mut self) -> Result<String, Error> {
        let n = self.u32()? as usize;
        let at = self.offset();
        let b = self.bytes(n)?;
        match std::str::from_utf8(b) {
            Ok(s) => Ok(s.to_string()),
            Err(_) => Err(Error::malformed(at, "malformed UTF-8 encoding")),
        }
    }

    /// Cuenta de un vector. Cada elemento ocupa al menos `min_bytes`, asi que una cuenta mayor que lo que
    /// queda es un modulo truncado: se rechaza antes de reservar nada.
    pub(crate) fn count(&mut self, min_bytes: usize, max: u32, what: &'static str) -> Result<u32, Error> {
        let n = self.u32()?;
        if n > max {
            return Err(self.invalid(what));
        }
        if (n as usize).saturating_mul(min_bytes) > self.remaining() {
            return Err(self.malformed("unexpected end of section or function"));
        }
        Ok(n)
    }
}

fn sign_extend(v: i64, bits: u32) -> i64 {
    if bits >= 64 { v } else { (v << (64 - bits)) >> (64 - bits) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(b: &[u8]) -> Reader<'_> {
        Reader::new(b, 0)
    }

    #[test]
    fn leb_unsigned() {
        assert_eq!(r(&[0x00]).u32().unwrap(), 0);
        assert_eq!(r(&[0xe5, 0x8e, 0x26]).u32().unwrap(), 624485);
        assert_eq!(r(&[0xff, 0xff, 0xff, 0xff, 0x0f]).u32().unwrap(), u32::MAX);
        assert!(r(&[0xff, 0xff, 0xff, 0xff, 0x1f]).u32().is_err());
        assert!(r(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x00]).u32().is_err());
        assert_eq!(r(&[0x80, 0x80, 0x80, 0x80, 0x00]).u32().unwrap(), 0);
        assert!(r(&[0x80]).u32().is_err());
        assert_eq!(r(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x01]).u64().unwrap(), u64::MAX);
        assert!(r(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x02]).u64().is_err());
    }

    #[test]
    fn leb_signed() {
        assert_eq!(r(&[0x7f]).s32().unwrap(), -1);
        assert_eq!(r(&[0xc0, 0xbb, 0x78]).s32().unwrap(), -123456);
        assert_eq!(r(&[0x80, 0x80, 0x80, 0x80, 0x78]).s32().unwrap(), i32::MIN);
        assert_eq!(r(&[0xff, 0xff, 0xff, 0xff, 0x07]).s32().unwrap(), i32::MAX);
        assert!(r(&[0xff, 0xff, 0xff, 0xff, 0x0f]).s32().is_err());
        assert!(r(&[0x80, 0x80, 0x80, 0x80, 0x70]).s32().is_err());
        assert_eq!(r(&[0xff, 0xff, 0xff, 0xff, 0x7f]).s32().unwrap(), -1);
        assert_eq!(r(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7f]).s64().unwrap(), i64::MIN);
        assert!(r(&[0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x7e]).s64().is_err());
        assert_eq!(r(&[0xff, 0xff, 0xff, 0xff, 0x0f]).s33().unwrap(), u32::MAX as i64);
        assert_eq!(r(&[0x40]).s33().unwrap(), -64);
    }
}
