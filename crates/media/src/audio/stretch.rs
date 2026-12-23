//! Cambio de velocidad conservando el tono (`preservesPitch`), sobre audio estereo: solapado y
//! suma buscando en cada paso el trozo de la entrada que mejor continua lo que ya suena (WSOLA).

/// Duracion de cada paso de salida, que es tambien la del fundido entre trozos.
const HOP_SECONDS: f64 = 0.012;
/// Cuanto puede separarse un trozo de su sitio ideal, a cada lado.
const SEARCH_SECONDS: f64 = 0.008;

/// Estado de una voz. Como [`super::Resampler`], consume de delante de `input`: quien llama quita
/// las tramas consumidas antes de la siguiente llamada.
#[derive(Debug, Default)]
pub struct Stretcher {
    /// Sitio ideal del proximo trozo, en tramas desde el principio de `input`.
    pos: f64,
    /// Donde seguiria por si solo el ultimo trozo que se puso.
    next: usize,
}

impl Stretcher {
    pub fn reset(&mut self) {
        *self = Stretcher::default();
    }

    /// Anade a `out` pasos enteros, sin pasar de `max_out` tramas, avanzando `speed` tramas de
    /// entrada por cada una de salida. `hz`: tramas por segundo. Devuelve las consumidas.
    pub fn process(&mut self, input: &[f32], hz: u32, speed: f64, out: &mut Vec<f32>, max_out: usize) -> usize {
        let frames = input.len() / 2;
        let hz = f64::from(hz.clamp(1000, 768_000));
        let hop = ((hz * HOP_SECONDS) as usize).max(8);
        let search = (hz * SEARCH_SECONDS) as usize;
        let speed = if speed.is_finite() { speed.clamp(0.0625, 16.0) } else { 1.0 };
        let mut made = 0;
        while made + hop <= max_out {
            let ideal = self.pos.max(0.0) as usize;
            let (lo, hi) = (ideal.saturating_sub(search), ideal + search);
            if self.next + hop > frames || hi + hop > frames {
                break;
            }
            let best = best_match(input, self.next, lo, hi, hop);
            for i in 0..hop {
                let t = (i as f32 + 0.5) / hop as f32;
                for c in 0..2 {
                    let (a, b) = (input[(self.next + i) * 2 + c], input[(best + i) * 2 + c]);
                    out.push(a + (b - a) * t);
                }
            }
            made += hop;
            self.next = best + hop;
            self.pos += hop as f64 * speed;
        }
        // Se conserva desde lo primero que un paso posterior puede volver a mirar.
        let consumed = (self.pos.max(0.0) as usize).saturating_sub(search).min(self.next).min(frames);
        self.pos -= consumed as f64;
        self.next -= consumed;
        consumed
    }
}

/// Principio, entre `lo` y `hi`, del trozo de `len` tramas que mas se parece al que empieza en
/// `like`: correlacion normalizada de la suma de los dos canales, una trama de cada dos.
fn best_match(input: &[f32], like: usize, lo: usize, hi: usize, len: usize) -> usize {
    if lo <= like && like <= hi {
        // Si la continuacion natural entra en la ventana, no hay nada mejor.
        return like;
    }
    let mono = |i: usize| input[i * 2] + input[i * 2 + 1];
    let mut best = (lo, f32::MIN);
    for start in lo..=hi {
        let (mut dot, mut energy) = (0.0f32, 1e-9f32);
        for k in (0..len).step_by(2) {
            let v = mono(start + k);
            dot += v * mono(like + k);
            energy += v * v;
        }
        let score = dot / energy.sqrt();
        if score > best.1 {
            best = (start, score);
        }
    }
    best.0
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Seno de `tone` Hz en los dos canales.
    fn sine(tone: f64, hz: u32, frames: usize) -> Vec<f32> {
        (0..frames).flat_map(|i| [(i as f64 * tone * std::f64::consts::TAU / f64::from(hz)).sin() as f32 * 0.5; 2]).collect()
    }

    /// Pasa todo `input` a trozos, como el mezclador.
    fn run(input: &[f32], hz: u32, speed: f64, chunk: usize, room: usize) -> Vec<f32> {
        let mut s = Stretcher::default();
        let (mut held, mut out, mut fed) = (Vec::new(), Vec::new(), 0);
        let total = input.len() / 2;
        loop {
            // Solo se pide mas cuando queda poco, como hace el mezclador.
            let n = if held.len() < 40_000 { chunk.min(total - fed) } else { 0 };
            held.extend_from_slice(&input[fed * 2..(fed + n) * 2]);
            fed += n;
            let before = out.len();
            let used = s.process(&held, hz, speed, &mut out, room);
            assert!(out.len() - before <= room * 2);
            held.drain(..used * 2);
            assert!(held.len() < 1 << 16, "lo pendiente no crece sin fin: {}", held.len());
            if fed == total && out.len() == before && used == 0 {
                return out;
            }
        }
    }

    fn crossings(samples: &[f32]) -> usize {
        let mono: Vec<f32> = samples.iter().step_by(2).copied().collect();
        mono.windows(2).filter(|w| w[0] < 0.0 && w[1] >= 0.0).count()
    }

    /// A cualquier velocidad dura `1/speed` veces y el tono no cambia, sin saltos entre trozos.
    #[test]
    fn keeps_the_pitch() {
        let (hz, tone) = (48_000u32, 440.0);
        let input = sine(tone, hz, 96_000);
        // El mayor salto de la senal original entre dos tramas.
        let step = (tone * std::f64::consts::TAU / f64::from(hz)) as f32 * 0.5;
        for speed in [0.25, 0.5, 0.75, 1.25, 1.5, 2.0, 4.0] {
            let out = run(&input, hz, speed, 3000, 4800);
            let frames = out.len() / 2;
            let want = 96_000.0 / speed;
            assert!((frames as f64 - want).abs() < want * 0.02 + 2000.0 / speed, "{speed}: {frames} tramas, esperadas {want}");
            let heard = crossings(&out) as f64 / (frames as f64 / f64::from(hz));
            assert!((heard - tone).abs() < tone * 0.03, "{speed}: {heard} Hz");
            let worst = out.windows(3).step_by(2).map(|w| (w[2] - w[0]).abs()).fold(0.0f32, f32::max);
            assert!(worst < step * 2.5, "{speed}: salto de {worst}, el de la senal es {step}");
            assert!(out.iter().all(|s| s.abs() <= 0.5001), "{speed}: satura");
        }
    }

    /// A velocidad normal la salida es la entrada; con entradas raras no se cuelga ni se sale.
    #[test]
    fn normal_speed_and_odd_inputs() {
        let input = sine(300.0, 8000, 8000);
        let out = run(&input, 8000, 1.0, 700, 1 << 20);
        assert!(out.len() > input.len() - 1000);
        assert_eq!(out, input[..out.len()]);
        let mut s = Stretcher::default();
        let mut out = Vec::new();
        assert_eq!(s.process(&[], 48_000, 2.0, &mut out, 1000), 0);
        assert_eq!(s.process(&input, 48_000, 2.0, &mut out, 0), 0);
        for (hz, speed) in [(0, f64::NAN), (u32::MAX, f64::INFINITY), (48_000, -3.0), (48_000, 1000.0)] {
            s.reset();
            let used = s.process(&input, hz, speed, &mut out, 4000);
            assert!(used <= 8000);
        }
    }
}
