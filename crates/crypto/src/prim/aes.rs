//! Cifrado de bloque AES (FIPS 197) propio, en Rust seguro y en tiempo constante: bitsliced, cuatro
//! bloques a la vez. Cifrar (CTR, GCM, AES-KW) y descifrar (CBC y AES-KW de WebCrypto).
//!
//! Representacion: los 64 bytes de cuatro bloques se reparten en ocho palabras de 64 bits, una por
//! bit (`q[b]` lleva el bit `b` de cada byte). El byte `p` del bloque `k` es el bit `4 * p + k`, asi
//! que cada byte del estado ocupa un nibble y la columna `c` los bits `16 * c .. 16 * c + 16`.
//! SubBytes es el circuito de Boyar y Peralta ("A depth-16 circuit for the AES S-box", 2011: 113
//! puertas XOR/XNOR/AND); ShiftRows y MixColumns son rotaciones con mascaras. Sin tablas ni ramas
//! que dependan de la clave o de los datos.

use crate::wipe;

/// Estado bitsliced de cuatro bloques.
type State = [u64; 8];

/// S-box de AES sobre los ocho planos a la vez. `u[0]` es el bit mas significativo, como en el
/// articulo; las entradas y salidas se reordenan en [`sub_bytes`].
fn sbox(u: [u64; 8]) -> [u64; 8] {
    let [u0, u1, u2, u3, u4, u5, u6, u7] = u;
    // Capa lineal de entrada.
    let t1 = u0 ^ u3;
    let t2 = u0 ^ u5;
    let t3 = u0 ^ u6;
    let t4 = u3 ^ u5;
    let t5 = u4 ^ u6;
    let t6 = t1 ^ t5;
    let t7 = u1 ^ u2;
    let t8 = u7 ^ t6;
    let t9 = u7 ^ t7;
    let t10 = t6 ^ t7;
    let t11 = u1 ^ u5;
    let t12 = u2 ^ u5;
    let t13 = t3 ^ t4;
    let t14 = t6 ^ t11;
    let t15 = t5 ^ t11;
    let t16 = t5 ^ t12;
    let t17 = t9 ^ t16;
    let t18 = u3 ^ u7;
    let t19 = t7 ^ t18;
    let t20 = t1 ^ t19;
    let t21 = u6 ^ u7;
    let t22 = t7 ^ t21;
    let t23 = t2 ^ t22;
    let t24 = t2 ^ t10;
    let t25 = t20 ^ t17;
    let t26 = t3 ^ t16;
    let t27 = t1 ^ t12;
    // Inversion en GF(2^8) (parte no lineal).
    let m1 = t13 & t6;
    let m2 = t23 & t8;
    let m3 = t14 ^ m1;
    let m4 = t19 & u7;
    let m5 = m4 ^ m1;
    let m6 = t3 & t16;
    let m7 = t22 & t9;
    let m8 = t26 ^ m6;
    let m9 = t20 & t17;
    let m10 = m9 ^ m6;
    let m11 = t1 & t15;
    let m12 = t4 & t27;
    let m13 = m12 ^ m11;
    let m14 = t2 & t10;
    let m15 = m14 ^ m11;
    let m16 = m3 ^ m2;
    let m17 = m5 ^ t24;
    let m18 = m8 ^ m7;
    let m19 = m10 ^ m15;
    let m20 = m16 ^ m13;
    let m21 = m17 ^ m15;
    let m22 = m18 ^ m13;
    let m23 = m19 ^ t25;
    let m24 = m22 ^ m23;
    let m25 = m22 & m20;
    let m26 = m21 ^ m25;
    let m27 = m20 ^ m21;
    let m28 = m23 ^ m25;
    let m29 = m28 & m27;
    let m30 = m26 & m24;
    let m31 = m20 & m23;
    let m32 = m27 & m31;
    let m33 = m27 ^ m25;
    let m34 = m21 & m22;
    let m35 = m24 & m34;
    let m36 = m24 ^ m25;
    let m37 = m21 ^ m29;
    let m38 = m32 ^ m33;
    let m39 = m23 ^ m30;
    let m40 = m35 ^ m36;
    let m41 = m38 ^ m40;
    let m42 = m37 ^ m39;
    let m43 = m37 ^ m38;
    let m44 = m39 ^ m40;
    let m45 = m42 ^ m41;
    let m46 = m44 & t6;
    let m47 = m40 & t8;
    let m48 = m39 & u7;
    let m49 = m43 & t16;
    let m50 = m38 & t9;
    let m51 = m37 & t17;
    let m52 = m42 & t15;
    let m53 = m45 & t27;
    let m54 = m41 & t10;
    let m55 = m44 & t13;
    let m56 = m40 & t23;
    let m57 = m39 & t19;
    let m58 = m43 & t3;
    let m59 = m38 & t22;
    let m60 = m37 & t20;
    let m61 = m42 & t1;
    let m62 = m45 & t4;
    let m63 = m41 & t2;
    // Capa lineal de salida (con la constante afin 0x63 en los XNOR).
    let l0 = m61 ^ m62;
    let l1 = m50 ^ m56;
    let l2 = m46 ^ m48;
    let l3 = m47 ^ m55;
    let l4 = m54 ^ m58;
    let l5 = m49 ^ m61;
    let l6 = m62 ^ l5;
    let l7 = m46 ^ l3;
    let l8 = m51 ^ m59;
    let l9 = m52 ^ m53;
    let l10 = m53 ^ l4;
    let l11 = m60 ^ l2;
    let l12 = m48 ^ m51;
    let l13 = m50 ^ l0;
    let l14 = m52 ^ m61;
    let l15 = m55 ^ l1;
    let l16 = m56 ^ l0;
    let l17 = m57 ^ l1;
    let l18 = m58 ^ l8;
    let l19 = m63 ^ l4;
    let l20 = l0 ^ l1;
    let l21 = l1 ^ l7;
    let l22 = l3 ^ l12;
    let l23 = l18 ^ l2;
    let l24 = l15 ^ l9;
    let l25 = l6 ^ l10;
    let l26 = l7 ^ l9;
    let l27 = l8 ^ l10;
    let l28 = l11 ^ l14;
    let l29 = l11 ^ l17;
    [l6 ^ l24, !(l16 ^ l26), !(l19 ^ l28), l6 ^ l21, l20 ^ l22, l25 ^ l29, !(l13 ^ l27), !(l6 ^ l23)]
}

/// SubBytes sobre el estado (`q[b]` = bit `b`, el 0 el menos significativo).
fn sub_bytes(q: &mut State) {
    let s = sbox([q[7], q[6], q[5], q[4], q[3], q[2], q[1], q[0]]);
    *q = [s[7], s[6], s[5], s[4], s[3], s[2], s[1], s[0]];
}

/// Mascara de la fila 0 (nibble 0 de cada columna de 16 bits).
const ROW0: u64 = 0x000F_000F_000F_000F;

fn shift_rows(q: &mut State) {
    for x in q.iter_mut() {
        let v = *x;
        // Fila `r`: la columna `c + r` pasa a la `c`, es decir, rotar `16 * r` bits a la derecha.
        *x = (v & ROW0) | (v & (ROW0 << 4)).rotate_right(16) | (v & (ROW0 << 8)).rotate_right(32) | (v & (ROW0 << 12)).rotate_right(48);
    }
}

/// Fila `r + 1` de cada columna a la posicion de la fila `r` (rotacion de nibbles dentro de cada
/// grupo de 16 bits).
fn rot_row1(x: u64) -> u64 {
    ((x >> 4) & 0x0FFF_0FFF_0FFF_0FFF) | ((x << 12) & 0xF000_F000_F000_F000)
}

fn rot_row2(x: u64) -> u64 {
    ((x >> 8) & 0x00FF_00FF_00FF_00FF) | ((x << 8) & 0xFF00_FF00_FF00_FF00)
}

/// MixColumns: `s'_r = 2 (s_r ^ s_{r+1}) ^ s_{r+1} ^ s_{r+2} ^ s_{r+3}`.
fn mix_columns(q: &mut State) {
    let r1: State = q.map(rot_row1);
    let mut t = [0u64; 8];
    let mut rest = [0u64; 8];
    for b in 0..8 {
        t[b] = q[b] ^ r1[b];
        rest[b] = r1[b] ^ rot_row2(q[b] ^ r1[b]);
    }
    let x2 = xtime(&t);
    for b in 0..8 {
        q[b] = x2[b] ^ rest[b];
    }
}

/// Multiplicar por x modulo x^8 + x^4 + x^3 + x + 1, sobre los planos.
fn xtime(t: &State) -> State {
    let hi = t[7];
    [hi, t[0] ^ hi, t[1], t[2] ^ hi, t[3] ^ hi, t[4], t[5], t[6]]
}

/// Parte lineal inversa de la transformacion afin de la S-box: `b' = rotl(b, 1) ^ rotl(b, 3) ^
/// rotl(b, 6)` sobre los planos (el plano `i` toma los bits `i - 1`, `i - 3` e `i - 6`).
fn inv_linear(q: &State) -> State {
    let mut n = [0u64; 8];
    for i in 0..8 {
        n[i] = q[(i + 7) % 8] ^ q[(i + 5) % 8] ^ q[(i + 2) % 8];
    }
    n
}

/// XOR con 0x63 (bits 0, 1, 5 y 6).
fn xor_63(q: &mut State) {
    for b in [0, 1, 5, 6] {
        q[b] = !q[b];
    }
}

/// InvSubBytes con el mismo circuito: si `S(x) = L(x^-1) ^ 63`, entonces
/// `S^-1(y) = L^-1(S(L^-1(y ^ 63)) ^ 63)`.
fn inv_sub_bytes(q: &mut State) {
    xor_63(q);
    *q = inv_linear(q);
    sub_bytes(q);
    xor_63(q);
    *q = inv_linear(q);
}

fn inv_shift_rows(q: &mut State) {
    for x in q.iter_mut() {
        let v = *x;
        *x = (v & ROW0) | (v & (ROW0 << 4)).rotate_left(16) | (v & (ROW0 << 8)).rotate_left(32) | (v & (ROW0 << 12)).rotate_left(48);
    }
}

/// InvMixColumns como MixColumns tras multiplicar por `(05 00 04 00)`: `s'_r = s_r ^ x^2 (s_r ^
/// s_{r+2})`.
fn inv_mix_columns(q: &mut State) {
    let mut t = [0u64; 8];
    for b in 0..8 {
        t[b] = q[b] ^ rot_row2(q[b]);
    }
    let u = xtime(&xtime(&t));
    for b in 0..8 {
        q[b] ^= u[b];
    }
    mix_columns(q);
}

/// Traspone una matriz de 8x8 bits: el bit `c` del byte `r` pasa al bit `r` del byte `c`.
fn transpose8(mut x: u64) -> u64 {
    let t = (x ^ (x >> 7)) & 0x00AA_00AA_00AA_00AA;
    x ^= t ^ (t << 7);
    let t = (x ^ (x >> 14)) & 0x0000_CCCC_0000_CCCC;
    x ^= t ^ (t << 14);
    let t = (x ^ (x >> 28)) & 0x0000_0000_F0F0_F0F0;
    x ^ t ^ (t << 28)
}

/// Cuatro bloques (64 bytes) a estado bitsliced.
fn pack(blocks: &[u8; 64]) -> State {
    // Byte `j = 4 * p + k` del orden bitsliced: byte `p` del bloque `k`.
    let mut ordered = [0u8; 64];
    for k in 0..4 {
        for p in 0..16 {
            ordered[4 * p + k] = blocks[16 * k + p];
        }
    }
    let mut q = [0u64; 8];
    for (i, w) in ordered.as_chunks::<8>().0.iter().enumerate() {
        let t = transpose8(u64::from_le_bytes(*w)).to_le_bytes();
        for b in 0..8 {
            q[b] |= (t[b] as u64) << (8 * i);
        }
    }
    wipe(&mut ordered);
    q
}

fn unpack(q: &State, blocks: &mut [u8; 64]) {
    let mut ordered = [0u8; 64];
    for i in 0..8 {
        let mut w = [0u8; 8];
        for b in 0..8 {
            w[b] = (q[b] >> (8 * i)) as u8;
        }
        ordered[8 * i..8 * i + 8].copy_from_slice(&transpose8(u64::from_le_bytes(w)).to_le_bytes());
    }
    for k in 0..4 {
        for p in 0..16 {
            blocks[16 * k + p] = ordered[4 * p + k];
        }
    }
    wipe(&mut ordered);
}

/// S-box de una palabra de 4 bytes (expansion de clave), por el mismo circuito.
fn sub_word(w: [u8; 4]) -> [u8; 4] {
    let mut b = [0u8; 64];
    b[..4].copy_from_slice(&w);
    let mut q = pack(&b);
    sub_bytes(&mut q);
    unpack(&q, &mut b);
    let out = [b[0], b[1], b[2], b[3]];
    wipe(&mut b);
    q.fill(0);
    std::hint::black_box(&mut q);
    out
}

/// Constantes de ronda de la expansion de clave.
const RCON: [u8; 10] = [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80, 0x1b, 0x36];

/// Clave AES (128, 192 o 256 bits) expandida, con cada subclave repetida en los cuatro bloques.
pub struct Aes {
    round_keys: Vec<State>,
}

impl Aes {
    /// `None` si la clave no mide 16, 24 o 32 bytes.
    pub fn new(key: &[u8]) -> Option<Aes> {
        let nk = match key.len() {
            16 | 24 | 32 => key.len() / 4,
            _ => return None,
        };
        let rounds = nk + 6;
        let total = 4 * (rounds + 1);
        // En la pila y de tamano fijo (60 palabras para AES-256): sin realojar, que dejaria copias
        // de la clave en memoria liberada.
        let mut w = [[0u8; 4]; 60];
        w[..nk].copy_from_slice(key.as_chunks::<4>().0);
        for i in nk..total {
            let mut t = w[i - 1];
            if i % nk == 0 {
                t = sub_word([t[1], t[2], t[3], t[0]]);
                t[0] ^= RCON[i / nk - 1];
            } else if nk > 6 && i % nk == 4 {
                t = sub_word(t);
            }
            let p = w[i - nk];
            w[i] = [p[0] ^ t[0], p[1] ^ t[1], p[2] ^ t[2], p[3] ^ t[3]];
        }
        let mut round_keys = Vec::with_capacity(rounds + 1);
        let mut rk = [0u8; 64];
        for r in 0..=rounds {
            for k in 0..4 {
                for c in 0..4 {
                    rk[16 * k + 4 * c..16 * k + 4 * c + 4].copy_from_slice(&w[4 * r + c]);
                }
            }
            round_keys.push(pack(&rk));
        }
        wipe(&mut rk);
        for x in w.iter_mut() {
            wipe(x);
        }
        Some(Aes { round_keys })
    }

    /// Cifra cuatro bloques en el estado.
    fn encrypt4(&self, q: &mut State) {
        let last = self.round_keys.len() - 1;
        for (x, k) in q.iter_mut().zip(&self.round_keys[0]) {
            *x ^= k;
        }
        for rk in &self.round_keys[1..last] {
            sub_bytes(q);
            shift_rows(q);
            mix_columns(q);
            for (x, k) in q.iter_mut().zip(rk) {
                *x ^= k;
            }
        }
        sub_bytes(q);
        shift_rows(q);
        for (x, k) in q.iter_mut().zip(&self.round_keys[last]) {
            *x ^= k;
        }
    }

    /// Descifra cuatro bloques en el estado (cifrado inverso de FIPS 197, 5.3).
    fn decrypt4(&self, q: &mut State) {
        let last = self.round_keys.len() - 1;
        for (x, k) in q.iter_mut().zip(&self.round_keys[last]) {
            *x ^= k;
        }
        for rk in self.round_keys[1..last].iter().rev() {
            inv_shift_rows(q);
            inv_sub_bytes(q);
            for (x, k) in q.iter_mut().zip(rk) {
                *x ^= k;
            }
            inv_mix_columns(q);
        }
        inv_shift_rows(q);
        inv_sub_bytes(q);
        for (x, k) in q.iter_mut().zip(&self.round_keys[0]) {
            *x ^= k;
        }
    }

    /// Cifra en el sitio `data`, de longitud multiplo de 16 (`false` y sin tocar nada si no).
    pub fn encrypt_blocks(&self, data: &mut [u8]) -> bool {
        self.blocks(data, Aes::encrypt4)
    }

    /// Descifra en el sitio `data`, de longitud multiplo de 16 (`false` y sin tocar nada si no).
    pub fn decrypt_blocks(&self, data: &mut [u8]) -> bool {
        self.blocks(data, Aes::decrypt4)
    }

    fn blocks(&self, data: &mut [u8], op: fn(&Aes, &mut State)) -> bool {
        if !data.len().is_multiple_of(16) {
            return false;
        }
        let mut buf = [0u8; 64];
        for chunk in data.chunks_mut(64) {
            buf[..chunk.len()].copy_from_slice(chunk);
            let mut q = pack(&buf);
            op(self, &mut q);
            unpack(&q, &mut buf);
            chunk.copy_from_slice(&buf[..chunk.len()]);
            q.fill(0);
            std::hint::black_box(&mut q);
        }
        wipe(&mut buf);
        true
    }
}

impl Drop for Aes {
    fn drop(&mut self) {
        for k in self.round_keys.iter_mut() {
            k.fill(0);
        }
        std::hint::black_box(&mut self.round_keys);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// S-box de referencia calculada por su definicion (inverso en GF(2^8) y transformacion afin),
    /// sin tablas copiadas.
    fn reference_sbox(x: u8) -> u8 {
        fn mul(mut a: u8, mut b: u8) -> u8 {
            let mut r = 0;
            while b != 0 {
                if b & 1 != 0 {
                    r ^= a;
                }
                a = (a << 1) ^ if a & 0x80 != 0 { 0x1b } else { 0 };
                b >>= 1;
            }
            r
        }
        let inv = (1..=255u8).find(|&y| mul(x, y) == 1).unwrap_or(0);
        inv ^ inv.rotate_left(1) ^ inv.rotate_left(2) ^ inv.rotate_left(3) ^ inv.rotate_left(4) ^ 0x63
    }

    #[test]
    fn sbox_completa() {
        let mut b = [0u8; 64];
        for hi in 0..4 {
            for (i, x) in b.iter_mut().enumerate() {
                *x = (64 * hi + i) as u8;
            }
            let mut q = pack(&b);
            sub_bytes(&mut q);
            let mut out = [0u8; 64];
            unpack(&q, &mut out);
            for i in 0..64 {
                assert_eq!(out[i], reference_sbox(b[i]), "S({:02x})", b[i]);
            }
        }
    }

    #[test]
    fn sbox_inversa_completa() {
        let mut b = [0u8; 64];
        for hi in 0..4 {
            for (i, x) in b.iter_mut().enumerate() {
                *x = reference_sbox((64 * hi + i) as u8);
            }
            let mut q = pack(&b);
            inv_sub_bytes(&mut q);
            let mut out = [0u8; 64];
            unpack(&q, &mut out);
            for i in 0..64 {
                assert_eq!(out[i], (64 * hi + i) as u8, "S^-1({:02x})", b[i]);
            }
        }
    }

    #[test]
    fn empaquetado_ida_y_vuelta() {
        let mut b = [0u8; 64];
        for (i, x) in b.iter_mut().enumerate() {
            *x = (i as u8).wrapping_mul(37) ^ 0x5a;
        }
        let mut out = [0u8; 64];
        unpack(&pack(&b), &mut out);
        assert_eq!(out, b);
    }

    /// FIPS 197, apendice C (vectores de ejemplo de AES-128, AES-192 y AES-256).
    #[test]
    fn fips197_apendice_c() {
        let pt = hex("00112233445566778899aabbccddeeff");
        for (key, ct) in [
            ("000102030405060708090a0b0c0d0e0f", "69c4e0d86a7b0430d8cdb78070b4c55a"),
            ("000102030405060708090a0b0c0d0e0f1011121314151617", "dda97ca4864cdfe06eaf70a0ec0d7191"),
            ("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f", "8ea2b7ca516745bfeafc49904b496089"),
        ] {
            let aes = Aes::new(&hex(key)).unwrap();
            let mut b = pt.clone();
            assert!(aes.encrypt_blocks(&mut b));
            assert_eq!(b, hex(ct), "clave {key}");
            // El mismo apendice da el cifrado inverso.
            assert!(aes.decrypt_blocks(&mut b));
            assert_eq!(b, pt, "descifrar con {key}");
        }
    }

    /// NIST SP 800-38A, F.1.1, F.1.3 y F.1.5 (ECB) y F.5.1 (CTR con AES-128).
    #[test]
    fn sp800_38a() {
        let pt = hex(concat!(
            "6bc1bee22e409f96e93d7e117393172a",
            "ae2d8a571e03ac9c9eb76fac45af8e51",
            "30c81c46a35ce411e5fbc1191a0a52ef",
            "f69f2445df4f9b17ad2b417be66c3710"
        ));
        for (key, ct) in [
            // SP 800-38A F.1.1 (ECB-AES128.Encrypt).
            (
                "2b7e151628aed2a6abf7158809cf4f3c",
                "3ad77bb40d7a3660a89ecaf32466ef97f5d3d58503b9699de785895a96fdbaaf43b1cd7f598ece23881b00e3ed0306887b0c785e27e8ad3f8223207104725dd4",
            ),
            // SP 800-38A F.1.3 (ECB-AES192.Encrypt).
            (
                "8e73b0f7da0e6452c810f32b809079e562f8ead2522c6b7b",
                "bd334f1d6e45f25ff712a214571fa5cc974104846d0ad3ad7734ecb3ecee4eefef7afd2270e2e60adce0ba2face6444e9a4b41ba738d6c72fb16691603c18e0e",
            ),
            // SP 800-38A F.1.5 (ECB-AES256.Encrypt).
            (
                "603deb1015ca71be2b73aef0857d77811f352c073b6108d72d9810a30914dff4",
                "f3eed1bdb5d2a03c064b5a7e3db181f8591ccb10d410ed26dc5ba74a31362870b6ed21b99ca6f4f9f153e7b1beafed1d23304b7a39f9f3ff067d8d8f9e24ecc7",
            ),
        ] {
            let aes = Aes::new(&hex(key)).unwrap();
            let mut b = pt.clone();
            assert!(aes.encrypt_blocks(&mut b));
            assert_eq!(b, hex(ct), "ECB {key}");
            // F.1.2, F.1.4 y F.1.6 (ECB-AES*.Decrypt) son los mismos pares al reves.
            assert!(aes.decrypt_blocks(&mut b));
            assert_eq!(b, pt, "ECB descifrar {key}");
            // Bloque a bloque, el mismo resultado (los cuatro carriles son independientes).
            for (i, c) in pt.chunks(16).enumerate() {
                let mut one = c.to_vec();
                aes.encrypt_blocks(&mut one);
                assert_eq!(one, hex(ct)[16 * i..16 * i + 16]);
            }
        }
        // SP 800-38A F.5.1 (CTR-AES128.Encrypt). El flujo es el cifrado de los contadores f0f1...feff, f0f1...ff00, ...
        let aes = Aes::new(&hex("2b7e151628aed2a6abf7158809cf4f3c")).unwrap();
        let mut ctrs = Vec::new();
        for i in 0..4u8 {
            let mut c = hex("f0f1f2f3f4f5f6f7f8f9fafbfcfdfeff");
            let (lo, carry) = c[15].overflowing_add(i);
            c[15] = lo;
            c[14] += carry as u8;
            ctrs.extend_from_slice(&c);
        }
        aes.encrypt_blocks(&mut ctrs);
        let ct: Vec<u8> = pt.iter().zip(&ctrs).map(|(a, b)| a ^ b).collect();
        assert_eq!(ct, hex("874d6191b620e3261bef6864990db6ce9806f66b7970fdff8617187bb9fffdff5ae4df3edbd5d35e5b4f09020db03eab1e031dda2fbe03d1792170a0f3009cee"));
    }

    #[test]
    fn longitudes() {
        assert!(Aes::new(&[0; 15]).is_none());
        assert!(Aes::new(&[0; 20]).is_none());
        let aes = Aes::new(&[0; 16]).unwrap();
        let mut b = [0u8; 17];
        assert!(!aes.encrypt_blocks(&mut b));
        assert_eq!(b, [0; 17]);
    }
}
