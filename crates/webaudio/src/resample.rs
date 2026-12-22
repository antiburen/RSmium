//! Remuestreo con sinc enventanada (Blackman), determinista: nucleos por fase en `f32` y productos
//! en `f32` en un orden fijo.
//!
//! Con una relacion racional de denominador pequeno (44,1 a 48 kHz son 160/147) cada trama de
//! salida cae en una de `L` fases, y cada fase tiene su nucleo exacto calculado de antemano: una
//! trama es un producto escalar. Con cualquier otra, una tabla de `P` fases por muestra de entrada
//! y la interpolacion lineal entre las dos mas cercanas (dos productos escalares).

use crate::AudioData;
use std::f64::consts::PI;
use std::sync::Arc;

/// Muestras de salida como maximo (todos los canales): 512 MiB en f32.
pub const MAX_RESAMPLED_SAMPLES: usize = 1 << 27;

/// Semiancho del nucleo, en muestras de la senal mas lenta.
const HALF_WIDTH: f64 = 15.0;
/// Frecuencia de corte, respecto de Nyquist de la senal mas lenta: como en Chrome, -6 dB a 0,9 y
/// mas de 45 dB de atenuacion desde 1,05 (lo que se refleja al bajar de frecuencia).
const CUTOFF: f64 = 0.9;

/// Bytes de la tabla de nucleos como mucho (las fases de una relacion racional, o las de la tabla
/// general, que se reducen para caber).
const MAX_TABLE_BYTES: usize = 1 << 20;
/// Fases por muestra de entrada de la tabla general, como mucho y como poco.
const MAX_PHASES: usize = 1024;
const MIN_PHASES: usize = 64;
/// Bytes de los nucleos como mucho, aun con `MIN_PHASES` fases: bajar mas de unas 1000 veces
/// (con frecuencias sin relacion entera pequena) no se remuestrea. Las de un contexto (de 3000 a
/// 768 000 Hz) con las de un archivo (hasta 655 350) se quedan en menos de 2 MiB.
const MAX_KERNEL_BYTES: usize = 8 << 20;

/// Nucleo en `x` muestras de entrada del centro: `c * sinc(pi * c * x) * blackman(u)`, con
/// `c = CUTOFF * cutoff` y `u = |x| / half` (cero desde `u = 1`).
fn kernel(x: f64, cutoff: f64, half: f64) -> f64 {
    let u = x.abs() / half;
    if u >= 1.0 {
        return 0.0;
    }
    let c = CUTOFF * cutoff;
    let a = PI * c * x;
    let s = if a == 0.0 { 1.0 } else { a.sin() / a };
    let w = 0.42 + 0.5 * (PI * u).cos() + 0.08 * (2.0 * PI * u).cos();
    c * s * w
}

/// Como calcula las trama: sus fases y los nucleos de cada una.
#[derive(Debug)]
enum Phases {
    /// `t = j * m / l`: fase `j * m % l`; `l` nucleos.
    Rational { l: u64, m: u64 },
    /// `p` fases por muestra de entrada (`p + 1` nucleos, para interpolar entre dos).
    Table { p: usize },
}

#[derive(Debug)]
struct Kernels {
    phases: Phases,
    /// Productos por trama: de `floor(t) - reach` a `floor(t) + reach + 1`.
    taps: usize,
    reach: usize,
    /// Nucleos uno tras otro, de `taps` cada uno (rellenos con ceros).
    w: Vec<f32>,
}

/// Producto escalar en `f32`, con ocho sumas parciales en un orden fijo.
#[inline]
fn dot(x: &[f32], w: &[f32]) -> f32 {
    let mut acc = [0.0f32; 8];
    let (xc, xr) = x.as_chunks::<8>();
    let (wc, wr) = w.as_chunks::<8>();
    for (a, b) in xc.iter().zip(wc) {
        for i in 0..8 {
            acc[i] += a[i] * b[i];
        }
    }
    let mut s = ((acc[0] + acc[4]) + (acc[1] + acc[5])) + ((acc[2] + acc[6]) + (acc[3] + acc[7]));
    for (a, b) in xr.iter().zip(wr) {
        s += a * b;
    }
    s
}

fn gcd(a: u64, b: u64) -> u64 {
    if b == 0 { a } else { gcd(b, a % b) }
}

impl Kernels {
    /// `None` si los nucleos no caben en `MAX_KERNEL_BYTES`.
    fn new(from: f64, to: f64, cutoff: f64, half: f64) -> Option<Kernels> {
        let reach = half.ceil() as usize;
        let taps = 2 * reach + 2;
        // Nucleo de la fase `phi` en [0, 1): el producto `i` es la muestra `floor(t) - reach + i`.
        let push = |w: &mut Vec<f32>, phi: f64| {
            w.extend((0..taps).map(|i| kernel(phi + reach as f64 - i as f64, cutoff, half) as f32));
        };
        let whole = |v: f64| v.fract() == 0.0 && v > 0.0 && v < 4.0e9;
        if whole(from) && whole(to) {
            let g = gcd(from as u64, to as u64);
            let (l, m) = (to as u64 / g, from as u64 / g);
            if (l as usize).saturating_mul(taps).saturating_mul(4) <= MAX_TABLE_BYTES {
                let mut w = Vec::with_capacity(l as usize * taps);
                for ph in 0..l {
                    push(&mut w, ph as f64 / l as f64);
                }
                return Some(Kernels { phases: Phases::Rational { l, m }, taps, reach, w });
            }
        }
        let p = (MAX_TABLE_BYTES / (taps * 4)).saturating_sub(1).clamp(MIN_PHASES, MAX_PHASES);
        if (p + 1).saturating_mul(taps).saturating_mul(4) > MAX_KERNEL_BYTES {
            return None;
        }
        let mut w = Vec::with_capacity((p + 1) * taps);
        for i in 0..=p {
            push(&mut w, i as f64 / p as f64);
        }
        Some(Kernels { phases: Phases::Table { p }, taps, reach, w })
    }
}

/// Remuestreo de una senal de `len` tramas de `from` a `to` Hz, por tramos de salida: quien llama
/// decide cuanto calcula de una vez.
#[derive(Clone, Debug)]
pub struct Resampler {
    ratio: f64,
    /// `from / to`: la longitud de la salida es `floor(len / inv)`, como en Chrome.
    inv: f64,
    len: usize,
    out_len: usize,
    k: Arc<Kernels>,
}

impl Resampler {
    /// `None` si alguna frecuencia no es valida.
    pub fn new(from: f32, to: f32, len: usize) -> Option<Resampler> {
        let (from, to) = (f64::from(from), f64::from(to));
        if !(from > 0.0 && to > 0.0 && from.is_finite() && to.is_finite()) {
            return None;
        }
        let ratio = to / from;
        let cutoff = ratio.min(1.0);
        let half = HALF_WIDTH / cutoff;
        // Un nucleo que no cabe en memoria (relaciones absurdas): no se remuestrea.
        if half > 1e6 {
            return None;
        }
        let k = Arc::new(Kernels::new(from, to, cutoff, half)?);
        let inv = from / to;
        Some(Resampler { ratio, inv, len, out_len: out_len(len, inv), k })
    }

    /// Con la entrada por llegar: la longitud se da al acabar, con [`Resampler::ended`]. Mientras,
    /// [`Resampler::span`] dice que entrada necesita cada trama de salida y
    /// [`Resampler::fill_from`] la calcula desde un trozo de la entrada.
    pub fn streaming(from: f32, to: f32) -> Option<Resampler> {
        Resampler::new(from, to, usize::MAX)
    }

    /// El mismo remuestreo con la entrada ya entera, de `len` tramas.
    pub fn ended(&self, len: usize) -> Resampler {
        Resampler { len, out_len: out_len(len, self.inv), ..self.clone() }
    }

    /// Tramas de salida.
    pub fn out_len(&self) -> usize {
        self.out_len
    }

    /// Muestras de entrada que mira cada trama de salida (el coste por trama).
    pub fn taps(&self) -> usize {
        match self.k.phases {
            Phases::Rational { .. } => self.k.taps,
            Phases::Table { .. } => 2 * self.k.taps,
        }
    }

    /// Bytes de sus nucleos.
    pub fn bytes(&self) -> usize {
        self.k.w.capacity() * 4
    }

    /// Muestra de entrada de la trama `j` (su parte entera) y su fase.
    #[inline]
    fn at(&self, j: usize) -> (usize, usize, f32) {
        match self.k.phases {
            Phases::Rational { l, m } => {
                let n = j as u128 * u128::from(m);
                let l = u128::from(l);
                ((n / l) as usize, (n % l) as usize, 0.0)
            }
            Phases::Table { p } => {
                let t = j as f64 / self.ratio;
                let q = t.floor();
                let pos = (t - q) * p as f64;
                let i = (pos as usize).min(p - 1);
                (q as usize, i, (pos - i as f64) as f32)
            }
        }
    }

    /// Tramas de entrada que mira la trama de salida `j`: de la primera a la ultima, ambas
    /// incluidas (sin recortar al final de la entrada).
    pub fn span(&self, j: usize) -> (usize, usize) {
        let (q, _, _) = self.at(j);
        (q.saturating_sub(self.k.reach), q + self.k.reach + 1)
    }

    /// Calcula las tramas de salida `first..first + out.len()` del canal `ch`.
    pub fn fill(&self, ch: &[f32], first: usize, out: &mut [f32]) {
        self.fill_from(ch, 0, first, out);
    }

    /// Como [`Resampler::fill`], con un trozo de la entrada que empieza en la trama `start`: el
    /// mismo resultado, bit a bit, si el trozo tiene lo que dice [`Resampler::span`] de cada
    /// trama (o hasta el final de la entrada). Lo que no tenga cuenta como cero.
    pub fn fill_from(&self, ch: &[f32], start: usize, first: usize, out: &mut [f32]) {
        let end = self.len.min(start.saturating_add(ch.len()));
        let k = &*self.k;
        let mut pad = vec![0.0f32; k.taps];
        for (j, o) in (first..).zip(out.iter_mut()) {
            let (q, ph, frac) = self.at(j);
            // De `q - reach` a `q - reach + taps` (los que pasen del final, o de antes del
            // principio, son cero).
            let lo = q as isize - k.reach as isize;
            let x: &[f32] = if lo >= start as isize && (lo as usize) + k.taps <= end {
                let a = lo as usize - start;
                &ch[a..a + k.taps]
            } else {
                for (i, v) in pad.iter_mut().enumerate() {
                    let s = lo + i as isize;
                    *v = if s >= start as isize && (s as usize) < end { ch[s as usize - start] } else { 0.0 };
                }
                &pad
            };
            let w = &k.w[ph * k.taps..(ph + 1) * k.taps];
            let v = match k.phases {
                Phases::Rational { .. } => dot(x, w),
                Phases::Table { .. } => {
                    let a = dot(x, w);
                    let b = dot(x, &k.w[(ph + 1) * k.taps..(ph + 2) * k.taps]);
                    a + (b - a) * frac
                }
            };
            *o = if v.is_finite() { v } else { 0.0 };
        }
    }
}

/// Tramas de salida de `len` de entrada: `floor(len / (from / to))`, la cuenta de Chrome (que con
/// 48 000 tramas de 48 kHz a 44,1 kHz da 44 099, no 44 100).
fn out_len(len: usize, inv: f64) -> usize {
    let n = (len as f64 / inv).floor();
    if n < usize::MAX as f64 { n as usize } else { usize::MAX }
}

/// Remuestrea `data` a `sample_rate`. Con la misma frecuencia devuelve una copia. Si la salida pasaria
/// de `MAX_RESAMPLED_SAMPLES` se trunca.
pub fn resample(data: &AudioData, sample_rate: f32) -> AudioData {
    resample_max(data, sample_rate, MAX_RESAMPLED_SAMPLES)
}

fn resample_max(data: &AudioData, sample_rate: f32, max_samples: usize) -> AudioData {
    let len = data.frames();
    let Some(r) = Resampler::new(data.sample_rate, sample_rate, len).filter(|_| data.sample_rate != sample_rate) else {
        let mut d = data.clone();
        if sample_rate > 0.0 && sample_rate.is_finite() {
            d.sample_rate = sample_rate;
        }
        return d;
    };
    let max_frames = max_samples / data.channels.len().max(1);
    let out_len = r.out_len().min(max_frames);
    let channels = data
        .channels
        .iter()
        .map(|ch| {
            let mut out = vec![0.0; out_len];
            r.fill(&ch[..len.min(ch.len())], 0, &mut out);
            out
        })
        .collect();
    AudioData { sample_rate, channels }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn same_rate_clones() {
        let d = AudioData { sample_rate: 44100.0, channels: vec![vec![1.0, 2.0]] };
        assert_eq!(resample(&d, 44100.0), d);
    }

    #[test]
    fn sine_survives_upsampling() {
        let n = 2000;
        let f = 1000.0;
        let d = AudioData { sample_rate: 22050.0, channels: vec![(0..n).map(|i| (2.0 * PI * f * i as f64 / 22050.0).sin() as f32).collect()] };
        let r = resample(&d, 44100.0);
        assert_eq!(r.frames(), 2 * n);
        for j in 500..3000 {
            let want = (2.0 * PI * f * j as f64 / 44100.0).sin();
            assert!((r.channels[0][j] as f64 - want).abs() < 2e-3, "{j}");
        }
    }

    /// La salida se trunca en el tope (aqui pequeno: el de verdad son 512 MiB).
    #[test]
    fn output_is_bounded() {
        let d = AudioData { sample_rate: 3000.0, channels: vec![vec![0.5; 100]; 2] };
        let r = resample_max(&d, 48000.0, 1000);
        assert_eq!((r.frames(), r.channels.len()), (500, 2));
        assert_eq!(resample_max(&d, 48000.0, usize::MAX).frames(), 1600);
        let r = Resampler::new(3000.0, 768_000.0, 10).unwrap();
        assert_eq!(r.out_len(), 2560);
        assert!(Resampler::new(0.0, 48000.0, 10).is_none() && Resampler::new(48000.0, f32::NAN, 10).is_none());
    }

    /// Los nucleos caben siempre en `MAX_KERNEL_BYTES`: de 48 001 a 1 Hz harian falta 374 MB, y no
    /// se remuestrea; entre las frecuencias de un contexto y las de un archivo, siempre.
    #[test]
    fn kernels_are_bounded() {
        assert!(Resampler::new(48_001.0, 1.0, 10).is_none());
        assert!(Resampler::new(48_001.5, 1.0, 10).is_none());
        for ctx in [3000.0, 8000.0, 22_050.0, 44_100.0, 48_000.0, 96_000.0, 768_000.0] {
            for file in [1.0, 7.0, 1000.0, 8000.0, 11_025.0, 44_100.0, 48_000.0, 88_200.5, 192_000.0, 655_349.0, 655_350.0] {
                match Resampler::new(file, ctx, 10) {
                    Some(r) => assert!(r.bytes() <= MAX_KERNEL_BYTES, "{file} {ctx}: {}", r.bytes()),
                    // Solo al bajar mas de mil veces.
                    None => assert!(file / ctx > 1000.0, "{file} {ctx}"),
                }
            }
            for file in [655_349.0, 655_350.0, 192_000.0, 96_000.5] {
                let r = Resampler::new(file, ctx, 10).unwrap();
                assert!(r.bytes() <= 2 << 20, "{file} {ctx}: {}", r.bytes());
            }
        }
    }

    /// Por trozos, mientras llega la entrada, da lo mismo bit a bit que con la entrada entera.
    #[test]
    fn streaming_matches_fill_bit_for_bit() {
        let mut x = 7u64;
        let mut noise = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((x >> 40) as f32 / (1u64 << 23) as f32) - 1.0
        };
        for (from, to, len) in [
            (44_100.0, 48_000.0, 5000),
            (48_000.0, 44_100.0, 4321),
            (8000.0, 96_000.0, 700),
            (96_000.0, 8000.0, 9000),
            (22_050.0, 22_051.0, 3),
            (3000.0, 768_000.0, 40),
        ] {
            let input: Vec<f32> = (0..len).map(|_| noise()).collect();
            let whole = Resampler::new(from, to, len).unwrap();
            let mut want = vec![0.0; whole.out_len()];
            whole.fill(&input, 0, &mut want);
            for chunk in [1usize, 7, 64, 1000] {
                // La entrada llega de `chunk` en `chunk`; se calcula lo que ya se puede y se
                // olvida la entrada que ya no hace falta.
                let s = Resampler::streaming(from, to).unwrap();
                let (mut win, mut start, mut fed, mut got) = (Vec::new(), 0usize, 0usize, Vec::new());
                while fed < len {
                    let n = chunk.min(len - fed);
                    win.extend_from_slice(&input[fed..fed + n]);
                    fed += n;
                    let mut j = got.len();
                    while s.span(j).1 < fed {
                        j += 1;
                    }
                    let mut part = vec![0.0; j - got.len()];
                    s.fill_from(&win, start, got.len(), &mut part);
                    got.extend(part);
                    let keep_from = s.span(got.len()).0.min(fed);
                    win.drain(..keep_from - start);
                    start = keep_from;
                }
                let e = s.ended(len);
                let mut part = vec![0.0; e.out_len() - got.len()];
                e.fill_from(&win, start, got.len(), &mut part);
                got.extend(part);
                assert_eq!(got.len(), want.len());
                assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "{from} {to} {len} {chunk}");
            }
        }
    }

    #[test]
    fn deterministic() {
        let d = AudioData { sample_rate: 48000.0, channels: vec![(0..999).map(|i| ((i * 37) % 101) as f32 / 101.0).collect()] };
        assert_eq!(resample(&d, 44100.0), resample(&d, 44100.0));
    }

    /// Longitudes medidas en Chrome (`decodeAudioData` de un WAV en un `OfflineAudioContext`).
    #[test]
    fn lengths_match_chrome() {
        for (from, to, n, want) in [
            (44_100.0, 48_000.0, 100, 108),
            (44_100.0, 48_000.0, 147, 160),
            (44_100.0, 48_000.0, 44_100, 48_000),
            (44_100.0, 48_000.0, 48_000, 52_244),
            (48_000.0, 44_100.0, 1, 0),
            (48_000.0, 44_100.0, 147, 135),
            (48_000.0, 44_100.0, 48_000, 44_099),
            (22_050.0, 48_000.0, 1001, 2179),
            (8000.0, 44_100.0, 1000, 5512),
            (44_100.0, 47_999.0, 44_100, 47_999),
            (96_000.0, 44_100.0, 48_000, 22_049),
            (11_025.0, 22_050.0, 1001, 2002),
        ] {
            assert_eq!(Resampler::new(from, to, n).unwrap().out_len(), want, "{from} {to} {n}");
        }
    }

    /// El nucleo en `f32` por fases da lo mismo, salvo el redondeo, que el sinc enventanado
    /// calculado en `f64` en cada producto (lo que se hacia antes).
    #[test]
    fn matches_the_f64_kernel() {
        let mut x = 11u64;
        let mut noise = || {
            x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            ((x >> 40) as f32 / (1u64 << 23) as f32) - 1.0
        };
        for (from, to) in
            [(44_100.0f32, 48_000.0f32), (48_000.0, 44_100.0), (22_050.0, 48_000.0), (44_100.0, 47_999.0), (48_000.0, 8000.0), (3000.0, 768_000.0)]
        {
            let input: Vec<f32> = (0..3000).map(|_| noise()).collect();
            let r = Resampler::new(from, to, input.len()).unwrap();
            let mut got = vec![0.0; r.out_len().min(4000)];
            r.fill(&input, 0, &mut got);
            let (fi, fo) = (f64::from(from), f64::from(to));
            let cutoff = (fo / fi).min(1.0);
            let half = HALF_WIDTH / cutoff;
            for (j, g) in got.iter().enumerate() {
                let t = j as f64 * fi / fo;
                let lo = (t - half).ceil().max(0.0) as usize;
                let hi = ((t + half).floor() as usize).min(input.len() - 1);
                let want: f64 = (lo..=hi).map(|k| f64::from(input[k]) * kernel(t - k as f64, cutoff, half)).sum();
                assert!((f64::from(*g) - want).abs() < 2e-6, "{from} {to} {j}: {g} {want}");
            }
        }
    }

    /// Respuesta del filtro, como la de Chrome (medida con tonos en `decodeAudioData`: -0,34 dB a
    /// 0,8 de Nyquist, -6,0 a 0,9, -14,1 a 0,95, -21,7 a 0,98 y, al bajar, -32,5 a 1,02 y -46,6 a
    /// 1,05): plana hasta 0,6 de Nyquist, -6 dB a 0,9 y al menos 45 dB de atenuacion desde 1,05.
    #[test]
    fn filter_response() {
        let gain = |from: f32, to: f32, f: f64| {
            let n = 20_000;
            let x: Vec<f32> = (0..n).map(|i| (2.0 * PI * f * i as f64 / f64::from(from)).sin() as f32).collect();
            let r = Resampler::new(from, to, n).unwrap();
            let mut o = vec![0.0; r.out_len()];
            r.fill(&x, 0, &mut o);
            let mid = &o[o.len() / 4..3 * o.len() / 4];
            let rms = (mid.iter().map(|&v| f64::from(v).powi(2)).sum::<f64>() / mid.len() as f64).sqrt();
            20.0 * (rms * 2f64.sqrt()).log10()
        };
        for (from, to) in [(44_100.0, 48_000.0), (48_000.0, 44_100.0), (22_050.0, 48_000.0)] {
            let nyq = f64::from(from).min(f64::from(to)) / 2.0;
            for k in 1..=12 {
                let g = gain(from, to, nyq * 0.6 * k as f64 / 12.0);
                assert!(g.abs() < 0.05, "{from} {to} {k}: {g}");
            }
            for (k, want, tol) in [(0.8, -0.44, 0.1), (0.9, -6.0, 0.3), (0.95, -13.4, 0.5), (0.98, -20.2, 0.7)] {
                let g = gain(from, to, nyq * k);
                assert!((g - want).abs() < tol, "{from} {to} {k}: {g}");
            }
        }
        // Hasta Nyquist de la entrada (24 kHz son 1,088 veces el de la salida).
        for k in [1.05, 1.07, 1.085] {
            let g = gain(48_000.0, 44_100.0, 22_050.0 * k);
            assert!(g < -45.0, "{k}: {g}");
        }
    }
}
