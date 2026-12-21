//! FFT compleja radix-2 iterativa en f64 (tamanos potencia de dos).

use std::f64::consts::PI;

/// Tamano maximo admitido (el del analizador).
pub(crate) const MAX_FFT: usize = 1 << 16;

#[derive(Clone, Debug)]
pub(crate) struct Fft {
    n: usize,
    cos: Vec<f64>,
    sin: Vec<f64>,
    rev: Vec<u32>,
}

impl Fft {
    /// Bytes de las tablas para un tamano `n`.
    pub(crate) fn bytes_for(n: usize) -> usize {
        let n = n.clamp(2, MAX_FFT).next_power_of_two();
        std::mem::size_of::<Fft>() + n / 2 * 16 + n * 4
    }

    /// `n` se ajusta a una potencia de dos entre 2 y `MAX_FFT`.
    pub(crate) fn new(n: usize) -> Fft {
        let n = n.clamp(2, MAX_FFT).next_power_of_two();
        let bits = n.trailing_zeros();
        let rev = (0..n as u32).map(|i| i.reverse_bits() >> (32 - bits)).collect();
        let half = n / 2;
        let cos = (0..half).map(|k| (2.0 * PI * k as f64 / n as f64).cos()).collect();
        let sin = (0..half).map(|k| (2.0 * PI * k as f64 / n as f64).sin()).collect();
        Fft { n, cos, sin, rev }
    }

    /// Transformada directa (signo -) en el sitio, sin normalizar. `re` e `im` miden `len()`.
    pub(crate) fn forward(&self, re: &mut [f64], im: &mut [f64]) {
        self.run(re, im, -1.0);
    }

    /// Transformada inversa (signo +) en el sitio, sin dividir por N.
    pub(crate) fn inverse(&self, re: &mut [f64], im: &mut [f64]) {
        self.run(re, im, 1.0);
    }

    fn run(&self, re: &mut [f64], im: &mut [f64], sign: f64) {
        let n = self.n;
        if re.len() < n || im.len() < n {
            return;
        }
        for i in 0..n {
            let j = self.rev[i] as usize;
            if j > i {
                re.swap(i, j);
                im.swap(i, j);
            }
        }
        let mut len = 2;
        while len <= n {
            let half = len / 2;
            let step = n / len;
            for start in (0..n).step_by(len) {
                for k in 0..half {
                    let (c, s) = (self.cos[k * step], sign * self.sin[k * step]);
                    let a = start + k;
                    let b = a + half;
                    let (xr, xi) = (re[b], im[b]);
                    let tr = xr * c - xi * s;
                    let ti = xr * s + xi * c;
                    re[b] = re[a] - tr;
                    im[b] = im[a] - ti;
                    re[a] += tr;
                    im[a] += ti;
                }
            }
            len *= 2;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_dft() {
        let f = Fft::new(16);
        let x: Vec<f64> = (0..16).map(|i| ((i * 7) % 5) as f64 - 2.0).collect();
        let (mut re, mut im) = (x.clone(), vec![0.0; 16]);
        f.forward(&mut re, &mut im);
        for k in 0..16 {
            let (mut sr, mut si) = (0.0, 0.0);
            for (n, v) in x.iter().enumerate() {
                let a = -2.0 * PI * (k * n) as f64 / 16.0;
                sr += v * a.cos();
                si += v * a.sin();
            }
            assert!((sr - re[k]).abs() < 1e-9 && (si - im[k]).abs() < 1e-9);
        }
        f.inverse(&mut re, &mut im);
        for (a, b) in re.iter().zip(&x) {
            assert!((a / 16.0 - b).abs() < 1e-12);
        }
    }
}
