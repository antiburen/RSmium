//! Enteros de precision arbitraria (signo y magnitud, base 2^32).

use std::cmp::Ordering;

/// Limite de tamano: acota el coste de las operaciones cuadraticas.
#[doc(hidden)] // interno de rsm-js
pub const MAX_LIMBS: usize = 1 << 15;

#[derive(Clone, Debug, PartialEq, Eq, Default)]
#[doc(hidden)] // interno de rsm-js
pub struct Big {
    pub neg: bool,
    pub mag: Vec<u32>,
}

fn trim(v: &mut Vec<u32>) {
    while v.last() == Some(&0) {
        v.pop();
    }
}
fn cmp_mag(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}
fn add_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let (a, b) = if a.len() >= b.len() { (a, b) } else { (b, a) };
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut c = 0u64;
    for (i, &x) in a.iter().enumerate() {
        c += x as u64 + b.get(i).copied().unwrap_or(0) as u64;
        out.push(c as u32);
        c >>= 32;
    }
    if c > 0 {
        out.push(c as u32);
    }
    out
}
/// a - b con a >= b.
fn sub_mag(a: &[u32], b: &[u32]) -> Vec<u32> {
    let mut out = Vec::with_capacity(a.len());
    let mut br = 0i64;
    for (i, &x) in a.iter().enumerate() {
        let d = x as i64 - b.get(i).copied().unwrap_or(0) as i64 - br;
        br = (d < 0) as i64;
        out.push(d as u32);
    }
    trim(&mut out);
    out
}
fn mul_small(v: &mut Vec<u32>, m: u32, add: u32) {
    let mut c = add as u64;
    for x in v.iter_mut() {
        c += *x as u64 * m as u64;
        *x = c as u32;
        c >>= 32;
    }
    if c > 0 {
        v.push(c as u32);
    }
}
fn div_small(v: &mut Vec<u32>, d: u32) -> u32 {
    let mut r = 0u64;
    for x in v.iter_mut().rev() {
        let cur = r << 32 | *x as u64;
        *x = (cur / d as u64) as u32;
        r = cur % d as u64;
    }
    trim(v);
    r as u32
}
fn negate(v: &mut [u32]) {
    let mut c = true;
    for x in v {
        let (n, o) = (!*x).overflowing_add(c as u32);
        *x = n;
        c = o;
    }
}

impl Big {
    pub fn new(neg: bool, mut mag: Vec<u32>) -> Big {
        trim(&mut mag);
        Big { neg: neg && !mag.is_empty(), mag }
    }
    pub fn from_u64(n: u64) -> Big {
        Big::new(false, vec![n as u32, (n >> 32) as u32])
    }
    pub fn from_i64(n: i64) -> Big {
        let mut b = Big::from_u64(n.unsigned_abs());
        b.neg = n < 0;
        b
    }
    /// `n` debe ser entero.
    pub fn from_f64(n: f64) -> Big {
        let b = n.abs().to_bits();
        let exp = (b >> 52) as i32 - 1075;
        let m = Big::from_u64((b & ((1 << 52) - 1)) | 1 << 52);
        let mut r = if exp >= 0 {
            m.shl(exp as usize)
        } else if exp > -64 {
            m.shr(-exp as usize)
        } else {
            Big::default()
        };
        r.neg = n < 0.0 && !r.is_zero();
        r
    }
    pub fn is_zero(&self) -> bool {
        self.mag.is_empty()
    }
    pub fn bits(&self) -> usize {
        self.mag.last().map_or(0, |t| self.mag.len() * 32 - t.leading_zeros() as usize)
    }
    pub fn to_f64(&self) -> f64 {
        let n = self.bits();
        if n > 1024 {
            return if self.neg { f64::NEG_INFINITY } else { f64::INFINITY };
        }
        let v = if n <= 64 {
            self.low64() as f64
        } else {
            let sh = n - 64;
            let mut m = Big { neg: false, mag: self.mag.clone() }.shr(sh).low64();
            // Con el bit pegajoso, el cast de 64 bits redondea bien.
            if self.low_bits_nonzero(sh) {
                m |= 1;
            }
            m as f64 * 2f64.powi(sh as i32)
        };
        if self.neg { -v } else { v }
    }
    fn low_bits_nonzero(&self, n: usize) -> bool {
        let (w, b) = (n / 32, n % 32);
        self.mag[..w].iter().any(|&x| x != 0) || (b > 0 && self.mag[w] & ((1 << b) - 1) != 0)
    }
    fn low64(&self) -> u64 {
        self.mag.first().copied().unwrap_or(0) as u64 | (self.mag.get(1).copied().unwrap_or(0) as u64) << 32
    }
    /// Valor modulo 2^64 en complemento a dos.
    pub fn wrap64(&self) -> u64 {
        if self.neg { self.low64().wrapping_neg() } else { self.low64() }
    }
    pub fn neg(&self) -> Big {
        Big { neg: !self.neg && !self.is_zero(), mag: self.mag.clone() }
    }
    pub fn add(&self, o: &Big) -> Big {
        if self.neg == o.neg {
            return Big { neg: self.neg, mag: add_mag(&self.mag, &o.mag) };
        }
        match cmp_mag(&self.mag, &o.mag) {
            Ordering::Equal => Big::default(),
            Ordering::Greater => Big::new(self.neg, sub_mag(&self.mag, &o.mag)),
            Ordering::Less => Big::new(o.neg, sub_mag(&o.mag, &self.mag)),
        }
    }
    pub fn sub(&self, o: &Big) -> Big {
        self.add(&o.neg())
    }
    pub fn mul(&self, o: &Big) -> Big {
        if self.is_zero() || o.is_zero() {
            return Big::default();
        }
        let mut out = vec![0u32; self.mag.len() + o.mag.len()];
        for (i, &x) in self.mag.iter().enumerate() {
            let mut c = 0u64;
            for (d, &y) in out[i..].iter_mut().zip(&o.mag) {
                c += *d as u64 + x as u64 * y as u64;
                *d = c as u32;
                c >>= 32;
            }
            out[i + o.mag.len()] = c as u32;
        }
        Big::new(self.neg != o.neg, out)
    }
    /// Cociente truncado y resto con el signo del dividendo. `o` no puede ser cero.
    pub fn div_rem(&self, o: &Big) -> (Big, Big) {
        if cmp_mag(&self.mag, &o.mag) == Ordering::Less {
            return (Big::default(), self.clone());
        }
        if o.mag.len() == 1 {
            let mut q = self.mag.clone();
            let r = div_small(&mut q, o.mag[0]);
            return (Big::new(self.neg != o.neg, q), Big::new(self.neg, vec![r]));
        }
        // Algoritmo D de Knuth.
        let s = o.mag[o.mag.len() - 1].leading_zeros() as usize;
        let v = Big::new(false, o.mag.clone()).shl(s).mag;
        let mut u = Big::new(false, self.mag.clone()).shl(s).mag;
        u.resize(self.mag.len() + 1, 0);
        let n = v.len();
        let m = u.len() - n;
        let mut q = vec![0u32; m];
        let (v1, v2) = (v[n - 1] as u64, v[n - 2] as u64);
        for j in (0..m).rev() {
            let num = (u[j + n] as u64) << 32 | u[j + n - 1] as u64;
            let mut qh = num / v1;
            let mut rh = num % v1;
            while qh >> 32 != 0 || qh * v2 > (rh << 32 | u[j + n - 2] as u64) {
                qh -= 1;
                rh += v1;
                if rh >> 32 != 0 {
                    break;
                }
            }
            let (mut br, mut c) = (0i64, 0u64);
            for i in 0..n {
                c += qh * v[i] as u64;
                let t = u[i + j] as i64 - br - (c as u32) as i64;
                u[i + j] = t as u32;
                br = (t < 0) as i64;
                c >>= 32;
            }
            let t = u[j + n] as i64 - br - c as i64;
            u[j + n] = t as u32;
            if t < 0 {
                qh -= 1;
                let mut c = 0u64;
                for i in 0..n {
                    c += u[i + j] as u64 + v[i] as u64;
                    u[i + j] = c as u32;
                    c >>= 32;
                }
                u[j + n] = u[j + n].wrapping_add(c as u32);
            }
            q[j] = qh as u32;
        }
        u.truncate(n);
        (Big::new(self.neg != o.neg, q), Big::new(self.neg, Big::new(false, u).shr(s).mag))
    }
    /// None si el resultado excede el limite.
    pub fn pow(&self, mut e: u64) -> Option<Big> {
        let mut r = Big::from_u64(1);
        if self.mag.as_slice() == [1] || self.is_zero() {
            return Some(if e == 0 {
                r
            } else if self.neg && e & 1 == 0 {
                self.neg()
            } else {
                self.clone()
            });
        }
        if e.saturating_mul(self.bits() as u64 - 1) > (MAX_LIMBS * 32) as u64 {
            return None;
        }
        let mut b = self.clone();
        while e > 0 {
            if e & 1 == 1 {
                r = r.mul(&b);
            }
            e >>= 1;
            if e > 0 {
                b = b.mul(&b);
            }
        }
        Some(r)
    }
    /// Desplazamiento de la magnitud a la izquierda.
    pub fn shl(&self, n: usize) -> Big {
        let (w, b) = (n / 32, n % 32);
        let mut out = vec![0u32; w];
        let mut c = 0u64;
        for &x in &self.mag {
            c |= (x as u64) << b;
            out.push(c as u32);
            c >>= 32;
        }
        out.push(c as u32);
        Big::new(self.neg, out)
    }
    /// Desplazamiento aritmetico a la derecha (redondea hacia menos infinito).
    pub fn shr(&self, n: usize) -> Big {
        let (w, b) = (n / 32, n % 32);
        if w >= self.mag.len() {
            return if self.neg { Big::from_i64(-1) } else { Big::default() };
        }
        let lost = self.neg && self.low_bits_nonzero(n);
        let out = (w..self.mag.len())
            .map(|i| {
                let hi = self.mag.get(i + 1).copied().unwrap_or(0) as u64;
                ((hi << 32 | self.mag[i] as u64) >> b) as u32
            })
            .collect();
        let r = Big::new(self.neg, out);
        if lost { r.sub(&Big::from_u64(1)) } else { r }
    }
    fn twos(&self, len: usize) -> Vec<u32> {
        let mut v = self.mag.clone();
        v.resize(len, 0);
        if self.neg {
            negate(&mut v);
        }
        v
    }
    pub fn bitop(&self, o: &Big, f: impl Fn(u32, u32) -> u32) -> Big {
        let len = self.mag.len().max(o.mag.len()) + 1;
        let (a, b) = (self.twos(len), o.twos(len));
        let mut v: Vec<u32> = a.iter().zip(&b).map(|(&x, &y)| f(x, y)).collect();
        let neg = v.last().is_some_and(|&t| t >> 31 == 1);
        if neg {
            negate(&mut v);
        }
        Big::new(neg, v)
    }
    pub fn as_uint_n(&self, n: usize) -> Big {
        if !self.neg && self.bits() <= n {
            return self.clone();
        }
        let len = n.div_ceil(32);
        let mut v = self.twos(len.max(self.mag.len()) + 1);
        v.truncate(len);
        if !n.is_multiple_of(32) {
            v[len - 1] &= (1 << (n % 32)) - 1;
        }
        Big::new(false, v)
    }
    pub fn as_int_n(&self, n: usize) -> Big {
        if n == 0 {
            return Big::default();
        }
        if self.bits() < n {
            return self.clone();
        }
        let u = self.as_uint_n(n);
        if u.bits() == n { u.sub(&Big::from_u64(1).shl(n)) } else { u }
    }
    pub fn cmp(&self, o: &Big) -> Ordering {
        match (self.neg, o.neg) {
            (false, true) => Ordering::Greater,
            (true, false) => Ordering::Less,
            (false, false) => cmp_mag(&self.mag, &o.mag),
            (true, true) => cmp_mag(&o.mag, &self.mag),
        }
    }
    /// Compara con un f64 que no sea NaN.
    pub fn cmp_f64(&self, n: f64) -> Ordering {
        if n.is_infinite() {
            return if n > 0.0 { Ordering::Less } else { Ordering::Greater };
        }
        let t = n.trunc();
        self.cmp(&Big::from_f64(t)).then_with(|| t.partial_cmp(&n).unwrap_or(Ordering::Equal))
    }
    /// Digitos sin signo; None si esta vacio, hay digitos invalidos o es demasiado grande.
    pub fn parse(digits: &[u8], radix: u32) -> Option<Big> {
        if digits.is_empty() || digits.len() > MAX_LIMBS * 8 {
            return None;
        }
        // Se agrupan digitos por limb para reducir el coste.
        let mut mag: Vec<u32> = Vec::new();
        let (mut acc, mut mul) = (0u32, 1u32);
        for &c in digits {
            let d = (c as char).to_digit(radix)?;
            if mul as u64 * radix as u64 > u32::MAX as u64 {
                mul_small(&mut mag, mul, acc);
                (acc, mul) = (0, 1);
            }
            acc = acc * radix + d;
            mul *= radix;
        }
        mul_small(&mut mag, mul, acc);
        Some(Big::new(false, mag))
    }
    pub fn to_string_radix(&self, radix: u32) -> String {
        if self.is_zero() {
            return "0".into();
        }
        let (mut chunk, mut n) = (radix, 1);
        while chunk as u64 * radix as u64 <= u32::MAX as u64 {
            chunk *= radix;
            n += 1;
        }
        let mut v = self.mag.clone();
        let mut out: Vec<u8> = Vec::new();
        while !v.is_empty() {
            let mut r = div_small(&mut v, chunk);
            for _ in 0..n {
                if v.is_empty() && r == 0 {
                    break;
                }
                out.push(crate::numconv::digit_char(r % radix) as u8);
                r /= radix;
            }
        }
        if self.neg {
            out.push(b'-');
        }
        out.reverse();
        String::from_utf8(out).unwrap_or_default()
    }
}
