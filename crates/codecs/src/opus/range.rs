//! Decodificador de rango de Opus (RFC 6716, seccion 4.1).

const SYM_BITS: u32 = 8;
const CODE_BITS: u32 = 32;
const SYM_MAX: u32 = (1 << SYM_BITS) - 1;
const CODE_TOP: u32 = 1 << (CODE_BITS - 1);
const CODE_BOT: u32 = CODE_TOP >> SYM_BITS;
const CODE_EXTRA: u32 = (CODE_BITS - 2) % SYM_BITS + 1;
const WINDOW_SIZE: u32 = 32;
/// Precision de `tell_frac` (1/8 de bit).
pub const BITRES: u32 = 3;

/// Bits que ocupa `v` (0 para 0).
#[inline]
pub fn ilog(v: u32) -> i32 {
    32 - v.leading_zeros() as i32
}

pub struct RangeDecoder<'a> {
    buf: &'a [u8],
    /// Bytes usados por el final (bits sin codificar).
    end_offs: usize,
    end_window: u32,
    nend_bits: u32,
    nbits_total: i32,
    offs: usize,
    rng: u32,
    val: u32,
    ext: u32,
    rem: u32,
    /// Se pidio algo imposible (un entero mayor que su rango): datos corruptos.
    pub error: bool,
}

impl<'a> RangeDecoder<'a> {
    pub fn new(buf: &'a [u8]) -> RangeDecoder<'a> {
        let mut d = RangeDecoder {
            buf,
            end_offs: 0,
            end_window: 0,
            nend_bits: 0,
            nbits_total: (CODE_BITS + 1 - ((CODE_BITS - CODE_EXTRA) / SYM_BITS) * SYM_BITS) as i32,
            offs: 0,
            rng: 1 << CODE_EXTRA,
            val: 0,
            ext: 0,
            rem: 0,
            error: false,
        };
        d.rem = d.read_byte();
        d.val = d.rng - 1 - (d.rem >> (SYM_BITS - CODE_EXTRA));
        d.normalize();
        d
    }

    /// Bytes de la trama.
    pub fn storage(&self) -> usize {
        self.buf.len()
    }

    #[inline]
    fn read_byte(&mut self) -> u32 {
        match self.buf.get(self.offs) {
            Some(&b) if self.offs < self.buf.len() => {
                self.offs += 1;
                u32::from(b)
            }
            _ => 0,
        }
    }

    #[inline]
    fn read_byte_from_end(&mut self) -> u32 {
        if self.end_offs < self.buf.len() {
            self.end_offs += 1;
            u32::from(self.buf[self.buf.len() - self.end_offs])
        } else {
            0
        }
    }

    #[inline]
    fn normalize(&mut self) {
        while self.rng <= CODE_BOT {
            self.nbits_total += SYM_BITS as i32;
            self.rng <<= SYM_BITS;
            let sym = self.rem;
            self.rem = self.read_byte();
            let sym = ((sym << SYM_BITS) | self.rem) >> (SYM_BITS - CODE_EXTRA);
            self.val = ((self.val << SYM_BITS).wrapping_add(SYM_MAX & !sym)) & (CODE_TOP - 1);
        }
    }

    /// Paso 1 de un simbolo con frecuencia total `ft`.
    #[inline]
    pub fn decode(&mut self, ft: u32) -> u32 {
        self.ext = self.rng / ft.max(1);
        let s = self.val / self.ext.max(1);
        ft - (s + 1).min(ft)
    }

    /// Como [`Self::decode`] con `ft = 1 << bits`.
    #[inline]
    pub fn decode_bin(&mut self, bits: u32) -> u32 {
        self.ext = self.rng >> bits;
        let s = self.val / self.ext.max(1);
        (1u32 << bits) - (s + 1).min(1 << bits)
    }

    /// Paso 2: el simbolo ocupaba `[fl, fh)` de `ft`.
    #[inline]
    pub fn update(&mut self, fl: u32, fh: u32, ft: u32) {
        let s = self.ext.wrapping_mul(ft.wrapping_sub(fh));
        self.val = self.val.wrapping_sub(s);
        self.rng = if fl > 0 { self.ext.wrapping_mul(fh - fl) } else { self.rng.wrapping_sub(s) };
        self.normalize();
    }

    /// Un bit con probabilidad de 1 igual a `1 / (1 << logp)`.
    #[inline]
    pub fn bit_logp(&mut self, logp: u32) -> bool {
        let r = self.rng;
        let d = self.val;
        let s = r >> logp;
        let ret = d < s;
        if !ret {
            self.val = d - s;
        }
        self.rng = if ret { s } else { r - s };
        self.normalize();
        ret
    }

    /// Simbolo con una tabla de frecuencias inversa acumulada de `1 << ftb`.
    #[inline]
    pub fn icdf(&mut self, icdf: &[u8], ftb: u32) -> usize {
        let mut s = self.rng;
        let d = self.val;
        let r = s >> ftb;
        let mut ret = 0usize;
        let mut t;
        loop {
            t = s;
            // Una tabla valida termina en 0; si no, el ultimo simbolo cierra el bucle.
            let v = icdf.get(ret).copied().unwrap_or(0);
            s = r.wrapping_mul(u32::from(v));
            if d >= s || ret + 1 >= icdf.len() {
                break;
            }
            ret += 1;
        }
        self.val = d.wrapping_sub(s);
        self.rng = t.wrapping_sub(s);
        self.normalize();
        ret
    }

    /// Entero uniforme en `[0, ft)`.
    pub fn uint(&mut self, ft: u32) -> u32 {
        if ft <= 1 {
            return 0;
        }
        let ft = ft - 1;
        let ftb = ilog(ft);
        if ftb > 8 {
            let ftb = (ftb - 8) as u32;
            let ft1 = (ft >> ftb) + 1;
            let s = self.decode(ft1);
            self.update(s, s + 1, ft1);
            let t = (s << ftb) | self.bits(ftb);
            if t <= ft {
                return t;
            }
            self.error = true;
            ft
        } else {
            let ft = ft + 1;
            let s = self.decode(ft);
            self.update(s, s + 1, ft);
            s
        }
    }

    /// `bits` bits sin codificar, leidos desde el final de la trama.
    pub fn bits(&mut self, bits: u32) -> u32 {
        let mut window = self.end_window;
        let mut available = self.nend_bits;
        if available < bits {
            loop {
                window |= self.read_byte_from_end() << available;
                available += SYM_BITS;
                if available > WINDOW_SIZE - SYM_BITS {
                    break;
                }
            }
        }
        let ret = if bits >= 32 { window } else { window & ((1u32 << bits) - 1) };
        window = if bits >= 32 { 0 } else { window >> bits };
        available = available.saturating_sub(bits);
        self.end_window = window;
        self.nend_bits = available;
        self.nbits_total += bits as i32;
        ret
    }

    /// Bits usados, redondeando hacia arriba.
    pub fn tell(&self) -> i32 {
        self.nbits_total - ilog(self.rng)
    }

    /// Bits usados en 1/8 de bit.
    pub fn tell_frac(&self) -> u32 {
        let nbits = (self.nbits_total as u32).wrapping_shl(BITRES);
        let mut l = ilog(self.rng) as u32;
        let mut r = self.rng >> l.saturating_sub(16);
        for _ in 0..BITRES {
            r = r.wrapping_mul(r) >> 15;
            let b = r >> 16;
            l = (l << 1) | b;
            r >>= b;
        }
        nbits.wrapping_sub(l)
    }

    /// Da por consumidos todos los bits hasta `total` (trama de silencio de CELT).
    pub fn skip_to_end(&mut self, total: i32) {
        let cur = self.tell();
        self.nbits_total += total - cur;
    }

    /// Estado final, para comparar con el del codificador.
    pub fn range(&self) -> u32 {
        self.rng
    }

    /// Limita la trama a sus primeros `len` bytes (los bits del final se leen desde ahi).
    pub fn shrink(&mut self, len: usize) {
        self.buf = &self.buf[..len.min(self.buf.len())];
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_and_garbage_do_not_panic() {
        for data in [&[][..], &[0xFF; 3][..], &[0x00, 0x80, 0x7F][..]] {
            let mut d = RangeDecoder::new(data);
            for i in 0..2000u32 {
                let _ = d.bit_logp(1 + i % 15);
                let _ = d.icdf(&[200, 100, 0], 8);
                let _ = d.uint(1 + i * 37);
                let _ = d.bits(1 + i % 25);
                let _ = d.tell_frac();
            }
            assert!(d.tell() > 0);
        }
    }
}
