//! AES-GCM (NIST SP 800-38D) con IV de 96 bits, todo propio y en Rust seguro: el cifrado de bloque
//! bitsliced de [`super::aes`], el contador y GHASH.
//!
//! GHASH en tiempo constante: la multiplicacion sin acarreo se hace con productos enteros de bits
//! espaciados (cuatro clases de bits con huecos, de modo que los acarreos caen en otras clases y se
//! descartan con una mascara) y Karatsuba; la reduccion modulo `x^128 + x^7 + x^2 + x + 1` solo
//! desplaza y hace XOR. Sin tablas ni ramas que dependan de la clave o de los datos.

use super::aes::Aes;
use crate::{Error, ct_eq, wipe};

/// Mayor entrada de una operacion: el contador de 32 bits da `2^32 - 2` bloques.
pub const MAX_INPUT: u64 = ((1u64 << 32) - 2) * 16;
/// Bloques de flujo que se cifran de una vez.
const BATCH: usize = 1024;

/// Producto sin acarreo de 32 x 32 bits.
fn clmul32(a: u32, b: u32) -> u64 {
    let (a, b) = (a as u64, b as u64);
    let m = [0x1111_1111u64, 0x2222_2222, 0x4444_4444, 0x8888_8888];
    let a0 = a & m[0];
    let a1 = a & m[1];
    let a2 = a & m[2];
    let a3 = a & m[3];
    let b0 = b & m[0];
    let b1 = b & m[1];
    let b2 = b & m[2];
    let b3 = b & m[3];
    let z0 = (a0 * b0) ^ (a1 * b3) ^ (a2 * b2) ^ (a3 * b1);
    let z1 = (a0 * b1) ^ (a1 * b0) ^ (a2 * b3) ^ (a3 * b2);
    let z2 = (a0 * b2) ^ (a1 * b1) ^ (a2 * b0) ^ (a3 * b3);
    let z3 = (a0 * b3) ^ (a1 * b2) ^ (a2 * b1) ^ (a3 * b0);
    (z0 & 0x1111_1111_1111_1111) | (z1 & 0x2222_2222_2222_2222) | (z2 & 0x4444_4444_4444_4444) | (z3 & 0x8888_8888_8888_8888)
}

/// Producto sin acarreo de 64 x 64 bits (Karatsuba sobre mitades de 32).
fn clmul64(a: u64, b: u64) -> u128 {
    let (a0, a1) = (a as u32, (a >> 32) as u32);
    let (b0, b1) = (b as u32, (b >> 32) as u32);
    let lo = clmul32(a0, b0);
    let hi = clmul32(a1, b1);
    let mid = clmul32(a0 ^ a1, b0 ^ b1) ^ lo ^ hi;
    ((hi as u128) << 64) ^ ((mid as u128) << 32) ^ (lo as u128)
}

/// Producto en GF(2^128) con los polinomios en orden natural (bit `i` = coeficiente de `x^i`).
fn gf_mul(a: u128, b: u128) -> u128 {
    let (a0, a1) = (a as u64, (a >> 64) as u64);
    let (b0, b1) = (b as u64, (b >> 64) as u64);
    let lo = clmul64(a0, b0);
    let hi = clmul64(a1, b1);
    let mid = clmul64(a0 ^ a1, b0 ^ b1) ^ lo ^ hi;
    let low = lo ^ (mid << 64);
    let high = hi ^ (mid >> 64);
    // x^128 = x^7 + x^2 + x + 1; lo que desborda de `high * (x^7 + x^2 + x + 1)` se pliega otra vez.
    let over = (high >> 127) ^ (high >> 126) ^ (high >> 121);
    low ^ high ^ (high << 1) ^ (high << 2) ^ (high << 7) ^ over ^ (over << 1) ^ (over << 2) ^ (over << 7)
}

/// Bloque de GCM a polinomio: GCM numera los bits al reves (el primero es `x^0`).
fn to_poly(b: &[u8; 16]) -> u128 {
    u128::from_be_bytes(*b).reverse_bits()
}

fn from_poly(p: u128) -> [u8; 16] {
    p.reverse_bits().to_be_bytes()
}

struct Ghash {
    h: u128,
    y: u128,
}

impl Ghash {
    /// Anade `data` rellenando con ceros hasta un bloque.
    fn update_padded(&mut self, data: &[u8]) {
        for c in data.chunks(16) {
            let mut b = [0u8; 16];
            b[..c.len()].copy_from_slice(c);
            self.y = gf_mul(self.y ^ to_poly(&b), self.h);
        }
    }

    fn finish(mut self, aad_len: usize, ct_len: usize) -> [u8; 16] {
        let mut b = [0u8; 16];
        b[..8].copy_from_slice(&((aad_len as u64) * 8).to_be_bytes());
        b[8..].copy_from_slice(&((ct_len as u64) * 8).to_be_bytes());
        self.y = gf_mul(self.y ^ to_poly(&b), self.h);
        let out = from_poly(self.y);
        self.y = 0;
        self.h = 0;
        std::hint::black_box((&mut self.y, &mut self.h));
        out
    }
}

/// Clave de AES-GCM preparada para muchas operaciones.
pub struct AesGcm {
    aes: Aes,
    /// `H = E(0^128)` como polinomio.
    h: u128,
}

impl AesGcm {
    /// Clave de 128 o 256 bits (las de TLS).
    pub fn new(key: &[u8]) -> Result<AesGcm, Error> {
        if !matches!(key.len(), 16 | 32) {
            return Err(Error::Data("AES-GCM key must be 128 or 256 bits"));
        }
        AesGcm::with_any_key(key)
    }

    /// Clave de 128, 192 o 256 bits (WebCrypto admite tambien 192).
    pub fn with_any_key(key: &[u8]) -> Result<AesGcm, Error> {
        let aes = Aes::new(key).ok_or(Error::Data("AES-GCM key must be 128, 192 or 256 bits"))?;
        let mut hb = [0u8; 16];
        aes.encrypt_blocks(&mut hb);
        let h = to_poly(&hb);
        wipe(&mut hb);
        Ok(AesGcm { aes, h })
    }

    /// Bloque contador inicial `J0` (SP 800-38D, 7.1): `IV || 0^31 || 1` con 96 bits, y si no
    /// `GHASH(IV || relleno || 0^64 || [len(IV)]_64)`.
    fn j0(&self, iv: &[u8]) -> [u8; 16] {
        if iv.len() == 12 {
            let mut j = [0u8; 16];
            j[..12].copy_from_slice(iv);
            j[15] = 1;
            return j;
        }
        let mut g = Ghash { h: self.h, y: 0 };
        g.update_padded(iv);
        g.finish(0, iv.len())
    }

    /// Aplica el flujo de contador desde `inc32(J0)` a `data` y devuelve `E(J0)`.
    fn ctr(&self, j0: &[u8; 16], data: &mut [u8]) -> [u8; 16] {
        let prefix = &j0[..12];
        let mut counter = u32::from_be_bytes([j0[12], j0[13], j0[14], j0[15]]);
        let mut ej0 = [0u8; 16];
        let mut first = true;
        let mut pos = 0;
        let mut ctrs = Vec::with_capacity(16 * BATCH.min(data.len() / 16 + 2));
        loop {
            ctrs.clear();
            if first {
                ctrs.extend_from_slice(j0);
            }
            let need = (data.len() - pos).div_ceil(16).min(BATCH);
            for _ in 0..need {
                counter = counter.wrapping_add(1);
                ctrs.extend_from_slice(prefix);
                ctrs.extend_from_slice(&counter.to_be_bytes());
            }
            if ctrs.is_empty() {
                break;
            }
            self.aes.encrypt_blocks(&mut ctrs);
            let mut k = &ctrs[..];
            if first {
                ej0.copy_from_slice(&k[..16]);
                k = &k[16..];
                first = false;
            }
            let n = k.len().min(data.len() - pos);
            for (d, x) in data[pos..pos + n].iter_mut().zip(k) {
                *d ^= x;
            }
            pos += n;
            if pos >= data.len() {
                break;
            }
        }
        // El flujo de clave se queda en `ctrs`.
        wipe(&mut ctrs);
        ej0
    }

    fn tag(&self, ej0: &[u8; 16], aad: &[u8], ct: &[u8]) -> [u8; 16] {
        let mut g = Ghash { h: self.h, y: 0 };
        g.update_padded(aad);
        g.update_padded(ct);
        let mut t = g.finish(aad.len(), ct.len());
        for (a, b) in t.iter_mut().zip(ej0) {
            *a ^= b;
        }
        t
    }

    /// Cifra `data` en su sitio y devuelve la etiqueta de 16 bytes.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> Result<[u8; 16], Error> {
        self.seal_iv(nonce, aad, data)
    }

    /// Como [`AesGcm::seal`] con un IV de cualquier longitud no nula.
    pub fn seal_iv(&self, iv: &[u8], aad: &[u8], data: &mut [u8]) -> Result<[u8; 16], Error> {
        if data.len() as u64 > MAX_INPUT {
            return Err(Error::Operation("AES-GCM input too long"));
        }
        if iv.is_empty() {
            return Err(Error::Operation("AES-GCM IV must not be empty"));
        }
        let mut j0 = self.j0(iv);
        let mut ej0 = self.ctr(&j0, data);
        let t = self.tag(&ej0, aad, data);
        wipe(&mut ej0);
        wipe(&mut j0);
        Ok(t)
    }

    /// Comprueba la etiqueta y, si es buena, descifra `data` en su sitio (`Ok(true)`). Si no, `data`
    /// queda como estaba y devuelve `Ok(false)`.
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> Result<bool, Error> {
        self.open_iv(nonce, aad, data, tag)
    }

    /// Como [`AesGcm::open`] con un IV de cualquier longitud no nula y una etiqueta de 1 a 16 bytes (el
    /// prefijo de la completa; WebCrypto decide que longitudes admite).
    pub fn open_iv(&self, iv: &[u8], aad: &[u8], data: &mut [u8], tag: &[u8]) -> Result<bool, Error> {
        if data.len() as u64 > MAX_INPUT || iv.is_empty() || tag.is_empty() || tag.len() > 16 {
            return Ok(false);
        }
        let mut j0 = self.j0(iv);
        // E(J0) sin tocar los datos: se cifra el contador aparte.
        let mut ej0 = j0;
        self.aes.encrypt_blocks(&mut ej0);
        let t = self.tag(&ej0, aad, data);
        wipe(&mut ej0);
        if !ct_eq(&t[..tag.len()], tag) {
            wipe(&mut j0);
            return Ok(false);
        }
        self.ctr(&j0, data);
        wipe(&mut j0);
        Ok(true)
    }
}

impl Drop for AesGcm {
    fn drop(&mut self) {
        self.h = 0;
        std::hint::black_box(&mut self.h);
    }
}

#[cfg(test)]
pub(super) fn gf_mul_for_tests(a: u128, b: u128) -> u128 {
    gf_mul(a, b)
}
