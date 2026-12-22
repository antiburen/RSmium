//! Lector de bits de FLAC (del mas significativo al menos): lee de ocho en ocho bytes y, pasado el
//! final, da ceros y lo anota.

pub(super) struct Bits<'a> {
    data: &'a [u8],
    /// Bit siguiente.
    pos: usize,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, pos: 0 }
    }

    /// Los 64 bits siguientes (ceros pasado el final), alineados a la izquierda... salvo los
    /// `pos & 7` primeros, que ya se quitan.
    #[inline]
    fn peek(&self) -> u64 {
        let at = self.pos >> 3;
        let w = match self.data.get(at..at + 8) {
            Some(b) => u64::from_be_bytes(b.try_into().unwrap_or([0; 8])),
            None => {
                let mut b = [0u8; 8];
                if let Some(rest) = self.data.get(at..) {
                    b[..rest.len()].copy_from_slice(rest);
                }
                u64::from_be_bytes(b)
            }
        };
        w << (self.pos & 7)
    }

    /// `n` bits sin signo (hasta 32).
    #[inline]
    pub(super) fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        let v = (self.peek() >> (64 - n)) as u32;
        self.pos += n as usize;
        v
    }

    /// `n` bits con signo en complemento a dos (hasta 33).
    #[inline]
    pub(super) fn read_signed(&mut self, n: u32) -> i64 {
        if n == 0 {
            return 0;
        }
        let v = if n > 32 {
            let hi = u64::from(self.read(n - 32));
            (hi << 32) | u64::from(self.read(32))
        } else {
            u64::from(self.read(n))
        };
        ((v << (64 - n)) as i64) >> (64 - n)
    }

    /// Ceros antes del siguiente 1 (que se consume). Pasado el final se detiene.
    #[inline]
    pub(super) fn unary(&mut self) -> u32 {
        let mut n = 0u32;
        loop {
            let w = self.peek();
            // Los ultimos 7 bits pueden no estar cargados.
            let z = w.leading_zeros().min(57);
            if z < 57 {
                self.pos += z as usize + 1;
                return n + z;
            }
            self.pos += 57;
            n = n.saturating_add(57);
            if self.overrun() {
                return n;
            }
        }
    }

    /// Un valor de Rice con parametro `k` (hasta 30): `(q << k) | bajos`, con `q` ceros antes de
    /// un 1; `None` si `q` no cabe en 32 bits con `k` (un flujo roto). Con todo dentro de los 57
    /// bits que carga una lectura, de una vez; si no, como `unary` y `read`.
    #[inline]
    pub(super) fn rice(&mut self, k: u32) -> Option<u64> {
        let w = self.peek();
        let z = w.leading_zeros();
        let (q, low) = if z + 1 + k <= 57 {
            self.pos += (z + 1 + k) as usize;
            (z, if k == 0 { 0 } else { (w << (z + 1)) >> (64 - k) })
        } else {
            let q = self.unary();
            (q, u64::from(self.read(k)))
        };
        (q <= (u32::MAX >> k)).then_some((u64::from(q) << k) | low)
    }

    /// Un tramo de valores de Rice con parametro `k` (hasta 30), ya sin el zigzag del signo, como
    /// `rice` uno a uno: `false` si alguno no cabe. Los bits siguientes se guardan en un registro y
    /// se vuelven a cargar solo cuando el valor siguiente no cabe en lo que queda, no para cada uno.
    pub(super) fn rice_run(&mut self, k: u32, out: &mut [i64]) -> bool {
        let signed = |v: u64| (v >> 1) as i64 ^ -((v & 1) as i64);
        let max_q = u32::MAX >> k;
        let mut i = 0;
        while i < out.len() {
            if let Some(w) = self.data.get(self.pos >> 3..).and_then(|d| d.first_chunk::<8>()) {
                let skip = (self.pos & 7) as u32;
                let mut cache = u64::from_be_bytes(*w) << skip;
                // Bits de `cache` que son del flujo, desde arriba.
                let mut valid = 64 - skip;
                let start = i;
                for o in &mut out[start..] {
                    let z = cache.leading_zeros();
                    let len = z + 1 + k;
                    if len > valid || z > max_q {
                        break;
                    }
                    // En dos desplazamientos: `z + 1` y `64 - k` pueden valer 64.
                    let low = ((cache << z) << 1) >> 1 >> (63 - k);
                    *o = signed((u64::from(z) << k) | low);
                    cache = (cache << (len - 1)) << 1;
                    valid -= len;
                    i += 1;
                }
                self.pos += (64 - skip - valid) as usize;
                if i > start {
                    continue;
                }
            }
            // Un valor largo, roto o junto al final: por el camino general.
            let Some(v) = self.rice(k) else { return false };
            out[i] = signed(v);
            i += 1;
        }
        true
    }

    /// Hasta el siguiente byte.
    pub(super) fn align(&mut self) {
        self.pos = (self.pos + 7) & !7;
    }

    /// Bytes leidos (tras `align`).
    pub(super) fn byte_pos(&self) -> usize {
        self.pos >> 3
    }

    /// Se ha leido mas alla del final.
    pub(super) fn overrun(&self) -> bool {
        self.pos > self.data.len() * 8
    }
}

#[cfg(test)]
mod tests {
    use super::Bits;

    /// Un tramo de valores de Rice da lo mismo que uno a uno, y deja el lector en el mismo sitio:
    /// con bytes al azar y con muchos ceros (cocientes largos), con todos los parametros, desde
    /// cualquier bit y pasando del final.
    #[test]
    fn rice_runs_match_single_values() {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        for round in 0..4000 {
            let len = (next() % 300) as usize;
            let sparse = round % 3 == 0;
            let data: Vec<u8> = (0..len).map(|_| if sparse && !next().is_multiple_of(12) { 0 } else { next() as u8 }).collect();
            let k = (next() % 31) as u32;
            let n = (next() % 120) as usize;
            let skip = (next() % 8) as u32;
            let (mut one, mut run) = (Bits::new(&data), Bits::new(&data));
            one.read(skip);
            run.read(skip);
            let mut want = vec![7i64; n];
            let mut fits = true;
            for o in &mut want {
                let Some(v) = one.rice(k) else {
                    fits = false;
                    break;
                };
                *o = (v >> 1) as i64 ^ -((v & 1) as i64);
            }
            let mut got = vec![7i64; n];
            assert_eq!(run.rice_run(k, &mut got), fits, "vuelta {round} k={k}");
            if fits {
                assert_eq!(got, want, "vuelta {round} k={k}");
                assert_eq!(run.pos, one.pos, "vuelta {round} k={k}");
                assert_eq!(run.overrun(), one.overrun());
            }
        }
    }
}
