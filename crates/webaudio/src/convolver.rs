//! ConvolverNode: convolucion por particiones crecientes en frecuencia, sin latencia.
//!
//! La respuesta se reparte en etapas de bloque `B` creciente (un cuanto, 2, 4... hasta
//! `MAX_BLOCK`). La primera empieza en 0 y se calcula en cada cuanto; las demas empiezan en `2B`,
//! asi que lo que calculan al completar un bloque de entrada se oye a partir de `B` tramas despues
//! y nunca llega tarde. El coste por trama crece con el logaritmo de la longitud, no con ella.
//! Los espectros se guardan en `f32`; las cuentas, en `f64`.

use crate::fft::{Fft, MAX_FFT};
use crate::mix::Bus;
use crate::{AudioData, QUANTUM};

/// Muestras como maximo de la respuesta al impulso; lo que pase se descarta.
pub const MAX_CONVOLVER_FRAMES: usize = 1 << 20;

/// Bloque mayor de una etapa (su FFT mide el doble).
const MAX_BLOCK: usize = MAX_FFT / 2;
/// Particiones de la primera etapa (la de bloque de un cuanto).
const FIRST_PARTS: usize = 4;

/// Escala de normalizacion de la especificacion (calculateNormalizationScale).
pub(crate) fn normalization_scale(data: &AudioData) -> f64 {
    const GAIN_CALIBRATION: f64 = 0.00125;
    const GAIN_CALIBRATION_SAMPLE_RATE: f64 = 44100.0;
    const MIN_POWER: f64 = 0.000125;
    let nch = data.channels.len();
    let len = data.frames();
    let mut power = 0.0f64;
    for ch in &data.channels {
        power += ch.iter().map(|&x| x as f64 * x as f64).sum::<f64>();
    }
    let mut power = (power / (nch * len).max(1) as f64).sqrt();
    if !power.is_finite() || power < MIN_POWER {
        power = MIN_POWER;
    }
    let mut scale = GAIN_CALIBRATION / power;
    if data.sample_rate > 0.0 && data.sample_rate.is_finite() {
        scale *= GAIN_CALIBRATION_SAMPLE_RATE / data.sample_rate as f64;
    }
    if nch == 4 {
        scale *= 0.5;
    }
    scale
}

type Cplx = [f32; 2];

/// Etapa de bloque `block`: cubre la respuesta desde `offset` en `parts` particiones de `block`.
#[derive(Debug)]
struct Stage {
    block: usize,
    offset: usize,
    parts: usize,
    fft: Fft,
    /// `[canal de la respuesta][particion * (block + 1) + bin]`.
    spectra: Vec<Vec<Cplx>>,
    /// Linea de retardo en frecuencia por entrada: `parts` espectros, anillo.
    fdl: Vec<Vec<Cplx>>,
    head: usize,
    /// Salida por canal, anillo de `2 * block` indexado por la trama.
    out: [Vec<f32>; 2],
}

impl Stage {
    fn bins(&self) -> usize {
        self.block + 1
    }
}

#[derive(Debug)]
pub(crate) struct Convolver {
    stages: Vec<Stage>,
    /// Canales de la respuesta (1, 2 o 4); 0 sin respuesta.
    nir: usize,
    /// Entrada reciente por canal de entrada, anillo de `hist_len` tramas.
    hist: Vec<Vec<f32>>,
    hist_len: usize,
    /// Tramas procesadas desde que se fijo la respuesta.
    frames: usize,
    re: Vec<f64>,
    im: Vec<f64>,
}

impl Convolver {
    pub(crate) fn new() -> Convolver {
        Convolver { stages: Vec::new(), nir: 0, hist: Vec::new(), hist_len: 0, frames: 0, re: Vec::new(), im: Vec::new() }
    }

    /// Bytes que ocupa (espectros, lineas de retardo y anillos).
    pub(crate) fn bytes(&self) -> usize {
        let cplx = std::mem::size_of::<Cplx>();
        let stages: usize = self
            .stages
            .iter()
            .map(|s| (s.spectra.iter().map(Vec::len).sum::<usize>() + s.fdl.iter().map(Vec::len).sum::<usize>()) * cplx + 2 * s.out[0].len() * 4)
            .sum();
        stages + self.hist.len() * self.hist_len * 4 + (self.re.len() + self.im.len()) * 8
    }

    /// Bytes que ocuparia con una respuesta de `frames` tramas y `channels` canales, sin calcularla.
    pub(crate) fn bytes_for(frames: usize, channels: usize) -> usize {
        let frames = frames.min(MAX_CONVOLVER_FRAMES);
        let (mut total, mut max_block) = (0usize, QUANTUM);
        for (block, _, parts) in layout(frames) {
            // Espectros de la respuesta, de dos entradas como mucho y anillos de salida.
            total += (channels + 2) * parts * (block + 1) * 8 + 2 * 2 * block * 4;
            max_block = max_block.max(block);
        }
        total + 2 * 2 * max_block * 4 + 2 * 2 * max_block * 8
    }

    /// Fija la respuesta (ya a la frecuencia del contexto). Canales admitidos: 1, 2 o 4.
    pub(crate) fn set(&mut self, data: Option<&AudioData>, normalize: bool) {
        *self = Convolver::new();
        let Some(d) = data else { return };
        let nch = d.channels.len();
        if !matches!(nch, 1 | 2 | 4) || d.frames() == 0 {
            return;
        }
        let scale = if normalize { normalization_scale(d) } else { 1.0 };
        let len = d.frames().min(MAX_CONVOLVER_FRAMES);
        let mut max_block = QUANTUM;
        for (block, offset, parts) in layout(len) {
            max_block = max_block.max(block);
            let n = 2 * block;
            let fft = Fft::new(n);
            let (mut re, mut im) = (vec![0.0f64; n], vec![0.0f64; n]);
            let spectra = d
                .channels
                .iter()
                .map(|ch| {
                    let mut s = Vec::with_capacity(parts * (block + 1));
                    for p in 0..parts {
                        re.fill(0.0);
                        im.fill(0.0);
                        for k in 0..block {
                            let i = offset + p * block + k;
                            let x = if i < len { ch.get(i).copied().unwrap_or(0.0) as f64 } else { 0.0 };
                            re[k] = if x.is_finite() { x * scale } else { 0.0 };
                        }
                        fft.forward(&mut re, &mut im);
                        s.extend((0..=block).map(|b| [re[b] as f32, im[b] as f32]));
                    }
                    s
                })
                .collect();
            self.stages.push(Stage { block, offset, parts, fft, spectra, fdl: Vec::new(), head: 0, out: [vec![0.0; n], vec![0.0; n]] });
        }
        self.nir = nch;
        self.hist_len = 2 * max_block;
        self.re = vec![0.0; 2 * max_block];
        self.im = vec![0.0; 2 * max_block];
    }

    pub(crate) fn process(&mut self, input: &Bus, out: &mut Bus) {
        let nir = self.nir;
        if nir == 0 {
            out.silence(1);
            return;
        }
        let nin = input.channels().min(2);
        // Una entrada mono con respuesta de 4 canales se trata como estereo (L = R).
        let in_ch = if nir == 4 { 2 } else { nin };
        let out_ch = if nin == 1 && nir == 1 { 1 } else { 2 };
        while self.hist.len() < in_ch {
            self.hist.push(vec![0.0; self.hist_len]);
        }
        let at = self.frames % self.hist_len;
        for c in 0..in_ch {
            let src = input.ch(c.min(nin - 1));
            for (k, x) in src.iter().take(QUANTUM).enumerate() {
                self.hist[c][at + k] = if x.is_finite() { *x } else { 0.0 };
            }
        }
        let now = self.frames;
        self.frames += QUANTUM;
        // Rutas (entrada, canal de la respuesta) que suman en cada salida.
        let routes: &[&[(usize, usize)]] = match (nir, in_ch) {
            (1, 1) => &[&[(0, 0)]],
            (1, _) => &[&[(0, 0)], &[(1, 0)]],
            (2, 1) => &[&[(0, 0)], &[(0, 1)]],
            (2, _) => &[&[(0, 0)], &[(1, 1)]],
            _ => &[&[(0, 0), (1, 2)], &[(0, 1), (1, 3)]],
        };
        let end = self.frames;
        // La primera etapa da lo de este cuanto; las demas, lo que sonara a partir del siguiente
        // bloque suyo, y escriben donde aun se esta leyendo: despues de leer.
        compute(&mut self.stages[0], &self.hist, self.hist_len, end, in_ch, &routes[..out_ch], &mut self.re, &mut self.im);
        out.silence(out_ch);
        for o in 0..out_ch {
            let dst = out.ch_mut(o);
            for st in self.stages.iter() {
                let ring = &st.out[o];
                let n = ring.len();
                for (k, d) in dst.iter_mut().take(QUANTUM).enumerate() {
                    *d += ring[(now + k) % n];
                }
            }
        }
        for st in self.stages.iter_mut().skip(1) {
            if end.is_multiple_of(st.block) {
                compute(st, &self.hist, self.hist_len, end, in_ch, &routes[..out_ch], &mut self.re, &mut self.im);
            }
        }
    }
}

/// Etapas para una respuesta de `len` tramas: (bloque, inicio, particiones).
fn layout(len: usize) -> Vec<(usize, usize, usize)> {
    let mut v = vec![(QUANTUM, 0, len.div_ceil(QUANTUM).min(FIRST_PARTS))];
    let (mut block, mut offset) = (QUANTUM, FIRST_PARTS * QUANTUM);
    while offset < len {
        block = (block * 2).min(MAX_BLOCK);
        // Cada etapa empieza al menos dos bloques suyos despues del principio.
        debug_assert!(offset >= 2 * block);
        let rest = (len - offset).div_ceil(block);
        let parts = if block == MAX_BLOCK { rest } else { rest.min(2) };
        v.push((block, offset, parts));
        offset += parts * block;
    }
    v
}

/// Un bloque de la etapa `st`: la entrada que acaba en `end` (multiplo de su bloque) por sus
/// particiones; el resultado se oye en `[end - B + inicio, end + inicio)`.
#[allow(clippy::too_many_arguments)]
fn compute(st: &mut Stage, hist: &[Vec<f32>], hist_len: usize, end: usize, in_ch: usize, routes: &[&[(usize, usize)]], re: &mut [f64], im: &mut [f64]) {
    let (b, bins, n) = (st.block, st.bins(), 2 * st.block);
    let (re, im) = (&mut re[..n], &mut im[..n]);
    while st.fdl.len() < in_ch {
        st.fdl.push(vec![[0.0; 2]; st.parts * bins]);
    }
    st.head = (st.head + 1) % st.parts;
    let head = st.head;
    for (c, h) in hist.iter().enumerate().take(in_ch) {
        // Las ultimas 2B tramas de la entrada (ceros antes del principio).
        for k in 0..n {
            let t = end + k;
            re[k] = if t < n { 0.0 } else { f64::from(h[(t - n) % hist_len]) };
        }
        im.fill(0.0);
        st.fft.forward(re, im);
        for (bin, x) in st.fdl[c][head * bins..(head + 1) * bins].iter_mut().enumerate() {
            *x = [re[bin] as f32, im[bin] as f32];
        }
    }
    let first = end - b + st.offset;
    for (o, paths) in routes.iter().enumerate() {
        re.fill(0.0);
        im.fill(0.0);
        for &(ic, rc) in paths.iter() {
            let (fdl, spec) = (&st.fdl[ic], &st.spectra[rc]);
            for p in 0..st.parts {
                let slot = (head + st.parts - p) % st.parts;
                let x = &fdl[slot * bins..(slot + 1) * bins];
                let h = &spec[p * bins..(p + 1) * bins];
                for bin in 0..bins {
                    let ([xr, xi], [hr, hi]) = (x[bin], h[bin]);
                    let (xr, xi, hr, hi) = (f64::from(xr), f64::from(xi), f64::from(hr), f64::from(hi));
                    re[bin] += xr * hr - xi * hi;
                    im[bin] += xr * hi + xi * hr;
                }
            }
        }
        // Simetria conjugada de una senal real.
        for bin in 1..b {
            re[n - bin] = re[bin];
            im[n - bin] = -im[bin];
        }
        st.fft.inverse(re, im);
        let ring = &mut st.out[o];
        for k in 0..b {
            ring[(first + k) % n] = (re[b + k] / n as f64) as f32;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numeros pseudoaleatorios deterministas en [-1, 1).
    fn noise(n: usize, seed: u64) -> Vec<f32> {
        let mut s = seed | 1;
        (0..n)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                (s >> 40) as f32 / (1u64 << 23) as f32 - 1.0
            })
            .collect()
    }

    /// Pasa `x` (mono) por un convolver con respuesta mono `h`, sin normalizar.
    fn run(h: &[f32], x: &[f32]) -> Vec<f32> {
        let mut c = Convolver::new();
        c.set(Some(&AudioData { sample_rate: 48000.0, channels: vec![h.to_vec()] }), false);
        let (mut input, mut out, mut y) = (Bus::new(), Bus::new(), Vec::new());
        for q in x.chunks(QUANTUM) {
            input.silence(1);
            input.ch_mut(0)[..q.len()].copy_from_slice(q);
            c.process(&input, &mut out);
            y.extend_from_slice(&out.ch(0)[..q.len()]);
        }
        y
    }

    /// Igual que la convolucion directa, sin latencia, con una respuesta que usa varias etapas.
    #[test]
    fn matches_direct_convolution() {
        let h = noise(3000, 7);
        let x = noise(6000, 11);
        let y = run(&h, &x);
        for (t, got) in y.iter().enumerate() {
            let want: f64 = (0..=t.min(h.len() - 1)).map(|k| f64::from(h[k]) * f64::from(x[t - k])).sum();
            assert!((f64::from(*got) - want).abs() < 1e-4, "trama {t}: {got} frente a {want}");
        }
    }

    /// Una respuesta larga (llega a los bloques de `MAX_BLOCK`): impulsos sueltos a la entrada
    /// devuelven la respuesta desplazada, sin hueco ni retraso en ninguna etapa.
    #[test]
    fn long_response_has_no_gaps() {
        let len = 2 * MAX_FFT + 3 * MAX_BLOCK + 1000;
        assert!(layout(len).iter().any(|s| s.0 == MAX_BLOCK && s.2 > 2), "{:?}", layout(len));
        let h = noise(len, 3);
        let mut x = vec![0.0f32; len + 3 * MAX_BLOCK];
        x[0] = 1.0;
        x[MAX_BLOCK + 77] = -0.5;
        let y = run(&h, &x);
        for (t, got) in y.iter().enumerate() {
            let a = h.get(t).copied().unwrap_or(0.0);
            let b = t.checked_sub(MAX_BLOCK + 77).and_then(|i| h.get(i)).map_or(0.0, |v| -0.5 * v);
            assert!((got - (a + b)).abs() < 1e-4, "trama {t}: {got} frente a {}", a + b);
        }
    }

    /// Lo que ocupa crece con la respuesta y la estimacion previa no se queda corta.
    #[test]
    fn memory_is_estimated() {
        let mut c = Convolver::new();
        let d = AudioData { sample_rate: 48000.0, channels: vec![vec![0.5; 200_000]; 2] };
        c.set(Some(&d), true);
        let mut input = Bus::new();
        input.silence(2);
        c.process(&input, &mut Bus::new());
        assert!(c.bytes() > 200_000 * 2 * 8 && c.bytes() <= Convolver::bytes_for(200_000, 2), "{} {}", c.bytes(), Convolver::bytes_for(200_000, 2));
        // Lo que pasa del maximo no cuenta.
        assert_eq!(Convolver::bytes_for(MAX_CONVOLVER_FRAMES + 1, 1), Convolver::bytes_for(MAX_CONVOLVER_FRAMES, 1));
    }

    /// La respuesta se corta en `MAX_CONVOLVER_FRAMES`: una mas larga ocupa (y cuesta) lo mismo.
    #[test]
    fn long_responses_are_truncated() {
        let size = |frames: usize| {
            let mut c = Convolver::new();
            c.set(Some(&AudioData { sample_rate: 48000.0, channels: vec![vec![0.25; frames]] }), false);
            (c.bytes(), c.stages.iter().map(|s| s.parts * s.block).sum::<usize>())
        };
        let max = size(MAX_CONVOLVER_FRAMES);
        assert!(max.1 >= MAX_CONVOLVER_FRAMES);
        assert_eq!(size(MAX_CONVOLVER_FRAMES + 70_000), max);
    }
}
