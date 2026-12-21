//! Lector de bits LSB-first con puntos de control baratos (`Copy`).

use crate::Error;

#[derive(Clone, Copy)]
pub(crate) struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
}

impl<'a> Bits<'a> {
    /// Empieza en `data[0]` descartando `bitoff` (< 8) bits iniciales.
    pub fn new(data: &'a [u8], bitoff: u32) -> Result<Self, Error> {
        let mut b = Bits { data, pos: 0, acc: 0, n: 0 };
        if bitoff > 0 {
            b.refill();
            if b.n < bitoff {
                return Err(Error::Truncated);
            }
            b.consume_unchecked(bitoff);
        }
        Ok(b)
    }

    #[inline(always)]
    pub fn refill(&mut self) {
        if self.pos + 8 <= self.data.len() {
            let mut w = [0u8; 8];
            w.copy_from_slice(&self.data[self.pos..self.pos + 8]);
            self.acc |= u64::from_le_bytes(w) << self.n;
            self.pos += ((63 - self.n) >> 3) as usize;
            self.n |= 56;
        } else {
            while self.n <= 56 && self.pos < self.data.len() {
                self.acc |= (self.data[self.pos] as u64) << self.n;
                self.pos += 1;
                self.n += 8;
            }
        }
    }

    /// Bytes de entrada que quedan sin cargar en el acumulador.
    #[inline(always)]
    pub fn bytes_left(&self) -> usize {
        self.data.len() - self.pos
    }

    /// Bits validos en el acumulador.
    #[inline(always)]
    pub fn avail(&self) -> u32 {
        self.n
    }

    #[inline(always)]
    pub fn peek(&self) -> u64 {
        self.acc
    }

    #[inline(always)]
    pub fn consume_unchecked(&mut self, k: u32) {
        self.acc >>= k;
        self.n -= k;
    }

    #[inline(always)]
    pub fn consume(&mut self, k: u32) -> Result<(), Error> {
        if k > self.n {
            return Err(Error::Truncated);
        }
        self.consume_unchecked(k);
        Ok(())
    }

    /// Lee `k` (<= 32) bits.
    #[inline(always)]
    pub fn take(&mut self, k: u32) -> Result<u32, Error> {
        if self.n < k {
            self.refill();
            if self.n < k {
                return Err(Error::Truncated);
            }
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.consume_unchecked(k);
        Ok(v)
    }

    /// Lee `k` bits ya garantizados por un `refill` previo (k <= 32).
    #[inline(always)]
    pub fn take_filled(&mut self, k: u32) -> Result<u32, Error> {
        if self.n < k {
            return Err(Error::Truncated);
        }
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.consume_unchecked(k);
        Ok(v)
    }

    /// Lee `k` bits que el llamador ya sabe que estan en el acumulador (bucles rapidos; si no,
    /// es un error de logica: en depuracion salta, en produccion da bits de mas a cero).
    #[inline(always)]
    pub fn take_unchecked(&mut self, k: u32) -> u32 {
        debug_assert!(self.n >= k);
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.consume_unchecked(k);
        v
    }

    /// Descarta hasta el limite de byte; devuelve los bits descartados.
    pub fn align(&mut self) -> u32 {
        let k = self.n & 7;
        let v = (self.acc & ((1u64 << k) - 1)) as u32;
        self.consume_unchecked(k);
        v
    }

    /// Posicion consumida como (byte, bit dentro del byte).
    pub fn position(&self) -> (usize, u32) {
        let consumed = self.pos * 8 - self.n as usize;
        (consumed / 8, (consumed % 8) as u32)
    }

    /// Tras `align`, devuelve los bytes restantes (los bits ya cargados
    /// se devuelven al flujo).
    pub fn rest_bytes(&mut self) -> &'a [u8] {
        self.pos -= (self.n / 8) as usize;
        self.acc = 0;
        self.n = 0;
        &self.data[self.pos..]
    }

    /// Avanza `k` bytes tras `rest_bytes`.
    pub fn skip_bytes(&mut self, k: usize) {
        self.pos += k;
    }
}
