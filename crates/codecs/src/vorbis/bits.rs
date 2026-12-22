//! Lector de bits de Vorbis (del menos significativo al mas, como empaqueta Vorbis). Pasado el
//! final da ceros y lo anota: el fin de paquete es una condicion normal en Vorbis (seccion 2.1.8).

pub(super) struct Bits<'a> {
    data: &'a [u8],
    /// Bit siguiente.
    pos: usize,
    /// Se ha intentado leer pasado el final.
    eop: bool,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8]) -> Bits<'a> {
        Bits { data, pos: 0, eop: false }
    }

    /// Los 64 bits siguientes (ceros pasado el final), el siguiente en el bit 0.
    #[inline]
    pub(super) fn peek(&self) -> u64 {
        let at = self.pos >> 3;
        let w = match self.data.get(at..at + 8) {
            Some(b) => u64::from_le_bytes(b.try_into().unwrap_or([0; 8])),
            None => {
                let mut b = [0u8; 8];
                if let Some(rest) = self.data.get(at..) {
                    b[..rest.len()].copy_from_slice(rest);
                }
                u64::from_le_bytes(b)
            }
        };
        w >> (self.pos & 7)
    }

    /// Bits que quedan.
    #[inline]
    pub(super) fn left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.pos)
    }

    /// `n` bits sin signo (hasta 32). Si no quedan tantos, 0 y fin de paquete.
    #[inline]
    pub(super) fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if (n as usize) > self.left() {
            self.pos = self.data.len() * 8;
            self.eop = true;
            return 0;
        }
        let v = (self.peek() & ((1u64 << n) - 1)) as u32;
        self.pos += n as usize;
        v
    }

    /// `n` bits sin signo, hasta 64 (los 32 primeros abajo).
    pub(super) fn read_long(&mut self, n: u32) -> u64 {
        if n <= 32 {
            return u64::from(self.read(n));
        }
        let low = u64::from(self.read(32));
        low | u64::from(self.read(n - 32)) << 32
    }

    #[inline]
    pub(super) fn bit(&mut self) -> bool {
        self.read(1) == 1
    }

    /// Salta `n` bits (que se sabe que hay).
    #[inline]
    pub(super) fn skip(&mut self, n: usize) {
        self.pos += n;
    }

    /// Fin de paquete: el final del paquete y se anota.
    #[inline]
    pub(super) fn end(&mut self) {
        self.pos = self.data.len() * 8;
        self.eop = true;
    }

    pub(super) fn eop(&self) -> bool {
        self.eop
    }
}

/// Bits para escribir `v` (`ilog` de la especificacion, seccion 9.2.1).
pub(super) fn ilog(v: u32) -> u32 {
    32 - v.leading_zeros()
}
