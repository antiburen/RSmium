//! DelayNode, StereoPannerNode, PannerNode (modelo equalpower) y WaveShaperNode.

use crate::mix::Bus;
use crate::param::Param;
use crate::{DistanceModel, MAX_CHANNELS, Oversample, PannerSettings, QUANTUM};
use std::f64::consts::FRAC_PI_2;

/// Retardo maximo en muestras de un DelayNode (180 s a 48 kHz y algo mas).
pub const MAX_DELAY_FRAMES: usize = 9_000_000;
/// Muestras como maximo en los anillos de un DelayNode (todos sus canales): 256 MiB.
pub const MAX_DELAY_SAMPLES: usize = 1 << 26;

#[derive(Debug)]
pub(crate) struct Delay {
    max_frames: usize,
    len: usize,
    rings: Vec<Vec<f32>>,
    write: u64,
    channels: usize,
}

impl Delay {
    pub(crate) fn new(max_time: f64, rate: f64) -> Delay {
        let m = max_time * rate;
        let max_frames = if m.is_finite() && m > 0.0 { (m.ceil() as usize).min(MAX_DELAY_FRAMES) } else { 1 };
        Delay { max_frames, len: max_frames + 2 * QUANTUM + 2, rings: Vec::new(), write: 0, channels: 1 }
    }

    /// Bytes que se cuentan: lo reservado, y al menos dos canales (lo que reservara en cuanto suene).
    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Delay>() + self.rings.len().max(2).min(MAX_DELAY_SAMPLES / self.len) * self.len * 4
    }

    /// `connected`: la entrada tiene conexiones (si no, se mantiene el numero de canales para la cola).
    pub(crate) fn process(&mut self, rate: f64, time: &Param, input: &Bus, connected: bool, out: &mut Bus) {
        if connected {
            self.channels = input.channels();
        }
        let n = self.channels;
        let alloc = n.min(MAX_DELAY_SAMPLES / self.len).min(MAX_CHANNELS as usize);
        // Los dos primeros se cuentan al crearlo; los demas, solo si hay margen (si no, silencio).
        while self.rings.len() < alloc && (self.rings.len() < 2 || crate::mix::grow_big(self.len * 4)) {
            self.rings.push(vec![0.0; self.len]);
        }
        let alloc = alloc.min(self.rings.len());
        out.silence(n);
        let len = self.len as u64;
        let maxf = self.max_frames as f64;
        let delay_at = |i: usize| {
            // En f32, como el parametro: un retardo de k/rate segundos da exactamente k muestras.
            let d = (time.at(i) * rate as f32) as f64;
            if d.is_finite() { d.clamp(0.0, maxf) } else { 0.0 }
        };
        for c in 0..alloc {
            let ring = &mut self.rings[c];
            let src = if c < input.channels() && connected { Some(input.ch(c)) } else { None };
            for i in 0..QUANTUM {
                ring[((self.write + i as u64) % len) as usize] = src.map_or(0.0, |s| s[i]);
            }
            let dst = out.ch_mut(c);
            for (i, y) in dst.iter_mut().enumerate() {
                let pos = (self.write + i as u64) as f64 - delay_at(i);
                let k = pos.floor();
                let f = (pos - k) as f32;
                // Posiciones antes del principio leen el silencio inicial del anillo.
                let at = |j: f64| {
                    if j < 0.0 { 0.0 } else { ring[((j as u64) % len) as usize] }
                };
                let (a, b) = (at(k), at(k + 1.0));
                *y = a + (b - a) * f;
            }
        }
        self.write += QUANTUM as u64;
    }
}

/// Ganancias equal-power: x en [0, 1].
fn equal_power(x: f64) -> (f32, f32) {
    let a = x.clamp(0.0, 1.0) * FRAC_PI_2;
    (a.cos() as f32, a.sin() as f32)
}

/// Aplica el paneo con la formula de la especificacion para entrada mono o estereo.
/// `x_of(i)` devuelve, para la muestra i, el valor de "pan" en [-1, 1] (StereoPanner) o el azimut/90.
fn pan_block(input: &Bus, out: &mut Bus, mut pan_at: impl FnMut(usize) -> (f64, f32)) {
    out.silence(2);
    let stereo = input.channels() >= 2;
    let (l_in, r_in) = (input.ch(0), input.ch(if stereo { 1 } else { 0 }));
    let (lo, ro) = out.pair_mut(0, 1);
    for i in 0..QUANTUM {
        let (p, g) = pan_at(i);
        let p = if p.is_finite() { p.clamp(-1.0, 1.0) } else { 0.0 };
        if !stereo {
            let (gl, gr) = equal_power((p + 1.0) / 2.0);
            lo[i] = l_in[i] * gl * g;
            ro[i] = l_in[i] * gr * g;
        } else if p <= 0.0 {
            let (gl, gr) = equal_power(p + 1.0);
            lo[i] = (l_in[i] + r_in[i] * gl) * g;
            ro[i] = r_in[i] * gr * g;
        } else {
            let (gl, gr) = equal_power(p);
            lo[i] = l_in[i] * gl * g;
            ro[i] = (r_in[i] + l_in[i] * gr) * g;
        }
    }
}

pub(crate) fn stereo_panner(pan: &Param, input: &Bus, out: &mut Bus) {
    pan_block(input, out, |i| (pan.at(i) as f64, 1.0));
}

type V3 = [f64; 3];

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
fn normalize(a: V3) -> V3 {
    let n = norm(a);
    if n > 0.0 && n.is_finite() { [a[0] / n, a[1] / n, a[2] / n] } else { [0.0; 3] }
}
fn angle_deg(c: f64) -> f64 {
    c.clamp(-1.0, 1.0).acos().to_degrees()
}

/// Azimut (grados) de la fuente respecto al oyente, segun la especificacion.
fn azimuth(src: V3, lpos: V3, fwd: V3, up: V3) -> f64 {
    let sl = sub(src, lpos);
    if norm(sl) == 0.0 {
        return 0.0;
    }
    let sl = normalize(sl);
    let right = normalize(cross(fwd, up));
    let fwd_n = normalize(fwd);
    let up_n = cross(right, fwd_n);
    let up_proj = dot(sl, up_n);
    let proj = normalize(sub(sl, [up_n[0] * up_proj, up_n[1] * up_proj, up_n[2] * up_proj]));
    let mut az = angle_deg(dot(proj, right));
    if dot(proj, fwd_n) < 0.0 {
        az = 360.0 - az;
    }
    if (0.0..=270.0).contains(&az) { 90.0 - az } else { 450.0 - az }
}

fn distance_gain(s: &PannerSettings, d: f64) -> f64 {
    let (dref, dmax, f) = (s.ref_distance, s.max_distance, s.rolloff);
    let g = match s.distance_model {
        DistanceModel::Linear => {
            let f = f.clamp(0.0, 1.0);
            if dmax <= dref { 1.0 } else { 1.0 - f * (d.min(dmax).max(dref) - dref) / (dmax - dref) }
        }
        DistanceModel::Inverse => dref / (dref + f * (d.max(dref) - dref)),
        DistanceModel::Exponential => (d.max(dref) / dref).powf(-f),
    };
    if g.is_finite() { g } else { 0.0 }
}

fn cone_gain(s: &PannerSettings, src: V3, orient: V3, lpos: V3) -> f64 {
    if norm(orient) == 0.0 || (s.cone_inner == 360.0 && s.cone_outer == 360.0) {
        return 1.0;
    }
    let to_listener = normalize(sub(lpos, src));
    let angle = angle_deg(dot(normalize(orient), to_listener)).abs();
    let inner = s.cone_inner.abs() / 2.0;
    let outer = s.cone_outer.abs() / 2.0;
    let g = if angle <= inner {
        1.0
    } else if angle >= outer {
        s.cone_outer_gain
    } else {
        let x = (angle - inner) / (outer - inner);
        (1.0 - x) + s.cone_outer_gain * x
    };
    if g.is_finite() { g } else { 1.0 }
}

/// Valores del AudioListener de un cuanto: posicion, frente y arriba (9 parametros).
pub(crate) struct ListenerBlock {
    pub vals: [[f32; QUANTUM]; 9],
    pub constant: bool,
}

impl ListenerBlock {
    pub(crate) fn new() -> ListenerBlock {
        let mut vals = [[0.0; QUANTUM]; 9];
        vals[5] = [-1.0; QUANTUM];
        vals[7] = [1.0; QUANTUM];
        ListenerBlock { vals, constant: true }
    }
    fn at(&self, i: usize) -> (V3, V3, V3) {
        let v = |k: usize| self.vals[k][i] as f64;
        ([v(0), v(1), v(2)], [v(3), v(4), v(5)], [v(6), v(7), v(8)])
    }
}

/// PannerNode: modelo equalpower con distancia y cono. El modelo HRTF usa tambien equalpower.
pub(crate) fn panner(s: &PannerSettings, params: &[Param], listener: &ListenerBlock, input: &Bus, out: &mut Bus) {
    let fixed = listener.constant && params.iter().take(6).all(|p| p.constant);
    let gains = |i: usize| {
        let v = |k: usize| params[k].at(i) as f64;
        let src = [v(0), v(1), v(2)];
        let orient = [v(3), v(4), v(5)];
        let (lpos, fwd, up) = listener.at(i);
        let mut az = azimuth(src, lpos, fwd, up);
        let d = norm(sub(src, lpos));
        let g = distance_gain(s, d) * cone_gain(s, src, orient, lpos);
        // Equal-power: el azimut se lleva a [-90, 90].
        az = az.clamp(-180.0, 180.0);
        if az < -90.0 {
            az = -180.0 - az;
        } else if az > 90.0 {
            az = 180.0 - az;
        }
        (az / 90.0, g as f32)
    };
    let first = gains(0);
    pan_block(input, out, |i| if fixed { first } else { gains(i) });
}

/// Taps del filtro de media banda del sobremuestreo.
const OS_TAPS: usize = 31;

fn halfband() -> [f64; OS_TAPS] {
    let mut h = [0.0; OS_TAPS];
    let m = (OS_TAPS - 1) as f64 / 2.0;
    for (n, v) in h.iter_mut().enumerate() {
        let x = n as f64 - m;
        let sinc = if x == 0.0 { 1.0 } else { (std::f64::consts::PI * x / 2.0).sin() / (std::f64::consts::PI * x / 2.0) };
        let w = 0.42 - 0.5 * (2.0 * std::f64::consts::PI * n as f64 / (OS_TAPS - 1) as f64).cos()
            + 0.08 * (4.0 * std::f64::consts::PI * n as f64 / (OS_TAPS - 1) as f64).cos();
        *v = 0.5 * sinc * w;
    }
    let s: f64 = h.iter().sum();
    for v in h.iter_mut() {
        *v /= s;
    }
    h
}

#[derive(Clone, Debug)]
struct Fir {
    /// Anillo duplicado: cada muestra va en `p` y en `p + OS_TAPS`, asi las `OS_TAPS` ultimas
    /// estan seguidas y se leen sin calcular restos.
    hist: [f64; 2 * OS_TAPS],
    p: usize,
}

impl Fir {
    fn new() -> Fir {
        Fir { hist: [0.0; 2 * OS_TAPS], p: 0 }
    }
    fn push(&mut self, h: &[f64; OS_TAPS], x: f64) -> f64 {
        let p = self.p;
        self.hist[p] = x;
        self.hist[p + OS_TAPS] = x;
        // k muestras atras esta en p + OS_TAPS - k.
        let w = &self.hist[p + 1..=p + OS_TAPS];
        let mut y = 0.0;
        for (hk, v) in h.iter().zip(w.iter().rev()) {
            y += hk * v;
        }
        self.p = if p + 1 == OS_TAPS { 0 } else { p + 1 };
        y
    }
}

#[derive(Clone, Debug)]
struct OsChannel {
    up: [Fir; 2],
    down: [Fir; 2],
}

#[derive(Debug)]
pub(crate) struct Shaper {
    pub curve: Option<Vec<f32>>,
    pub oversample: Oversample,
    h: [f64; OS_TAPS],
    chans: Vec<OsChannel>,
}

fn shape(curve: &[f32], x: f32) -> f32 {
    let n = curve.len();
    if n == 0 {
        return x;
    }
    let x = if x.is_nan() { 0.0 } else { x as f64 };
    let v = (n - 1) as f64 / 2.0 * (x + 1.0);
    if v <= 0.0 {
        return curve[0];
    }
    if v >= (n - 1) as f64 {
        return curve[n - 1];
    }
    let k = v.floor();
    let i = k as usize;
    let f = v - k;
    (curve[i] as f64 * (1.0 - f) + curve[i + 1] as f64 * f) as f32
}

impl Shaper {
    pub(crate) fn new() -> Shaper {
        Shaper { curve: None, oversample: Oversample::None, h: halfband(), chans: Vec::new() }
    }

    pub(crate) fn bytes(&self) -> usize {
        std::mem::size_of::<Shaper>() + self.curve.as_ref().map_or(0, |c| c.capacity() * 4) + self.chans.capacity() * std::mem::size_of::<OsChannel>()
    }

    /// Trabajo por muestra de cada canal: con sobremuestreo, un producto por coeficiente de cada
    /// filtro de media banda por el que pasa (4 pasos con x2, 12 con x4).
    pub(crate) fn cost(&self) -> usize {
        if self.curve.is_none() {
            return 0;
        }
        match self.oversample {
            Oversample::None => 1,
            Oversample::X2 => 4 * OS_TAPS,
            Oversample::X4 => 12 * OS_TAPS,
        }
    }

    pub(crate) fn process(&mut self, input: &Bus, out: &mut Bus) {
        let n = input.channels();
        out.set_channels(n);
        let Some(curve) = self.curve.as_deref() else {
            out.copy_from(input);
            return;
        };
        let stages = match self.oversample {
            Oversample::None => 0,
            Oversample::X2 => 1,
            Oversample::X4 => 2,
        };
        // El estado de los filtros solo hace falta con sobremuestreo; crece con el margen del cuanto.
        let have = if stages == 0 {
            n
        } else {
            crate::mix::grow_vec(&mut self.chans, n.min(MAX_CHANNELS as usize), OsChannel { up: [Fir::new(), Fir::new()], down: [Fir::new(), Fir::new()] })
        };
        let h = &self.h;
        for c in 0..n {
            let (src, dst) = (input.ch(c), out.ch_mut(c));
            if stages == 0 {
                for (y, x) in dst.iter_mut().zip(src) {
                    *y = shape(curve, *x);
                }
                continue;
            }
            if c >= have {
                dst.fill(0.0);
                continue;
            }
            let st = &mut self.chans[c];
            for (y, x) in dst.iter_mut().zip(src) {
                // Subida: cada etapa duplica muestras (cero intercalado y filtro con ganancia 2).
                let mut buf = [0.0f64; 4];
                let mut len = 1;
                buf[0] = *x as f64;
                for s in 0..stages {
                    let mut nb = [0.0f64; 4];
                    for j in 0..len {
                        nb[2 * j] = st.up[s].push(h, 2.0 * buf[j]);
                        nb[2 * j + 1] = st.up[s].push(h, 0.0);
                    }
                    buf = nb;
                    len *= 2;
                }
                for v in buf.iter_mut().take(len) {
                    *v = shape(curve, *v as f32) as f64;
                }
                // Bajada: filtro y diezmado por 2 en cada etapa.
                for s in (0..stages).rev() {
                    let mut nb = [0.0f64; 4];
                    for j in 0..len / 2 {
                        st.down[s].push(h, buf[2 * j]);
                        nb[j] = st.down[s].push(h, buf[2 * j + 1]);
                    }
                    buf = nb;
                    len /= 2;
                }
                *y = buf[0] as f32;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shape_mapping() {
        let c = [-0.5f32, 0.0, 1.0, 0.2];
        assert_eq!(shape(&c, -2.0), -0.5);
        assert_eq!(shape(&c, 2.0), 0.2);
        assert_eq!(shape(&c, 0.0), 0.5);
        assert_eq!(shape(&c, f32::NAN), 0.5);
    }

    #[test]
    fn oversampled_dc_passes() {
        let mut s = Shaper::new();
        s.curve = Some(vec![-1.0, 1.0]);
        s.oversample = Oversample::X4;
        let mut inp = Bus::new();
        inp.ch_mut(0).fill(0.5);
        let mut out = Bus::new();
        for _ in 0..4 {
            s.process(&inp, &mut out);
        }
        assert!((out.ch(0)[100] - 0.5).abs() < 1e-3, "{}", out.ch(0)[100]);
    }
}
