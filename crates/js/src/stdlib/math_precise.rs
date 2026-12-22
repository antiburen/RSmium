//! `Math.f16round` y `Math.sumPrecise`.

use super::*;

/// El binary16 mas cercano a `x` (empates al par), como doble.
fn f16round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    let a = x.abs();
    // Entre 65504 (el mayor) y 65536 empata en 65520, que va a infinito.
    let r = if a >= 65520.0 {
        f64::INFINITY
    } else {
        // Exponente de `a`; por debajo de -14 son subnormales, todos con el mismo paso.
        let e = (((a.to_bits() >> 52) as i32) - 1023).max(-14);
        let step = f64::from_bits(((e - 10 + 1023) as u64) << 52);
        (a / step).round_ties_even() * step
    };
    r.copysign(x)
}

/// Palabras de 32 bits de la suma exacta, en unidades de 2^-1074: caben el mayor doble (2098
/// bits) y el acarreo de 2^53 sumandos.
const LIMBS: usize = 68;

/// Suma exacta de dobles finitos en coma fija.
struct Exact {
    limbs: [i64; LIMBS],
    pending: u32,
}

impl Exact {
    fn add(&mut self, x: f64) {
        let bits = x.to_bits();
        let exp = ((bits >> 52) & 0x7FF) as usize;
        let frac = bits & ((1 << 52) - 1);
        let (mant, shift) = if exp == 0 { (frac, 0) } else { (frac | 1 << 52, exp - 1) };
        let v = u128::from(mant) << (shift % 32);
        let sign = if bits >> 63 != 0 { -1 } else { 1 };
        for k in 0..3 {
            self.limbs[shift / 32 + k] += sign * i64::from((v >> (32 * k)) as u32);
        }
        // Cada palabra admite 2^31 sumas antes de desbordar.
        self.pending += 1;
        if self.pending == 1 << 30 {
            self.carry();
        }
    }
    /// Deja cada palabra menor en 32 bits; la ultima guarda el signo.
    fn carry(&mut self) {
        let mut c = 0;
        for l in &mut self.limbs[..LIMBS - 1] {
            let v = *l + c;
            *l = v & 0xFFFF_FFFF;
            c = v >> 32;
        }
        self.limbs[LIMBS - 1] += c;
        self.pending = 0;
    }
    fn bit(&self, i: usize) -> u64 {
        (self.limbs[i / 32] >> (i % 32)) as u64 & 1
    }
    /// El doble mas cercano a la suma (empates al par).
    fn round(mut self) -> f64 {
        self.carry();
        let neg = self.limbs[LIMBS - 1] < 0;
        if neg {
            for l in &mut self.limbs {
                *l = -*l;
            }
            self.carry();
        }
        let Some(top) = self.limbs.iter().rposition(|&l| l != 0) else { return 0.0 };
        let len = top * 32 + (64 - self.limbs[top].leading_zeros() as usize);
        let value = if len <= 53 {
            // Subnormales y el primer exponente normal: los bits son el propio entero.
            let int = (self.limbs[1] as u64) << 32 | self.limbs[0] as u64;
            f64::from_bits(int)
        } else {
            let mut shift = len - 53;
            let mut mant = 0;
            for i in (shift..len).rev() {
                mant = mant << 1 | self.bit(i);
            }
            let half = self.bit(shift - 1) != 0;
            let below = shift - 1;
            let sticky = self.limbs[..below / 32].iter().any(|&l| l != 0) || self.limbs[below / 32] & ((1i64 << (below % 32)) - 1) != 0;
            if half && (sticky || mant & 1 != 0) {
                mant += 1;
                if mant == 1 << 53 {
                    mant >>= 1;
                    shift += 1;
                }
            }
            if shift + 1 >= 0x7FF { f64::INFINITY } else { f64::from_bits(((shift + 1) as u64) << 52 | (mant - (1 << 52))) }
        };
        if neg { -value } else { value }
    }
}

fn math_f16round(rt: &mut Runtime, a: Args) -> Res<Value> {
    let v = rt.arg(&a, 0);
    let x = rt.to_number(v)?;
    Ok(Value::number(f16round(x)))
}

/// Lo visto hasta ahora por `sumPrecise`.
#[derive(Clone, Copy, PartialEq)]
enum Seen {
    MinusZero,
    Finite,
    PlusInf,
    MinusInf,
    NaN,
}

fn sum_precise(rt: &mut Runtime, a: Args) -> Res<Value> {
    let items = rt.arg(&a, 0);
    if items.is_nullish() {
        return Err(rt.type_err("Math.sumPrecise called on null or undefined"));
    }
    let (it, next) = rt.get_iterator(items)?;
    rt.keep(it);
    rt.keep(next);
    let mut seen = Seen::MinusZero;
    let mut sum = Exact { limbs: [0; LIMBS], pending: 0 };
    let mark = rt.tmp.len();
    loop {
        rt.tick()?;
        let Some(v) = rt.iter_step(it, next)? else { break };
        let Some(n) = v.as_number() else {
            let e = rt.type_err("Math.sumPrecise: every value must be a number");
            return rt.iter_close_err(it, e);
        };
        seen = match seen {
            Seen::NaN => Seen::NaN,
            _ if n.is_nan() => Seen::NaN,
            Seen::MinusInf if n == f64::INFINITY => Seen::NaN,
            Seen::PlusInf if n == f64::NEG_INFINITY => Seen::NaN,
            Seen::PlusInf | Seen::MinusInf => seen,
            _ if n == f64::INFINITY => Seen::PlusInf,
            _ if n == f64::NEG_INFINITY => Seen::MinusInf,
            _ if n == 0.0 && n.is_sign_negative() => seen,
            _ => {
                sum.add(n);
                Seen::Finite
            }
        };
        rt.tmp.truncate(mark);
    }
    Ok(Value::number(match seen {
        Seen::MinusZero => -0.0,
        Seen::Finite => sum.round(),
        Seen::PlusInf => f64::INFINITY,
        Seen::MinusInf => f64::NEG_INFINITY,
        Seen::NaN => f64::NAN,
    }))
}

pub(crate) fn init(rt: &mut Runtime) {
    let k = rt.key("Math");
    let g = rt.global;
    let Ok(Some(math)) = rt.get_own(g, k).map(|d| d.and_then(|d| d.value.as_obj())) else { return };
    rt.method(math, "f16round", 1, math_f16round);
    rt.method(math, "sumPrecise", 1, sum_precise);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exact(v: &[f64]) -> f64 {
        let mut s = Exact { limbs: [0; LIMBS], pending: 0 };
        for &x in v {
            s.add(x);
        }
        s.round()
    }

    #[test]
    fn suma_exacta() {
        assert_eq!(exact(&[1e20, 0.1, -1e20]), 0.1);
        assert_eq!(exact(&[1e308, 1e308, -1e308]), 1e308);
        assert_eq!(exact(&[1e308, 1e308]), f64::INFINITY);
        assert_eq!(exact(&[-1e308, -1e308]), f64::NEG_INFINITY);
        // Empates al par alrededor de 2^53, y el bit pegajoso que los deshace.
        let two53 = 9007199254740992.0;
        assert_eq!(exact(&[two53, 1.0]), two53);
        assert_eq!(exact(&[two53, 3.0]), two53 + 4.0);
        assert_eq!(exact(&[two53, 1.0, f64::from_bits(1)]), two53 + 2.0);
        assert_eq!(exact(&[-two53, -1.0, -f64::from_bits(1)]), -two53 - 2.0);
        // Subnormales y el paso a normales.
        let min = f64::from_bits(1);
        assert_eq!(exact(&[min, min]), f64::from_bits(2));
        assert_eq!(exact(&[f64::MIN_POSITIVE, -min]), f64::from_bits((1 << 52) - 1));
        assert_eq!(exact(&[f64::MAX, -f64::MAX]), 0.0);
        // Contra la suma de enteros, que es exacta: mil valores que caben en i64.
        let mut r = 0x1234_5678_u64;
        let mut vals = Vec::new();
        let mut total = 0i64;
        for _ in 0..1000 {
            r = r.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let v = (r >> 20) as i64 - (1 << 43);
            total += v;
            vals.push(v as f64 * 0.5);
        }
        assert_eq!(exact(&vals), total as f64 * 0.5);
    }

    #[test]
    fn f16() {
        for (x, y) in [
            (1.337, 1.3369140625),
            (65519.99999999999, 65504.0),
            (65520.0, f64::INFINITY),
            (-65520.0, f64::NEG_INFINITY),
            (2.980232238769531e-8, 0.0),
            (2.980_232_238_769_532e-8, 5.960464477539063e-8),
            (6.103515625e-5, 6.103515625e-5),
            // Redondear antes a f32 daria otro resultado.
            (1.0004882812500002, 1.0009765625),
            (1.00048828125, 1.0),
        ] {
            assert_eq!(f16round(x), y, "{x}");
        }
        assert!(f16round(-0.0).is_sign_negative() && f16round(f64::NAN).is_nan());
    }
}
