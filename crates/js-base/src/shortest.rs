//! Digitos minimos de un double (los que lo identifican al volver a leerlo) con el algoritmo
//! Ryu (U. Adams, «Ryū: fast float-to-string conversion», PLDI 2018). Implementacion propia:
//! las tablas de potencias de 5 se calculan al primer uso con aritmetica exacta.

use std::sync::LazyLock;

const MANTISSA_BITS: i32 = 52;
const BIAS: i32 = 1023;
/// Bits de las aproximaciones de 5^i y de 5^-i.
const POW5_BITCOUNT: i32 = 125;
const POW5_INV_BITCOUNT: i32 = 125;
/// Exponentes que hacen falta para todos los doubles.
const POW5_TABLE: usize = 326;
const POW5_INV_TABLE: usize = 342;

struct Tables {
    /// floor(5^i / 2^(bits(5^i) - 125)): 5^i con sus 125 bits altos.
    pow5: Box<[u128]>,
    /// floor(2^(bits(5^i) - 1 + 125) / 5^i) + 1.
    pow5_inv: Box<[u128]>,
}

static TABLES: LazyLock<Tables> = LazyLock::new(|| {
    let mut pow5 = Vec::with_capacity(POW5_TABLE);
    let mut pow5_inv = Vec::with_capacity(POW5_INV_TABLE);
    // 5^i exacto en palabras de 64 bits, de la menos significativa a la mas.
    let mut p: Vec<u64> = vec![1];
    for i in 0..POW5_INV_TABLE {
        let len = bit_len(&p);
        if i < POW5_TABLE {
            pow5.push(top_bits(&p, len, POW5_BITCOUNT));
        }
        pow5_inv.push(inv_bits(&p, len) + 1);
        mul5(&mut p);
    }
    Tables { pow5: pow5.into(), pow5_inv: pow5_inv.into() }
});

fn bit_len(p: &[u64]) -> i32 {
    let top = p.len() - 1;
    (top * 64) as i32 + 64 - p[top].leading_zeros() as i32
}

fn bit(p: &[u64], i: i32) -> u128 {
    (p[i as usize / 64] >> (i % 64)) as u128 & 1
}

/// `p` desplazado para que ocupe exactamente `n` bits (truncando por abajo).
fn top_bits(p: &[u64], len: i32, n: i32) -> u128 {
    let mut r = 0u128;
    for i in (0..len).rev().take(n as usize) {
        r = r << 1 | bit(p, i);
    }
    if len < n { r << (n - len) } else { r }
}

/// floor(2^(len - 1 + 125) / p): division larga; los primeros `len` bits del dividendo dejan
/// de resto 2^(len - 1) sin dar cociente, y quedan 125 pasos.
fn inv_bits(p: &[u64], len: i32) -> u128 {
    let mut r = vec![0u64; p.len() + 1];
    r[(len - 1) as usize / 64] = 1 << ((len - 1) % 64);
    let mut q = 0u128;
    for _ in 0..POW5_INV_BITCOUNT {
        let mut carry = 0;
        for w in &mut r {
            let next = *w >> 63;
            *w = *w << 1 | carry;
            carry = next;
        }
        q <<= 1;
        if !less(&r, p) {
            sub(&mut r, p);
            q |= 1;
        }
    }
    q
}

fn less(a: &[u64], b: &[u64]) -> bool {
    for i in (0..a.len().max(b.len())).rev() {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x < y;
        }
    }
    false
}

fn sub(a: &mut [u64], b: &[u64]) {
    let mut borrow = false;
    for (i, w) in a.iter_mut().enumerate() {
        let (d, b1) = w.overflowing_sub(b.get(i).copied().unwrap_or(0));
        let (d, b2) = d.overflowing_sub(borrow as u64);
        *w = d;
        borrow = b1 || b2;
    }
}

fn mul5(p: &mut Vec<u64>) {
    let mut carry = 0u128;
    for w in p.iter_mut() {
        let v = *w as u128 * 5 + carry;
        *w = v as u64;
        carry = v >> 64;
    }
    if carry != 0 {
        p.push(carry as u64);
    }
}

/// ceil(log2(5^e)) para e > 0 (1 para e = 0).
fn pow5bits(e: i32) -> i32 {
    ((e as u32 * 1217359) >> 19) as i32 + 1
}
/// floor(log10(2^e)).
fn log10_pow2(e: i32) -> u32 {
    (e as u32 * 78913) >> 18
}
/// floor(log10(5^e)).
fn log10_pow5(e: i32) -> u32 {
    (e as u32 * 732923) >> 20
}

fn multiple_of_pow5(mut v: u64, p: u32) -> bool {
    let mut n = 0;
    while v.is_multiple_of(5) {
        v /= 5;
        n += 1;
    }
    n >= p
}

/// (m * mul) >> j, con j >= 64.
fn mul_shift(m: u64, mul: u128, j: i32) -> u64 {
    let b0 = m as u128 * (mul as u64) as u128;
    let b2 = m as u128 * (mul >> 64);
    (((b0 >> 64) + b2) >> (j - 64)) as u64
}

/// Digitos minimos de `x` (finito y > 0) y exponente decimal: x se lee como `digitos * 10^exp`.
/// Entre dos candidatos igual de cercanos, el par.
pub(crate) fn shortest_digits(x: f64) -> (u64, i32) {
    let bits = x.to_bits();
    let mantissa = bits & ((1 << MANTISSA_BITS) - 1);
    let exponent = (bits >> MANTISSA_BITS) as i32 & 0x7ff;
    let (e2, m2) =
        if exponent == 0 { (1 - BIAS - MANTISSA_BITS - 2, mantissa) } else { (exponent - BIAS - MANTISSA_BITS - 2, (1 << MANTISSA_BITS) | mantissa) };
    let even = m2 & 1 == 0;
    // Intervalo de los reales que se leen como x: [mm, mp] en cuartos de unidad.
    let mv = 4 * m2;
    let mm_shift = (mantissa != 0 || exponent <= 1) as u64;
    let t = &*TABLES;
    let (mut vr, mut vp, mut vm, e10);
    let (mut vm_trailing_zeros, mut vr_trailing_zeros) = (false, false);
    if e2 >= 0 {
        let q = log10_pow2(e2) - (e2 > 3) as u32;
        e10 = q as i32;
        let k = POW5_INV_BITCOUNT + pow5bits(q as i32) - 1;
        let j = -e2 + q as i32 + k;
        let mul = t.pow5_inv[q as usize];
        vr = mul_shift(mv, mul, j);
        vp = mul_shift(mv + 2, mul, j);
        vm = mul_shift(mv - 1 - mm_shift, mul, j);
        if q <= 21 {
            if mv.is_multiple_of(5) {
                vr_trailing_zeros = multiple_of_pow5(mv, q);
            } else if even {
                vm_trailing_zeros = multiple_of_pow5(mv - 1 - mm_shift, q);
            } else {
                vp -= multiple_of_pow5(mv + 2, q) as u64;
            }
        }
    } else {
        let q = log10_pow5(-e2) - (-e2 > 1) as u32;
        e10 = q as i32 + e2;
        let i = -e2 - q as i32;
        let k = pow5bits(i) - POW5_BITCOUNT;
        let j = q as i32 - k;
        let mul = t.pow5[i as usize];
        vr = mul_shift(mv, mul, j);
        vp = mul_shift(mv + 2, mul, j);
        vm = mul_shift(mv - 1 - mm_shift, mul, j);
        if q <= 1 {
            vr_trailing_zeros = true;
            if even {
                vm_trailing_zeros = mm_shift == 1;
            } else {
                vp -= 1;
            }
        } else if q < 63 {
            vr_trailing_zeros = mv & ((1u64 << q) - 1) == 0;
        }
    }
    // Se quitan digitos mientras el intervalo siga conteniendo un numero mas corto.
    let mut removed = 0;
    let output = if vm_trailing_zeros || vr_trailing_zeros {
        let mut last = 0;
        while vp / 10 > vm / 10 {
            vm_trailing_zeros &= vm % 10 == 0;
            vr_trailing_zeros &= last == 0;
            last = vr % 10;
            (vr, vp, vm) = (vr / 10, vp / 10, vm / 10);
            removed += 1;
        }
        if vm_trailing_zeros {
            while vm % 10 == 0 {
                vr_trailing_zeros &= last == 0;
                last = vr % 10;
                (vr, vp, vm) = (vr / 10, vp / 10, vm / 10);
                removed += 1;
            }
        }
        if vr_trailing_zeros && last == 5 && vr.is_multiple_of(2) {
            // Justo en medio: al par.
            last = 4;
        }
        vr + ((vr == vm && (!even || !vm_trailing_zeros)) || last >= 5) as u64
    } else {
        // Lo habitual: sin ceros detras, basta saber si lo quitado redondea hacia arriba.
        let mut round_up = false;
        if vp / 100 > vm / 100 {
            round_up = vr % 100 >= 50;
            (vr, vp, vm) = (vr / 100, vp / 100, vm / 100);
            removed += 2;
        }
        while vp / 10 > vm / 10 {
            round_up = vr % 10 >= 5;
            (vr, vp, vm) = (vr / 10, vp / 10, vm / 10);
            removed += 1;
        }
        vr + (vr == vm || round_up) as u64
    };
    (output, e10 + removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Los digitos de la biblioteca estandar (`{:e}` da los minimos y el mas cercano).
    fn std_digits(x: f64) -> (u64, i32) {
        let s = format!("{x:e}");
        let (m, e) = s.split_once('e').unwrap();
        let digits: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
        let n = digits.len() as i32;
        (digits.parse().unwrap(), e.parse::<i32>().unwrap() - (n - 1))
    }

    fn check(x: f64) {
        let x = x.abs();
        if x.is_finite() && x > 0.0 {
            let (ours, std) = (shortest_digits(x), std_digits(x));
            if ours != std {
                assert!(is_even_tie(x, ours, std), "{x:e} ({:#x}): {ours:?} y la biblioteca {std:?}", x.to_bits());
            }
        }
    }

    /// La unica diferencia admitida: x esta justo en medio de dos candidatos igual de cortos. La
    /// biblioteca estandar redondea hacia arriba; aqui se elige el par, como recomienda la nota
    /// de Number::toString y hace V8.
    fn is_even_tie(x: f64, ours: (u64, i32), std: (u64, i32)) -> bool {
        if ours.1 != std.1 || ours.0.abs_diff(std.0) != 1 || !ours.0.is_multiple_of(2) {
            return false;
        }
        // Desarrollo decimal exacto de x: los digitos del menor, un 5 y solo ceros.
        let low = ours.0.min(std.0).to_string();
        let exact = format!("{x:.1100e}");
        let (m, e) = exact.split_once('e').unwrap();
        let digits: String = m.chars().filter(|c| c.is_ascii_digit()).collect();
        let k = low.len();
        e.parse::<i32>().unwrap() - (k as i32 - 1) == ours.1 && digits[..k] == low && digits.as_bytes()[k] == b'5' && digits[k + 1..].bytes().all(|b| b == b'0')
    }

    /// Generador sencillo y reproducible (xorshift).
    fn rng(seed: &mut u64) -> u64 {
        *seed ^= *seed << 13;
        *seed ^= *seed >> 7;
        *seed ^= *seed << 17;
        *seed
    }

    /// Comparacion diferencial con la biblioteca estandar: bits al azar, subnormales, limites de
    /// cada exponente, potencias de 2 y de 10, enteros y decimales cortos.
    #[test]
    fn coincide_con_la_biblioteca_estandar() {
        let mut s = 0x9e37_79b9_7f4a_7c15u64;
        for _ in 0..300_000 {
            check(f64::from_bits(rng(&mut s)));
            // Subnormales y mantisas con muchos ceros.
            check(f64::from_bits(rng(&mut s) & ((1 << 52) - 1)));
            check(f64::from_bits(rng(&mut s) & 0xfff0_0000_0000_00ff));
        }
        for e in 0..2047u64 {
            for m in [0, 1, 2, 3, (1 << 52) - 1, (1 << 52) - 2, 1 << 51] {
                check(f64::from_bits(e << 52 | m));
            }
        }
        for i in -1074..1024 {
            check(2f64.powi(i));
        }
        for i in -325..309 {
            let p: f64 = format!("1e{i}").parse().unwrap();
            check(p);
            check(f64::from_bits(p.to_bits() + 1));
            check(f64::from_bits(p.to_bits().saturating_sub(1)));
        }
        for i in 1..200_000u64 {
            check(i as f64);
            check(i as f64 / 1000.0);
            check(1.0 / i as f64);
        }
        // Valores exactos con muchos ceros detras: mantisas pequenas o multiplos de potencias
        // de 5, en todos los exponentes binarios.
        for e in -1100..1000 {
            for m in 1..300u64 {
                check(m as f64 * 2f64.powi(e));
            }
            let mut p5 = 1u64;
            while p5 < 1 << 53 {
                for t in [1, 2, 3, 7, 13] {
                    if p5 * t < 1 << 53 {
                        check((p5 * t) as f64 * 2f64.powi(e));
                    }
                }
                p5 *= 5;
            }
        }
        // Justo en medio de dos candidatos: el par (la biblioteca estandar da ...623).
        assert_eq!(shortest_digits(f64::from_bits(0x4317_9085_685d_83c9)), (16582067800885622, -1));
        for x in [f64::MIN_POSITIVE, f64::MAX, 5e-324, 1.7976931348623157e308, 0.1, 0.2, 0.3, 1e21, 1e22, 9007199254740993.0] {
            check(x);
        }
    }

    /// Lo mismo con muchos mas valores; para lanzar a mano en release:
    /// `cargo test --release -p rsm-js-base shortest -- --ignored`.
    #[test]
    #[ignore]
    fn coincide_con_la_biblioteca_estandar_largo() {
        let mut s = 0x2545_f491_4f6c_dd1du64;
        for _ in 0..200_000_000u64 {
            check(f64::from_bits(rng(&mut s)));
        }
    }
}
