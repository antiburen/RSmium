//! Descompresion de puntos de P-256, P-384 y P-521 (SEC 1, 2.3.4): `y = sqrt(x^3 - 3x + b) mod p`.
//!
//! Solo maneja datos publicos (la clave que se importa), asi que la aritmetica es sencilla y de tiempo
//! variable: enteros de 17 palabras de 32 bits, reduccion bit a bit. Las tres curvas cumplen
//! `p = 3 mod 4`, y la raiz es `(y^2)^((p + 1) / 4)`. El punto resultante lo valida CNG despues.

use rsm_sys::crypto::keys::Curve;

const W: usize = 17;
type Num = [u32; W];

fn from_be(b: &[u8]) -> Num {
    let mut n = [0u32; W];
    for (i, byte) in b.iter().rev().enumerate().take(W * 4) {
        n[i / 4] |= (*byte as u32) << (8 * (i % 4));
    }
    n
}

fn from_hex(s: &str) -> Num {
    let b: Vec<u8> = (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap_or(0)).collect();
    from_be(&b)
}

fn to_be(n: &Num, len: usize) -> Vec<u8> {
    (0..len).rev().map(|i| if i / 4 < W { (n[i / 4] >> (8 * (i % 4))) as u8 } else { 0 }).collect()
}

fn ge(a: &Num, b: &Num) -> bool {
    for i in (0..W).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn sub(a: &mut Num, b: &Num) {
    let mut borrow = 0i64;
    for i in 0..W {
        let v = a[i] as i64 - b[i] as i64 - borrow;
        borrow = i64::from(v < 0);
        a[i] = v.rem_euclid(1 << 32) as u32;
    }
}

fn add_mod(a: &Num, b: &Num, p: &Num) -> Num {
    let mut r = [0u32; W];
    let mut carry = 0u64;
    for i in 0..W {
        let v = a[i] as u64 + b[i] as u64 + carry;
        r[i] = v as u32;
        carry = v >> 32;
    }
    if ge(&r, p) {
        sub(&mut r, p);
    }
    r
}

fn sub_mod(a: &Num, b: &Num, p: &Num) -> Num {
    let neg = {
        let mut t = *p;
        sub(&mut t, b);
        t
    };
    add_mod(a, &neg, p)
}

/// `a * b mod p`, con `a, b < p`.
fn mul_mod(a: &Num, b: &Num, p: &Num) -> Num {
    // Palabras utiles: las de `p` y una mas para el doble.
    let n = (p.iter().rposition(|&w| w != 0).unwrap_or(0) + 2).min(W);
    let mut prod = [0u64; 2 * W];
    for i in 0..n {
        let mut carry = 0u64;
        for j in 0..n {
            let v = prod[i + j] + a[i] as u64 * b[j] as u64 + carry;
            prod[i + j] = v & 0xFFFF_FFFF;
            carry = v >> 32;
        }
        prod[i + n] += carry;
    }
    let top = prod.iter().rposition(|&w| w != 0).map_or(0, |i| (i + 1) * 32);
    let mut r = [0u32; W];
    for bit in (0..top).rev() {
        // r = 2r + bit; r < p < 2^521 cabe con holgura en `n` palabras.
        let mut c = (prod[bit / 32] >> (bit % 32)) as u32 & 1;
        for x in r[..n].iter_mut() {
            let m = (*x >> 31) & 1;
            *x = (*x << 1) | c;
            c = m;
        }
        if ge(&r, p) {
            sub(&mut r, p);
        }
    }
    r
}

fn pow_mod(a: &Num, e: &Num, p: &Num) -> Num {
    let mut r = [0u32; W];
    r[0] = 1;
    for bit in (0..W * 32).rev() {
        r = mul_mod(&r, &r, p);
        if (e[bit / 32] >> (bit % 32)) & 1 == 1 {
            r = mul_mod(&r, a, p);
        }
    }
    r
}

fn params(c: Curve) -> (Num, Num) {
    match c {
        Curve::P256 => (
            from_hex("ffffffff00000001000000000000000000000000ffffffffffffffffffffffff"),
            from_hex("5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b"),
        ),
        Curve::P384 => (
            from_hex("fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff"),
            from_hex("b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef"),
        ),
        Curve::P521 => (
            from_hex("01ffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff"),
            from_hex("0051953eb9618e1c9a1f929a21a0b68540eea2da725b99b315f3b8b489918ef109e156193951ec7e937b1652c0bd3bb1bf073573df883d2c34f1ef451fd46b503f00"),
        ),
    }
}

/// `y` de un punto comprimido (`prefix` 2 o 3 y `x`, big-endian del tamano de la curva). `None` si `x`
/// no es menor que `p` o no hay punto con esa abscisa.
pub fn decompress(c: Curve, prefix: u8, x: &[u8]) -> Option<Vec<u8>> {
    let (p, b) = params(c);
    let xn = from_be(x);
    if ge(&xn, &p) {
        return None;
    }
    let x2 = mul_mod(&xn, &xn, &p);
    let x3 = mul_mod(&x2, &xn, &p);
    let three_x = add_mod(&add_mod(&xn, &xn, &p), &xn, &p);
    let rhs = add_mod(&sub_mod(&x3, &three_x, &p), &b, &p);
    // (p + 1) / 4.
    let mut e = p;
    let mut carry = 1u64;
    for w in e.iter_mut() {
        let v = *w as u64 + carry;
        *w = v as u32;
        carry = v >> 32;
    }
    for i in 0..W {
        e[i] = (e[i] >> 2) | if i + 1 < W { e[i + 1] << 30 } else { 0 };
    }
    let mut y = pow_mod(&rhs, &e, &p);
    if mul_mod(&y, &y, &p) != rhs {
        return None;
    }
    if (y[0] & 1) as u8 != (prefix & 1) {
        let zero = [0u32; W];
        if y == zero {
            return None;
        }
        let mut t = p;
        sub(&mut t, &y);
        y = t;
    }
    Some(to_be(&y, c.size()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::crypto::keys::{ec_generate, ec_public_valid};

    #[test]
    fn ida_y_vuelta_con_claves_de_cng() {
        for c in [Curve::P256, Curve::P384, Curve::P521] {
            for _ in 0..4 {
                let k = ec_generate(c).unwrap();
                let prefix = 2 + (k.y[c.size() - 1] & 1);
                assert_eq!(decompress(c, prefix, &k.x).unwrap(), k.y);
                let other = decompress(c, prefix ^ 1, &k.x).unwrap();
                assert_ne!(other, k.y);
                assert!(ec_public_valid(c, &k.x, &other));
            }
            // x >= p.
            assert!(decompress(c, 2, &vec![0xFF; c.size()]).is_none());
        }
    }
}
