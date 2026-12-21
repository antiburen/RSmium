//! Decodificador de simbolos (seccion 8.2 de la especificacion): aritmetico con CDF adaptativas.

use crate::Error;

const EC_PROB_SHIFT: u32 = 6;
const EC_MIN_PROB: u32 = 4;

pub(crate) struct SymbolDecoder<'a> {
    data: &'a [u8],
    /// Siguiente byte por pasar a `cache`.
    pos: usize,
    /// Bits ya leidos de `data` y aun sin usar, arriba del todo; pasado el final entran ceros.
    cache: u64,
    /// Cuantos bits validos hay en `cache`.
    cached: u32,
    value: u32,
    range: u32,
    /// Bits que quedan por leer; negativo cuando ya se rellena con ceros.
    max_bits: i64,
    disable_update: bool,
}

impl<'a> SymbolDecoder<'a> {
    /// `init_symbol( sz )` sobre los `data.len()` bytes de la tesela.
    pub(crate) fn new(data: &'a [u8], disable_update: bool) -> Result<SymbolDecoder<'a>, Error> {
        if data.is_empty() {
            return Err(Error::Corrupt("tesela vacia"));
        }
        let sz = data.len() as i64;
        let num_bits = (sz * 8).min(15) as u32;
        let mut d = SymbolDecoder { data, pos: 0, cache: 0, cached: 0, value: 0, range: 1 << 15, max_bits: 8 * sz - 15, disable_update };
        let buf = d.bits(num_bits);
        let padded = buf << (15 - num_bits);
        d.value = ((1 << 15) - 1) ^ padded;
        Ok(d)
    }

    /// Decodificador sin datos, hasta que empiece la primera tesela.
    pub(crate) fn empty() -> SymbolDecoder<'a> {
        SymbolDecoder { data: &[], pos: 0, cache: 0, cached: 0, value: 0, range: 1 << 15, max_bits: 0, disable_update: true }
    }

    /// Los `n` bits siguientes (`n` <= 16), el primero el mas alto.
    #[inline]
    fn bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.cached < n {
            while self.cached <= 56 {
                let byte = self.data.get(self.pos).copied().unwrap_or(0);
                self.pos += 1;
                self.cache |= u64::from(byte) << (56 - self.cached);
                self.cached += 8;
            }
        }
        let x = (self.cache >> (64 - n)) as u32;
        self.cache <<= n;
        self.cached -= n;
        x
    }

    /// `read_symbol( cdf )`; `cdf` tiene `N + 1` entradas (la ultima es el contador).
    pub(crate) fn symbol(&mut self, cdf: &mut [u16]) -> usize {
        let n = cdf.len() - 1;
        let s = self.decode(cdf, n);
        if !self.disable_update {
            adapt(cdf, n, s);
        }
        s
    }

    fn decode(&mut self, cdf: &[u16], n: usize) -> usize {
        let mut cur = self.range;
        let mut symbol = usize::MAX;
        let mut prev;
        loop {
            symbol = symbol.wrapping_add(1);
            prev = cur;
            if symbol >= n {
                // Una CDF valida termina en 32768 y no llega aqui; con datos ya corruptos se
                // devuelve el ultimo simbolo.
                symbol = n - 1;
                cur = 0;
                break;
            }
            let f = (1u32 << 15).saturating_sub(u32::from(cdf[symbol]));
            cur = ((self.range >> 8) * (f >> EC_PROB_SHIFT)) >> (7 - EC_PROB_SHIFT);
            cur += EC_MIN_PROB * (n - symbol - 1) as u32;
            if self.value >= cur {
                break;
            }
        }
        self.range = prev - cur;
        self.value -= cur;
        self.renormalize();
        symbol
    }

    fn renormalize(&mut self) {
        if self.range == 0 {
            // Solo con CDF invalidas; se fuerza un estado valido.
            self.range = 1;
        }
        let bits = 15 - (31 - self.range.leading_zeros());
        if bits == 0 {
            return;
        }
        self.range <<= bits;
        let num_bits = (bits as i64).min(self.max_bits.max(0)) as u32;
        let new_data = self.bits(num_bits);
        let padded = new_data << (bits - num_bits);
        self.value = padded ^ (((self.value + 1) << bits) - 1);
        self.max_bits -= i64::from(bits);
    }

    /// `read_bool()`.
    pub(crate) fn bool(&mut self) -> bool {
        let cdf = [1u16 << 14, 1 << 15, 0];
        self.decode(&cdf, 2) == 1
    }

    /// `read_literal( n )` (`L(n)`).
    pub(crate) fn literal(&mut self, n: u32) -> u32 {
        let mut x = 0u32;
        for _ in 0..n {
            x = (x << 1) | u32::from(self.bool());
        }
        x
    }

    /// `NS(n)`.
    pub(crate) fn ns(&mut self, n: u32) -> u32 {
        if n <= 1 {
            return 0;
        }
        let w = crate::bits::floor_log2(n) + 1;
        let m = (1u32 << w) - n;
        let v = self.literal(w - 1);
        if v < m {
            return v;
        }
        let extra = self.literal(1);
        (v << 1) - m + extra
    }

    /// Bits de relleno usados de mas: la norma exige que no pasen de 14.
    pub(crate) fn overread(&self) -> bool {
        self.max_bits < -14
    }
}

fn adapt(cdf: &mut [u16], n: usize, symbol: usize) {
    let count = cdf[n];
    let rate = 3 + u32::from(count > 15) + u32::from(count > 31) + (crate::bits::floor_log2(n as u32)).min(2);
    let mut tmp = 0u32;
    for i in 0..n - 1 {
        if i == symbol {
            tmp = 1 << 15;
        }
        let c = u32::from(cdf[i]);
        let v = if tmp < c { c - ((c - tmp) >> rate) } else { c + ((tmp - c) >> rate) };
        cdf[i] = v as u16;
    }
    if count < 32 {
        cdf[n] += 1;
    }
}
