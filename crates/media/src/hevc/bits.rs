//! Lectura de bits de HEVC: unidades NAL en formato Annex B, bytes de prevencion de emulacion y
//! codigos Exp-Golomb. Todo acotado: una entrada hostil solo produce `None`.

/// Unidad NAL dentro de un paquete: tipo, capa, subcapa y bytes (con la cabecera de 2 bytes y
/// con los bytes de prevencion, tal como van al decodificador de hardware).
#[derive(Clone, Copy, Debug)]
pub struct Nal<'a> {
    pub kind: u8,
    pub layer: u8,
    pub tid: u8,
    pub data: &'a [u8],
}

/// Unidades NAL de una unidad de acceso con codigos de inicio. Como mucho `max` (las demas se
/// ignoran); las de menos de 2 bytes o con el bit prohibido, tambien.
pub fn split_annexb(data: &[u8], max: usize) -> Vec<Nal<'_>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            starts.push(i + 3);
            i += 3;
        } else {
            i += 1;
        }
    }
    let mut out = Vec::new();
    for (k, &s) in starts.iter().enumerate() {
        let mut end = starts.get(k + 1).map_or(data.len(), |n| n - 3);
        // El cero de un codigo de inicio de 4 bytes y el relleno final no son de la NAL.
        while end > s && data[end - 1] == 0 {
            end -= 1;
        }
        let nal = &data[s..end];
        if nal.len() < 2 || nal[0] & 0x80 != 0 {
            continue;
        }
        out.push(Nal { kind: (nal[0] >> 1) & 0x3F, layer: ((nal[0] & 1) << 5) | (nal[1] >> 3), tid: (nal[1] & 7).saturating_sub(1), data: nal });
        if out.len() >= max {
            break;
        }
    }
    out
}

/// RBSP de una NAL (sin la cabecera y sin los bytes de prevencion), como mucho `max` bytes.
pub fn rbsp(nal: &[u8], max: usize) -> Vec<u8> {
    let body = nal.get(2..).unwrap_or(&[]);
    let mut out = Vec::with_capacity(body.len().min(max));
    let mut zeros = 0;
    for &b in body {
        if out.len() >= max {
            break;
        }
        if zeros >= 2 && b == 3 {
            zeros = 0;
            continue;
        }
        zeros = if b == 0 { zeros + 1 } else { 0 };
        out.push(b);
    }
    out
}

/// Lector de bits sobre un RBSP.
pub struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Bits { data, pos: 0 }
    }

    /// Bits leidos hasta ahora.
    pub fn pos(&self) -> usize {
        self.pos
    }

    pub fn left(&self) -> usize {
        (self.data.len() * 8).saturating_sub(self.pos)
    }

    pub fn bit(&mut self) -> Option<u32> {
        let byte = *self.data.get(self.pos / 8)?;
        let b = (byte >> (7 - (self.pos % 8))) & 1;
        self.pos += 1;
        Some(u32::from(b))
    }

    pub fn flag(&mut self) -> Option<bool> {
        self.bit().map(|b| b == 1)
    }

    /// `n` bits (como mucho 32).
    pub fn u(&mut self, n: u32) -> Option<u32> {
        if n > 32 || self.left() < n as usize {
            return None;
        }
        let mut v = 0u64;
        for _ in 0..n {
            v = (v << 1) | u64::from(self.bit()?);
        }
        Some(v as u32)
    }

    pub fn skip(&mut self, n: usize) -> Option<()> {
        if self.left() < n {
            return None;
        }
        self.pos += n;
        Some(())
    }

    /// Exp-Golomb sin signo (hasta 2^32 - 2).
    pub fn ue(&mut self) -> Option<u32> {
        let mut zeros = 0u32;
        while self.bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return None;
            }
        }
        if zeros == 0 {
            return Some(0);
        }
        let rest = self.u(zeros)?;
        Some(((1u64 << zeros) - 1 + u64::from(rest)).min(u64::from(u32::MAX - 1)) as u32)
    }

    /// `ue` acotado a `0..=max`.
    pub fn ue_max(&mut self, max: u32) -> Option<u32> {
        self.ue().filter(|v| *v <= max)
    }

    /// Exp-Golomb con signo.
    pub fn se(&mut self) -> Option<i32> {
        let k = self.ue()?;
        let v = k.div_ceil(2) as i32;
        Some(if k % 2 == 1 { v } else { -v })
    }

    pub fn se_range(&mut self, min: i32, max: i32) -> Option<i32> {
        self.se().filter(|v| (min..=max).contains(v))
    }
}

/// Bits necesarios para codificar `n` valores (Ceil(Log2(n))).
pub fn ceil_log2(n: u32) -> u32 {
    if n <= 1 { 0 } else { 32 - (n - 1).leading_zeros() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nal_split_and_emulation() {
        let au = [0, 0, 0, 1, 0x40, 0x01, 0xAA, 0, 0, 1, 0x42, 0x01, 0, 0, 3, 1, 0, 0, 0];
        let n = split_annexb(&au, 16);
        assert_eq!(n.len(), 2);
        assert_eq!((n[0].kind, n[0].data.len()), (32, 3));
        assert_eq!(n[1].kind, 33);
        assert_eq!(rbsp(n[1].data, 100), vec![0, 0, 1]);
    }

    #[test]
    fn exp_golomb() {
        // 1 | 010 | 011 | 00100 | 00101 -> 0, 1, 2, 3, 4
        let data = [0b1010_0110, 0b0100_0010, 0b1000_0000];
        let mut b = Bits::new(&data);
        assert_eq!([b.ue(), b.ue(), b.ue(), b.ue(), b.ue()], [Some(0), Some(1), Some(2), Some(3), Some(4)]);
        let mut b = Bits::new(&[0, 0, 0, 0, 0]);
        assert_eq!(b.ue(), None);
        let mut b = Bits::new(&[0b0110_0100]);
        assert_eq!((b.se(), b.se()), (Some(-1), Some(2)));
        assert_eq!(ceil_log2(1), 0);
        assert_eq!(ceil_log2(5), 3);
        assert_eq!(ceil_log2(8), 3);
    }
}
