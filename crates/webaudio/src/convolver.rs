//! ConvolverNode: convolucion por particiones uniformes en frecuencia (bloques de un cuanto, sin latencia).

use crate::fft::Fft;
use crate::mix::Bus;
use crate::{AudioData, QUANTUM};

/// Muestras como maximo de la respuesta al impulso; lo que pase se descarta.
pub const MAX_CONVOLVER_FRAMES: usize = 1 << 20;

const N: usize = 2 * QUANTUM;
const BINS: usize = QUANTUM + 1;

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

/// Respuesta al impulso: espectros de cada particion, por canal.
#[derive(Debug)]
struct Ir {
    parts: usize,
    /// `[canal][particion * BINS + bin]` (re, im).
    spectra: Vec<Vec<(f64, f64)>>,
}

#[derive(Debug, Clone)]
struct InputState {
    prev: [f64; QUANTUM],
    /// Linea de retardo en frecuencia: `parts` espectros, anillo.
    fdl: Vec<(f64, f64)>,
}

#[derive(Debug)]
pub(crate) struct Convolver {
    fft: Fft,
    ir: Option<Ir>,
    inputs: Vec<InputState>,
    head: usize,
}

impl Convolver {
    pub(crate) fn new() -> Convolver {
        Convolver { fft: Fft::new(N), ir: None, inputs: Vec::new(), head: 0 }
    }

    /// Fija la respuesta (ya a la frecuencia del contexto). Canales admitidos: 1, 2 o 4.
    pub(crate) fn set(&mut self, data: Option<&AudioData>, normalize: bool) {
        self.inputs.clear();
        self.head = 0;
        self.ir = None;
        let Some(d) = data else { return };
        let nch = d.channels.len();
        if !matches!(nch, 1 | 2 | 4) || d.frames() == 0 {
            return;
        }
        let scale = if normalize { normalization_scale(d) } else { 1.0 };
        let len = d.frames().min(MAX_CONVOLVER_FRAMES);
        let parts = len.div_ceil(QUANTUM);
        let mut spectra = Vec::with_capacity(nch);
        for ch in &d.channels {
            let mut s = Vec::with_capacity(parts * BINS);
            for p in 0..parts {
                let mut re = [0.0f64; N];
                let mut im = [0.0f64; N];
                for k in 0..QUANTUM {
                    let x = ch.get(p * QUANTUM + k).copied().unwrap_or(0.0) as f64;
                    re[k] = if p * QUANTUM + k < len && x.is_finite() { x * scale } else { 0.0 };
                }
                self.fft.forward(&mut re, &mut im);
                s.extend((0..BINS).map(|b| (re[b], im[b])));
            }
            spectra.push(s);
        }
        self.ir = Some(Ir { parts, spectra });
    }

    pub(crate) fn process(&mut self, input: &Bus, out: &mut Bus) {
        let Some(ir) = &self.ir else {
            out.silence(1);
            return;
        };
        let nir = ir.spectra.len();
        let nin = input.channels().min(2);
        // Una entrada mono con respuesta de 4 canales se trata como estereo (L = R).
        let in_ch = if nir == 4 { 2 } else { nin };
        let out_ch = if nin == 1 && nir == 1 { 1 } else { 2 };
        let parts = ir.parts;
        while self.inputs.len() < in_ch {
            self.inputs.push(InputState { prev: [0.0; QUANTUM], fdl: vec![(0.0, 0.0); parts * BINS] });
        }
        self.head = (self.head + 1) % parts;
        let head = self.head;
        for c in 0..in_ch {
            let src = input.ch(c.min(nin - 1));
            let st = &mut self.inputs[c];
            let mut re = [0.0f64; N];
            let mut im = [0.0f64; N];
            re[..QUANTUM].copy_from_slice(&st.prev);
            for k in 0..QUANTUM {
                let x = src[k] as f64;
                re[QUANTUM + k] = if x.is_finite() { x } else { 0.0 };
            }
            st.prev.copy_from_slice(&re[QUANTUM..]);
            self.fft.forward(&mut re, &mut im);
            for b in 0..BINS {
                st.fdl[head * BINS + b] = (re[b], im[b]);
            }
        }
        // Rutas (entrada, canal de la respuesta) que suman en cada salida.
        let routes: &[&[(usize, usize)]] = match (nir, in_ch) {
            (1, 1) => &[&[(0, 0)]],
            (1, _) => &[&[(0, 0)], &[(1, 0)]],
            (2, 1) => &[&[(0, 0)], &[(0, 1)]],
            (2, _) => &[&[(0, 0)], &[(1, 1)]],
            _ => &[&[(0, 0), (1, 2)], &[(0, 1), (1, 3)]],
        };
        out.silence(out_ch);
        for (o, paths) in routes.iter().enumerate().take(out_ch) {
            let mut acc = [(0.0f64, 0.0f64); BINS];
            for &(ic, rc) in paths.iter() {
                let fdl = &self.inputs[ic].fdl;
                let spec = &ir.spectra[rc];
                for p in 0..parts {
                    let slot = (head + parts - p) % parts;
                    let x = &fdl[slot * BINS..(slot + 1) * BINS];
                    let h = &spec[p * BINS..(p + 1) * BINS];
                    for b in 0..BINS {
                        let (xr, xi) = x[b];
                        let (hr, hi) = h[b];
                        acc[b].0 += xr * hr - xi * hi;
                        acc[b].1 += xr * hi + xi * hr;
                    }
                }
            }
            let mut re = [0.0f64; N];
            let mut im = [0.0f64; N];
            for b in 0..BINS {
                re[b] = acc[b].0;
                im[b] = acc[b].1;
            }
            // Simetria conjugada de una senal real.
            for b in 1..QUANTUM {
                re[N - b] = acc[b].0;
                im[N - b] = -acc[b].1;
            }
            self.fft.inverse(&mut re, &mut im);
            let dst = out.ch_mut(o);
            for k in 0..QUANTUM {
                dst[k] = (re[QUANTUM + k] / N as f64) as f32;
            }
        }
    }
}
