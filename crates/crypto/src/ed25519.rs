//! Ed25519 (RFC 8032) y X25519 (RFC 7748) en Rust seguro: CNG no tiene EdDSA y su X25519 rechaza
//! claves publicas que el RFC admite. SHA-512 si es de CNG.
//!
//! Tiempo constante en todo lo que toca secretos (la semilla, el escalar `a`, el prefijo y el nonce
//! `r`): la aritmetica del campo no tiene ramas ni indices que dependan de los valores, la
//! multiplicacion escalar recorre siempre los 256 bits haciendo duplicado y suma y elige con una
//! mascara ([`Fe::select`]), y la reduccion modulo L resta siempre y elige con mascara. Lo publico
//! (verificar: clave publica, firma y mensaje) usa las mismas rutinas.
//!
//! Verificacion estricta, como Chrome: `S < L`, codificaciones canonicas de `A` y de `R`, `A` y `R`
//! sin orden pequeno y ecuacion sin cofactor `[S]B = R + [k]A`.

use crate::{Error, op_err, wipe};
use rsm_sys::crypto::{HashAlg, Hasher};

const MASK51: u64 = (1 << 51) - 1;

/// Elemento de GF(2^255 - 19) en cinco miembros de 51 bits.
#[derive(Clone, Copy)]
struct Fe([u64; 5]);

impl Fe {
    const ZERO: Fe = Fe([0; 5]);
    const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    fn small(v: u64) -> Fe {
        Fe([v, 0, 0, 0, 0])
    }

    /// Propaga acarreos: miembros por debajo de 2^52.
    fn carry(mut l: [u128; 5]) -> Fe {
        let mut c: u128;
        for _ in 0..2 {
            c = l[0] >> 51;
            l[0] &= MASK51 as u128;
            l[1] += c;
            c = l[1] >> 51;
            l[1] &= MASK51 as u128;
            l[2] += c;
            c = l[2] >> 51;
            l[2] &= MASK51 as u128;
            l[3] += c;
            c = l[3] >> 51;
            l[3] &= MASK51 as u128;
            l[4] += c;
            c = l[4] >> 51;
            l[4] &= MASK51 as u128;
            l[0] += c * 19;
        }
        Fe([l[0] as u64, l[1] as u64, l[2] as u64, l[3] as u64, l[4] as u64])
    }

    fn add(&self, b: &Fe) -> Fe {
        let a = &self.0;
        Fe::carry([0, 1, 2, 3, 4].map(|i| a[i] as u128 + b.0[i] as u128))
    }

    fn sub(&self, b: &Fe) -> Fe {
        // a + 4p - b: sin desbordar ni pasar a negativo con miembros por debajo de 2^52.
        const P4: [u64; 5] = [0x1F_FFFF_FFFF_FFB4, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC, 0x1F_FFFF_FFFF_FFFC];
        let a = &self.0;
        Fe::carry([0, 1, 2, 3, 4].map(|i| (a[i] + P4[i] - b.0[i]) as u128))
    }

    fn neg(&self) -> Fe {
        Fe::ZERO.sub(self)
    }

    fn mul(&self, b: &Fe) -> Fe {
        let a = self.0.map(|x| x as u128);
        let b = b.0.map(|x| x as u128);
        let b19 = [b[0], b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];
        Fe::carry([
            a[0] * b[0] + a[1] * b19[4] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1],
            a[0] * b[1] + a[1] * b[0] + a[2] * b19[4] + a[3] * b19[3] + a[4] * b19[2],
            a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[4] + a[4] * b19[3],
            a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[4],
            a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0],
        ])
    }

    fn square(&self) -> Fe {
        self.mul(self)
    }

    /// `self^e` con `e` publico (little-endian): cuadrados y productos en un orden fijo.
    fn pow(&self, e: &[u8; 32]) -> Fe {
        let mut r = Fe::ONE;
        for i in (0..256).rev() {
            r = r.square();
            let t = r.mul(self);
            r = Fe::select(&r, &t, ((e[i / 8] >> (i % 8)) & 1) as u64);
        }
        r
    }

    fn invert(&self) -> Fe {
        // p - 2 = 2^255 - 21.
        let mut e = [0xFF; 32];
        e[0] = 0xEB;
        e[31] = 0x7F;
        self.pow(&e)
    }

    /// `self^((p - 5) / 8)` = `self^(2^252 - 3)`.
    fn pow_p58(&self) -> Fe {
        let mut e = [0xFF; 32];
        e[0] = 0xFD;
        e[31] = 0x0F;
        self.pow(&e)
    }

    /// `a` si `flag` es 0 y `b` si es 1, sin ramas: mascara de todos ceros o todos unos.
    fn select(a: &Fe, b: &Fe, flag: u64) -> Fe {
        let mask = std::hint::black_box(0u64.wrapping_sub(flag & 1));
        Fe([0, 1, 2, 3, 4].map(|i| a.0[i] ^ (mask & (a.0[i] ^ b.0[i]))))
    }

    /// Representacion canonica (little-endian, 32 bytes).
    fn to_bytes(self) -> [u8; 32] {
        let mut h = Fe::carry(self.0.map(|x| x as u128)).0;
        // q = 1 si h >= p (h < 2p tras el acarreo).
        let mut q = (h[0] + 19) >> 51;
        q = (h[1] + q) >> 51;
        q = (h[2] + q) >> 51;
        q = (h[3] + q) >> 51;
        q = (h[4] + q) >> 51;
        h[0] += 19 * q;
        for i in 0..4 {
            h[i + 1] += h[i] >> 51;
            h[i] &= MASK51;
        }
        h[4] &= MASK51;
        let w = [h[0] | (h[1] << 51), (h[1] >> 13) | (h[2] << 38), (h[2] >> 26) | (h[3] << 25), (h[3] >> 39) | (h[4] << 12)];
        let mut out = [0u8; 32];
        for i in 0..32 {
            out[i] = (w[i / 8] >> (8 * (i % 8))) as u8;
        }
        out
    }

    /// Lee 255 bits (el bit alto se ignora).
    fn from_bytes(b: &[u8; 32]) -> Fe {
        let load = |i: usize| -> u64 {
            let mut v = 0u64;
            for j in 0..8 {
                v |= (*b.get(i + j).unwrap_or(&0) as u64) << (8 * j);
            }
            v
        };
        Fe([load(0) & MASK51, (load(6) >> 3) & MASK51, (load(12) >> 6) & MASK51, (load(19) >> 1) & MASK51, (load(24) >> 12) & MASK51])
    }

    fn is_odd(&self) -> u8 {
        self.to_bytes()[0] & 1
    }

    fn equals(&self, b: &Fe) -> bool {
        crate::ct_eq(&self.to_bytes(), &b.to_bytes())
    }
}

fn d() -> Fe {
    // d = -121665 / 121666.
    Fe::small(121665).neg().mul(&Fe::small(121666).invert())
}

fn sqrt_m1() -> Fe {
    // 2^((p - 1) / 4).
    let mut e = [0xFF; 32];
    e[0] = 0xFB;
    e[31] = 0x1F;
    Fe::small(2).pow(&e)
}

/// Punto en coordenadas extendidas (X : Y : Z : T), x = X/Z, y = Y/Z, xy = T/Z.
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl Point {
    const IDENTITY: Point = Point { x: Fe::ZERO, y: Fe::ONE, z: Fe::ONE, t: Fe::ZERO };

    /// Suma unificada (add-2008-hwcd-3, a = -1): vale tambien para sumar un punto consigo mismo.
    fn add(&self, q: &Point, d2: &Fe) -> Point {
        let a = self.y.sub(&self.x).mul(&q.y.sub(&q.x));
        let b = self.y.add(&self.x).mul(&q.y.add(&q.x));
        let c = self.t.mul(d2).mul(&q.t);
        let dd = self.z.add(&self.z).mul(&q.z);
        let e = b.sub(&a);
        let f = dd.sub(&c);
        let g = dd.add(&c);
        let h = b.add(&a);
        Point { x: e.mul(&f), y: g.mul(&h), t: e.mul(&h), z: f.mul(&g) }
    }

    /// Duplicado (dbl-2008-hwcd, a = -1).
    fn double(&self) -> Point {
        let a = self.x.square();
        let b = self.y.square();
        let c = self.z.square().add(&self.z.square());
        let dd = a.neg();
        let e = self.x.add(&self.y).square().sub(&a).sub(&b);
        let g = dd.add(&b);
        let f = g.sub(&c);
        let h = dd.sub(&b);
        Point { x: e.mul(&f), y: g.mul(&h), t: e.mul(&h), z: f.mul(&g) }
    }

    fn neg(&self) -> Point {
        Point { x: self.x.neg(), y: self.y, z: self.z, t: self.t.neg() }
    }

    fn select(a: &Point, b: &Point, flag: u64) -> Point {
        Point { x: Fe::select(&a.x, &b.x, flag), y: Fe::select(&a.y, &b.y, flag), z: Fe::select(&a.z, &b.z, flag), t: Fe::select(&a.t, &b.t, flag) }
    }

    /// `[s]P` en tiempo constante: 256 duplicados y 256 sumas, eligiendo con mascara.
    fn mul(&self, s: &[u8; 32], d2: &Fe) -> Point {
        let mut q = Point::IDENTITY;
        for i in (0..256).rev() {
            q = q.double();
            let r = q.add(self, d2);
            q = Point::select(&q, &r, ((s[i / 8] >> (i % 8)) & 1) as u64);
        }
        q
    }

    fn encode(&self) -> [u8; 32] {
        let zi = self.z.invert();
        let x = self.x.mul(&zi);
        let y = self.y.mul(&zi);
        let mut b = y.to_bytes();
        b[31] |= x.is_odd() << 7;
        b
    }

    /// Decodificacion estricta (RFC 8032, 5.1.3): `None` si `y` no es canonica o no hay punto.
    fn decode(b: &[u8; 32]) -> Option<Point> {
        let sign = b[31] >> 7;
        let mut yb = *b;
        yb[31] &= 0x7F;
        let y = Fe::from_bytes(&yb);
        if y.to_bytes() != yb {
            return None;
        }
        let y2 = y.square();
        let u = y2.sub(&Fe::ONE);
        let v = d().mul(&y2).add(&Fe::ONE);
        let v3 = v.square().mul(&v);
        let v7 = v3.square().mul(&v);
        let mut x = u.mul(&v3).mul(&u.mul(&v7).pow_p58());
        let vx2 = v.mul(&x.square());
        if !vx2.equals(&u) {
            if !vx2.equals(&u.neg()) {
                return None;
            }
            x = x.mul(&sqrt_m1());
        }
        if x.equals(&Fe::ZERO) && sign == 1 {
            return None;
        }
        if x.is_odd() != sign {
            x = x.neg();
        }
        Some(Point { x, y, z: Fe::ONE, t: x.mul(&y) })
    }

    fn base() -> Point {
        let mut b = [0x66u8; 32];
        b[0] = 0x58;
        // La codificacion del punto base es valida: no puede fallar.
        Point::decode(&b).unwrap_or(Point::IDENTITY)
    }

    /// Orden pequeno: `[8]P` es el neutro.
    fn small_order(&self) -> bool {
        let p8 = self.double().double().double();
        p8.x.equals(&Fe::ZERO) && p8.y.equals(&p8.z)
    }
}

// ---- X25519 (RFC 7748, 5) ----

/// Intercambia `a` y `b` si `flag` es 1, sin ramas.
fn cswap(a: &mut Fe, b: &mut Fe, flag: u64) {
    let (x, y) = (Fe::select(a, b, flag), Fe::select(b, a, flag));
    *a = x;
    *b = y;
}

/// X25519: escalera de Montgomery de 255 pasos con intercambio condicional por mascara. Admite
/// cualquier coordenada `u` (el bit alto se ignora y los valores no canonicos se reducen).
pub fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = Fe::from_bytes(u);
    let (mut x2, mut z2, mut x3, mut z3) = (Fe::ONE, Fe::ZERO, x1, Fe::ONE);
    let a24 = Fe::small(121665);
    let mut swap = 0u64;
    for t in (0..255).rev() {
        let kt = ((k[t / 8] >> (t % 8)) & 1) as u64;
        swap ^= kt;
        cswap(&mut x2, &mut x3, swap);
        cswap(&mut z2, &mut z3, swap);
        swap = kt;
        let a = x2.add(&z2);
        let aa = a.square();
        let b = x2.sub(&z2);
        let bb = b.square();
        let e = aa.sub(&bb);
        let c = x3.add(&z3);
        let d = x3.sub(&z3);
        let da = d.mul(&a);
        let cb = c.mul(&b);
        x3 = da.add(&cb).square();
        z3 = x1.mul(&da.sub(&cb).square());
        x2 = aa.mul(&bb);
        z2 = e.mul(&aa.add(&a24.mul(&e)));
    }
    cswap(&mut x2, &mut x3, swap);
    cswap(&mut z2, &mut z3, swap);
    wipe(&mut k);
    x2.mul(&z2.invert()).to_bytes()
}

/// Clave publica X25519 (el punto base es `u = 9`).
pub fn x25519_public(scalar: &[u8; 32]) -> [u8; 32] {
    let mut nine = [0u8; 32];
    nine[0] = 9;
    x25519(scalar, &nine)
}

// ---- escalares modulo L = 2^252 + 27742317777372353535851937790883648493 ----

const L: [u64; 4] = [0x5812_631A_5CF5_D3ED, 0x14DE_F9DE_A2F7_9CD6, 0, 0x1000_0000_0000_0000];

/// Reduce un numero little-endian de hasta 512 bits modulo L, bit a bit: duplica, suma el bit y
/// resta L siempre, quedandose con la resta por mascara si no hubo prestamo.
fn reduce(limbs: &[u64; 8]) -> [u64; 4] {
    let mut acc = [0u64; 4];
    for i in (0..512).rev() {
        let bit = (limbs[i / 64] >> (i % 64)) & 1;
        acc[3] = (acc[3] << 1) | (acc[2] >> 63);
        acc[2] = (acc[2] << 1) | (acc[1] >> 63);
        acc[1] = (acc[1] << 1) | (acc[0] >> 63);
        acc[0] = (acc[0] << 1) | bit;
        let mut t = [0u64; 4];
        let mut borrow = 0u64;
        for k in 0..4 {
            let (s1, b1) = acc[k].overflowing_sub(L[k]);
            let (s2, b2) = s1.overflowing_sub(borrow);
            t[k] = s2;
            borrow = (b1 | b2) as u64;
        }
        // Sin prestamo: acc >= L, se queda la resta.
        let mask = std::hint::black_box(borrow.wrapping_sub(1));
        for k in 0..4 {
            acc[k] = (acc[k] & !mask) | (t[k] & mask);
        }
    }
    acc
}

fn limbs_of(b: &[u8]) -> [u64; 8] {
    let mut l = [0u64; 8];
    for (i, x) in b.iter().enumerate().take(64) {
        l[i / 8] |= (*x as u64) << (8 * (i % 8));
    }
    l
}

fn bytes_of(l: &[u64; 4]) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..32 {
        out[i] = (l[i / 8] >> (8 * (i % 8))) as u8;
    }
    out
}

/// `(k * a + r) mod L`, con `k`, `a` y `r` ya reducidos.
fn muladd(k: &[u64; 4], a: &[u64; 4], r: &[u64; 4]) -> [u64; 4] {
    let mut p = [0u128; 9];
    for i in 0..4 {
        for j in 0..4 {
            let m = k[i] as u128 * a[j] as u128;
            p[i + j] += m & 0xFFFF_FFFF_FFFF_FFFF;
            p[i + j + 1] += m >> 64;
        }
    }
    for (i, x) in r.iter().enumerate() {
        p[i] += *x as u128;
    }
    let mut out = [0u64; 8];
    let mut c: u128 = 0;
    for i in 0..8 {
        let v = p[i] + c;
        out[i] = v as u64;
        c = v >> 64;
    }
    reduce(&out)
}

fn sha512(parts: &[&[u8]]) -> Result<[u64; 8], Error> {
    let mut h = Hasher::new(HashAlg::Sha512).map_err(op_err)?;
    for p in parts {
        h.update(p);
    }
    let mut d = h.finish().map_err(op_err)?;
    let l = limbs_of(&d);
    wipe(&mut d);
    Ok(l)
}

/// Escalar `a` (recortado) y prefijo de una semilla.
fn expand(seed: &[u8; 32]) -> Result<([u8; 32], [u8; 32]), Error> {
    let mut h = rsm_sys::crypto::hash(HashAlg::Sha512, seed).map_err(op_err)?;
    let mut a = [0u8; 32];
    let mut prefix = [0u8; 32];
    a.copy_from_slice(&h[..32]);
    prefix.copy_from_slice(&h[32..64]);
    wipe(&mut h);
    a[0] &= 248;
    a[31] &= 127;
    a[31] |= 64;
    Ok((a, prefix))
}

/// Clave publica de una semilla.
pub fn public_key(seed: &[u8; 32]) -> Result<[u8; 32], Error> {
    let (mut a, mut prefix) = expand(seed)?;
    let d2 = d().add(&d());
    let p = Point::base().mul(&a, &d2).encode();
    wipe(&mut a);
    wipe(&mut prefix);
    Ok(p)
}

/// Firma (RFC 8032, 5.1.6). `public` debe ser la clave de `seed`.
pub fn sign(seed: &[u8; 32], public: &[u8; 32], msg: &[u8]) -> Result<[u8; 64], Error> {
    let (mut a, mut prefix) = expand(seed)?;
    let d2 = d().add(&d());
    let mut r = reduce(&sha512(&[&prefix, msg])?);
    let mut rb = bytes_of(&r);
    let big_r = Point::base().mul(&rb, &d2).encode();
    let k = reduce(&sha512(&[&big_r, public, msg])?);
    let mut a_red = reduce(&limbs_of(&a));
    let s = muladd(&k, &a_red, &r);
    let mut sig = [0u8; 64];
    sig[..32].copy_from_slice(&big_r);
    sig[32..].copy_from_slice(&bytes_of(&s));
    wipe(&mut a);
    wipe(&mut prefix);
    wipe(&mut rb);
    r = [0; 4];
    a_red = [0; 4];
    std::hint::black_box((&r, &a_red));
    Ok(sig)
}

/// Verificacion estricta (RFC 8032, 5.1.7, sin cofactor).
pub fn verify(public: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let rb: [u8; 32] = sig[..32].try_into().unwrap_or([0; 32]);
    let sb: [u8; 32] = sig[32..].try_into().unwrap_or([0xFF; 32]);
    // S < L.
    let s = limbs_of(&sb);
    let below = (0..4).rev().map(|i| (s[i], L[i])).find(|(a, b)| a != b).is_some_and(|(a, b)| a < b);
    if !below {
        return false;
    }
    let (Some(a), Some(r)) = (Point::decode(public), Point::decode(&rb)) else { return false };
    if a.small_order() || r.small_order() {
        return false;
    }
    let Ok(h) = sha512(&[&rb, public, msg]) else { return false };
    let k = bytes_of(&reduce(&h));
    let d2 = d().add(&d());
    let p = Point::base().mul(&sb, &d2).add(&a.neg().mul(&k, &d2), &d2);
    p.encode() == rb
}

#[cfg(test)]
#[path = "ed25519_tests.rs"]
mod tests;
