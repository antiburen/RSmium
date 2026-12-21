//! AnalyserNode: algoritmo de la especificacion (ventana de Blackman, FFT, suavizado y dB).

use crate::QUANTUM;
use crate::fft::Fft;
use crate::mix::{Bus, add_mono};
use std::f64::consts::PI;

/// fftSize maximo de la especificacion.
pub const MAX_FFT_SIZE: usize = 32768;

#[derive(Debug)]
pub(crate) struct Analyser {
    fft_size: usize,
    min_db: f64,
    max_db: f64,
    smoothing: f64,
    /// Ultimas `MAX_FFT_SIZE` muestras de la entrada bajada a mono.
    ring: Vec<f32>,
    write: usize,
    fft: Fft,
    smoothed: Vec<f64>,
    db: Vec<f32>,
    computed_at: Option<u64>,
}

impl Analyser {
    /// Bytes con un fftSize `n`: el anillo (siempre de `MAX_FFT_SIZE`, como Chrome: al subir
    /// fftSize ya estan las muestras anteriores), las tablas de la FFT y el espectro.
    pub(crate) fn bytes_for(n: usize) -> usize {
        std::mem::size_of::<Analyser>() + MAX_FFT_SIZE * 4 + Fft::bytes_for(n) + n / 2 * (8 + 4)
    }

    pub(crate) fn bytes(&self) -> usize {
        Analyser::bytes_for(self.fft_size)
    }

    /// fftSize efectivo para un valor pedido.
    pub(crate) fn size_for(fft_size: u32) -> usize {
        (fft_size as usize).clamp(32, MAX_FFT_SIZE).next_power_of_two()
    }

    pub(crate) fn new() -> Analyser {
        Analyser {
            fft_size: 2048,
            min_db: -100.0,
            max_db: -30.0,
            smoothing: 0.8,
            ring: vec![0.0; MAX_FFT_SIZE],
            write: 0,
            fft: Fft::new(2048),
            smoothed: vec![0.0; 1024],
            db: vec![f32::NEG_INFINITY; 1024],
            computed_at: None,
        }
    }

    pub(crate) fn configure(&mut self, fft_size: u32, min_db: f64, max_db: f64, smoothing: f64) {
        let n = Analyser::size_for(fft_size);
        if n != self.fft_size {
            self.fft_size = n;
            self.fft = Fft::new(n);
            self.smoothed = vec![0.0; n / 2];
            self.db = vec![f32::NEG_INFINITY; n / 2];
            self.computed_at = None;
        }
        if min_db.is_finite() && max_db.is_finite() && min_db < max_db {
            self.min_db = min_db;
            self.max_db = max_db;
        }
        if smoothing.is_finite() {
            self.smoothing = smoothing.clamp(0.0, 1.0);
        }
    }

    /// Deja pasar la entrada y guarda su mezcla en mono.
    pub(crate) fn process(&mut self, input: &Bus, out: &mut Bus) {
        out.copy_from(input);
        let mut mono = [0.0f32; QUANTUM];
        add_mono(&mut mono, input);
        for x in mono {
            self.ring[self.write] = x;
            self.write = (self.write + 1) % MAX_FFT_SIZE;
        }
    }

    fn time_sample(&self, k: usize) -> f32 {
        // k-esima de las ultimas fft_size muestras.
        let start = (self.write + MAX_FFT_SIZE - self.fft_size) % MAX_FFT_SIZE;
        self.ring[(start + k) % MAX_FFT_SIZE]
    }

    /// Calcula el espectro suavizado si no se ha hecho ya en este cuanto (`frame`).
    fn compute(&mut self, frame: u64) {
        if self.computed_at == Some(frame) {
            return;
        }
        self.computed_at = Some(frame);
        let n = self.fft_size;
        let mut re = vec![0.0f64; n];
        let mut im = vec![0.0f64; n];
        for (k, v) in re.iter_mut().enumerate() {
            let w = 0.42 - 0.5 * (2.0 * PI * k as f64 / n as f64).cos() + 0.08 * (4.0 * PI * k as f64 / n as f64).cos();
            *v = self.time_sample(k) as f64 * w;
        }
        self.fft.forward(&mut re, &mut im);
        let tau = self.smoothing;
        for k in 0..n / 2 {
            let mag = (re[k] * re[k] + im[k] * im[k]).sqrt() / n as f64;
            let mut s = tau * self.smoothed[k] + (1.0 - tau) * mag;
            if !s.is_finite() {
                s = 0.0;
            }
            self.smoothed[k] = s;
            self.db[k] = (20.0 * s.log10()) as f32;
        }
    }

    pub(crate) fn float_frequency(&mut self, frame: u64, out: &mut [f32]) {
        self.compute(frame);
        for (o, d) in out.iter_mut().zip(&self.db) {
            *o = *d;
        }
    }

    pub(crate) fn byte_frequency(&mut self, frame: u64, out: &mut [u8]) {
        self.compute(frame);
        let range = self.max_db - self.min_db;
        for (o, d) in out.iter_mut().zip(&self.db) {
            let v = (255.0 / range * (*d as f64 - self.min_db)).floor();
            *o = if v.is_nan() { 0 } else { v.clamp(0.0, 255.0) as u8 };
        }
    }

    pub(crate) fn float_time(&self, out: &mut [f32]) {
        for (k, o) in out.iter_mut().take(self.fft_size).enumerate() {
            *o = self.time_sample(k);
        }
    }

    pub(crate) fn byte_time(&self, out: &mut [u8]) {
        for (k, o) in out.iter_mut().take(self.fft_size).enumerate() {
            let v = (128.0 * (1.0 + self.time_sample(k) as f64)).floor();
            *o = if v.is_nan() { 128 } else { v.clamp(0.0, 255.0) as u8 };
        }
    }
}
