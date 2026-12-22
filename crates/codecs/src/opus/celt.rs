//! Capa CELT de Opus (RFC 6716, seccion 4.3): codificacion por transformada con energia por
//! bandas y cuantificacion vectorial piramidal, en coma flotante, para el modo de 48 kHz.
// El codigo sigue los indices de la especificacion; los bucles por indice son deliberados.
#![allow(clippy::needless_range_loop)]

use super::celt_tables as t;
use super::range::{BITRES, RangeDecoder, ilog};

mod bands;
mod mdct;
use bands::*;
use mdct::*;

pub const NB_EBANDS: usize = 21;
const OVERLAP: usize = 120;
const MAX_PERIOD: usize = 1024;
const DECODE_BUFFER_SIZE: usize = 2048;
const LPC_ORDER: usize = 24;
const SHORT_MDCT_SIZE: usize = 120;
const MAX_LM: usize = 3;
const MAX_FINE_BITS: i32 = 8;
const FINE_OFFSET: i32 = 21;
const QTHETA_OFFSET: i32 = 4;
const QTHETA_OFFSET_TWOPHASE: i32 = 16;
const ALLOC_STEPS: i32 = 6;
const LOG_MAX_PSEUDO: usize = 6;
const COMBFILTER_MINPERIOD: usize = 15;
const SPREAD_NONE: i32 = 0;
const SPREAD_NORMAL: i32 = 2;
const SPREAD_AGGRESSIVE: i32 = 3;
const PREEMPH: f32 = 0.850_006_1;
/// Ancho maximo de una banda (la ultima, con 8 bloques cortos).
const MAX_BAND: usize = 176;
const N_MAX: usize = SHORT_MDCT_SIZE << MAX_LM;

const TRIM_ICDF: [u8; 11] = [126, 124, 119, 109, 87, 41, 19, 9, 4, 2, 0];
const SPREAD_ICDF: [u8; 4] = [25, 23, 2, 0];
const TAPSET_ICDF: [u8; 3] = [2, 1, 0];
const SMALL_ENERGY_ICDF: [u8; 3] = [2, 1, 0];
const TF_SELECT_TABLE: [[i8; 8]; 4] = [[0, -1, 0, -1, 0, -1, 0, -1], [0, -1, 0, -2, 1, 0, 1, -1], [0, -2, 0, -3, 2, 0, 1, -1], [0, -2, 0, -3, 3, 0, 1, -1]];
const PRED_COEF: [f32; 4] = [29440.0 / 32768.0, 26112.0 / 32768.0, 21248.0 / 32768.0, 16384.0 / 32768.0];
const BETA_COEF: [f32; 4] = [30147.0 / 32768.0, 22282.0 / 32768.0, 12124.0 / 32768.0, 6554.0 / 32768.0];
const BETA_INTRA: f32 = 4915.0 / 32768.0;
const COMB_GAINS: [[f32; 3]; 3] = [[0.306_640_63, 0.217_041_02, 0.129_638_67], [0.463_867_2, 0.268_066_4, 0.0], [0.799_804_7, 0.100_097_656, 0.0]];
const ORDERY_TABLE: [usize; 30] = [1, 0, 3, 0, 2, 1, 7, 0, 4, 3, 6, 1, 5, 2, 15, 0, 8, 7, 12, 3, 11, 4, 14, 1, 9, 6, 13, 2, 10, 5];

#[inline]
fn ebands(i: usize) -> i32 {
    i32::from(t::EBANDS[i])
}

#[inline]
fn lcg_rand(seed: u32) -> u32 {
    1664525u32.wrapping_mul(seed).wrapping_add(1013904223)
}

#[inline]
fn frac_mul16(a: i32, b: i32) -> i32 {
    (16384 + i32::from(a as i16) * i32::from(b as i16)) >> 15
}

fn bitexact_cos(x: i32) -> i32 {
    let tmp = (4096 + x * x) >> 13;
    let x2 = tmp;
    let x2 = (32767 - x2) + frac_mul16(x2, -7651 + frac_mul16(x2, 8277 + frac_mul16(-626, x2)));
    1 + x2
}

fn bitexact_log2tan(isin: i32, icos: i32) -> i32 {
    let lc = ilog(icos as u32);
    let ls = ilog(isin as u32);
    let icos = icos << (15 - lc);
    let isin = isin << (15 - ls);
    (ls - lc) * (1 << 11) + frac_mul16(isin, frac_mul16(isin, -2597) + 7932) - frac_mul16(icos, frac_mul16(icos, -2597) + 7932)
}

fn isqrt32(v: u32) -> u32 {
    if v == 0 {
        return 0;
    }
    let mut x = (f64::from(v)).sqrt() as u32;
    while u64::from(x) * u64::from(x) > u64::from(v) {
        x -= 1;
    }
    while u64::from(x + 1) * u64::from(x + 1) <= u64::from(v) {
        x += 1;
    }
    x
}

fn get_pulses(i: i32) -> i32 {
    if i < 8 { i } else { (8 + (i & 7)) << ((i >> 3) - 1) }
}

fn cache_for(band: usize, lm: i32) -> &'static [u8] {
    let idx = ((lm + 1) as usize) * NB_EBANDS + band;
    let start = t::CACHE_INDEX.get(idx).copied().unwrap_or(-1);
    if start < 0 { &[0] } else { &t::CACHE_BITS[start as usize..] }
}

fn bits2pulses(band: usize, lm: i32, bits: i32) -> i32 {
    let cache = cache_for(band, lm);
    let mut lo = 0usize;
    let mut hi = usize::from(cache[0]);
    let bits = bits - 1;
    for _ in 0..LOG_MAX_PSEUDO {
        let mid = (lo + hi + 1) >> 1;
        if i32::from(cache[mid]) >= bits {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let lo_bits = if lo == 0 { -1 } else { i32::from(cache[lo]) };
    if bits - lo_bits <= i32::from(cache[hi]) - bits { lo as i32 } else { hi as i32 }
}

fn pulses2bits(band: usize, lm: i32, pulses: i32) -> i32 {
    if pulses == 0 { 0 } else { i32::from(cache_for(band, lm)[pulses as usize]) + 1 }
}

// ---------------------------------------------------------------------------------------
// Energia

fn laplace_decode(rd: &mut RangeDecoder, fs0: u32, decay: u32) -> i32 {
    const MINP: u32 = 1;
    const NMIN: u32 = 16;
    let mut val = 0i32;
    let mut fl = 0u32;
    let mut fs = fs0;
    let fm = rd.decode_bin(15);
    if fm >= fs {
        val += 1;
        fl = fs;
        let ft = 32768u32.saturating_sub(MINP * (2 * NMIN)).saturating_sub(fs);
        fs = ((ft * (16384 - decay.min(16384))) >> 15) + MINP;
        while fs > MINP && fm >= fl + 2 * fs {
            fs *= 2;
            fl += fs;
            fs = (((fs - 2 * MINP) * decay) >> 15) + MINP;
            val += 1;
        }
        if fs <= MINP {
            let di = (fm - fl) >> 1;
            val += di as i32;
            fl += 2 * di * MINP;
        }
        if fm < fl + fs {
            val = -val;
        } else {
            fl += fs;
        }
    }
    let fh = (fl + fs).min(32768);
    rd.update(fl.min(fh.saturating_sub(1)), fh, 32768);
    val
}

// ---------------------------------------------------------------------------------------
// Decodificador

/// Memoria de trabajo de una trama, reutilizada para no rellenar de ceros decenas de KB cada vez.
struct Scratch {
    x: [[f32; N_MAX]; 2],
    freq: [f32; 2 * N_MAX],
    norm: [f32; N_MAX],
    norm2: [f32; N_MAX],
    lb: [f32; MAX_BAND],
    lb_out: [f32; MAX_BAND],
    iy: [i32; MAX_BAND],
    tmp: [f32; MAX_BAND],
    mdct: MdctScratch,
    imdct_out: [f32; N_MAX + OVERLAP + 512],
}

struct MdctScratch {
    /// Los puntos de la FFT: partes reales e imaginarias.
    re: [f32; 480],
    im: [f32; 480],
    g: [f32; 960],
    /// Con que se hace la FFT: AVX2 si la CPU lo tiene.
    simd: Option<rsm_arch::simd::Avx2>,
}

impl Scratch {
    fn new() -> Box<Scratch> {
        Box::new(Scratch {
            x: [[0.0; N_MAX]; 2],
            freq: [0.0; 2 * N_MAX],
            norm: [0.0; N_MAX],
            norm2: [0.0; N_MAX],
            lb: [0.0; MAX_BAND],
            lb_out: [0.0; MAX_BAND],
            iy: [0; MAX_BAND],
            tmp: [0.0; MAX_BAND],
            mdct: MdctScratch { re: [0.0; 480], im: [0.0; 480], g: [0.0; 960], simd: rsm_arch::simd::Avx2::detect() },
            imdct_out: [0.0; N_MAX + OVERLAP + 512],
        })
    }
}

pub struct CeltDecoder {
    /// Canales de salida.
    channels: usize,
    /// Canales del flujo (los fija el TOC de cada paquete).
    pub stream_channels: usize,
    pub start: usize,
    pub end: usize,
    pub rng: u32,
    last_pitch_index: usize,
    loss_count: u32,
    postfilter_period: usize,
    postfilter_period_old: usize,
    postfilter_gain: f32,
    postfilter_gain_old: f32,
    postfilter_tapset: usize,
    postfilter_tapset_old: usize,
    preemph_mem: [f32; 2],
    decode_mem: [Vec<f32>; 2],
    lpc: [[f32; LPC_ORDER]; 2],
    old_band_e: [f32; 2 * NB_EBANDS],
    old_log_e: [f32; 2 * NB_EBANDS],
    old_log_e2: [f32; 2 * NB_EBANDS],
    background_log_e: [f32; 2 * NB_EBANDS],
    sc: Option<Box<Scratch>>,
}

impl CeltDecoder {
    pub fn new(channels: usize) -> CeltDecoder {
        let mut d = CeltDecoder {
            channels: channels.clamp(1, 2),
            stream_channels: channels.clamp(1, 2),
            start: 0,
            end: NB_EBANDS,
            rng: 0,
            last_pitch_index: 0,
            loss_count: 0,
            postfilter_period: 0,
            postfilter_period_old: 0,
            postfilter_gain: 0.0,
            postfilter_gain_old: 0.0,
            postfilter_tapset: 0,
            postfilter_tapset_old: 0,
            preemph_mem: [0.0; 2],
            decode_mem: [vec![0.0; DECODE_BUFFER_SIZE + OVERLAP], vec![0.0; DECODE_BUFFER_SIZE + OVERLAP]],
            lpc: [[0.0; LPC_ORDER]; 2],
            old_band_e: [0.0; 2 * NB_EBANDS],
            old_log_e: [-28.0; 2 * NB_EBANDS],
            old_log_e2: [-28.0; 2 * NB_EBANDS],
            background_log_e: [0.0; 2 * NB_EBANDS],
            sc: Some(Scratch::new()),
        };
        d.reset();
        d
    }

    /// Estado inicial (OPUS_RESET_STATE): conserva canales, inicio y fin de bandas.
    pub fn reset(&mut self) {
        self.rng = 0;
        self.last_pitch_index = 0;
        self.loss_count = 0;
        self.postfilter_period = 0;
        self.postfilter_period_old = 0;
        self.postfilter_gain = 0.0;
        self.postfilter_gain_old = 0.0;
        self.postfilter_tapset = 0;
        self.postfilter_tapset_old = 0;
        self.preemph_mem = [0.0; 2];
        for m in self.decode_mem.iter_mut() {
            m.iter_mut().for_each(|v| *v = 0.0);
        }
        self.lpc = [[0.0; LPC_ORDER]; 2];
        self.old_band_e = [0.0; 2 * NB_EBANDS];
        self.old_log_e = [-28.0; 2 * NB_EBANDS];
        self.old_log_e2 = [-28.0; 2 * NB_EBANDS];
        self.background_log_e = [0.0; 2 * NB_EBANDS];
    }

    fn deemphasis(&mut self, pcm: &mut [f32], n: usize) {
        let cc = self.channels;
        let base = DECODE_BUFFER_SIZE - n;
        if cc == 2 && pcm.len() >= 2 * n {
            // Los dos canales a la vez: dos cadenas independientes (cada muestra depende de la
            // anterior), con las mismas operaciones que de uno en uno.
            let [m0, m1] = &mut self.preemph_mem;
            let [d0, d1] = &self.decode_mem;
            for ((o, &x0), &x1) in pcm[..2 * n].as_chunks_mut::<2>().0.iter_mut().zip(&d0[base..base + n]).zip(&d1[base..base + n]) {
                let t0 = x0 + *m0;
                let t1 = x1 + *m1;
                *m0 = PREEMPH * t0;
                *m1 = PREEMPH * t1;
                o[0] = t0 * (1.0 / 32768.0);
                o[1] = t1 * (1.0 / 32768.0);
            }
            return;
        }
        for c in 0..cc {
            let mut m = self.preemph_mem[c];
            for j in 0..n {
                let x = self.decode_mem[c][base + j];
                let tmp = x + m;
                m = PREEMPH * tmp;
                if j * cc + c < pcm.len() {
                    pcm[j * cc + c] = tmp * (1.0 / 32768.0);
                }
            }
            self.preemph_mem[c] = m;
        }
    }

    fn log2amp(&self, band_e: &mut [f32; 2 * NB_EBANDS], log_e: &[f32; 2 * NB_EBANDS], c_count: usize) {
        for c in 0..c_count {
            for i in 0..NB_EBANDS {
                band_e[i + c * NB_EBANDS] = if i >= self.start && i < self.end {
                    let lg = (log_e[i + c * NB_EBANDS] + f32::from(t::E_MEANS_Q4[i]) / 16.0).min(32.0);
                    lg.exp2()
                } else {
                    0.0
                };
            }
        }
    }

    /// Las muestras sintetizadas de `n` por canal ya estan al final de `decode_mem`.
    #[allow(clippy::too_many_arguments)]
    fn inverse_mdcts(&mut self, freq: &[f32], ms: &mut MdctScratch, x: &mut [f32], short_blocks: usize, n: usize, lm: usize, cc: usize) {
        let (n2, b) = if short_blocks > 0 { (SHORT_MDCT_SIZE, short_blocks) } else { (n, 1) };
        let shift = if short_blocks > 0 { MAX_LM } else { MAX_LM - lm };
        for c in 0..cc {
            // `x` lleva margen por delante; solo hace falta poner a cero donde la MDCT acumula.
            let pad = 512;
            x[pad..pad + OVERLAP].fill(0.0);
            for blk in 0..b {
                mdct_backward(&freq[blk + c * n2 * b..], x, pad + n2 * blk, shift, b, ms);
            }
            let out_start = DECODE_BUFFER_SIZE - n;
            let mem = &mut self.decode_mem[c];
            for j in 0..OVERLAP {
                mem[out_start + j] = x[pad + j] + mem[DECODE_BUFFER_SIZE + j];
            }
            mem[out_start + OVERLAP..out_start + n].copy_from_slice(&x[pad + OVERLAP..pad + n]);
            for j in 0..OVERLAP {
                mem[DECODE_BUFFER_SIZE + j] = x[pad + n + j];
            }
        }
    }

    /// Decodifica una trama de `frame_size` muestras (120, 240, 480 o 960) en `pcm` (flotante,
    /// entrelazado). Sin datos (o con 1 byte o menos) oculta la perdida.
    pub fn decode<'a>(&mut self, data: Option<&'a [u8]>, ext: Option<&mut RangeDecoder<'a>>, pcm: &mut [f32], frame_size: usize) -> Result<usize, ()> {
        let mut sc = self.sc.take().unwrap_or_else(Scratch::new);
        let r = self.decode_with(&mut sc, data, ext, pcm, frame_size);
        self.sc = Some(sc);
        r
    }

    fn decode_with<'a>(
        &mut self,
        sc: &mut Scratch,
        data: Option<&'a [u8]>,
        ext: Option<&mut RangeDecoder<'a>>,
        pcm: &mut [f32],
        frame_size: usize,
    ) -> Result<usize, ()> {
        let lm = match frame_size {
            120 => 0,
            240 => 1,
            480 => 2,
            960 => 3,
            _ => return Err(()),
        };
        let m = 1usize << lm;
        let n = m * SHORT_MDCT_SIZE;
        let cc = self.channels;
        let c_count = self.stream_channels;
        let len = data.map_or(0, <[u8]>::len);
        if len > 1275 {
            return Err(());
        }
        let eff_end = self.end.min(NB_EBANDS);
        let Some(data) = data.filter(|d| d.len() > 1) else {
            self.decode_lost(sc, pcm, n, lm);
            return Ok(frame_size);
        };
        let mut own;
        let rd: &mut RangeDecoder = match ext {
            Some(r) => r,
            None => {
                own = RangeDecoder::new(data);
                &mut own
            }
        };
        if c_count == 1 {
            for i in 0..NB_EBANDS {
                self.old_band_e[i] = self.old_band_e[i].max(self.old_band_e[NB_EBANDS + i]);
            }
        }
        let total_bits = (len * 8) as i32;
        let mut tell = rd.tell();
        let silence = if tell >= total_bits {
            true
        } else if tell == 1 {
            rd.bit_logp(15)
        } else {
            false
        };
        if silence {
            // Se consumen todos los bits que quedan.
            tell = len as i32 * 8;
            let _ = tell;
            rd.skip_to_end(total_bits);
            tell = rd.tell();
        }
        let mut postfilter_gain = 0f32;
        let mut postfilter_pitch = 0usize;
        let mut postfilter_tapset = 0usize;
        if self.start == 0 && tell + 16 <= total_bits {
            if rd.bit_logp(1) {
                let octave = rd.uint(6);
                postfilter_pitch = ((16u32 << octave) + rd.bits(4 + octave) - 1) as usize;
                let qg = rd.bits(3);
                if rd.tell() + 2 <= total_bits {
                    postfilter_tapset = rd.icdf(&TAPSET_ICDF, 2);
                }
                postfilter_gain = 0.09375 * (qg + 1) as f32;
            }
            tell = rd.tell();
        }
        let is_transient = if lm > 0 && tell + 3 <= total_bits {
            let v = rd.bit_logp(3);
            tell = rd.tell();
            v
        } else {
            false
        };
        let short_blocks = if is_transient { m } else { 0 };
        let intra = if tell + 3 <= total_bits { rd.bit_logp(3) } else { false };
        self.unquant_coarse_energy(rd, intra, c_count, lm);
        let mut tf_res = [0i32; NB_EBANDS];
        self.tf_decode(rd, is_transient, &mut tf_res, lm);
        tell = rd.tell();
        let mut spread = SPREAD_NORMAL;
        if tell + 4 <= total_bits {
            spread = rd.icdf(&SPREAD_ICDF, 5) as i32;
        }
        let mut cap = [0i32; NB_EBANDS];
        for i in 0..NB_EBANDS {
            let nn = (ebands(i + 1) - ebands(i)) << lm;
            cap[i] = ((i32::from(t::CACHE_CAPS[NB_EBANDS * (2 * lm + c_count - 1) + i]) + 64) * c_count as i32 * nn) >> 2;
        }
        let mut offsets = [0i32; NB_EBANDS];
        let mut dynalloc_logp = 6;
        let mut total_bits_frac = total_bits << BITRES;
        let mut tellf = rd.tell_frac() as i32;
        for i in self.start..self.end {
            let width = (c_count as i32 * (ebands(i + 1) - ebands(i))) << lm;
            let quanta = (width << BITRES).min((6 << BITRES).max(width));
            let mut loop_logp = dynalloc_logp;
            let mut boost = 0;
            while tellf + (loop_logp << BITRES) < total_bits_frac && boost < cap[i] {
                let flag = rd.bit_logp(loop_logp as u32);
                tellf = rd.tell_frac() as i32;
                if !flag {
                    break;
                }
                boost += quanta;
                total_bits_frac -= quanta;
                loop_logp = 1;
            }
            offsets[i] = boost;
            if boost > 0 {
                dynalloc_logp = (dynalloc_logp - 1).max(2);
            }
        }
        let alloc_trim = if tellf + (6 << BITRES) <= total_bits_frac { rd.icdf(&TRIM_ICDF, 7) as i32 } else { 5 };
        let mut bits = ((len as i32 * 8) << BITRES) - rd.tell_frac() as i32 - 1;
        let anti_collapse_rsv = if is_transient && lm >= 2 && bits >= ((lm as i32 + 2) << BITRES) { 1 << BITRES } else { 0 };
        bits -= anti_collapse_rsv;
        let mut pulses = [0i32; NB_EBANDS];
        let mut fine_quant = [0i32; NB_EBANDS];
        let mut fine_priority = [0i32; NB_EBANDS];
        let mut intensity = 0usize;
        let mut dual_stereo = false;
        let mut balance = 0i32;
        let coded_bands = compute_allocation(
            self.start,
            self.end,
            &offsets,
            &cap,
            alloc_trim,
            &mut intensity,
            &mut dual_stereo,
            bits,
            &mut balance,
            &mut pulses,
            &mut fine_quant,
            &mut fine_priority,
            c_count,
            lm as i32,
            rd,
        );
        self.unquant_fine_energy(rd, &fine_quant, c_count);

        let Scratch { x, freq, norm, norm2, lb, lb_out, iy, tmp, mdct, imdct_out } = sc;
        for xc in x.iter_mut().take(c_count) {
            // Fuera de las bandas codificadas el espectro es cero.
            xc[..m * ebands(self.start) as usize].fill(0.0);
            xc[m * ebands(eff_end) as usize..n].fill(0.0);
        }
        let mut collapse_masks = [0u8; 2 * NB_EBANDS];
        let mut seed = self.rng;
        {
            let (xa, xb) = x.split_at_mut(1);
            let bufs = BandBufs { norm, norm2, lb, lb_out, iy, tmp };
            quant_all_bands(
                self.start,
                self.end,
                &mut xa[0][..n],
                if c_count == 2 { Some(&mut xb[0][..n]) } else { None },
                &mut collapse_masks,
                &pulses,
                short_blocks,
                spread,
                dual_stereo,
                intensity,
                &tf_res,
                (len as i32 * (8 << BITRES)) - anti_collapse_rsv,
                balance,
                rd,
                lm as i32,
                coded_bands,
                &mut seed,
                bufs,
            );
        }
        self.rng = seed;
        let anti_collapse_on = anti_collapse_rsv > 0 && rd.bits(1) != 0;
        let bits_left = len as i32 * 8 - rd.tell();
        self.unquant_energy_finalise(rd, &fine_quant, &fine_priority, bits_left, c_count);
        if anti_collapse_on {
            self.anti_collapse(x, &collapse_masks, lm, c_count, n, &pulses, self.rng);
        }
        let mut band_e = [0f32; 2 * NB_EBANDS];
        let old = self.old_band_e;
        self.log2amp(&mut band_e, &old, c_count);
        if silence {
            band_e = [0.0; 2 * NB_EBANDS];
            for v in self.old_band_e.iter_mut().take(c_count * NB_EBANDS) {
                *v = -28.0;
            }
        }
        for c in 0..c_count {
            for i in 0..eff_end {
                let g = band_e[i + c * NB_EBANDS];
                for j in (m * ebands(i) as usize)..(m * ebands(i + 1) as usize) {
                    freq[c * n + j] = x[c][j] * g;
                }
            }
        }
        for c in 0..cc {
            self.decode_mem[c].copy_within(n..DECODE_BUFFER_SIZE, 0);
        }
        for c in 0..c_count {
            for i in 0..m * ebands(self.start) as usize {
                freq[c * n + i] = 0.0;
            }
            for i in (m * ebands(eff_end) as usize)..n {
                freq[c * n + i] = 0.0;
            }
        }
        if cc == 2 && c_count == 1 {
            let (a, b) = freq.split_at_mut(n);
            b[..n].copy_from_slice(&a[..n]);
        }
        if cc == 1 && c_count == 2 {
            for i in 0..n {
                freq[i] = 0.5 * (freq[i] + freq[n + i]);
            }
        }
        self.inverse_mdcts(&freq[..], mdct, &mut imdct_out[..], short_blocks, n, lm, cc);
        let out_base = DECODE_BUFFER_SIZE - n;
        for c in 0..cc {
            self.postfilter_period = self.postfilter_period.max(COMBFILTER_MINPERIOD);
            self.postfilter_period_old = self.postfilter_period_old.max(COMBFILTER_MINPERIOD);
            let mem = &mut self.decode_mem[c];
            comb_filter(
                mem,
                out_base,
                self.postfilter_period_old,
                self.postfilter_period,
                SHORT_MDCT_SIZE,
                self.postfilter_gain_old,
                self.postfilter_gain,
                self.postfilter_tapset_old,
                self.postfilter_tapset,
                OVERLAP,
            );
            if lm != 0 {
                comb_filter(
                    mem,
                    out_base + SHORT_MDCT_SIZE,
                    self.postfilter_period,
                    postfilter_pitch.clamp(COMBFILTER_MINPERIOD, MAX_PERIOD - 2),
                    n - SHORT_MDCT_SIZE,
                    self.postfilter_gain,
                    postfilter_gain,
                    self.postfilter_tapset,
                    postfilter_tapset,
                    OVERLAP,
                );
            }
        }
        self.postfilter_period_old = self.postfilter_period;
        self.postfilter_gain_old = self.postfilter_gain;
        self.postfilter_tapset_old = self.postfilter_tapset;
        self.postfilter_period = postfilter_pitch.min(MAX_PERIOD - 2);
        self.postfilter_gain = postfilter_gain;
        self.postfilter_tapset = postfilter_tapset;
        if lm != 0 {
            self.postfilter_period_old = self.postfilter_period;
            self.postfilter_gain_old = self.postfilter_gain;
            self.postfilter_tapset_old = self.postfilter_tapset;
        }
        if c_count == 1 {
            for i in 0..NB_EBANDS {
                self.old_band_e[NB_EBANDS + i] = self.old_band_e[i];
            }
        }
        if !is_transient {
            self.old_log_e2 = self.old_log_e;
            self.old_log_e = self.old_band_e;
            for i in 0..2 * NB_EBANDS {
                self.background_log_e[i] = (self.background_log_e[i] + m as f32 * 0.001).min(self.old_band_e[i]);
            }
        } else {
            for i in 0..2 * NB_EBANDS {
                self.old_log_e[i] = self.old_log_e[i].min(self.old_band_e[i]);
            }
        }
        for c in 0..2 {
            for i in (0..self.start).chain(self.end..NB_EBANDS) {
                self.old_band_e[c * NB_EBANDS + i] = 0.0;
                self.old_log_e[c * NB_EBANDS + i] = -28.0;
                self.old_log_e2[c * NB_EBANDS + i] = -28.0;
            }
        }
        self.rng = rd.range();
        self.deemphasis(pcm, n);
        self.loss_count = 0;
        Ok(frame_size)
    }

    fn unquant_coarse_energy(&mut self, rd: &mut RangeDecoder, intra: bool, c_count: usize, lm: usize) {
        let prob = &t::E_PROB_MODEL[(lm * 2 + usize::from(intra)) * 42..];
        let (coef, beta) = if intra { (0.0, BETA_INTRA) } else { (PRED_COEF[lm], BETA_COEF[lm]) };
        let mut prev = [0f32; 2];
        let budget = (rd.storage() * 8) as i32;
        for i in self.start..self.end {
            for c in 0..c_count {
                let tell = rd.tell();
                let qi = if budget - tell >= 15 {
                    let pi = 2 * i.min(20);
                    laplace_decode(rd, u32::from(prob[pi]) << 7, u32::from(prob[pi + 1]) << 6)
                } else if budget - tell >= 2 {
                    let q = rd.icdf(&SMALL_ENERGY_ICDF, 2) as i32;
                    (q >> 1) ^ -(q & 1)
                } else if budget - tell >= 1 {
                    -i32::from(rd.bit_logp(1))
                } else {
                    -1
                };
                let q = qi as f32;
                let idx = i + c * NB_EBANDS;
                self.old_band_e[idx] = self.old_band_e[idx].max(-9.0);
                let tmp = coef * self.old_band_e[idx] + prev[c] + q;
                self.old_band_e[idx] = tmp;
                prev[c] = prev[c] + q - beta * q;
            }
        }
    }

    fn unquant_fine_energy(&mut self, rd: &mut RangeDecoder, fine_quant: &[i32; NB_EBANDS], c_count: usize) {
        for i in self.start..self.end {
            let fq = fine_quant[i];
            if fq <= 0 {
                continue;
            }
            for c in 0..c_count {
                let q2 = rd.bits(fq as u32);
                let offset = (q2 as f32 + 0.5) * (1 << (14 - fq)) as f32 * (1.0 / 16384.0) - 0.5;
                self.old_band_e[i + c * NB_EBANDS] += offset;
            }
        }
    }

    fn unquant_energy_finalise(
        &mut self,
        rd: &mut RangeDecoder,
        fine_quant: &[i32; NB_EBANDS],
        fine_priority: &[i32; NB_EBANDS],
        mut bits_left: i32,
        c_count: usize,
    ) {
        for prio in 0..2 {
            let mut i = self.start;
            while i < self.end && bits_left >= c_count as i32 {
                if fine_quant[i] >= MAX_FINE_BITS || fine_priority[i] != prio {
                    i += 1;
                    continue;
                }
                for c in 0..c_count {
                    let q2 = rd.bits(1);
                    let offset = (q2 as f32 - 0.5) * (1 << (14 - fine_quant[i] - 1)) as f32 * (1.0 / 16384.0);
                    self.old_band_e[i + c * NB_EBANDS] += offset;
                    bits_left -= 1;
                }
                i += 1;
            }
        }
    }

    fn tf_decode(&self, rd: &mut RangeDecoder, is_transient: bool, tf_res: &mut [i32; NB_EBANDS], lm: usize) {
        let mut budget = (rd.storage() * 8) as u32;
        let mut tell = rd.tell() as u32;
        let mut logp: u32 = if is_transient { 2 } else { 4 };
        let tf_select_rsv = lm > 0 && tell + logp < budget;
        budget -= u32::from(tf_select_rsv);
        let mut tf_changed = 0;
        let mut curr = 0;
        for v in tf_res.iter_mut().take(self.end).skip(self.start) {
            if tell + logp <= budget {
                curr ^= i32::from(rd.bit_logp(logp));
                tell = rd.tell() as u32;
                tf_changed |= curr;
            }
            *v = curr;
            logp = if is_transient { 4 } else { 5 };
        }
        let it = 4 * usize::from(is_transient);
        let mut tf_select = 0;
        if tf_select_rsv && TF_SELECT_TABLE[lm][it + tf_changed as usize] != TF_SELECT_TABLE[lm][it + 2 + tf_changed as usize] {
            tf_select = usize::from(rd.bit_logp(1));
        }
        for v in tf_res.iter_mut().take(self.end).skip(self.start) {
            *v = i32::from(TF_SELECT_TABLE[lm][it + 2 * tf_select + *v as usize]);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn anti_collapse(
        &self,
        x: &mut [[f32; N_MAX]; 2],
        masks: &[u8; 2 * NB_EBANDS],
        lm: usize,
        c_count: usize,
        _n: usize,
        pulses: &[i32; NB_EBANDS],
        mut seed: u32,
    ) {
        for i in self.start..self.end {
            let n0 = (ebands(i + 1) - ebands(i)) as usize;
            let depth = (1 + pulses[i]) / ((n0 as i32) << lm);
            let thresh = 0.5 * (-0.125 * depth as f32).exp2();
            let sqrt_1 = 1.0 / ((n0 << lm) as f32).sqrt();
            for c in 0..c_count {
                let mut prev1 = self.old_log_e[c * NB_EBANDS + i];
                let mut prev2 = self.old_log_e2[c * NB_EBANDS + i];
                if c_count == 1 {
                    prev1 = prev1.max(self.old_log_e[NB_EBANDS + i]);
                    prev2 = prev2.max(self.old_log_e2[NB_EBANDS + i]);
                }
                let ediff = (self.old_band_e[c * NB_EBANDS + i] - prev1.min(prev2)).max(0.0);
                let mut r = 2.0 * (-ediff).exp2();
                if lm == 3 {
                    r *= std::f32::consts::SQRT_2;
                }
                r = thresh.min(r) * sqrt_1;
                let base = (ebands(i) as usize) << lm;
                let xs = &mut x[c][base..base + (n0 << lm)];
                let mut renorm = false;
                for k in 0..(1usize << lm) {
                    if masks[i * c_count + c] & (1 << k) == 0 {
                        for j in 0..n0 {
                            seed = lcg_rand(seed);
                            xs[(j << lm) + k] = if seed & 0x8000 != 0 { r } else { -r };
                        }
                        renorm = true;
                    }
                }
                if renorm {
                    renormalise_vector(xs, 1.0);
                }
            }
        }
    }

    fn decode_lost(&mut self, sc: &mut Scratch, pcm: &mut [f32], n: usize, lm: usize) {
        let cc = self.channels;
        let len = n + OVERLAP;
        if self.loss_count >= 5 || self.start != 0 {
            let mut band_e = [0f32; 2 * NB_EBANDS];
            if self.loss_count >= 5 {
                let bg = self.background_log_e;
                self.log2amp(&mut band_e, &bg, cc);
            } else {
                let decay = if self.loss_count == 0 { 1.5 } else { 0.5 };
                for c in 0..cc {
                    for i in self.start..self.end {
                        self.old_band_e[c * NB_EBANDS + i] -= decay;
                    }
                }
                let old = self.old_band_e;
                self.log2amp(&mut band_e, &old, cc);
            }
            let mut seed = self.rng;
            let x = &mut sc.x;
            for c in 0..cc {
                for i in self.start..NB_EBANDS {
                    let boffs = (ebands(i) as usize) << lm;
                    let blen = ((ebands(i + 1) - ebands(i)) as usize) << lm;
                    for j in 0..blen {
                        seed = lcg_rand(seed);
                        x[c][boffs + j] = ((seed as i32) >> 20) as f32;
                    }
                    renormalise_vector(&mut x[c][boffs..boffs + blen], 1.0);
                }
            }
            self.rng = seed;
            let m = 1usize << lm;
            let eff_end = self.end.min(NB_EBANDS);
            let freq = &mut sc.freq;
            for c in 0..cc {
                for i in 0..NB_EBANDS {
                    let g = band_e[i + c * NB_EBANDS];
                    for j in (m * ebands(i) as usize)..(m * ebands(i + 1) as usize) {
                        freq[c * n + j] = x[c][j] * g;
                    }
                }
                for i in 0..m * ebands(self.start) as usize {
                    freq[c * n + i] = 0.0;
                }
                for i in (m * ebands(eff_end) as usize)..n {
                    freq[c * n + i] = 0.0;
                }
            }
            for c in 0..cc {
                self.decode_mem[c].copy_within(n..DECODE_BUFFER_SIZE, 0);
            }
            self.inverse_mdcts(&sc.freq[..], &mut sc.mdct, &mut sc.imdct_out[..], 0, n, lm, cc);
        } else {
            let mut fade = 1.0f32;
            let pitch_index;
            if self.loss_count == 0 {
                let mut pitch_buf = vec![0f32; DECODE_BUFFER_SIZE >> 1];
                pitch_downsample(&self.decode_mem, &mut pitch_buf, DECODE_BUFFER_SIZE, cc);
                let poffset = 720;
                let p = pitch_search(&pitch_buf[poffset >> 1..], &pitch_buf, DECODE_BUFFER_SIZE - poffset, poffset - 100);
                pitch_index = poffset - p.min(poffset - 1);
                self.last_pitch_index = pitch_index;
            } else {
                pitch_index = self.last_pitch_index.max(1);
                fade = 0.8;
            }
            for c in 0..cc {
                let out_mem_off = DECODE_BUFFER_SIZE - MAX_PERIOD;
                let mut exc = [0f32; MAX_PERIOD];
                let mut e = vec![0f32; MAX_PERIOD + 2 * OVERLAP];
                let mut offset = MAX_PERIOD as isize - pitch_index as isize;
                exc.copy_from_slice(&self.decode_mem[c][out_mem_off..out_mem_off + MAX_PERIOD]);
                if self.loss_count == 0 {
                    let mut ac = [0f32; LPC_ORDER + 1];
                    celt_autocorr(&exc, &mut ac, Some(&t::WINDOW), OVERLAP, LPC_ORDER, MAX_PERIOD);
                    ac[0] *= 1.0001;
                    for (i, a) in ac.iter_mut().enumerate().skip(1) {
                        *a -= *a * (0.008 * i as f32) * (0.008 * i as f32);
                    }
                    celt_lpc(&mut self.lpc[c], &ac, LPC_ORDER);
                }
                let mut mem = [0f32; LPC_ORDER];
                for (i, v) in mem.iter_mut().enumerate() {
                    *v = self.decode_mem[c][out_mem_off + MAX_PERIOD - 1 - i];
                }
                let lpc = self.lpc[c];
                let exc_in = exc;
                celt_fir(&exc_in, &lpc, &mut exc, LPC_ORDER, &mut mem);
                let mut e1 = 1f32;
                let mut e2 = 1f32;
                let period = pitch_index.min(MAX_PERIOD / 2);
                for i in 0..period {
                    let a = exc[MAX_PERIOD - period + i];
                    let b = exc[MAX_PERIOD - 2 * period + i];
                    e1 += a * a;
                    e2 += b * b;
                }
                if e1 > e2 {
                    e1 = e2;
                }
                let mut decay = (e1 / e2).sqrt();
                let mut s1 = 0f32;
                for i in 0..len + OVERLAP {
                    if offset + i as isize >= MAX_PERIOD as isize {
                        offset -= pitch_index as isize;
                        decay *= decay;
                    }
                    let k = (offset + i as isize).clamp(0, MAX_PERIOD as isize - 1) as usize;
                    e[i] = decay * exc[k];
                    let tmp = self.decode_mem[c][out_mem_off + k];
                    s1 += tmp * tmp;
                }
                for (i, v) in mem.iter_mut().enumerate() {
                    *v = self.decode_mem[c][out_mem_off + MAX_PERIOD - 1 - i];
                }
                for v in e.iter_mut().take(len + OVERLAP) {
                    *v *= fade;
                }
                celt_iir(&mut e[..len + OVERLAP], &lpc, &mut mem);
                let s2: f32 = e[..len + OVERLAP].iter().map(|v| v * v).sum();
                if s1.partial_cmp(&(0.2 * s2)) != Some(std::cmp::Ordering::Greater) {
                    e[..len + OVERLAP].fill(0.0);
                } else if s1 < s2 {
                    let ratio = ((s1 + 1.0) / (s2 + 1.0)).sqrt();
                    for v in e.iter_mut().take(len + OVERLAP) {
                        *v *= ratio;
                    }
                }
                let mem = &mut self.decode_mem[c];
                let pf = self.postfilter_period.clamp(COMBFILTER_MINPERIOD, MAX_PERIOD - 2);
                comb_filter(
                    mem,
                    out_mem_off + MAX_PERIOD,
                    pf,
                    pf,
                    OVERLAP,
                    self.postfilter_gain,
                    self.postfilter_gain,
                    self.postfilter_tapset,
                    self.postfilter_tapset,
                    0,
                );
                mem.copy_within(out_mem_off + n..out_mem_off + MAX_PERIOD + OVERLAP, out_mem_off);
                let win = &t::WINDOW;
                for i in 0..OVERLAP / 2 {
                    let tmp = win[i] * e[n + OVERLAP - 1 - i] + win[OVERLAP - i - 1] * e[n + i];
                    mem[out_mem_off + MAX_PERIOD + i] = win[OVERLAP - i - 1] * tmp;
                    mem[out_mem_off + MAX_PERIOD + OVERLAP - i - 1] = win[i] * tmp;
                }
                for i in 0..n {
                    mem[out_mem_off + MAX_PERIOD - n + i] = e[i];
                }
                // Filtro de peine inverso sobre e, tomando la historia de out_mem.
                let mut tmpbuf = vec![0f32; MAX_PERIOD + OVERLAP];
                tmpbuf[..MAX_PERIOD].copy_from_slice(&mem[out_mem_off..out_mem_off + MAX_PERIOD]);
                tmpbuf[MAX_PERIOD..MAX_PERIOD + OVERLAP].copy_from_slice(&mem[out_mem_off + MAX_PERIOD..out_mem_off + MAX_PERIOD + OVERLAP]);
                let mut eo = [0f32; OVERLAP];
                {
                    let g = -self.postfilter_gain;
                    let (g10, g11, g12) =
                        (g * COMB_GAINS[self.postfilter_tapset][0], g * COMB_GAINS[self.postfilter_tapset][1], g * COMB_GAINS[self.postfilter_tapset][2]);
                    let xs = |k: isize| tmpbuf[(MAX_PERIOD as isize + k).clamp(0, (MAX_PERIOD + OVERLAP - 1) as isize) as usize];
                    let t1 = pf as isize;
                    for (i, o) in eo.iter_mut().enumerate() {
                        let ii = i as isize;
                        *o = xs(ii) + g10 * xs(ii - t1) + g11 * xs(ii - t1 - 1) + g11 * xs(ii - t1 + 1) + g12 * xs(ii - t1 - 2) + g12 * xs(ii - t1 + 2);
                    }
                }
                mem[out_mem_off + MAX_PERIOD..out_mem_off + MAX_PERIOD + OVERLAP].copy_from_slice(&eo);
            }
        }
        self.deemphasis(pcm, n);
        self.loss_count += 1;
    }
}

fn pitch_downsample(x: &[Vec<f32>; 2], x_lp: &mut [f32], len: usize, c_count: usize) {
    let half = len >> 1;
    for c in 0..c_count {
        let xc = &x[c];
        let first = 0.5 * (0.5 * xc[1] + xc[0]);
        if c == 0 {
            x_lp[0] = first;
        } else {
            x_lp[0] += first;
        }
        for i in 1..half {
            let v = 0.5 * (0.5 * (xc[2 * i - 1] + xc[2 * i + 1]) + xc[2 * i]);
            if c == 0 {
                x_lp[i] = v;
            } else {
                x_lp[i] += v;
            }
        }
    }
    let mut ac = [0f32; 5];
    celt_autocorr(&x_lp[..half], &mut ac, None, 0, 4, half);
    ac[0] *= 1.0001;
    for (i, a) in ac.iter_mut().enumerate().skip(1) {
        *a -= *a * (0.008 * i as f32) * (0.008 * i as f32);
    }
    let mut lpc = [0f32; 4];
    celt_lpc(&mut lpc, &ac, 4);
    let mut tmp = 1.0f32;
    for v in lpc.iter_mut() {
        tmp *= 0.9;
        *v *= tmp;
    }
    let mut mem = [0f32; 4];
    let input = x_lp[..half].to_vec();
    celt_fir(&input, &lpc, &mut x_lp[..half], 4, &mut mem);
    let mut mem1 = [0f32; 1];
    let input = x_lp[..half].to_vec();
    celt_fir(&input, &[0.8], &mut x_lp[..half], 1, &mut mem1);
}

fn find_best_pitch(xcorr: &[f32], y: &[f32], len: usize, max_pitch: usize) -> [usize; 2] {
    let mut syy = 1f32;
    let mut best_num = [-1f32; 2];
    let mut best_den = [0f32; 2];
    let mut best = [0usize, 1];
    for v in y.iter().take(len) {
        syy += v * v;
    }
    for i in 0..max_pitch {
        if xcorr[i] > 0.0 {
            let x16 = xcorr[i] * 1e-12;
            let num = x16 * x16;
            if num * best_den[1] > best_num[1] * syy {
                if num * best_den[0] > best_num[0] * syy {
                    best_num[1] = best_num[0];
                    best_den[1] = best_den[0];
                    best[1] = best[0];
                    best_num[0] = num;
                    best_den[0] = syy;
                    best[0] = i;
                } else {
                    best_num[1] = num;
                    best_den[1] = syy;
                    best[1] = i;
                }
            }
        }
        syy += y[i + len] * y[i + len] - y[i] * y[i];
        syy = syy.max(1.0);
    }
    best
}

fn pitch_search(x_lp: &[f32], y: &[f32], len: usize, max_pitch: usize) -> usize {
    let lag = len + max_pitch;
    let x4: Vec<f32> = (0..len >> 2).map(|j| x_lp[2 * j]).collect();
    let y4: Vec<f32> = (0..lag >> 2).map(|j| y[2 * j]).collect();
    let mut xcorr = vec![0f32; max_pitch >> 1];
    for i in 0..max_pitch >> 2 {
        let sum: f32 = (0..len >> 2).map(|j| x4[j] * y4[i + j]).sum();
        xcorr[i] = sum.max(-1.0);
    }
    let best = find_best_pitch(&xcorr, &y4, len >> 2, max_pitch >> 2);
    for i in 0..max_pitch >> 1 {
        xcorr[i] = 0.0;
        if (i as isize - 2 * best[0] as isize).abs() > 2 && (i as isize - 2 * best[1] as isize).abs() > 2 {
            continue;
        }
        let sum: f32 = (0..len >> 1).map(|j| x_lp[j] * y[i + j]).sum();
        xcorr[i] = sum.max(-1.0);
    }
    let best = find_best_pitch(&xcorr, y, len >> 1, max_pitch >> 1);
    let offset: isize = if best[0] > 0 && best[0] < (max_pitch >> 1) - 1 {
        let a = xcorr[best[0] - 1];
        let b = xcorr[best[0]];
        let c = xcorr[best[0] + 1];
        if (c - a) > 0.7 * (b - a) {
            1
        } else if (a - c) > 0.7 * (b - c) {
            -1
        } else {
            0
        }
    } else {
        0
    };
    (2 * best[0] as isize - offset).max(0) as usize
}

fn celt_autocorr(x: &[f32], ac: &mut [f32], window: Option<&[f32]>, overlap: usize, lag: usize, n: usize) {
    let mut xx = x[..n].to_vec();
    if let Some(w) = window {
        for i in 0..overlap {
            xx[i] = x[i] * w[i];
            xx[n - i - 1] = x[n - i - 1] * w[i];
        }
    }
    for l in (0..=lag).rev() {
        let mut d = 0f32;
        for i in l..n {
            d += xx[i] * xx[i - l];
        }
        ac[l] = d;
    }
    ac[0] += 10.0;
}

fn celt_lpc(out: &mut [f32], ac: &[f32], p: usize) {
    let mut lpc = [0f32; LPC_ORDER];
    let mut error = ac[0];
    if ac[0] != 0.0 {
        for i in 0..p {
            let mut rr = 0f32;
            for j in 0..i {
                rr += lpc[j] * ac[i - j];
            }
            rr += ac[i + 1];
            let r = -rr / error;
            lpc[i] = r;
            for j in 0..(i + 1) >> 1 {
                let tmp1 = lpc[j];
                let tmp2 = lpc[i - 1 - j];
                lpc[j] = tmp1 + r * tmp2;
                lpc[i - 1 - j] = tmp2 + r * tmp1;
            }
            error -= r * r * error;
            if error < 0.001 * ac[0] {
                break;
            }
        }
    }
    out[..p].copy_from_slice(&lpc[..p]);
}

fn celt_fir(x: &[f32], num: &[f32], y: &mut [f32], ord: usize, mem: &mut [f32]) {
    for i in 0..x.len().min(y.len()) {
        let mut sum = x[i];
        for j in 0..ord {
            sum += num[j] * mem[j];
        }
        for j in (1..ord).rev() {
            mem[j] = mem[j - 1];
        }
        mem[0] = x[i];
        y[i] = sum;
    }
}

fn celt_iir(xy: &mut [f32], den: &[f32], mem: &mut [f32]) {
    let ord = den.len();
    for v in xy.iter_mut() {
        let mut sum = *v;
        for j in 0..ord {
            sum -= den[j] * mem[j];
        }
        for j in (1..ord).rev() {
            mem[j] = mem[j - 1];
        }
        mem[0] = sum;
        *v = sum;
    }
}

#[allow(clippy::too_many_arguments)]
fn compute_allocation(
    start: usize,
    end: usize,
    offsets: &[i32; NB_EBANDS],
    cap: &[i32; NB_EBANDS],
    alloc_trim: i32,
    intensity: &mut usize,
    dual_stereo: &mut bool,
    total: i32,
    balance: &mut i32,
    bits: &mut [i32; NB_EBANDS],
    ebits: &mut [i32; NB_EBANDS],
    fine_priority: &mut [i32; NB_EBANDS],
    c_count: usize,
    lm: i32,
    rd: &mut RangeDecoder,
) -> usize {
    let c = c_count as i32;
    let mut total = total.max(0);
    let nb_alloc_vectors = 11usize;
    let mut skip_start = start;
    let skip_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
    total -= skip_rsv;
    let mut intensity_rsv = 0;
    let mut dual_stereo_rsv = 0;
    if c == 2 {
        intensity_rsv = i32::from(t::LOG2_FRAC_TABLE[end - start]);
        if intensity_rsv > total {
            intensity_rsv = 0;
        } else {
            total -= intensity_rsv;
            dual_stereo_rsv = if total >= 1 << BITRES { 1 << BITRES } else { 0 };
            total -= dual_stereo_rsv;
        }
    }
    let mut thresh = [0i32; NB_EBANDS];
    let mut trim_offset = [0i32; NB_EBANDS];
    for j in start..end {
        let w = ebands(j + 1) - ebands(j);
        thresh[j] = (c << BITRES).max(((3 * w) << lm << BITRES) >> 4);
        trim_offset[j] = (c * w * (alloc_trim - 5 - lm) * (end as i32 - j as i32 - 1) * (1 << (lm + BITRES as i32))) >> 6;
        if w << lm == 1 {
            trim_offset[j] -= c << BITRES;
        }
    }
    let alloc = |v: usize, j: usize| i32::from(t::BAND_ALLOCATION[v * NB_EBANDS + j]);
    let mut lo = 1i32;
    let mut hi = nb_alloc_vectors as i32 - 1;
    loop {
        let mut done = false;
        let mut psum = 0i32;
        let mid = (lo + hi) >> 1;
        for j in (start..end).rev() {
            let w = ebands(j + 1) - ebands(j);
            let mut bitsj = (c * w * alloc(mid as usize, j)) << lm >> 2;
            if bitsj > 0 {
                bitsj = (bitsj + trim_offset[j]).max(0);
            }
            bitsj += offsets[j];
            if bitsj >= thresh[j] || done {
                done = true;
                psum += bitsj.min(cap[j]);
            } else if bitsj >= c << BITRES {
                psum += c << BITRES;
            }
        }
        if psum > total {
            hi = mid - 1;
        } else {
            lo = mid + 1;
        }
        if lo > hi {
            break;
        }
    }
    hi = lo;
    lo -= 1;
    let mut bits1 = [0i32; NB_EBANDS];
    let mut bits2 = [0i32; NB_EBANDS];
    for j in start..end {
        let w = ebands(j + 1) - ebands(j);
        let mut b1 = (c * w * alloc(lo as usize, j)) << lm >> 2;
        let mut b2 = if hi as usize >= nb_alloc_vectors { cap[j] } else { (c * w * alloc(hi as usize, j)) << lm >> 2 };
        if b1 > 0 {
            b1 = (b1 + trim_offset[j]).max(0);
        }
        if b2 > 0 {
            b2 = (b2 + trim_offset[j]).max(0);
        }
        if lo > 0 {
            b1 += offsets[j];
        }
        b2 += offsets[j];
        if offsets[j] > 0 {
            skip_start = j;
        }
        b2 = (b2 - b1).max(0);
        bits1[j] = b1;
        bits2[j] = b2;
    }
    interp_bits2pulses(
        start,
        end,
        skip_start,
        &bits1,
        &bits2,
        &thresh,
        cap,
        total,
        balance,
        skip_rsv,
        intensity,
        intensity_rsv,
        dual_stereo,
        dual_stereo_rsv,
        bits,
        ebits,
        fine_priority,
        c,
        lm,
        rd,
    )
}

#[allow(clippy::too_many_arguments)]
fn interp_bits2pulses(
    start: usize,
    end: usize,
    skip_start: usize,
    bits1: &[i32; NB_EBANDS],
    bits2: &[i32; NB_EBANDS],
    thresh: &[i32; NB_EBANDS],
    cap: &[i32; NB_EBANDS],
    mut total: i32,
    balance_out: &mut i32,
    skip_rsv: i32,
    intensity: &mut usize,
    mut intensity_rsv: i32,
    dual_stereo: &mut bool,
    mut dual_stereo_rsv: i32,
    bits: &mut [i32; NB_EBANDS],
    ebits: &mut [i32; NB_EBANDS],
    fine_priority: &mut [i32; NB_EBANDS],
    c: i32,
    lm: i32,
    rd: &mut RangeDecoder,
) -> usize {
    let alloc_floor = c << BITRES;
    let stereo = i32::from(c > 1);
    let log_m = lm << BITRES;
    let mut lo = 0i32;
    let mut hi = 1i32 << ALLOC_STEPS;
    for _ in 0..ALLOC_STEPS {
        let mid = (lo + hi) >> 1;
        let mut psum = 0i32;
        let mut done = false;
        for j in (start..end).rev() {
            let tmp = bits1[j] + ((mid * bits2[j]) >> ALLOC_STEPS);
            if tmp >= thresh[j] || done {
                done = true;
                psum += tmp.min(cap[j]);
            } else if tmp >= alloc_floor {
                psum += alloc_floor;
            }
        }
        if psum > total {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let mut psum = 0i32;
    let mut done = false;
    for j in (start..end).rev() {
        let mut tmp = bits1[j] + ((lo * bits2[j]) >> ALLOC_STEPS);
        if tmp < thresh[j] && !done {
            tmp = if tmp >= alloc_floor { alloc_floor } else { 0 };
        } else {
            done = true;
        }
        tmp = tmp.min(cap[j]);
        bits[j] = tmp;
        psum += tmp;
    }
    let eb = |j: usize| ebands(j);
    let mut coded_bands = end;
    loop {
        let j = coded_bands - 1;
        if j <= skip_start {
            total += skip_rsv;
            break;
        }
        let mut left = total - psum;
        let span = eb(coded_bands) - eb(start);
        let percoeff = left / span;
        left -= span * percoeff;
        let rem = (left - (eb(j) - eb(start))).max(0);
        let band_width = eb(coded_bands) - eb(j);
        let mut band_bits = bits[j] + percoeff * band_width + rem;
        if band_bits >= thresh[j].max(alloc_floor + (1 << BITRES)) {
            if rd.bit_logp(1) {
                break;
            }
            psum += 1 << BITRES;
            band_bits -= 1 << BITRES;
        }
        psum -= bits[j] + intensity_rsv;
        if intensity_rsv > 0 {
            intensity_rsv = i32::from(t::LOG2_FRAC_TABLE[j - start]);
        }
        psum += intensity_rsv;
        if band_bits >= alloc_floor {
            psum += alloc_floor;
            bits[j] = alloc_floor;
        } else {
            bits[j] = 0;
        }
        coded_bands -= 1;
    }
    if intensity_rsv > 0 {
        *intensity = start + rd.uint((coded_bands + 1 - start) as u32) as usize;
    } else {
        *intensity = 0;
    }
    if *intensity <= start {
        total += dual_stereo_rsv;
        dual_stereo_rsv = 0;
    }
    *dual_stereo = if dual_stereo_rsv > 0 { rd.bit_logp(1) } else { false };
    let mut left = total - psum;
    let span = eb(coded_bands) - eb(start);
    let percoeff = left / span;
    left -= span * percoeff;
    for j in start..coded_bands {
        bits[j] += percoeff * (eb(j + 1) - eb(j));
    }
    for j in start..coded_bands {
        let tmp = left.min(eb(j + 1) - eb(j));
        bits[j] += tmp;
        left -= tmp;
    }
    let mut balance = 0i32;
    let mut j = start;
    while j < coded_bands {
        let n0 = eb(j + 1) - eb(j);
        let n = n0 << lm;
        bits[j] += balance;
        let mut excess;
        if n > 1 {
            excess = (bits[j] - cap[j]).max(0);
            bits[j] -= excess;
            let den = c * n + i32::from(c == 2 && n > 2 && !*dual_stereo && j < *intensity);
            let nclogn = den * (i32::from(t::LOG_N[j]) + log_m);
            let mut offset = (nclogn >> 1) - den * FINE_OFFSET;
            if n == 2 {
                offset += den << BITRES >> 2;
            }
            if bits[j] + offset < (den * 2) << BITRES {
                offset += nclogn >> 2;
            } else if bits[j] + offset < (den * 3) << BITRES {
                offset += nclogn >> 3;
            }
            ebits[j] = ((bits[j] + offset + (den << (BITRES - 1))) / (den << BITRES)).max(0);
            if c * ebits[j] > (bits[j] >> BITRES) {
                ebits[j] = bits[j] >> stereo >> BITRES;
            }
            ebits[j] = ebits[j].min(MAX_FINE_BITS);
            fine_priority[j] = i32::from(ebits[j] * (den << BITRES) >= bits[j] + offset);
            bits[j] -= (c * ebits[j]) << BITRES;
        } else {
            excess = (bits[j] - (c << BITRES)).max(0);
            bits[j] -= excess;
            ebits[j] = 0;
            fine_priority[j] = 1;
        }
        if excess > 0 {
            let extra_fine = (excess >> (stereo + BITRES as i32)).min(MAX_FINE_BITS - ebits[j]);
            ebits[j] += extra_fine;
            let extra_bits = (extra_fine * c) << BITRES;
            fine_priority[j] = i32::from(extra_bits >= excess - balance);
            excess -= extra_bits;
        }
        balance = excess;
        j += 1;
    }
    *balance_out = balance;
    while j < end {
        ebits[j] = bits[j] >> stereo >> BITRES;
        bits[j] = 0;
        fine_priority[j] = i32::from(ebits[j] < 1);
        j += 1;
    }
    coded_bands
}

/// Bufferes de trabajo de [`quant_all_bands`].
struct BandBufs<'a> {
    norm: &'a mut [f32; N_MAX],
    norm2: &'a mut [f32; N_MAX],
    lb: &'a mut [f32; MAX_BAND],
    lb_out: &'a mut [f32; MAX_BAND],
    iy: &'a mut [i32; MAX_BAND],
    tmp: &'a mut [f32; MAX_BAND],
}

#[allow(clippy::too_many_arguments)]
fn quant_all_bands(
    start: usize,
    end: usize,
    x_all: &mut [f32],
    mut y_all: Option<&mut [f32]>,
    collapse_masks: &mut [u8; 2 * NB_EBANDS],
    pulses: &[i32; NB_EBANDS],
    short_blocks: usize,
    spread: i32,
    mut dual_stereo: bool,
    intensity: usize,
    tf_res: &[i32; NB_EBANDS],
    total_bits: i32,
    mut balance: i32,
    rd: &mut RangeDecoder,
    lm: i32,
    coded_bands: usize,
    seed: &mut u32,
    bufs: BandBufs,
) {
    let m = 1usize << lm;
    let big_b = if short_blocks > 0 { m } else { 1 };
    let c_count = if y_all.is_some() { 2 } else { 1 };
    let BandBufs { norm, norm2, lb, lb_out, iy, tmp } = bufs;
    let mut lowband_offset = 0usize;
    let mut update_lowband = true;
    let mut cx = BandCtx { rd, remaining_bits: 0, seed: *seed, spread, intensity, tf_change: 0, band: 0, iy, tmp };
    for i in start..end {
        let bs = m * ebands(i) as usize;
        let n = m * ebands(i + 1) as usize - bs;
        let tell = cx.rd.tell_frac() as i32;
        if i != start {
            balance -= tell;
        }
        cx.remaining_bits = total_bits - tell - 1;
        let b = if i < coded_bands {
            let curr_balance = balance / (coded_bands as i32 - i as i32).min(3);
            (cx.remaining_bits + 1).min(pulses[i] + curr_balance).clamp(0, 16383)
        } else {
            0
        };
        if (bs as i32 - n as i32 >= (m * ebands(start) as usize) as i32 || i == start + 1) && (update_lowband || lowband_offset == 0) {
            lowband_offset = i;
        }
        if i == start + 1 && start + 2 <= NB_EBANDS {
            // RFC 8251: se repite parte de la primera banda para poder plegar la segunda.
            let n1 = m * (ebands(start + 1) - ebands(start)) as usize;
            let n2 = m * (ebands(start + 2) - ebands(start + 1)) as usize;
            let off = m * ebands(start) as usize;
            if n2 > n1 {
                norm.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                if c_count == 2 {
                    norm2.copy_within(off + 2 * n1 - n2..off + n1, off + n1);
                }
            }
        }
        cx.tf_change = tf_res[i];
        cx.band = i;
        let mut effective_lowband: Option<usize> = None;
        let (x_cm, y_cm);
        if lowband_offset != 0 && (spread != SPREAD_AGGRESSIVE || big_b > 1 || cx.tf_change < 0) {
            let el = (m * ebands(start) as usize).max((m * ebands(lowband_offset) as usize).saturating_sub(n));
            effective_lowband = Some(el);
            let mut fold_start = lowband_offset;
            loop {
                fold_start -= 1;
                if m * ebands(fold_start) as usize <= el || fold_start == 0 {
                    break;
                }
            }
            let mut fold_end = lowband_offset - 1;
            loop {
                fold_end += 1;
                if !(fold_end < i && (m * ebands(fold_end) as usize) < el + n) {
                    break;
                }
            }
            let (mut xm, mut ym) = (0u32, 0u32);
            let mut fi = fold_start;
            loop {
                xm |= u32::from(collapse_masks[fi * c_count]);
                ym |= u32::from(collapse_masks[fi * c_count + c_count - 1]);
                fi += 1;
                if fi >= fold_end {
                    break;
                }
            }
            x_cm = xm;
            y_cm = ym;
        } else {
            x_cm = (1u32 << big_b) - 1;
            y_cm = x_cm;
        }
        if dual_stereo && i == intensity {
            dual_stereo = false;
            for j in (m * ebands(start) as usize)..bs {
                norm[j] = 0.5 * (norm[j] + norm2[j]);
            }
        }
        let xb = &mut x_all[bs..bs + n];
        let (xc, yc);
        if dual_stereo {
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm[e..e + n]);
                &mut lb[..n]
            });
            xc = quant_band(&mut cx, xb, None, n, b / 2, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, x_cm);
            norm[bs..bs + n].copy_from_slice(&lb_out[..n]);
            let yb = &mut y_all.as_deref_mut().unwrap_or(&mut [])[bs..bs + n];
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm2[e..e + n]);
                &mut lb[..n]
            });
            yc = quant_band(&mut cx, yb, None, n, b / 2, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, y_cm);
            norm2[bs..bs + n].copy_from_slice(&lb_out[..n]);
            collapse_masks[i * c_count] = xc as u8;
            collapse_masks[i * c_count + c_count - 1] = yc as u8;
        } else {
            let lowband = effective_lowband.map(|e| {
                lb[..n].copy_from_slice(&norm[e..e + n]);
                &mut lb[..n]
            });
            let yb = y_all.as_deref_mut().map(|y| &mut y[bs..bs + n]);
            xc = quant_band(&mut cx, xb, yb, n, b, big_b, lowband, lm, Some(&mut lb_out[..n]), 0, 1.0, x_cm | y_cm);
            norm[bs..bs + n].copy_from_slice(&lb_out[..n]);
            collapse_masks[i * c_count] = xc as u8;
            collapse_masks[i * c_count + c_count - 1] = xc as u8;
        }
        balance += pulses[i] + tell;
        update_lowband = b > (n as i32) << BITRES;
    }
    *seed = cx.seed;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imdct_amplitude() {
        let mut freq = vec![0f32; 960];
        freq[10] = 1.0;
        let mut out = vec![0f32; 3000];
        let mut ms = Scratch::new().mdct;
        mdct_backward(&freq, &mut out, 512, 0, 1, &mut ms);
        let max = out[712..1312].iter().fold(0f32, |a, v| a.max(v.abs()));
        println!("amplitud de un coeficiente: {max}");
        let mut freq2 = vec![0f32; 120];
        freq2[10] = 1.0;
        let mut out2 = vec![0f32; 1000];
        mdct_backward(&freq2, &mut out2, 512, 3, 1, &mut ms);
        let max2 = out2[572..632].iter().fold(0f32, |a, v| a.max(v.abs()));
        println!("amplitud con bloque corto: {max2}");
    }

    /// El filtro en tramos da lo mismo, bit a bit, que muestra a muestra (cada una sobre las ya
    /// filtradas), con periodos cortos y largos, tramos que no caben enteros y sin solapamiento.
    #[test]
    fn comb_filter_in_runs_matches_sample_by_sample() {
        let mut s = 0x9e37u32;
        let mut noise = || {
            s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
            (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
        };
        let base: Vec<f32> = (0..3000).map(|_| noise()).collect();
        for (t1, n, overlap) in
            [(15usize, 960usize, 120usize), (16, 960, 120), (17, 100, 0), (60, 480, 120), (333, 960, 0), (1024, 960, 120), (1, 50, 0), (2, 50, 10)]
        {
            let (t0, g0, g1, tap0, tap1) = (40usize, 0.3f32, 0.6f32, 1usize, 2usize);
            let off = 1030;
            let mut got = base.clone();
            comb_filter(&mut got, off, t0, t1, n, g0, g1, tap0, tap1, overlap);
            let mut want = base.clone();
            let (g10, g11, g12) = (g1 * COMB_GAINS[tap1][0], g1 * COMB_GAINS[tap1][1], g1 * COMB_GAINS[tap1][2]);
            let mut first = want.clone();
            comb_filter(&mut first, off, t0, t1, overlap.min(n), g0, g1, tap0, tap1, overlap);
            want[..off + overlap.min(n)].copy_from_slice(&first[..off + overlap.min(n)]);
            for k in off + overlap.min(n)..off + n {
                want[k] = want[k] + g10 * want[k - t1] + g11 * want[k - t1 - 1] + g11 * want[k - t1 + 1] + g12 * want[k - t1 - 2] + g12 * want[k - t1 + 2];
            }
            let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
            assert_eq!(bits(&got), bits(&want), "t1={t1} n={n} overlap={overlap}");
            assert_ne!(bits(&got), bits(&base), "t1={t1}");
        }
    }

    /// La tabla V(N, K) de `pvq_decode` cubre todo lo que un flujo puede pedir: N es como mucho la
    /// banda mas ancha con tramas de 20 ms (`LM` = 3, el mayor) y K, los pulsos de la
    /// pseudo-asignacion mayor de cada banda y `LM` (`bits2pulses` no pasa de `cache[0]`). Ninguno
    /// de los dos sale del flujo.
    #[test]
    fn pvq_table_covers_every_band_and_pulse_count() {
        for i in 0..NB_EBANDS {
            assert!(((ebands(i + 1) - ebands(i)) << 3) as usize <= MAX_BAND, "banda {i}");
        }
        let mut most = 0;
        for lm in -1..=3 {
            for band in 0..NB_EBANDS {
                most = most.max(get_pulses(i32::from(cache_for(band, lm)[0])) as usize);
            }
        }
        assert_eq!(most, PVQ_K);
    }

    #[test]
    fn ifft_matches_dft() {
        for n in [480usize, 240, 120, 60] {
            let inp: Vec<Cpx> = (0..n).map(|k| Cpx { r: ((k * 7 % 13) as f32) - 6.0, i: ((k * 3 % 5) as f32) - 2.0 }).collect();
            let plan = &mdct_plans()[match n {
                480 => 0,
                240 => 1,
                120 => 2,
                _ => 3,
            }];
            let mut out: Vec<Cpx> = plan.perm.iter().map(|&p| inp[usize::from(p)]).collect();
            plan.ifft(&mut out);
            for k in [0usize, 1, 7, n / 2, n - 1] {
                let (mut r, mut i) = (0f64, 0f64);
                for (j, v) in inp.iter().enumerate() {
                    let a = 2.0 * std::f64::consts::PI * (j * k) as f64 / n as f64;
                    r += f64::from(v.r) * a.cos() - f64::from(v.i) * a.sin();
                    i += f64::from(v.r) * a.sin() + f64::from(v.i) * a.cos();
                }
                assert!((r - f64::from(out[k].r)).abs() < 1e-2 && (i - f64::from(out[k].i)).abs() < 1e-2, "n={n} k={k}: {r},{i} vs {},{}", out[k].r, out[k].i);
            }
        }
    }

    /// La FFT y la MDCT inversa dan las mismas muestras, bit a bit, con AVX2 y sin el, en todos
    /// los tamanos y con bloques intercalados (sin AVX2 en la CPU se compara la version escalar
    /// consigo misma).
    #[test]
    fn the_vectorized_mdct_matches_the_scalar_one() {
        let mut s = 0x9e37u32;
        let mut noise = |n: usize| -> Vec<f32> {
            (0..n)
                .map(|_| {
                    s = s.wrapping_mul(1_103_515_245).wrapping_add(12345);
                    (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
                })
                .collect()
        };
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        let token = rsm_arch::simd::Avx2::detect();
        let mut ms = Scratch::new().mdct;
        for (shift, plan) in mdct_plans().iter().enumerate() {
            let (re, im) = (noise(plan.n4), noise(plan.n4));
            let (mut sr, mut si, mut wr, mut wi) = (re.clone(), im.clone(), re, im);
            plan.fft(&mut sr, &mut si, None);
            plan.fft(&mut wr, &mut wi, token);
            assert_eq!((bits(&sr), bits(&si)), (bits(&wr), bits(&wi)), "n4={}", plan.n4);
            for stride in [1usize, 8] {
                let input = noise((960 >> shift) * stride);
                let before = noise(3000);
                let (mut scalar, mut wide) = (before.clone(), before);
                ms.simd = None;
                mdct_backward(&input, &mut scalar, 512, shift, stride, &mut ms);
                ms.simd = token;
                mdct_backward(&input, &mut wide, 512, shift, stride, &mut ms);
                assert_eq!(bits(&scalar), bits(&wide), "shift={shift} paso={stride}");
            }
        }
    }

    /// El giro de paso 1, que lleva el valor anterior en un registro, da lo mismo que el general.
    #[test]
    fn rotations_with_stride_one_match_the_general_loop() {
        let (c, s) = (0.8f32, 0.6f32);
        for len in 2..180usize {
            let input: Vec<f32> = (0..len).map(|i| ((i * 37 % 101) as f32 - 50.0) / 7.0).collect();
            let mut want = input.clone();
            for i in 0..len - 1 {
                let (x1, x2) = (want[i], want[i + 1]);
                want[i + 1] = c * x2 + s * x1;
                want[i] = c * x1 - s * x2;
            }
            for i in (0..len.saturating_sub(2)).rev() {
                let (x1, x2) = (want[i], want[i + 1]);
                want[i + 1] = c * x2 + s * x1;
                want[i] = c * x1 - s * x2;
            }
            let mut got = input;
            exp_rotation1(&mut got, len, 1, c, s);
            assert!(got.iter().zip(&want).all(|(a, b)| a.to_bits() == b.to_bits()), "longitud {len}");
        }
    }

    /// `pvq_decode`, que deja de buscar al quedarse sin pulsos, da el mismo vector y lee lo mismo
    /// que la busqueda posicion a posicion de la seccion 4.3.4.1.
    #[test]
    fn pvq_vectors_match_the_position_by_position_search() {
        // V(N, K), con la recurrencia de la norma.
        let mut v = vec![[0u64; PVQ_K + 1]; MAX_BAND + 1];
        v[0][0] = 1;
        for n in 1..=MAX_BAND {
            v[n][0] = 1;
            for k in 1..=PVQ_K {
                v[n][k] = v[n - 1][k].saturating_add(v[n][k - 1]).saturating_add(v[n - 1][k - 1]);
            }
        }
        let data: Vec<u8> = (0..4000u32).map(|i| (i.wrapping_mul(2_654_435_761) >> 11) as u8).collect();
        let mut tried = 0;
        for n in 2..=MAX_BAND {
            for k in [1usize, 2, 3, 5, 8, 16, 40, PVQ_K] {
                // Como en la asignacion real, solo lo que cabe en 32 bits.
                if v[n][k] > u64::from(u32::MAX) {
                    continue;
                }
                let (mut got_rd, mut want_rd) = (RangeDecoder::new(&data), RangeDecoder::new(&data));
                for round in 0..6 {
                    let mut got = vec![9i32; n];
                    pvq_decode(&mut got, k, &mut got_rd);
                    let mut i = u64::from(want_rd.uint(v[n][k] as u32));
                    let mut left = k;
                    let want: Vec<i32> = (0..n)
                        .map(|j| {
                            let a = v[n - j - 1][left];
                            let mut p = (a + v[n - j][left]) / 2;
                            let neg = i >= p;
                            i -= if neg { p } else { 0 };
                            let k0 = left;
                            p -= a;
                            while p > i && left > 0 {
                                left -= 1;
                                p -= v[n - j - 1][left];
                            }
                            i -= p;
                            let mag = (k0 - left) as i32;
                            if neg { -mag } else { mag }
                        })
                        .collect();
                    assert_eq!(got, want, "n={n} k={k} vuelta {round}");
                    assert_eq!(got.iter().map(|x| x.unsigned_abs() as usize).sum::<usize>(), k);
                    assert_eq!(got_rd.tell_frac(), want_rd.tell_frac());
                    tried += 1;
                }
            }
        }
        assert!(tried > 1000);
    }
}
