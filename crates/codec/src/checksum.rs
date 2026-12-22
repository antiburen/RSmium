//! CRC-32 (IEEE, el de gzip/PNG/zip) y Adler-32 (zlib).

const fn make_tables() -> [[u32; 256]; 16] {
    let mut t = [[0u32; 256]; 16];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[0][i] = c;
        i += 1;
    }
    let mut i = 0;
    while i < 256 {
        let mut s = 1;
        while s < 16 {
            let p = t[s - 1][i];
            t[s][i] = t[0][(p & 0xff) as usize] ^ (p >> 8);
            s += 1;
        }
        i += 1;
    }
    t
}

/// Slicing-by-16: 16 bytes por vuelta con 16 tablas (16 KiB). Con PCLMULQDQ (plegado sin
/// tablas, como zlib de Chromium) iria varias veces mas rapido, pero necesita `core::arch`, que es
/// `unsafe`: queda anotado para `rsm-sys`.
static TABLES: [[u32; 256]; 16] = make_tables();

/// CRC-32 incremental.
#[derive(Clone, Copy, Debug)]
pub struct Crc32 {
    state: u32,
}

impl Default for Crc32 {
    fn default() -> Self {
        Self::new()
    }
}

impl Crc32 {
    pub fn new() -> Crc32 {
        Crc32 { state: 0xffff_ffff }
    }

    pub fn update(&mut self, data: &[u8]) {
        let mut c = self.state;
        let mut chunks = data.chunks_exact(16);
        for ch in &mut chunks {
            let w = |k: usize| u32::from_le_bytes([ch[k], ch[k + 1], ch[k + 2], ch[k + 3]]);
            let (a, b, x, d) = (w(0) ^ c, w(4), w(8), w(12));
            let t = |n: usize, v: u32, sh: u32| TABLES[n][((v >> sh) & 0xff) as usize];
            c = t(15, a, 0)
                ^ t(14, a, 8)
                ^ t(13, a, 16)
                ^ t(12, a, 24)
                ^ t(11, b, 0)
                ^ t(10, b, 8)
                ^ t(9, b, 16)
                ^ t(8, b, 24)
                ^ t(7, x, 0)
                ^ t(6, x, 8)
                ^ t(5, x, 16)
                ^ t(4, x, 24)
                ^ t(3, d, 0)
                ^ t(2, d, 8)
                ^ t(1, d, 16)
                ^ t(0, d, 24);
        }
        for &b in chunks.remainder() {
            c = TABLES[0][((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
        }
        self.state = c;
    }

    pub fn finish(&self) -> u32 {
        !self.state
    }
}

/// CRC-32 de un bloque.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c = Crc32::new();
    c.update(data);
    c.finish()
}

/// Adler-32 incremental.
#[derive(Clone, Copy, Debug)]
pub struct Adler32 {
    a: u32,
    b: u32,
}

impl Default for Adler32 {
    fn default() -> Self {
        Self::new()
    }
}

impl Adler32 {
    pub fn new() -> Adler32 {
        Adler32 { a: 1, b: 0 }
    }

    pub fn update(&mut self, data: &[u8]) {
        let (mut a, mut b) = (self.a, self.b);
        for chunk in data.chunks(5552) {
            for &x in chunk {
                a += x as u32;
                b += a;
            }
            a %= 65521;
            b %= 65521;
        }
        self.a = a;
        self.b = b;
    }

    pub fn finish(&self) -> u32 {
        (self.b << 16) | self.a
    }
}

/// Adler-32 de un bloque.
pub fn adler32(data: &[u8]) -> u32 {
    let mut a = Adler32::new();
    a.update(data);
    a.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_values() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        assert_eq!(adler32(b"Wikipedia"), 0x11E6_0398);
        let data: Vec<u8> = (0..10_000u32).map(|i| (i * 7 + 3) as u8).collect();
        let mut c = Crc32::new();
        c.update(&data[..13]);
        c.update(&data[13..]);
        assert_eq!(c.finish(), crc32(&data));
    }

    /// Las 16 tablas frente al CRC bit a bit, en todas las longitudes y alineaciones de 0 a 70
    /// bytes y troceando al azar.
    #[test]
    fn slicing_matches_bitwise() {
        let bitwise = |d: &[u8]| {
            let mut c = 0xffff_ffffu32;
            for &b in d {
                c ^= u32::from(b);
                for _ in 0..8 {
                    c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
                }
            }
            !c
        };
        let data: Vec<u8> = (0..4096u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
        for start in 0..16 {
            for len in 0..70 {
                let d = &data[start..start + len];
                assert_eq!(crc32(d), bitwise(d), "{start} {len}");
            }
        }
        let mut c = Crc32::new();
        let mut p = 0;
        for (i, n) in [1usize, 15, 16, 17, 33, 100, 1000, 7].iter().cycle().enumerate().take(40) {
            let end = (p + n + i).min(data.len());
            c.update(&data[p..end]);
            p = end;
        }
        c.update(&data[p..]);
        assert_eq!(c.finish(), bitwise(&data));
    }
}
