//! Herramientas espectrales (ISO/IEC 14496-3, 4.6): cuantizacion inversa, factores de escala,
//! ruido perceptual (PNS), estereo medio/lado e intensidad y TNS.
use super::FRAME;
use super::ics::{INTENSITY_HCB, INTENSITY_HCB2, Ics, MAX_BANDS, NOISE_HCB, SHORT, ZERO_HCB};
use super::tables::{TNS_MAX_BANDS_LONG, TNS_MAX_BANDS_SHORT, TNS_MAX_ORDER_LONG};
use std::sync::OnceLock;

/// Mayor valor cuantizado de la sintaxis (un pulso puede pasarlo un poco).
const MAX_QUANT: usize = 8191;
/// Recorte de la energia de ruido y de la posicion de intensidad (factores de `2^(x/4)` que no
/// cambian nada audible y que mantienen los valores finitos).
const NOISE_RANGE: (i32, i32) = (-100, 155);
const INTENSITY_RANGE: (i32, i32) = (-155, 100);

/// `n^(4/3)`, calculado una vez.
fn pow43() -> &'static [f32; MAX_QUANT + 1] {
    static T: OnceLock<Box<[f32; MAX_QUANT + 1]>> = OnceLock::new();
    T.get_or_init(|| Box::new(std::array::from_fn(|n| (n as f64).powf(4.0 / 3.0) as f32)))
}

/// `2^(e / 4)`.
fn pow2q(e: i32) -> f32 {
    (e as f32 * 0.25).exp2()
}

pub(super) fn prepare() {
    pow43();
}

/// Generador del ruido de PNS (xorshift de 32 bits; el estado nunca es cero). La norma no fija
/// cual: cada decodificador da su propio ruido con la energia pedida.
#[derive(Clone, Copy, Debug)]
pub(super) struct Noise(pub u32);

impl Default for Noise {
    fn default() -> Noise {
        Noise(0x1F2E_3D4C)
    }
}

impl Noise {
    fn fill(&mut self, out: &mut [f32], energy: i32) {
        let mut x = self.0;
        let mut sum = 0f32;
        for o in out.iter_mut() {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            let v = x as i32 as f32;
            *o = v;
            sum += v * v;
        }
        self.0 = x;
        let scale = pow2q(energy.clamp(NOISE_RANGE.0, NOISE_RANGE.1)) / sum.max(1.0).sqrt();
        for o in out.iter_mut() {
            *o *= scale;
        }
    }
}

/// Estado del ruido al empezar cada banda del canal izquierdo, para repetirlo en el derecho.
pub(super) type Seeds = [u32; MAX_BANDS];

/// Recorre las bandas: `f(indice, desde, hasta, ventanas del grupo)`, con `desde..hasta` dentro de
/// cada ventana.
fn bands(ics: &Ics, rate_index: usize, mut f: impl FnMut(usize, usize, usize, std::ops::Range<usize>)) {
    let offsets = ics.info.offsets(rate_index);
    let mut window = 0;
    for g in 0..ics.info.groups {
        let windows = window..window + usize::from(ics.info.group_len[g]);
        for sfb in 0..ics.info.max_sfb {
            f(g * ics.info.max_sfb + sfb, usize::from(offsets[sfb]), usize::from(offsets[sfb + 1]), windows.clone());
        }
        window = windows.end;
    }
}

/// De los valores cuantizados al espectro: `sign(q) |q|^(4/3) 2^((sf - 100) / 4)` y el ruido de
/// las bandas de PNS. `repeat`: bandas cuyo ruido es el del otro canal (`seeds`).
pub(super) fn dequantize(
    ics: &Ics,
    rate_index: usize,
    quant: &[i16; FRAME],
    spec: &mut [f32; FRAME],
    noise: &mut Noise,
    seeds: &mut Seeds,
    repeat: Option<&[bool; MAX_BANDS]>,
) {
    let table = pow43();
    spec.fill(0.0);
    bands(ics, rate_index, |i, from, to, windows| match ics.book[i] {
        ZERO_HCB | INTENSITY_HCB | INTENSITY_HCB2 => {}
        NOISE_HCB => {
            let energy = i32::from(ics.sf[i]);
            if repeat.is_some_and(|r| r[i]) {
                let mut same = Noise(seeds[i]);
                for w in windows {
                    same.fill(&mut spec[w * SHORT + from..w * SHORT + to], energy);
                }
            } else {
                seeds[i] = noise.0;
                for w in windows {
                    noise.fill(&mut spec[w * SHORT + from..w * SHORT + to], energy);
                }
            }
        }
        _ => {
            let gain = pow2q(i32::from(ics.sf[i]) - 100);
            for w in windows {
                let range = w * SHORT + from..w * SHORT + to;
                for (o, &q) in spec[range.clone()].iter_mut().zip(&quant[range]) {
                    let m = usize::from(q.unsigned_abs());
                    let v = match table.get(m) {
                        Some(v) => *v,
                        None => (m as f32).powf(4.0 / 3.0),
                    };
                    *o = if q < 0 { -v } else { v } * gain;
                }
            }
        }
    });
}

/// Estereo medio/lado en las bandas marcadas, salvo las de ruido o intensidad.
pub(super) fn mid_side(left: &Ics, right: &Ics, used: &[bool; MAX_BANDS], rate_index: usize, a: &mut [f32; FRAME], b: &mut [f32; FRAME]) {
    bands(right, rate_index, |i, from, to, windows| {
        if !used[i] || left.book[i] >= NOISE_HCB || right.book[i] >= NOISE_HCB {
            return;
        }
        for w in windows {
            let range = w * SHORT + from..w * SHORT + to;
            for (l, r) in a[range.clone()].iter_mut().zip(&mut b[range]) {
                (*l, *r) = (*l + *r, *l - *r);
            }
        }
    });
}

/// Estereo de intensidad: las bandas del canal derecho salen de las del izquierdo. `invert`: las
/// bandas donde `ms_used` cambia el signo (con `ms_mask_present` 2, todas, como Chrome).
pub(super) fn intensity(right: &Ics, invert: Option<&[bool; MAX_BANDS]>, rate_index: usize, a: &[f32; FRAME], b: &mut [f32; FRAME]) {
    bands(right, rate_index, |i, from, to, windows| {
        let sign = match right.book[i] {
            INTENSITY_HCB => 1.0,
            INTENSITY_HCB2 => -1.0,
            _ => return,
        };
        let sign = if invert.is_some_and(|u| u[i]) { -sign } else { sign };
        let scale = sign * pow2q(-i32::from(right.sf[i]).clamp(INTENSITY_RANGE.0, INTENSITY_RANGE.1));
        for w in windows {
            let range = w * SHORT + from..w * SHORT + to;
            for (o, v) in b[range.clone()].iter_mut().zip(&a[range]) {
                *o = v * scale;
            }
        }
    });
}

/// Coeficientes del filtro (predictor directo) a partir de los indices transmitidos.
fn lpc(res: u8, coef: &[i8], a: &mut [f32; TNS_MAX_ORDER_LONG + 1]) {
    let half = f32::from(1u8 << (res - 1));
    let quarter = std::f32::consts::FRAC_PI_2;
    a[0] = 1.0;
    for m in 1..=coef.len() {
        let c = f32::from(coef[m - 1]);
        let k = (c * quarter / if c >= 0.0 { half - 0.5 } else { half + 0.5 }).sin();
        let before = *a;
        for i in 1..m {
            a[i] = before[i] + k * before[m - i];
        }
        a[m] = k;
    }
}

/// Lo que baja de esto en TNS es cero: la cola de un filtro decae hasta los subnormales (y ahi se
/// queda), que cuestan decenas de veces mas en la CPU. A plena escala (32768) no se oye.
const TNS_SILENCE: f32 = 1e-20;

/// `y[n] = x[n] - sum a[i] y[n - i]`, en el sentido de `values`.
fn all_pole<'a>(values: impl Iterator<Item = &'a mut f32>, a: &[f32]) {
    let mut past = [0f32; TNS_MAX_ORDER_LONG];
    let order = a.len();
    for v in values {
        let mut y = *v;
        for i in (0..order).rev() {
            y -= a[i] * past[i];
            if i > 0 {
                past[i] = past[i - 1];
            }
        }
        if y.abs() < TNS_SILENCE {
            y = 0.0;
        }
        past[0] = y;
        *v = y;
    }
}

/// TNS: cada filtro cubre `length` bandas por debajo del anterior, desde la mas alta.
pub(super) fn tns(ics: &Ics, rate_index: usize, spec: &mut [f32; FRAME]) {
    if !ics.tns.present {
        return;
    }
    let short = ics.info.short();
    let offsets = ics.info.offsets(rate_index);
    let most = usize::from(if short { TNS_MAX_BANDS_SHORT[rate_index] } else { TNS_MAX_BANDS_LONG[rate_index] });
    let limit = most.min(ics.info.max_sfb);
    for w in 0..if short { 8 } else { 1 } {
        let mut bottom = offsets.len() - 1;
        for f in &ics.tns.filters[w][..usize::from(ics.tns.count[w])] {
            let top = bottom;
            bottom = top.saturating_sub(usize::from(f.length));
            let order = usize::from(f.order);
            if order == 0 {
                continue;
            }
            let (from, to) = (usize::from(offsets[bottom.min(limit)]), usize::from(offsets[top.min(limit)]));
            if from >= to {
                continue;
            }
            let mut a = [0f32; TNS_MAX_ORDER_LONG + 1];
            lpc(f.res, &f.coef[..order], &mut a);
            let values = &mut spec[w * SHORT + from..w * SHORT + to];
            if f.backward {
                all_pole(values.iter_mut().rev(), &a[1..=order]);
            } else {
                all_pole(values.iter_mut(), &a[1..=order]);
            }
        }
    }
}
