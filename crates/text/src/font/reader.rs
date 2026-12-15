//! Lectura big-endian con comprobacion de limites. Nunca entra en panico.

/// Etiqueta OpenType de cuatro bytes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Tag(pub [u8; 4]);

impl Tag {
    pub const fn new(s: &[u8; 4]) -> Tag {
        Tag(*s)
    }
    pub fn as_u32(self) -> u32 {
        u32::from_be_bytes(self.0)
    }
    pub fn from_u32(v: u32) -> Tag {
        Tag(v.to_be_bytes())
    }
}

impl core::fmt::Debug for Tag {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let s: String = self.0.iter().map(|&b| if (0x20..0x7f).contains(&b) { b as char } else { '?' }).collect();
        write!(f, "'{s}'")
    }
}

#[inline]
pub fn u8_at(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}
#[inline]
pub fn u16_at(d: &[u8], o: usize) -> Option<u16> {
    let b = d.get(o..o.checked_add(2)?)?;
    Some(u16::from_be_bytes([b[0], b[1]]))
}
#[inline]
pub fn i16_at(d: &[u8], o: usize) -> Option<i16> {
    u16_at(d, o).map(|v| v as i16)
}
#[inline]
pub fn u24_at(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(3)?)?;
    Some(u32::from_be_bytes([0, b[0], b[1], b[2]]))
}
#[inline]
pub fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    let b = d.get(o..o.checked_add(4)?)?;
    Some(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}
#[inline]
pub fn i32_at(d: &[u8], o: usize) -> Option<i32> {
    u32_at(d, o).map(|v| v as i32)
}
#[inline]
pub fn tag_at(d: &[u8], o: usize) -> Option<Tag> {
    u32_at(d, o).map(Tag::from_u32)
}
/// Fixed 16.16 a f32.
#[inline]
pub fn fixed_at(d: &[u8], o: usize) -> Option<f32> {
    i32_at(d, o).map(|v| v as f32 / 65536.0)
}
/// F2DOT14 a f32.
#[inline]
pub fn f2dot14_at(d: &[u8], o: usize) -> Option<f32> {
    i16_at(d, o).map(|v| v as f32 / 16384.0)
}
/// Subrango seguro.
#[inline]
pub fn slice(d: &[u8], o: usize, len: usize) -> Option<&[u8]> {
    d.get(o..o.checked_add(len)?)
}
/// Desde `o` hasta el final.
#[inline]
pub fn tail(d: &[u8], o: usize) -> Option<&[u8]> {
    d.get(o..)
}
/// Desplazamiento de 16 bits relativo a `base`; 0 significa nulo.
#[inline]
pub fn off16(d: &[u8], base: usize, at: usize) -> Option<usize> {
    let v = u16_at(d, at)? as usize;
    if v == 0 { None } else { base.checked_add(v) }
}
#[inline]
pub fn off32(d: &[u8], base: usize, at: usize) -> Option<usize> {
    let v = u32_at(d, at)? as usize;
    if v == 0 { None } else { base.checked_add(v) }
}

/// Cursor secuencial.
#[derive(Clone)]
pub struct Reader<'a> {
    pub d: &'a [u8],
    pub p: usize,
}

impl<'a> Reader<'a> {
    pub fn new(d: &'a [u8]) -> Self {
        Reader { d, p: 0 }
    }
    pub fn at(d: &'a [u8], p: usize) -> Self {
        Reader { d, p }
    }
    pub fn remaining(&self) -> usize {
        self.d.len().saturating_sub(self.p)
    }
    pub fn skip(&mut self, n: usize) -> Option<()> {
        let np = self.p.checked_add(n)?;
        if np > self.d.len() {
            return None;
        }
        self.p = np;
        Some(())
    }
    pub fn u8(&mut self) -> Option<u8> {
        let v = u8_at(self.d, self.p)?;
        self.p += 1;
        Some(v)
    }
    pub fn i8(&mut self) -> Option<i8> {
        self.u8().map(|v| v as i8)
    }
    pub fn u16(&mut self) -> Option<u16> {
        let v = u16_at(self.d, self.p)?;
        self.p += 2;
        Some(v)
    }
    pub fn i16(&mut self) -> Option<i16> {
        self.u16().map(|v| v as i16)
    }
    pub fn u24(&mut self) -> Option<u32> {
        let v = u24_at(self.d, self.p)?;
        self.p += 3;
        Some(v)
    }
    pub fn u32(&mut self) -> Option<u32> {
        let v = u32_at(self.d, self.p)?;
        self.p += 4;
        Some(v)
    }
    pub fn i32(&mut self) -> Option<i32> {
        self.u32().map(|v| v as i32)
    }
    pub fn tag(&mut self) -> Option<Tag> {
        self.u32().map(Tag::from_u32)
    }
    pub fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let s = slice(self.d, self.p, n)?;
        self.p += n;
        Some(s)
    }
}
