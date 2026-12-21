//! ChaCha20, Poly1305 y el AEAD ChaCha20-Poly1305 (RFC 8439) en Rust seguro.
//!
//! Tiempo constante por construccion: ChaCha20 solo suma, rota y hace XOR; Poly1305 trabaja en
//! cinco miembros de 26 bits con productos de 64 bits y su reduccion final elige con una mascara.
//! La etiqueta se compara en tiempo constante y, si no coincide, el texto no se descifra.

use crate::{ct_eq, wipe};

/// Mayor entrada de una operacion: el contador de bloques es de 32 bits (RFC 8439, 2.8).
pub const MAX_INPUT: u64 = (u32::MAX as u64) * 64;

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Bloque de ChaCha20 (RFC 8439, 2.3): 64 bytes de flujo para `counter`.
pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12]) -> [u8; 64] {
    let mut init = [0u32; 16];
    init[0] = 0x6170_7865;
    init[1] = 0x3320_646e;
    init[2] = 0x7962_2d32;
    init[3] = 0x6b20_6574;
    for i in 0..8 {
        init[4 + i] = le32(&key[4 * i..]);
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = le32(&nonce[4 * i..]);
    }
    let mut s = init;
    for _ in 0..10 {
        quarter(&mut s, 0, 4, 8, 12);
        quarter(&mut s, 1, 5, 9, 13);
        quarter(&mut s, 2, 6, 10, 14);
        quarter(&mut s, 3, 7, 11, 15);
        quarter(&mut s, 0, 5, 10, 15);
        quarter(&mut s, 1, 6, 11, 12);
        quarter(&mut s, 2, 7, 8, 13);
        quarter(&mut s, 3, 4, 9, 14);
    }
    let mut out = [0u8; 64];
    for i in 0..16 {
        out[4 * i..4 * i + 4].copy_from_slice(&s[i].wrapping_add(init[i]).to_le_bytes());
    }
    s.fill(0);
    init.fill(0);
    std::hint::black_box((&mut s, &mut init));
    out
}

/// Cifra o descifra `data` en su sitio con el flujo que empieza en el bloque `counter`.
pub fn chacha20_xor(key: &[u8; 32], counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut ctr = counter;
    for chunk in data.chunks_mut(64) {
        let mut ks = chacha20_block(key, ctr, nonce);
        for (d, k) in chunk.iter_mut().zip(ks.iter()) {
            *d ^= k;
        }
        wipe(&mut ks);
        ctr = ctr.wrapping_add(1);
    }
}

const M26: u64 = 0x3ff_ffff;

/// Poly1305 incremental (RFC 8439, 2.5).
pub struct Poly1305 {
    r: [u64; 5],
    h: [u64; 5],
    s: u128,
    buf: [u8; 16],
    n: usize,
}

impl Poly1305 {
    pub fn new(key: &[u8; 32]) -> Poly1305 {
        let mut rb = [0u8; 16];
        rb.copy_from_slice(&key[..16]);
        let r = u128::from_le_bytes(rb) & 0x0fff_fffc_0fff_fffc_0fff_fffc_0fff_ffff;
        let mut sb = [0u8; 16];
        sb.copy_from_slice(&key[16..]);
        let p = Poly1305 {
            r: [(r as u64) & M26, ((r >> 26) as u64) & M26, ((r >> 52) as u64) & M26, ((r >> 78) as u64) & M26, ((r >> 104) as u64) & M26],
            h: [0; 5],
            s: u128::from_le_bytes(sb),
            buf: [0; 16],
            n: 0,
        };
        wipe(&mut rb);
        wipe(&mut sb);
        p
    }

    /// Un bloque de 16 bytes; `hibit` es 1 en los bloques completos (el byte 0x01 tras los 16).
    fn block(&mut self, m: &[u8; 16], hibit: u64) {
        let m = u128::from_le_bytes(*m);
        let [r0, r1, r2, r3, r4] = self.r;
        let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
        let h = &mut self.h;
        let h0 = h[0] + ((m as u64) & M26);
        let h1 = h[1] + (((m >> 26) as u64) & M26);
        let h2 = h[2] + (((m >> 52) as u64) & M26);
        let h3 = h[3] + (((m >> 78) as u64) & M26);
        let h4 = h[4] + ((m >> 104) as u64) + (hibit << 24);
        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;
        d1 += d0 >> 26;
        d2 += d1 >> 26;
        d3 += d2 >> 26;
        d4 += d3 >> 26;
        let mut n0 = (d0 & M26) + (d4 >> 26) * 5;
        let n1 = (d1 & M26) + (n0 >> 26);
        n0 &= M26;
        *h = [n0, n1, d2 & M26, d3 & M26, d4 & M26];
    }

    pub fn update(&mut self, mut data: &[u8]) {
        if self.n > 0 {
            let take = (16 - self.n).min(data.len());
            self.buf[self.n..self.n + take].copy_from_slice(&data[..take]);
            self.n += take;
            data = &data[take..];
            if self.n < 16 {
                return;
            }
            let b = self.buf;
            self.block(&b, 1);
            self.n = 0;
        }
        let (blocks, rest) = data.as_chunks::<16>();
        for b in blocks {
            self.block(b, 1);
        }
        self.buf[..rest.len()].copy_from_slice(rest);
        self.n = rest.len();
    }

    pub fn finish(mut self) -> [u8; 16] {
        if self.n > 0 {
            let mut b = [0u8; 16];
            b[..self.n].copy_from_slice(&self.buf[..self.n]);
            b[self.n] = 1;
            self.block(&b, 0);
        }
        // Acarreo completo.
        let mut h = self.h;
        let mut c;
        c = h[1] >> 26;
        h[1] &= M26;
        h[2] += c;
        c = h[2] >> 26;
        h[2] &= M26;
        h[3] += c;
        c = h[3] >> 26;
        h[3] &= M26;
        h[4] += c;
        c = h[4] >> 26;
        h[4] &= M26;
        h[0] += c * 5;
        c = h[0] >> 26;
        h[0] &= M26;
        h[1] += c;
        // g = h + 5 - 2^130: si no hay prestamo, h >= p y el resultado es g.
        let mut g = [0u64; 5];
        g[0] = h[0] + 5;
        c = g[0] >> 26;
        g[0] &= M26;
        g[1] = h[1] + c;
        c = g[1] >> 26;
        g[1] &= M26;
        g[2] = h[2] + c;
        c = g[2] >> 26;
        g[2] &= M26;
        g[3] = h[3] + c;
        c = g[3] >> 26;
        g[3] &= M26;
        g[4] = (h[4] + c).wrapping_sub(1 << 26);
        let keep_g = (g[4] >> 63).wrapping_sub(1);
        for i in 0..5 {
            h[i] = (h[i] & !keep_g) | (g[i] & keep_g & M26);
        }
        let acc = (h[0] as u128) | ((h[1] as u128) << 26) | ((h[2] as u128) << 52) | ((h[3] as u128) << 78) | ((h[4] as u128) << 104);
        let tag = acc.wrapping_add(self.s).to_le_bytes();
        self.h = [0; 5];
        self.r = [0; 5];
        self.s = 0;
        std::hint::black_box((&mut self.h, &mut self.r, &mut self.s));
        tag
    }
}

/// Clave de una operacion: el primer bloque de ChaCha20 con el contador a cero (RFC 8439, 2.6).
fn one_time_key(key: &[u8; 32], nonce: &[u8; 12]) -> Poly1305 {
    let mut b = chacha20_block(key, 0, nonce);
    let mut k = [0u8; 32];
    k.copy_from_slice(&b[..32]);
    let p = Poly1305::new(&k);
    wipe(&mut b);
    wipe(&mut k);
    p
}

fn mac(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], ct: &[u8]) -> [u8; 16] {
    let mut p = one_time_key(key, nonce);
    let zeros = [0u8; 16];
    p.update(aad);
    p.update(&zeros[..(16 - aad.len() % 16) % 16]);
    p.update(ct);
    p.update(&zeros[..(16 - ct.len() % 16) % 16]);
    p.update(&(aad.len() as u64).to_le_bytes());
    p.update(&(ct.len() as u64).to_le_bytes());
    p.finish()
}

/// Clave de ChaCha20-Poly1305 (se borra al soltarse).
pub struct ChaCha20Poly1305 {
    key: [u8; 32],
}

impl ChaCha20Poly1305 {
    pub fn new(key: &[u8; 32]) -> ChaCha20Poly1305 {
        ChaCha20Poly1305 { key: *key }
    }

    /// Cifra `data` en su sitio y devuelve la etiqueta. `None` si pasa de [`MAX_INPUT`].
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> Option<[u8; 16]> {
        if data.len() as u64 > MAX_INPUT {
            return None;
        }
        chacha20_xor(&self.key, 1, nonce, data);
        Some(mac(&self.key, nonce, aad, data))
    }

    /// Comprueba la etiqueta y, si es buena, descifra `data` en su sitio. Si no, `data` queda como
    /// estaba y devuelve `false`.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> bool {
        if data.len() as u64 > MAX_INPUT {
            return false;
        }
        let t = mac(&self.key, nonce, aad, data);
        if !ct_eq(&t, tag) {
            return false;
        }
        chacha20_xor(&self.key, 1, nonce, data);
        true
    }
}

impl Drop for ChaCha20Poly1305 {
    fn drop(&mut self) {
        wipe(&mut self.key);
    }
}
