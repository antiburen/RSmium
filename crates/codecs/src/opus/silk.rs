//! Capa SILK de Opus (RFC 6716, seccion 4.2): decodificador de voz por prediccion lineal, en el
//! punto fijo exacto que define la especificacion, y su remuestreo a 48 kHz.
// El codigo sigue los indices de la especificacion; los bucles por indice son deliberados.
#![allow(clippy::needless_range_loop, clippy::explicit_counter_loop)]

use super::fixed::*;
use super::range::RangeDecoder;
use super::silk_tables as t;

const MAX_FS_KHZ: usize = 16;
const MAX_NB_SUBFR: usize = 4;
const SUB_FRAME_LENGTH_MS: usize = 5;
const MAX_SUB_FRAME_LENGTH: usize = SUB_FRAME_LENGTH_MS * MAX_FS_KHZ;
const MAX_FRAME_LENGTH: usize = SUB_FRAME_LENGTH_MS * MAX_NB_SUBFR * MAX_FS_KHZ;
const LTP_MEM_LENGTH_MS: usize = 20;
const MAX_LPC_ORDER: usize = 16;
const MIN_LPC_ORDER: usize = 10;
const LTP_ORDER: usize = 5;
const SHELL_LEN: usize = 16;
const MAX_NB_SHELL_BLOCKS: usize = MAX_FRAME_LENGTH / SHELL_LEN;
const MAX_PULSES: usize = 16;
const N_RATE_LEVELS: usize = 10;
const NLSF_QUANT_MAX_AMPLITUDE: i32 = 4;
const NLSF_QUANT_LEVEL_ADJ_Q10: i32 = 102;
const NLSF_W_Q: i32 = 2;
const QUANT_LEVEL_ADJUST_Q10: i32 = 80;
const N_LEVELS_QGAIN: i32 = 64;
const MAX_DELTA_GAIN_QUANT: i32 = 36;
const MIN_DELTA_GAIN_QUANT: i32 = -4;
const GAIN_OFFSET: i32 = (2 * 128) / 6 + 16 * 128;
const INV_SCALE_Q16: i32 = ((65536i64 * (((88 - 2) * 128) / 6)) / (N_LEVELS_QGAIN as i64 - 1)) as i32;
const PE_MIN_LAG_MS: i32 = 2;
const PE_MAX_LAG_MS: i32 = 18;
const STEREO_INTERP_LEN_MS: usize = 8;
/// `0.5 / STEREO_QUANT_SUB_STEPS` en Q16, redondeado.
const STEREO_STEP_Q16: i32 = 6554;
const BWE_AFTER_LOSS_Q16: i32 = 63570;
const CNG_BUF_MASK_MAX: i32 = 255;
const CNG_GAIN_SMTH_Q16: i32 = 4634;
const CNG_NLSF_SMTH_Q16: i32 = 16348;
const RAND_BUF_SIZE: usize = 128;
const RAND_BUF_MASK: i32 = RAND_BUF_SIZE as i32 - 1;
const LOG2_INV_LPC_GAIN_HIGH_THRES: u32 = 3;
const LOG2_INV_LPC_GAIN_LOW_THRES: u32 = 8;
const PITCH_DRIFT_FAC_Q16: i32 = 655;
const V_PITCH_GAIN_START_MIN_Q14: i32 = 11469;
const V_PITCH_GAIN_START_MAX_Q14: i32 = 15565;
const HARM_ATT_Q15: [i32; 2] = [32440, 31130];
const PLC_RAND_ATTENUATE_V_Q15: [i32; 2] = [31130, 26214];
const PLC_RAND_ATTENUATE_UV_Q15: [i32; 2] = [32440, 29491];
const BWE_COEF_Q16: i32 = 64881;
const MAX_PREDICTION_POWER_GAIN_INV_Q30: i32 = 107374;
const A_LIMIT_Q24: i32 = 16773022;

const TYPE_NO_VOICE_ACTIVITY: i32 = 0;
const TYPE_VOICED: i32 = 2;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cond {
    Independently,
    IndependentlyNoLtpScaling,
    Conditionally,
}

#[inline(always)]
fn silk_rand(seed: i32) -> i32 {
    907633515i32.wrapping_add(seed.wrapping_mul(196314165))
}

struct NlsfCb {
    order: usize,
    quant_step_q16: i32,
    cb1_q8: &'static [u8],
    cb1_icdf: &'static [u8],
    pred_q8: &'static [u8],
    ec_sel: &'static [u8],
    ec_icdf: &'static [u8],
    delta_min: &'static [i16],
}

const N_VECTORS: usize = 32;

static NLSF_CB_NB_MB: NlsfCb = NlsfCb {
    order: 10,
    quant_step_q16: 11796,
    cb1_q8: &t::NLSF_CB1_NB_MB_Q8,
    cb1_icdf: &t::NLSF_CB1_ICDF_NB_MB,
    pred_q8: &t::NLSF_PRED_NB_MB_Q8,
    ec_sel: &t::NLSF_CB2_SELECT_NB_MB,
    ec_icdf: &t::NLSF_CB2_ICDF_NB_MB,
    delta_min: &t::NLSF_DELTA_MIN_NB_MB_Q15,
};

static NLSF_CB_WB: NlsfCb = NlsfCb {
    order: 16,
    quant_step_q16: 9830,
    cb1_q8: &t::NLSF_CB1_WB_Q8,
    cb1_icdf: &t::NLSF_CB1_ICDF_WB,
    pred_q8: &t::NLSF_PRED_WB_Q8,
    ec_sel: &t::NLSF_CB2_SELECT_WB,
    ec_icdf: &t::NLSF_CB2_ICDF_WB,
    delta_min: &t::NLSF_DELTA_MIN_WB_Q15,
};

#[derive(Clone, Copy, Default)]
struct Indices {
    gains: [i32; MAX_NB_SUBFR],
    ltp: [usize; MAX_NB_SUBFR],
    nlsf: [i32; MAX_LPC_ORDER + 1],
    lag_index: i32,
    contour: usize,
    signal_type: i32,
    quant_offset_type: i32,
    nlsf_interp_q2: i32,
    per_index: usize,
    ltp_scale_index: usize,
    seed: i32,
}

#[derive(Clone, Copy)]
struct Control {
    pitch_l: [i32; MAX_NB_SUBFR],
    gains_q16: [i32; MAX_NB_SUBFR],
    pred_coef_q12: [[i16; MAX_LPC_ORDER]; 2],
    ltp_coef_q14: [i16; LTP_ORDER * MAX_NB_SUBFR],
    ltp_scale_q14: i32,
}

impl Control {
    fn new() -> Control {
        Control { pitch_l: [0; 4], gains_q16: [0; 4], pred_coef_q12: [[0; 16]; 2], ltp_coef_q14: [0; 20], ltp_scale_q14: 0 }
    }
}

#[derive(Clone, Copy)]
struct Plc {
    pitch_l_q8: i32,
    ltp_coef_q14: [i16; LTP_ORDER],
    prev_lpc_q12: [i16; MAX_LPC_ORDER],
    last_frame_lost: bool,
    rand_seed: i32,
    rand_scale_q14: i32,
    conc_energy: i32,
    conc_energy_shift: i32,
    prev_ltp_scale_q14: i32,
    prev_gain_q16: [i32; 2],
    fs_khz: usize,
    nb_subfr: usize,
    subfr_length: usize,
}

#[derive(Clone, Copy)]
struct Cng {
    exc_buf_q14: [i32; MAX_FRAME_LENGTH],
    smth_nlsf_q15: [i16; MAX_LPC_ORDER],
    synth_state: [i32; MAX_LPC_ORDER],
    smth_gain_q16: i32,
    rand_seed: i32,
    fs_khz: usize,
}

/// Remuestreador de SILK a 48 kHz: duplicacion con IIR y FIR fraccionario de 12 fases.
#[derive(Clone, Copy)]
struct Resampler {
    s_iir: [i32; 6],
    s_fir: [i16; 8],
    delay_buf: [i16; 48],
    fs_in_khz: usize,
    fs_out_khz: usize,
    batch_size: usize,
    inv_ratio_q16: i32,
    input_delay: usize,
}

impl Resampler {
    fn new(fs_in_hz: i32, fs_out_hz: i32) -> Resampler {
        let fs_in_khz = (fs_in_hz / 1000) as usize;
        let input_delay = match (fs_in_khz, fs_out_hz) {
            (8, 48000) => 0,
            (12, 48000) => 4,
            (16, 48000) => 7,
            _ => 0,
        };
        let mut inv = ((fs_in_hz << 15) / fs_out_hz) << 2;
        while smulww(inv, fs_out_hz) < fs_in_hz << 1 {
            inv += 1;
        }
        Resampler {
            s_iir: [0; 6],
            s_fir: [0; 8],
            delay_buf: [0; 48],
            fs_in_khz,
            fs_out_khz: (fs_out_hz / 1000) as usize,
            batch_size: fs_in_khz * 10,
            inv_ratio_q16: inv,
            input_delay,
        }
    }

    fn up2_hq(s: &mut [i32; 6], out: &mut [i16], input: &[i16]) {
        let c0 = t::RESAMPLER_UP2_HQ_0.map(i32::from);
        let c1 = t::RESAMPLER_UP2_HQ_1.map(i32::from);
        for (k, &x) in input.iter().enumerate() {
            let in32 = i32::from(x) << 10;
            let y = in32.wrapping_sub(s[0]);
            let xx = smulwb(y, c0[0]);
            let out1 = s[0].wrapping_add(xx);
            s[0] = in32.wrapping_add(xx);
            let y = out1.wrapping_sub(s[1]);
            let xx = smulwb(y, c0[1]);
            let out2 = s[1].wrapping_add(xx);
            s[1] = out1.wrapping_add(xx);
            let y = out2.wrapping_sub(s[2]);
            let xx = smlawb(y, y, c0[2]);
            let out1 = s[2].wrapping_add(xx);
            s[2] = out2.wrapping_add(xx);
            out[2 * k] = sat16(rshift_round(out1, 10)) as i16;
            let y = in32.wrapping_sub(s[3]);
            let xx = smulwb(y, c1[0]);
            let out1 = s[3].wrapping_add(xx);
            s[3] = in32.wrapping_add(xx);
            let y = out1.wrapping_sub(s[4]);
            let xx = smulwb(y, c1[1]);
            let out2 = s[4].wrapping_add(xx);
            s[4] = out1.wrapping_add(xx);
            let y = out2.wrapping_sub(s[5]);
            let xx = smlawb(y, y, c1[2]);
            let out1 = s[5].wrapping_add(xx);
            s[5] = out2.wrapping_add(xx);
            out[2 * k + 1] = sat16(rshift_round(out1, 10)) as i16;
        }
    }

    /// Devuelve las muestras escritas.
    fn iir_fir(&mut self, out: &mut [i16], mut input: &[i16]) -> usize {
        let mut buf = [0i16; 2 * 16 * 10 + 8];
        buf[..8].copy_from_slice(&self.s_fir);
        let inc = self.inv_ratio_q16;
        let mut written = 0;
        let mut n_in;
        loop {
            n_in = input.len().min(self.batch_size);
            Self::up2_hq(&mut self.s_iir, &mut buf[8..8 + 2 * n_in], &input[..n_in]);
            let max_index = (n_in as i32) << 17;
            let mut index: i32 = 0;
            while index < max_index {
                let ti = smulwb(index & 0xFFFF, 12) as usize;
                let p = (index >> 16) as usize;
                let b = &buf[p..p + 8];
                let f = &t::RESAMPLER_FRAC_FIR_12;
                let g = |r: usize, c: usize| i32::from(f[r * 4 + c]);
                let mut r = smulbb(i32::from(b[0]), g(ti, 0));
                r = smlabb(r, i32::from(b[1]), g(ti, 1));
                r = smlabb(r, i32::from(b[2]), g(ti, 2));
                r = smlabb(r, i32::from(b[3]), g(ti, 3));
                r = smlabb(r, i32::from(b[4]), g(11 - ti, 3));
                r = smlabb(r, i32::from(b[5]), g(11 - ti, 2));
                r = smlabb(r, i32::from(b[6]), g(11 - ti, 1));
                r = smlabb(r, i32::from(b[7]), g(11 - ti, 0));
                if written < out.len() {
                    out[written] = sat16(rshift_round(r, 15)) as i16;
                }
                written += 1;
                index = index.wrapping_add(inc);
            }
            input = &input[n_in..];
            if !input.is_empty() {
                buf.copy_within(2 * n_in..2 * n_in + 8, 0);
            } else {
                break;
            }
        }
        self.s_fir.copy_from_slice(&buf[2 * n_in..2 * n_in + 8]);
        written.min(out.len())
    }

    /// Remuestrea `input` (al menos 1 ms) y devuelve las muestras escritas en `out`.
    fn process(&mut self, out: &mut [i16], input: &[i16]) -> usize {
        let fin = self.fs_in_khz;
        if input.len() < fin {
            return 0;
        }
        let n = fin - self.input_delay;
        self.delay_buf[self.input_delay..fin].copy_from_slice(&input[..n]);
        let head = self.delay_buf;
        let fout = self.fs_out_khz.min(out.len());
        let a = self.iir_fir(&mut out[..fout], &head[..fin]);
        let b = self.iir_fir(&mut out[fout..], &input[n..input.len() - (fin - n)]);
        // El resto de la trama, menos lo que queda en espera para la siguiente.
        let len = input.len();
        self.delay_buf[..self.input_delay].copy_from_slice(&input[len - self.input_delay..]);
        a + b
    }
}

#[derive(Clone)]
struct Channel {
    fs_khz: usize,
    fs_api_hz: i32,
    nb_subfr: usize,
    subfr_length: usize,
    frame_length: usize,
    ltp_mem_length: usize,
    lpc_order: usize,
    nlsf_cb: &'static NlsfCb,
    pitch_contour_icdf: &'static [u8],
    pitch_lag_low_bits_icdf: &'static [u8],
    first_frame_after_reset: bool,
    lag_prev: i32,
    last_gain_index: i32,
    prev_signal_type: i32,
    out_buf: [i16; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
    s_lpc_q14_buf: [i32; MAX_LPC_ORDER],
    exc_q14: [i32; MAX_FRAME_LENGTH],
    prev_nlsf_q15: [i16; MAX_LPC_ORDER],
    prev_gain_q16: i32,
    loss_cnt: i32,
    n_frames_decoded: usize,
    n_frames_per_packet: usize,
    vad_flags: [bool; 3],
    lbrr_flag: bool,
    lbrr_flags: [bool; 3],
    ec_prev_signal_type: i32,
    ec_prev_lag_index: i32,
    indices: Indices,
    plc: Plc,
    cng: Cng,
    resampler: Resampler,
}

impl Channel {
    fn new() -> Channel {
        let mut c = Channel {
            fs_khz: 0,
            fs_api_hz: 0,
            nb_subfr: 0,
            subfr_length: 0,
            frame_length: 0,
            ltp_mem_length: 0,
            lpc_order: 0,
            nlsf_cb: &NLSF_CB_NB_MB,
            pitch_contour_icdf: &t::PITCH_CONTOUR_NB_ICDF,
            pitch_lag_low_bits_icdf: &t::UNIFORM4_ICDF,
            first_frame_after_reset: true,
            lag_prev: 0,
            last_gain_index: 0,
            prev_signal_type: 0,
            out_buf: [0; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH],
            s_lpc_q14_buf: [0; MAX_LPC_ORDER],
            exc_q14: [0; MAX_FRAME_LENGTH],
            prev_nlsf_q15: [0; MAX_LPC_ORDER],
            prev_gain_q16: 65536,
            loss_cnt: 0,
            n_frames_decoded: 0,
            n_frames_per_packet: 0,
            vad_flags: [false; 3],
            lbrr_flag: false,
            lbrr_flags: [false; 3],
            ec_prev_signal_type: 0,
            ec_prev_lag_index: 0,
            indices: Indices::default(),
            plc: Plc {
                pitch_l_q8: 0,
                ltp_coef_q14: [0; 5],
                prev_lpc_q12: [0; 16],
                last_frame_lost: false,
                rand_seed: 0,
                rand_scale_q14: 0,
                conc_energy: 0,
                conc_energy_shift: 0,
                prev_ltp_scale_q14: 0,
                prev_gain_q16: [0; 2],
                fs_khz: 0,
                nb_subfr: 0,
                subfr_length: 0,
            },
            cng: Cng { exc_buf_q14: [0; MAX_FRAME_LENGTH], smth_nlsf_q15: [0; 16], synth_state: [0; 16], smth_gain_q16: 0, rand_seed: 0, fs_khz: 0 },
            resampler: Resampler::new(16000, 48000),
        };
        c.cng_reset();
        c.plc_reset();
        c
    }

    fn plc_reset(&mut self) {
        self.plc.pitch_l_q8 = (self.frame_length as i32) << 7;
        self.plc.prev_gain_q16 = [65536, 65536];
        self.plc.subfr_length = 20;
        self.plc.nb_subfr = 2;
    }

    fn cng_reset(&mut self) {
        let step = i32::from(i16::MAX) / (self.lpc_order as i32 + 1);
        let mut acc = 0;
        for i in 0..self.lpc_order {
            acc += step;
            self.cng.smth_nlsf_q15[i] = acc as i16;
        }
        self.cng.smth_gain_q16 = 0;
        self.cng.rand_seed = 3176576;
    }

    fn set_fs(&mut self, fs_khz: usize, fs_api_hz: i32) {
        self.subfr_length = SUB_FRAME_LENGTH_MS * fs_khz;
        let frame_length = self.nb_subfr * self.subfr_length;
        if self.fs_khz != fs_khz || self.fs_api_hz != fs_api_hz {
            self.resampler = Resampler::new(fs_khz as i32 * 1000, fs_api_hz);
            self.fs_api_hz = fs_api_hz;
        }
        if self.fs_khz != fs_khz || frame_length != self.frame_length {
            self.pitch_contour_icdf = match (fs_khz == 8, self.nb_subfr == MAX_NB_SUBFR) {
                (true, true) => &t::PITCH_CONTOUR_NB_ICDF,
                (true, false) => &t::PITCH_CONTOUR_10MS_NB_ICDF,
                (false, true) => &t::PITCH_CONTOUR_ICDF,
                (false, false) => &t::PITCH_CONTOUR_10MS_ICDF,
            };
            if self.fs_khz != fs_khz {
                self.ltp_mem_length = LTP_MEM_LENGTH_MS * fs_khz;
                if fs_khz == 16 {
                    self.lpc_order = MAX_LPC_ORDER;
                    self.nlsf_cb = &NLSF_CB_WB;
                    self.pitch_lag_low_bits_icdf = &t::UNIFORM8_ICDF;
                } else {
                    self.lpc_order = MIN_LPC_ORDER;
                    self.nlsf_cb = &NLSF_CB_NB_MB;
                    self.pitch_lag_low_bits_icdf = if fs_khz == 12 { &t::UNIFORM6_ICDF } else { &t::UNIFORM4_ICDF };
                }
                self.first_frame_after_reset = true;
                self.lag_prev = 100;
                self.last_gain_index = 10;
                self.prev_signal_type = TYPE_NO_VOICE_ACTIVITY;
                self.out_buf = [0; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH];
                self.s_lpc_q14_buf = [0; MAX_LPC_ORDER];
            }
            self.fs_khz = fs_khz;
            self.frame_length = frame_length;
        }
    }

    fn decode_indices(&mut self, rd: &mut RangeDecoder, frame_index: usize, decode_lbrr: bool, cond: Cond) {
        let ix = if decode_lbrr || self.vad_flags[frame_index] {
            rd.icdf(&t::TYPE_OFFSET_VAD_ICDF, 8) as i32 + 2
        } else {
            rd.icdf(&t::TYPE_OFFSET_NO_VAD_ICDF, 8) as i32
        };
        let ind = &mut self.indices;
        ind.signal_type = ix >> 1;
        ind.quant_offset_type = ix & 1;
        if cond == Cond::Conditionally {
            ind.gains[0] = rd.icdf(&t::DELTA_GAIN_ICDF, 8) as i32;
        } else {
            let st = ind.signal_type as usize;
            ind.gains[0] = (rd.icdf(&t::GAIN_ICDF[st * 8..st * 8 + 8], 8) as i32) << 3;
            ind.gains[0] += rd.icdf(&t::UNIFORM8_ICDF, 8) as i32;
        }
        for i in 1..self.nb_subfr {
            ind.gains[i] = rd.icdf(&t::DELTA_GAIN_ICDF, 8) as i32;
        }
        let cb = self.nlsf_cb;
        let s = (ind.signal_type >> 1) as usize * N_VECTORS;
        ind.nlsf[0] = rd.icdf(&cb.cb1_icdf[s..s + N_VECTORS], 8) as i32;
        let (ec_ix, _) = nlsf_unpack(cb, ind.nlsf[0] as usize);
        for i in 0..cb.order {
            let e = ec_ix[i] as usize;
            let mut v = rd.icdf(&cb.ec_icdf[e..e + 2 * NLSF_QUANT_MAX_AMPLITUDE as usize + 1], 8) as i32;
            if v == 0 {
                v -= rd.icdf(&t::NLSF_EXT_ICDF, 8) as i32;
            } else if v == 2 * NLSF_QUANT_MAX_AMPLITUDE {
                v += rd.icdf(&t::NLSF_EXT_ICDF, 8) as i32;
            }
            ind.nlsf[i + 1] = v - NLSF_QUANT_MAX_AMPLITUDE;
        }
        ind.nlsf_interp_q2 = if self.nb_subfr == MAX_NB_SUBFR { rd.icdf(&t::NLSF_INTERPOLATION_FACTOR_ICDF, 8) as i32 } else { 4 };
        if ind.signal_type == TYPE_VOICED {
            let mut absolute = true;
            if cond == Cond::Conditionally && self.ec_prev_signal_type == TYPE_VOICED {
                let delta = rd.icdf(&t::PITCH_DELTA_ICDF, 8) as i32;
                if delta > 0 {
                    ind.lag_index = (self.ec_prev_lag_index + delta - 9) as i16 as i32;
                    absolute = false;
                }
            }
            if absolute {
                ind.lag_index = rd.icdf(&t::PITCH_LAG_ICDF, 8) as i32 * (self.fs_khz as i32 >> 1);
                ind.lag_index += rd.icdf(self.pitch_lag_low_bits_icdf, 8) as i32;
            }
            self.ec_prev_lag_index = ind.lag_index;
            ind.contour = rd.icdf(self.pitch_contour_icdf, 8);
            ind.per_index = rd.icdf(&t::LTP_PER_INDEX_ICDF, 8);
            let icdf: &[u8] = match ind.per_index {
                0 => &t::LTP_GAIN_ICDF_0,
                1 => &t::LTP_GAIN_ICDF_1,
                _ => &t::LTP_GAIN_ICDF_2,
            };
            for k in 0..self.nb_subfr {
                ind.ltp[k] = rd.icdf(icdf, 8);
            }
            ind.ltp_scale_index = if cond == Cond::Independently { rd.icdf(&t::LTP_SCALE_ICDF, 8) } else { 0 };
        }
        self.ec_prev_signal_type = ind.signal_type;
        ind.seed = rd.icdf(&t::UNIFORM4_ICDF, 8) as i32;
    }

    fn decode_parameters(&mut self, ctrl: &mut Control, cond: Cond) {
        gains_dequant(&mut ctrl.gains_q16, &self.indices.gains, &mut self.last_gain_index, cond == Cond::Conditionally, self.nb_subfr);
        let order = self.lpc_order;
        let mut nlsf = [0i16; MAX_LPC_ORDER];
        nlsf_decode(&mut nlsf, &self.indices.nlsf, self.nlsf_cb);
        nlsf2a(&mut ctrl.pred_coef_q12[1], &nlsf[..order], order);
        if self.first_frame_after_reset {
            self.indices.nlsf_interp_q2 = 4;
        }
        if self.indices.nlsf_interp_q2 < 4 {
            let mut nlsf0 = [0i16; MAX_LPC_ORDER];
            for i in 0..order {
                let p = i32::from(self.prev_nlsf_q15[i]);
                nlsf0[i] = (p + ((self.indices.nlsf_interp_q2 * (i32::from(nlsf[i]) - p)) >> 2)) as i16;
            }
            nlsf2a(&mut ctrl.pred_coef_q12[0], &nlsf0[..order], order);
        } else {
            ctrl.pred_coef_q12[0] = ctrl.pred_coef_q12[1];
        }
        self.prev_nlsf_q15[..order].copy_from_slice(&nlsf[..order]);
        if self.loss_cnt != 0 {
            bwexpander(&mut ctrl.pred_coef_q12[0][..order], BWE_AFTER_LOSS_Q16);
            bwexpander(&mut ctrl.pred_coef_q12[1][..order], BWE_AFTER_LOSS_Q16);
        }
        if self.indices.signal_type == TYPE_VOICED {
            decode_pitch(self.indices.lag_index, self.indices.contour, &mut ctrl.pitch_l, self.fs_khz as i32, self.nb_subfr);
            let cbk: &[i8] = match self.indices.per_index {
                0 => &t::LTP_GAIN_VQ_0,
                1 => &t::LTP_GAIN_VQ_1,
                _ => &t::LTP_GAIN_VQ_2,
            };
            for k in 0..self.nb_subfr {
                let ix = self.indices.ltp[k];
                for i in 0..LTP_ORDER {
                    ctrl.ltp_coef_q14[k * LTP_ORDER + i] = (i32::from(cbk[ix * LTP_ORDER + i]) << 7) as i16;
                }
            }
            ctrl.ltp_scale_q14 = i32::from(t::LTP_SCALES_Q14[self.indices.ltp_scale_index]);
        } else {
            ctrl.pitch_l = [0; 4];
            ctrl.ltp_coef_q14 = [0; 20];
            self.indices.per_index = 0;
            ctrl.ltp_scale_q14 = 0;
        }
    }

    fn decode_core(&mut self, ctrl: &mut Control, xq: &mut [i16], pulses: &[i32]) {
        let st = (self.indices.signal_type >> 1) as usize;
        let offset_q10 = i32::from(t::QUANTIZATION_OFFSETS_Q10[st * 2 + self.indices.quant_offset_type as usize]);
        let nlsf_interp = self.indices.nlsf_interp_q2 < 4;
        let mut seed = self.indices.seed;
        for i in 0..self.frame_length {
            seed = silk_rand(seed);
            let mut e = pulses[i].wrapping_shl(14);
            if e > 0 {
                e -= QUANT_LEVEL_ADJUST_Q10 << 4;
            } else if e < 0 {
                e += QUANT_LEVEL_ADJUST_Q10 << 4;
            }
            e = e.wrapping_add(offset_q10 << 4);
            if seed < 0 {
                e = e.wrapping_neg();
            }
            self.exc_q14[i] = e;
            seed = seed.wrapping_add(pulses[i]);
        }
        let mut s_lpc = [0i32; MAX_SUB_FRAME_LENGTH + MAX_LPC_ORDER];
        s_lpc[..MAX_LPC_ORDER].copy_from_slice(&self.s_lpc_q14_buf);
        let mut s_ltp = [0i16; MAX_FRAME_LENGTH];
        let mut s_ltp_q15 = [0i32; 2 * MAX_FRAME_LENGTH];
        let mut res_q14 = [0i32; MAX_SUB_FRAME_LENGTH];
        let mut s_ltp_buf_idx = self.ltp_mem_length;
        let order = self.lpc_order;
        let sl = self.subfr_length;
        let mut lag = 0i32;
        let (min_lag, max_lag) = (PE_MIN_LAG_MS * self.fs_khz as i32, PE_MAX_LAG_MS * self.fs_khz as i32);
        for k in 0..self.nb_subfr {
            let a_q12 = ctrl.pred_coef_q12[k >> 1];
            let mut b_q14 = [0i16; LTP_ORDER];
            b_q14.copy_from_slice(&ctrl.ltp_coef_q14[k * LTP_ORDER..k * LTP_ORDER + LTP_ORDER]);
            let mut signal_type = self.indices.signal_type;
            let gain_q10 = ctrl.gains_q16[k] >> 6;
            let mut inv_gain_q31 = inverse32_varq(ctrl.gains_q16[k], 47);
            let gain_adj_q16 = if ctrl.gains_q16[k] != self.prev_gain_q16 {
                let adj = div32_varq(self.prev_gain_q16, ctrl.gains_q16[k], 16);
                for v in s_lpc.iter_mut().take(MAX_LPC_ORDER) {
                    *v = smulww(adj, *v);
                }
                adj
            } else {
                1 << 16
            };
            self.prev_gain_q16 = ctrl.gains_q16[k];
            if self.loss_cnt != 0 && self.prev_signal_type == TYPE_VOICED && self.indices.signal_type != TYPE_VOICED && k < MAX_NB_SUBFR / 2 {
                b_q14 = [0; LTP_ORDER];
                b_q14[LTP_ORDER / 2] = 4096;
                signal_type = TYPE_VOICED;
                ctrl.pitch_l[k] = self.lag_prev;
            }
            if signal_type == TYPE_VOICED {
                lag = ctrl.pitch_l[k].clamp(min_lag, max_lag);
                if k == 0 || (k == 2 && nlsf_interp) {
                    let start_idx = self.ltp_mem_length - lag as usize - order - LTP_ORDER / 2;
                    if k == 2 {
                        let m = self.ltp_mem_length;
                        self.out_buf[m..m + 2 * sl].copy_from_slice(&xq[..2 * sl]);
                    }
                    let len = self.ltp_mem_length - start_idx;
                    let input_start = start_idx + k * sl;
                    lpc_analysis_filter(&mut s_ltp[start_idx..start_idx + len], &self.out_buf[input_start..input_start + len], &a_q12[..order]);
                    if k == 0 {
                        inv_gain_q31 = smulwb(inv_gain_q31, ctrl.ltp_scale_q14).wrapping_shl(2);
                    }
                    for i in 0..(lag as usize + LTP_ORDER / 2) {
                        s_ltp_q15[s_ltp_buf_idx - i - 1] = smulwb(inv_gain_q31, i32::from(s_ltp[self.ltp_mem_length - i - 1]));
                    }
                } else if gain_adj_q16 != 1 << 16 {
                    for i in 0..(lag as usize + LTP_ORDER / 2) {
                        let j = s_ltp_buf_idx - i - 1;
                        s_ltp_q15[j] = smulww(gain_adj_q16, s_ltp_q15[j]);
                    }
                }
            }
            let exc = &self.exc_q14[k * sl..k * sl + sl];
            let pres: &[i32] = if signal_type == TYPE_VOICED {
                let mut p = s_ltp_buf_idx - lag as usize + LTP_ORDER / 2;
                for i in 0..sl {
                    let mut pred = 2i32;
                    for (j, &b) in b_q14.iter().enumerate() {
                        pred = smlawb(pred, s_ltp_q15[p - j], i32::from(b));
                    }
                    p += 1;
                    res_q14[i] = exc[i].wrapping_add(pred.wrapping_shl(1));
                    s_ltp_q15[s_ltp_buf_idx] = res_q14[i].wrapping_shl(1);
                    s_ltp_buf_idx += 1;
                }
                &res_q14[..sl]
            } else {
                exc
            };
            for i in 0..sl {
                let mut pred = (order >> 1) as i32;
                for j in 0..order {
                    pred = smlawb(pred, s_lpc[MAX_LPC_ORDER + i - j - 1], i32::from(a_q12[j]));
                }
                s_lpc[MAX_LPC_ORDER + i] = pres[i].wrapping_add(pred.wrapping_shl(4));
                xq[k * sl + i] = sat16(rshift_round(smulww(s_lpc[MAX_LPC_ORDER + i], gain_q10), 8)) as i16;
            }
            s_lpc.copy_within(sl..sl + MAX_LPC_ORDER, 0);
        }
        self.s_lpc_q14_buf.copy_from_slice(&s_lpc[..MAX_LPC_ORDER]);
    }

    fn plc_update(&mut self, ctrl: &Control) {
        self.prev_signal_type = self.indices.signal_type;
        let mut ltp_gain_q14 = 0i32;
        let nb = self.nb_subfr;
        if self.indices.signal_type == TYPE_VOICED {
            let mut j = 0;
            while (j * self.subfr_length) < ctrl.pitch_l[nb - 1].max(0) as usize {
                if j == nb {
                    break;
                }
                let base = (nb - 1 - j) * LTP_ORDER;
                let tmp: i32 = ctrl.ltp_coef_q14[base..base + LTP_ORDER].iter().map(|&v| i32::from(v)).sum();
                if tmp > ltp_gain_q14 {
                    ltp_gain_q14 = tmp;
                    self.plc.ltp_coef_q14.copy_from_slice(&ctrl.ltp_coef_q14[base..base + LTP_ORDER]);
                    self.plc.pitch_l_q8 = ctrl.pitch_l[nb - 1 - j].wrapping_shl(8);
                }
                j += 1;
            }
            self.plc.ltp_coef_q14 = [0; LTP_ORDER];
            self.plc.ltp_coef_q14[LTP_ORDER / 2] = ltp_gain_q14 as i16;
            if ltp_gain_q14 < V_PITCH_GAIN_START_MIN_Q14 {
                let scale_q10 = div32(V_PITCH_GAIN_START_MIN_Q14 << 10, ltp_gain_q14.max(1));
                for v in self.plc.ltp_coef_q14.iter_mut() {
                    *v = (smulbb(i32::from(*v), scale_q10) >> 10) as i16;
                }
            } else if ltp_gain_q14 > V_PITCH_GAIN_START_MAX_Q14 {
                let scale_q14 = div32(V_PITCH_GAIN_START_MAX_Q14 << 14, ltp_gain_q14.max(1));
                for v in self.plc.ltp_coef_q14.iter_mut() {
                    *v = (smulbb(i32::from(*v), scale_q14) >> 14) as i16;
                }
            }
        } else {
            self.plc.pitch_l_q8 = smulbb(self.fs_khz as i32, 18) << 8;
            self.plc.ltp_coef_q14 = [0; LTP_ORDER];
        }
        let order = self.lpc_order;
        self.plc.prev_lpc_q12[..order].copy_from_slice(&ctrl.pred_coef_q12[1][..order]);
        self.plc.prev_ltp_scale_q14 = ctrl.ltp_scale_q14;
        self.plc.prev_gain_q16 = [ctrl.gains_q16[nb - 2], ctrl.gains_q16[nb - 1]];
        self.plc.subfr_length = self.subfr_length;
        self.plc.nb_subfr = nb;
    }

    fn plc_conceal(&mut self, ctrl: &mut Control, frame: &mut [i16]) {
        let prev_gain_q10 = [self.plc.prev_gain_q16[0] >> 6, self.plc.prev_gain_q16[1] >> 6];
        if self.first_frame_after_reset {
            self.plc.prev_lpc_q12 = [0; MAX_LPC_ORDER];
        }
        let psl = self.plc.subfr_length.min(MAX_SUB_FRAME_LENGTH);
        let pnb = self.plc.nb_subfr.clamp(2, MAX_NB_SUBFR);
        let mut exc_buf = [0i16; 2 * MAX_SUB_FRAME_LENGTH];
        for k in 0..2 {
            for i in 0..psl {
                let e = self.exc_q14[(i + (k + pnb - 2) * psl).min(MAX_FRAME_LENGTH - 1)];
                exc_buf[k * psl + i] = sat16(smulww(e, prev_gain_q10[k]) >> 8) as i16;
            }
        }
        let (energy1, shift1) = sum_sqr_shift(&exc_buf[..psl]);
        let (energy2, shift2) = sum_sqr_shift(&exc_buf[psl..2 * psl]);
        let rand_start =
            if (energy1 >> shift2) < (energy2 >> shift1) { ((pnb - 1) * psl).saturating_sub(RAND_BUF_SIZE) } else { (pnb * psl).saturating_sub(RAND_BUF_SIZE) };
        let mut b_q14 = self.plc.ltp_coef_q14;
        let mut rand_scale_q14 = self.plc.rand_scale_q14;
        let att = (self.loss_cnt.clamp(0, 1)) as usize;
        let harm_gain_q15 = HARM_ATT_Q15[att];
        let mut rand_gain_q15 = if self.prev_signal_type == TYPE_VOICED { PLC_RAND_ATTENUATE_V_Q15[att] } else { PLC_RAND_ATTENUATE_UV_Q15[att] };
        let order = self.lpc_order;
        bwexpander(&mut self.plc.prev_lpc_q12[..order], BWE_COEF_Q16);
        let a_q12 = self.plc.prev_lpc_q12;
        if self.loss_cnt == 0 {
            rand_scale_q14 = 1 << 14;
            if self.prev_signal_type == TYPE_VOICED {
                for &b in &b_q14 {
                    rand_scale_q14 -= i32::from(b);
                }
                rand_scale_q14 = rand_scale_q14.max(3277);
                rand_scale_q14 = smulbb(rand_scale_q14, self.plc.prev_ltp_scale_q14) >> 14;
            } else {
                let inv_gain_q30 = lpc_inverse_pred_gain(&a_q12[..order]);
                let mut down = ((1i32 << 30) >> LOG2_INV_LPC_GAIN_HIGH_THRES).min(inv_gain_q30);
                down = ((1i32 << 30) >> LOG2_INV_LPC_GAIN_LOW_THRES).max(down);
                down <<= LOG2_INV_LPC_GAIN_HIGH_THRES;
                rand_gain_q15 = smulwb(down, rand_gain_q15) >> 14;
            }
        }
        let mut rand_seed = self.plc.rand_seed;
        let max_lag = PE_MAX_LAG_MS * self.fs_khz as i32;
        let mut lag = rshift_round(self.plc.pitch_l_q8, 8).clamp(1, max_lag);
        let mut s_ltp_buf_idx = self.ltp_mem_length;
        let idx = self.ltp_mem_length - lag as usize - order - LTP_ORDER / 2;
        let mut s_ltp = [0i16; MAX_FRAME_LENGTH];
        let len = self.ltp_mem_length - idx;
        lpc_analysis_filter(&mut s_ltp[idx..idx + len], &self.out_buf[idx..idx + len], &a_q12[..order]);
        let inv_gain_q30 = inverse32_varq(self.plc.prev_gain_q16[1], 46).min(i32::MAX >> 1);
        let mut s_ltp_q14 = [0i32; 2 * MAX_FRAME_LENGTH];
        for i in idx + order..self.ltp_mem_length {
            s_ltp_q14[i] = smulwb(inv_gain_q30, i32::from(s_ltp[i]));
        }
        for _ in 0..self.nb_subfr {
            let mut p = s_ltp_buf_idx + LTP_ORDER / 2 - lag as usize;
            for _ in 0..self.subfr_length {
                let mut pred = 2i32;
                for (j, &b) in b_q14.iter().enumerate() {
                    pred = smlawb(pred, s_ltp_q14[p - j], i32::from(b));
                }
                p += 1;
                rand_seed = silk_rand(rand_seed);
                let ri = ((rand_seed >> 25) & RAND_BUF_MASK) as usize;
                let r = self.exc_q14[(rand_start + ri).min(MAX_FRAME_LENGTH - 1)];
                s_ltp_q14[s_ltp_buf_idx] = smlawb(pred, r, rand_scale_q14).wrapping_shl(2);
                s_ltp_buf_idx += 1;
            }
            for b in b_q14.iter_mut() {
                *b = (smulbb(harm_gain_q15, i32::from(*b)) >> 15) as i16;
            }
            rand_scale_q14 = smulbb(rand_scale_q14, rand_gain_q15) >> 15;
            self.plc.pitch_l_q8 = smlawb(self.plc.pitch_l_q8, self.plc.pitch_l_q8, PITCH_DRIFT_FAC_Q16);
            self.plc.pitch_l_q8 = self.plc.pitch_l_q8.min(smulbb(max_lag, 1) << 8);
            lag = rshift_round(self.plc.pitch_l_q8, 8).clamp(1, max_lag);
        }
        let base = self.ltp_mem_length - MAX_LPC_ORDER;
        s_ltp_q14[base..base + MAX_LPC_ORDER].copy_from_slice(&self.s_lpc_q14_buf);
        for i in 0..self.frame_length {
            let mut pred = (order >> 1) as i32;
            for j in 0..order {
                pred = smlawb(pred, s_ltp_q14[base + MAX_LPC_ORDER + i - j - 1], i32::from(a_q12[j]));
            }
            let v = s_ltp_q14[base + MAX_LPC_ORDER + i].wrapping_add(pred.wrapping_shl(4));
            s_ltp_q14[base + MAX_LPC_ORDER + i] = v;
            frame[i] = sat16(rshift_round(smulww(v, prev_gain_q10[1]), 8)) as i16;
        }
        let fl = self.frame_length;
        self.s_lpc_q14_buf.copy_from_slice(&s_ltp_q14[base + fl..base + fl + MAX_LPC_ORDER]);
        self.plc.rand_seed = rand_seed;
        self.plc.rand_scale_q14 = rand_scale_q14;
        ctrl.pitch_l = [lag; 4];
    }

    fn plc(&mut self, ctrl: &mut Control, frame: &mut [i16], lost: bool) {
        if self.fs_khz != self.plc.fs_khz {
            self.plc_reset();
            self.plc.fs_khz = self.fs_khz;
        }
        if lost {
            self.plc_conceal(ctrl, frame);
            self.loss_cnt += 1;
        } else {
            self.plc_update(ctrl);
        }
    }

    fn plc_glue_frames(&mut self, frame: &mut [i16]) {
        if self.loss_cnt != 0 {
            let (e, s) = sum_sqr_shift(frame);
            self.plc.conc_energy = e;
            self.plc.conc_energy_shift = s;
            self.plc.last_frame_lost = true;
        } else {
            if self.plc.last_frame_lost {
                let (mut energy, energy_shift) = sum_sqr_shift(frame);
                if energy_shift > self.plc.conc_energy_shift {
                    self.plc.conc_energy >>= (energy_shift - self.plc.conc_energy_shift).min(31);
                } else if energy_shift < self.plc.conc_energy_shift {
                    energy >>= (self.plc.conc_energy_shift - energy_shift).min(31);
                }
                if energy > self.plc.conc_energy {
                    let lz = clz32(self.plc.conc_energy) - 1;
                    self.plc.conc_energy = self.plc.conc_energy.wrapping_shl(lz.max(0) as u32);
                    energy >>= (24 - lz).max(0);
                    let frac_q24 = div32(self.plc.conc_energy, energy.max(1));
                    let mut gain_q16 = sqrt_approx(frac_q24) << 4;
                    let slope_q16 = div32((1 << 16) - gain_q16, frame.len().max(1) as i32) << 2;
                    for s in frame.iter_mut() {
                        *s = smulwb(gain_q16, i32::from(*s)) as i16;
                        gain_q16 += slope_q16;
                        if gain_q16 > 1 << 16 {
                            break;
                        }
                    }
                }
            }
            self.plc.last_frame_lost = false;
        }
    }

    fn cng(&mut self, ctrl: &Control, frame: &mut [i16]) {
        if self.fs_khz != self.cng.fs_khz {
            self.cng_reset();
            self.cng.fs_khz = self.fs_khz;
        }
        let order = self.lpc_order;
        if self.loss_cnt == 0 && self.prev_signal_type == TYPE_NO_VOICE_ACTIVITY {
            for i in 0..order {
                let c = i32::from(self.cng.smth_nlsf_q15[i]);
                self.cng.smth_nlsf_q15[i] = c.wrapping_add(smulwb(i32::from(self.prev_nlsf_q15[i]) - c, CNG_NLSF_SMTH_Q16)) as i16;
            }
            let mut max_gain = 0;
            let mut subfr = 0;
            for i in 0..self.nb_subfr {
                if ctrl.gains_q16[i] > max_gain {
                    max_gain = ctrl.gains_q16[i];
                    subfr = i;
                }
            }
            let sl = self.subfr_length;
            self.cng.exc_buf_q14.copy_within(0..(self.nb_subfr - 1) * sl, sl);
            self.cng.exc_buf_q14[..sl].copy_from_slice(&self.exc_q14[subfr * sl..subfr * sl + sl]);
            for i in 0..self.nb_subfr {
                self.cng.smth_gain_q16 = self.cng.smth_gain_q16.wrapping_add(smulwb(ctrl.gains_q16[i].wrapping_sub(self.cng.smth_gain_q16), CNG_GAIN_SMTH_Q16));
            }
        }
        if self.loss_cnt != 0 {
            let length = frame.len();
            let mut sig = [0i32; MAX_FRAME_LENGTH + MAX_LPC_ORDER];
            let mut mask = CNG_BUF_MASK_MAX;
            while mask > length as i32 {
                mask >>= 1;
            }
            let mut seed = self.cng.rand_seed;
            for i in 0..length {
                seed = silk_rand(seed);
                let idx = ((seed >> 24) & mask) as usize;
                sig[MAX_LPC_ORDER + i] = i32::from(sat16(smulww(self.cng.exc_buf_q14[idx], self.cng.smth_gain_q16 >> 4)) as i16);
            }
            self.cng.rand_seed = seed;
            let mut a_q12 = [0i16; MAX_LPC_ORDER];
            let nlsf = self.cng.smth_nlsf_q15;
            nlsf2a(&mut a_q12, &nlsf[..order], order);
            sig[..MAX_LPC_ORDER].copy_from_slice(&self.cng.synth_state);
            for i in 0..length {
                let mut sum = (order >> 1) as i32;
                for j in 0..order {
                    sum = smlawb(sum, sig[MAX_LPC_ORDER + i - j - 1], i32::from(a_q12[j]));
                }
                sig[MAX_LPC_ORDER + i] = sig[MAX_LPC_ORDER + i].wrapping_add(sum.wrapping_shl(4));
                frame[i] = sat16(i32::from(frame[i]) + rshift_round(sum, 6)) as i16;
            }
            self.cng.synth_state.copy_from_slice(&sig[length..length + MAX_LPC_ORDER]);
        } else {
            self.cng.synth_state[..order].fill(0);
        }
    }

    /// Una trama SILK (10 o 20 ms). Devuelve las muestras escritas en `out`.
    fn decode_frame(&mut self, rd: &mut RangeDecoder, out: &mut [i16], lost: bool, cond: Cond) -> usize {
        let mut ctrl = Control::new();
        let l = self.frame_length;
        if !lost {
            self.decode_indices(rd, self.n_frames_decoded, false, cond);
            let mut pulses = [0i32; MAX_FRAME_LENGTH];
            decode_pulses(rd, &mut pulses, self.indices.signal_type, self.indices.quant_offset_type, l);
            self.decode_parameters(&mut ctrl, cond);
            self.decode_core(&mut ctrl, &mut out[..l], &pulses);
            self.plc(&mut ctrl, &mut out[..l], false);
            self.loss_cnt = 0;
            self.prev_signal_type = self.indices.signal_type;
            self.first_frame_after_reset = false;
        } else {
            self.plc(&mut ctrl, &mut out[..l], true);
        }
        let mv = self.ltp_mem_length - l;
        self.out_buf.copy_within(l..l + mv, 0);
        self.out_buf[mv..mv + l].copy_from_slice(&out[..l]);
        self.plc_glue_frames(&mut out[..l]);
        self.cng(&ctrl, &mut out[..l]);
        self.lag_prev = ctrl.pitch_l[self.nb_subfr - 1];
        l
    }
}

fn nlsf_unpack(cb: &NlsfCb, cb1_index: usize) -> ([i16; MAX_LPC_ORDER], [u8; MAX_LPC_ORDER]) {
    let mut ec_ix = [0i16; MAX_LPC_ORDER];
    let mut pred = [0u8; MAX_LPC_ORDER];
    let order = cb.order;
    let sel = &cb.ec_sel[cb1_index * order / 2..];
    for i in (0..order).step_by(2) {
        let entry = sel[i / 2];
        ec_ix[i] = (((entry >> 1) & 7) as i16) * (2 * NLSF_QUANT_MAX_AMPLITUDE as i16 + 1);
        pred[i] = cb.pred_q8[i + (entry & 1) as usize * (order - 1)];
        ec_ix[i + 1] = (((entry >> 5) & 7) as i16) * (2 * NLSF_QUANT_MAX_AMPLITUDE as i16 + 1);
        pred[i + 1] = cb.pred_q8[i + ((entry >> 4) & 1) as usize * (order - 1) + 1];
    }
    (ec_ix, pred)
}

fn nlsf_decode(nlsf: &mut [i16; MAX_LPC_ORDER], indices: &[i32; MAX_LPC_ORDER + 1], cb: &NlsfCb) {
    let order = cb.order;
    let cb1 = (indices[0].clamp(0, N_VECTORS as i32 - 1)) as usize;
    for i in 0..order {
        nlsf[i] = (i16::from(cb.cb1_q8[cb1 * order + i])) << 7;
    }
    let (_, pred_q8) = nlsf_unpack(cb, cb1);
    // Residuo con prediccion hacia atras.
    let mut res_q10 = [0i16; MAX_LPC_ORDER];
    let mut out_q10 = 0i32;
    for i in (0..order).rev() {
        let pred_q10 = smulbb(out_q10, i32::from(pred_q8[i])) >> 8;
        out_q10 = indices[i + 1] << 10;
        if out_q10 > 0 {
            out_q10 -= NLSF_QUANT_LEVEL_ADJ_Q10;
        } else if out_q10 < 0 {
            out_q10 += NLSF_QUANT_LEVEL_ADJ_Q10;
        }
        out_q10 = smlawb(pred_q10, out_q10, cb.quant_step_q16);
        res_q10[i] = out_q10 as i16;
        out_q10 = i32::from(res_q10[i]);
    }
    let w = nlsf_weights_laroia(&nlsf[..order]);
    for i in 0..order {
        let w_q9 = sqrt_approx(i32::from(w[i]) << (18 - NLSF_W_Q));
        let v = i32::from(nlsf[i]) + div32(i32::from(res_q10[i]) << 14, w_q9);
        nlsf[i] = v.clamp(0, 32767) as i16;
    }
    nlsf_stabilize(&mut nlsf[..order], cb.delta_min);
}

fn nlsf_weights_laroia(nlsf: &[i16]) -> [i16; MAX_LPC_ORDER] {
    let d = nlsf.len();
    let mut w = [0i16; MAX_LPC_ORDER];
    let inv = |x: i32| (1 << (15 + NLSF_W_Q)) / x.max(1);
    let mut t1 = inv(i32::from(nlsf[0]));
    let mut t2 = inv(i32::from(nlsf[1]) - i32::from(nlsf[0]));
    w[0] = (t1 + t2).min(i32::from(i16::MAX)) as i16;
    let mut k = 1;
    while k < d - 1 {
        t1 = inv(i32::from(nlsf[k + 1]) - i32::from(nlsf[k]));
        w[k] = (t1 + t2).min(i32::from(i16::MAX)) as i16;
        t2 = inv(i32::from(nlsf[k + 2]) - i32::from(nlsf[k + 1]));
        w[k + 1] = (t1 + t2).min(i32::from(i16::MAX)) as i16;
        k += 2;
    }
    t1 = inv((1 << 15) - i32::from(nlsf[d - 1]));
    w[d - 1] = (t1 + t2).min(i32::from(i16::MAX)) as i16;
    w
}

fn nlsf_stabilize(nlsf: &mut [i16], delta_min: &[i16]) {
    let l = nlsf.len();
    let dm = |i: usize| i32::from(delta_min[i]);
    for _ in 0..20 {
        let mut min_diff = i32::from(nlsf[0]) - dm(0);
        let mut ii = 0;
        for i in 1..l {
            let diff = i32::from(nlsf[i]) - (i32::from(nlsf[i - 1]) + dm(i));
            if diff < min_diff {
                min_diff = diff;
                ii = i;
            }
        }
        let diff = (1 << 15) - (i32::from(nlsf[l - 1]) + dm(l));
        if diff < min_diff {
            min_diff = diff;
            ii = l;
        }
        if min_diff >= 0 {
            return;
        }
        if ii == 0 {
            nlsf[0] = delta_min[0];
        } else if ii == l {
            nlsf[l - 1] = ((1 << 15) - dm(l)) as i16;
        } else {
            let mut min_center: i32 = (0..ii).map(dm).sum();
            min_center += dm(ii) >> 1;
            let mut max_center: i32 = 1 << 15;
            for k in (ii + 1..=l).rev() {
                max_center -= dm(k);
            }
            max_center -= dm(ii) >> 1;
            let c = rshift_round(i32::from(nlsf[ii - 1]) + i32::from(nlsf[ii]), 1);
            let center = if min_center > max_center { c.clamp(max_center, min_center) } else { c.clamp(min_center, max_center) } as i16;
            nlsf[ii - 1] = (i32::from(center) - (dm(ii) >> 1)) as i16;
            nlsf[ii] = (i32::from(nlsf[ii - 1]) + dm(ii)) as i16;
        }
    }
    // Ultimo recurso: ordenar y forzar las distancias.
    nlsf.sort_unstable();
    nlsf[0] = nlsf[0].max(delta_min[0]);
    for i in 1..l {
        nlsf[i] = i32::from(nlsf[i]).max(sat16(i32::from(nlsf[i - 1]) + dm(i))) as i16;
    }
    nlsf[l - 1] = i32::from(nlsf[l - 1]).min((1 << 15) - dm(l)) as i16;
    for i in (0..l - 1).rev() {
        nlsf[i] = i32::from(nlsf[i]).min(i32::from(nlsf[i + 1]) - dm(i + 1)) as i16;
    }
}

const QA16: u32 = 16;

fn nlsf2a_find_poly(out: &mut [i32], c_lsf: &[i32], dd: usize) {
    out[0] = 1 << QA16;
    out[1] = -c_lsf[0];
    for k in 1..dd {
        let ftmp = c_lsf[2 * k];
        out[k + 1] = out[k - 1].wrapping_shl(1).wrapping_sub(rshift_round64(i64::from(ftmp) * i64::from(out[k]), QA16) as i32);
        for n in (2..=k).rev() {
            out[n] = out[n].wrapping_add(out[n - 2].wrapping_sub(rshift_round64(i64::from(ftmp) * i64::from(out[n - 1]), QA16) as i32));
        }
        out[1] = out[1].wrapping_sub(ftmp);
    }
}

fn nlsf2a(a_q12: &mut [i16; MAX_LPC_ORDER], nlsf: &[i16], d: usize) {
    const ORDERING16: [usize; 16] = [0, 15, 8, 7, 4, 11, 12, 3, 2, 13, 10, 5, 6, 9, 14, 1];
    const ORDERING10: [usize; 10] = [0, 9, 6, 3, 4, 5, 8, 1, 2, 7];
    let ordering: &[usize] = if d == 16 { &ORDERING16 } else { &ORDERING10 };
    let mut cos_lsf = [0i32; MAX_LPC_ORDER];
    for k in 0..d {
        let n = i32::from(nlsf[k]).max(0);
        let f_int = (n >> 8).min(127) as usize;
        let f_frac = n - ((f_int as i32) << 8);
        let cos_val = i32::from(t::LSF_COS_TAB_Q12[f_int]);
        let delta = i32::from(t::LSF_COS_TAB_Q12[f_int + 1]) - cos_val;
        cos_lsf[ordering[k]] = rshift_round((cos_val << 8) + delta * f_frac, 20 - QA16);
    }
    let dd = d / 2;
    let mut p = [0i32; MAX_LPC_ORDER / 2 + 1];
    let mut q = [0i32; MAX_LPC_ORDER / 2 + 1];
    let mut ce = [0i32; MAX_LPC_ORDER];
    let mut co = [0i32; MAX_LPC_ORDER];
    // find_poly lee cLSF[0], cLSF[2], cLSF[4]...: entrelazado par o impar.
    for k in 0..d {
        ce[k] = cos_lsf[k];
        co[k] = if k + 1 < d { cos_lsf[k + 1] } else { 0 };
    }
    nlsf2a_find_poly(&mut p, &ce, dd);
    nlsf2a_find_poly(&mut q, &co, dd);
    let mut a32 = [0i32; MAX_LPC_ORDER];
    for k in 0..dd {
        let ptmp = p[k + 1].wrapping_add(p[k]);
        let qtmp = q[k + 1].wrapping_sub(q[k]);
        a32[k] = qtmp.wrapping_neg().wrapping_sub(ptmp);
        a32[d - k - 1] = qtmp.wrapping_sub(ptmp);
    }
    let mut i = 0;
    while i < 10 {
        let mut maxabs = 0i32;
        let mut idx = 0usize;
        for (k, &v) in a32[..d].iter().enumerate() {
            let a = v.wrapping_abs();
            if a > maxabs {
                maxabs = a;
                idx = k;
            }
        }
        maxabs = rshift_round(maxabs, QA16 + 1 - 12);
        if maxabs > i32::from(i16::MAX) {
            maxabs = maxabs.min(163838);
            let sc_q16 = 65470 - div32((maxabs - i32::from(i16::MAX)) << 14, (maxabs.wrapping_mul(idx as i32 + 1)) >> 2);
            bwexpander_32(&mut a32[..d], sc_q16);
        } else {
            break;
        }
        i += 1;
    }
    if i == 10 {
        for k in 0..d {
            a_q12[k] = sat16(rshift_round(a32[k], QA16 + 1 - 12)) as i16;
            a32[k] = i32::from(a_q12[k]) << (QA16 + 1 - 12);
        }
    } else {
        for k in 0..d {
            a_q12[k] = rshift_round(a32[k], QA16 + 1 - 12) as i16;
        }
    }
    for i in 0..16 {
        if lpc_inverse_pred_gain(&a_q12[..d]) < MAX_PREDICTION_POWER_GAIN_INV_Q30 {
            bwexpander_32(&mut a32[..d], 65536 - (2 << i));
            for k in 0..d {
                a_q12[k] = rshift_round(a32[k], QA16 + 1 - 12) as i16;
            }
        } else {
            break;
        }
    }
}

fn lpc_inverse_pred_gain(a_q12: &[i16]) -> i32 {
    const QA: u32 = 24;
    let order = a_q12.len();
    let mut a = [[0i32; MAX_LPC_ORDER]; 2];
    let mut dc_resp = 0i32;
    let cur0 = order & 1;
    for k in 0..order {
        dc_resp += i32::from(a_q12[k]);
        a[cur0][k] = i32::from(a_q12[k]) << (QA - 12);
    }
    if dc_resp >= 4096 {
        return 0;
    }
    let mut cur = cur0;
    let mut inv_gain_q30: i32 = 1 << 30;
    let frac = |x: i32, y: i32, q: u32| rshift_round64(i64::from(x) * i64::from(y), q);
    for k in (1..order).rev() {
        let ak = a[cur][k];
        if !(-A_LIMIT_Q24..=A_LIMIT_Q24).contains(&ak) {
            return 0;
        }
        let rc_q31 = -(ak << (31 - QA));
        let rc_mult1_q30 = (1i32 << 30) - smmul(rc_q31, rc_q31);
        let mult2q = 32 - clz32(rc_mult1_q30.wrapping_abs());
        let rc_mult2 = inverse32_varq(rc_mult1_q30, mult2q + 30);
        inv_gain_q30 = smmul(inv_gain_q30, rc_mult1_q30).wrapping_shl(2);
        let old = cur;
        let new = k & 1;
        let aold = a[old];
        for n in 0..k {
            let tmp = sub_sat32(aold[n], frac(aold[k - n - 1], rc_q31, 31) as i32);
            let v = frac(tmp, rc_mult2, mult2q as u32);
            if v > i64::from(i32::MAX) || v < i64::from(i32::MIN) {
                return 0;
            }
            a[new][n] = v as i32;
        }
        cur = new;
    }
    let a0 = a[cur][0];
    if !(-A_LIMIT_Q24..=A_LIMIT_Q24).contains(&a0) {
        return 0;
    }
    let rc_q31 = -(a0 << (31 - QA));
    let rc_mult1_q30 = (1i32 << 30) - smmul(rc_q31, rc_q31);
    smmul(inv_gain_q30, rc_mult1_q30).wrapping_shl(2)
}

fn bwexpander(ar: &mut [i16], mut chirp_q16: i32) {
    let d = ar.len();
    let chirp_minus_one = chirp_q16 - 65536;
    for v in ar.iter_mut().take(d - 1) {
        *v = rshift_round(chirp_q16.wrapping_mul(i32::from(*v)), 16) as i16;
        chirp_q16 += rshift_round(chirp_q16.wrapping_mul(chirp_minus_one), 16);
    }
    ar[d - 1] = rshift_round(chirp_q16.wrapping_mul(i32::from(ar[d - 1])), 16) as i16;
}

fn bwexpander_32(ar: &mut [i32], mut chirp_q16: i32) {
    let d = ar.len();
    let chirp_minus_one = chirp_q16 - 65536;
    for v in ar.iter_mut().take(d - 1) {
        *v = smulww(chirp_q16, *v);
        chirp_q16 += rshift_round(chirp_q16.wrapping_mul(chirp_minus_one), 16);
    }
    ar[d - 1] = smulww(chirp_q16, ar[d - 1]);
}

fn gains_dequant(gain_q16: &mut [i32; MAX_NB_SUBFR], ind: &[i32; MAX_NB_SUBFR], prev: &mut i32, conditional: bool, nb_subfr: usize) {
    for k in 0..nb_subfr {
        if k == 0 && !conditional {
            *prev = ind[k].max(*prev - 16);
        } else {
            let ind_tmp = ind[k] + MIN_DELTA_GAIN_QUANT;
            let thr = 2 * MAX_DELTA_GAIN_QUANT - N_LEVELS_QGAIN + *prev;
            if ind_tmp > thr {
                *prev += (ind_tmp << 1) - thr;
            } else {
                *prev += ind_tmp;
            }
        }
        *prev = (*prev).clamp(0, N_LEVELS_QGAIN - 1);
        gain_q16[k] = log2lin((smulwb(INV_SCALE_Q16, *prev) + GAIN_OFFSET).min(3967));
    }
}

fn decode_pitch(lag_index: i32, contour: usize, lags: &mut [i32; MAX_NB_SUBFR], fs_khz: i32, nb_subfr: usize) {
    let (cb, size): (&[i8], usize) = match (fs_khz == 8, nb_subfr == MAX_NB_SUBFR) {
        (true, true) => (&t::CB_LAGS_STAGE2, 11),
        (true, false) => (&t::CB_LAGS_STAGE2_10MS, 3),
        (false, true) => (&t::CB_LAGS_STAGE3, 34),
        (false, false) => (&t::CB_LAGS_STAGE3_10MS, 12),
    };
    let min_lag = PE_MIN_LAG_MS * fs_khz;
    let max_lag = PE_MAX_LAG_MS * fs_khz;
    let lag = min_lag + lag_index;
    let c = contour.min(size - 1);
    for k in 0..nb_subfr {
        lags[k] = (lag + i32::from(cb[k * size + c])).clamp(min_lag, max_lag);
    }
}

fn lpc_analysis_filter(out: &mut [i16], input: &[i16], b: &[i16]) {
    let d = b.len();
    let len = out.len().min(input.len());
    for ix in d..len {
        let mut acc = 0i32;
        for j in 0..d {
            acc = acc.wrapping_add(smulbb(i32::from(input[ix - 1 - j]), i32::from(b[j])));
        }
        let v = (i32::from(input[ix]) << 12).wrapping_sub(acc);
        out[ix] = sat16(rshift_round(v, 12)) as i16;
    }
    for v in out.iter_mut().take(d) {
        *v = 0;
    }
}

fn sum_sqr_shift(x: &[i16]) -> (i32, i32) {
    let len = x.len();
    if len == 0 {
        return (0, 0);
    }
    let last = len - 1;
    let mut nrg: i32 = 0;
    let mut shft = 0u32;
    let mut i = 0;
    while i < last {
        nrg = nrg.wrapping_add(smulbb(i32::from(x[i]), i32::from(x[i])));
        nrg = nrg.wrapping_add(smulbb(i32::from(x[i + 1]), i32::from(x[i + 1])));
        i += 2;
        if nrg < 0 {
            nrg = ((nrg as u32) >> 2) as i32;
            shft = 2;
            break;
        }
    }
    while i < last {
        let tmp = smulbb(i32::from(x[i]), i32::from(x[i])).wrapping_add(smulbb(i32::from(x[i + 1]), i32::from(x[i + 1])));
        nrg = (nrg as u32).wrapping_add((tmp as u32) >> shft) as i32;
        if nrg < 0 {
            nrg = ((nrg as u32) >> 2) as i32;
            shft += 2;
        }
        i += 2;
    }
    if i == last {
        let tmp = smulbb(i32::from(x[i]), i32::from(x[i]));
        nrg = (nrg as u32).wrapping_add((tmp as u32) >> shft) as i32;
    }
    if nrg as u32 & 0xC000_0000 != 0 {
        nrg = ((nrg as u32) >> 2) as i32;
        shft += 2;
    }
    (nrg, shft as i32)
}

fn decode_pulses(rd: &mut RangeDecoder, pulses: &mut [i32; MAX_FRAME_LENGTH], signal_type: i32, quant_offset_type: i32, frame_length: usize) {
    let st = (signal_type >> 1) as usize;
    let rate_level = rd.icdf(&t::RATE_LEVELS_ICDF[st * 9..st * 9 + 9], 8);
    let mut iter = frame_length / SHELL_LEN;
    if iter * SHELL_LEN < frame_length {
        iter += 1;
    }
    let mut sum_pulses = [0i32; MAX_NB_SHELL_BLOCKS];
    let mut n_lshifts = [0i32; MAX_NB_SHELL_BLOCKS];
    let row = |r: usize| &t::PULSES_PER_BLOCK_ICDF[r * 18..r * 18 + 18];
    for i in 0..iter {
        sum_pulses[i] = rd.icdf(row(rate_level), 8) as i32;
        while sum_pulses[i] == MAX_PULSES as i32 + 1 {
            n_lshifts[i] += 1;
            let tab = &t::PULSES_PER_BLOCK_ICDF[(N_RATE_LEVELS - 1) * 18..(N_RATE_LEVELS - 1) * 18 + 18];
            let tab = if n_lshifts[i] == 10 { &tab[1..] } else { tab };
            sum_pulses[i] = rd.icdf(tab, 8) as i32;
            if n_lshifts[i] >= 10 && sum_pulses[i] == MAX_PULSES as i32 + 1 {
                // Con 10 desplazamientos la tabla recortada no admite el escape.
                sum_pulses[i] = MAX_PULSES as i32;
            }
        }
    }
    for i in 0..iter {
        let block = &mut pulses[i * SHELL_LEN..i * SHELL_LEN + SHELL_LEN];
        if sum_pulses[i] > 0 {
            shell_decoder(block, rd, sum_pulses[i]);
        } else {
            block.fill(0);
        }
    }
    for i in 0..iter {
        let nls = n_lshifts[i];
        if nls > 0 {
            for p in pulses[i * SHELL_LEN..i * SHELL_LEN + SHELL_LEN].iter_mut() {
                let mut q = *p;
                for _ in 0..nls {
                    q = (q << 1) + rd.icdf(&t::LSB_ICDF, 8) as i32;
                }
                *p = q;
            }
            sum_pulses[i] |= nls << 5;
        }
    }
    // Signos.
    let base = 7 * (quant_offset_type + (signal_type << 1)) as usize;
    let blocks = (frame_length + SHELL_LEN / 2) >> 4;
    for i in 0..blocks.min(MAX_NB_SHELL_BLOCKS) {
        let p = sum_pulses[i];
        if p > 0 {
            let icdf = [t::SIGN_ICDF[base + (p & 0x1F).min(6) as usize], 0];
            for q in pulses[i * SHELL_LEN..i * SHELL_LEN + SHELL_LEN].iter_mut() {
                if *q > 0 {
                    let s = rd.icdf(&icdf, 8) as i32;
                    *q *= (s << 1) - 1;
                }
            }
        }
    }
}

fn decode_split(rd: &mut RangeDecoder, p: i32, table: &[u8]) -> (i32, i32) {
    if p > 0 {
        let off = usize::from(t::SHELL_CODE_TABLE_OFFSETS[p.min(16) as usize]);
        let c1 = rd.icdf(&table[off..off + p.min(16) as usize + 1], 8) as i32;
        (c1, p - c1)
    } else {
        (0, 0)
    }
}

fn shell_decoder(out: &mut [i32], rd: &mut RangeDecoder, pulses4: i32) {
    let (t0, t1, t2, t3) = (&t::SHELL_CODE_TABLE0[..], &t::SHELL_CODE_TABLE1[..], &t::SHELL_CODE_TABLE2[..], &t::SHELL_CODE_TABLE3[..]);
    let (p3a, p3b) = decode_split(rd, pulses4, t3);
    let (p2a, p2b) = decode_split(rd, p3a, t2);
    let (p1a, p1b) = decode_split(rd, p2a, t1);
    (out[0], out[1]) = decode_split(rd, p1a, t0);
    (out[2], out[3]) = decode_split(rd, p1b, t0);
    let (p1c, p1d) = decode_split(rd, p2b, t1);
    (out[4], out[5]) = decode_split(rd, p1c, t0);
    (out[6], out[7]) = decode_split(rd, p1d, t0);
    let (p2c, p2d) = decode_split(rd, p3b, t2);
    let (p1e, p1f) = decode_split(rd, p2c, t1);
    (out[8], out[9]) = decode_split(rd, p1e, t0);
    (out[10], out[11]) = decode_split(rd, p1f, t0);
    let (p1g, p1h) = decode_split(rd, p2d, t1);
    (out[12], out[13]) = decode_split(rd, p1g, t0);
    (out[14], out[15]) = decode_split(rd, p1h, t0);
}

fn stereo_decode_pred(rd: &mut RangeDecoder) -> [i32; 2] {
    let n = rd.icdf(&t::STEREO_PRED_JOINT_ICDF, 8) as i32;
    let mut ix = [[0i32; 3]; 2];
    ix[0][2] = n / 5;
    ix[1][2] = n - 5 * ix[0][2];
    for row in ix.iter_mut() {
        row[0] = rd.icdf(&t::UNIFORM3_ICDF, 8) as i32;
        row[1] = rd.icdf(&t::UNIFORM5_ICDF, 8) as i32;
    }
    let mut pred = [0i32; 2];
    for n in 0..2 {
        ix[n][0] += 3 * ix[n][2];
        let i0 = ix[n][0].clamp(0, 14) as usize;
        let low = i32::from(t::STEREO_PRED_QUANT_Q13[i0]);
        let step = smulwb(i32::from(t::STEREO_PRED_QUANT_Q13[i0 + 1]) - low, STEREO_STEP_Q16);
        pred[n] = smlabb(low, step, 2 * ix[n][1] + 1);
    }
    pred[0] -= pred[1];
    pred
}

#[derive(Clone, Copy, Default)]
struct Stereo {
    pred_prev_q13: [i32; 2],
    s_mid: [i16; 2],
    s_side: [i16; 2],
}

fn stereo_ms_to_lr(st: &mut Stereo, x1: &mut [i16], x2: &mut [i16], pred_q13: [i32; 2], fs_khz: usize, frame_length: usize) {
    x1[..2].copy_from_slice(&st.s_mid);
    x2[..2].copy_from_slice(&st.s_side);
    st.s_mid.copy_from_slice(&x1[frame_length..frame_length + 2]);
    st.s_side.copy_from_slice(&x2[frame_length..frame_length + 2]);
    let mut pred0 = st.pred_prev_q13[0];
    let mut pred1 = st.pred_prev_q13[1];
    let interp = STEREO_INTERP_LEN_MS * fs_khz;
    let denom_q16 = (1 << 16) / interp as i32;
    let delta0 = rshift_round(smulbb(pred_q13[0] - st.pred_prev_q13[0], denom_q16), 16);
    let delta1 = rshift_round(smulbb(pred_q13[1] - st.pred_prev_q13[1], denom_q16), 16);
    let mix = |n: usize, p0: i32, p1: i32, x1: &[i16], x2: &[i16]| -> i16 {
        let mut sum = (i32::from(x1[n]) + i32::from(x1[n + 2]) + (i32::from(x1[n + 1]) << 1)) << 9;
        sum = smlawb(i32::from(x2[n + 1]) << 8, sum, p0);
        sum = smlawb(sum, i32::from(x1[n + 1]) << 11, p1);
        sat16(rshift_round(sum, 8)) as i16
    };
    for n in 0..interp.min(frame_length) {
        pred0 += delta0;
        pred1 += delta1;
        x2[n + 1] = mix(n, pred0, pred1, x1, x2);
    }
    for n in interp.min(frame_length)..frame_length {
        x2[n + 1] = mix(n, pred_q13[0], pred_q13[1], x1, x2);
    }
    st.pred_prev_q13 = pred_q13;
    for n in 0..frame_length {
        let a = i32::from(x1[n + 1]);
        let b = i32::from(x2[n + 1]);
        x1[n + 1] = sat16(a + b) as i16;
        x2[n + 1] = sat16(a - b) as i16;
    }
}

/// Parametros de cada llamada que fija la capa Opus.
#[derive(Clone, Copy)]
pub struct DecControl {
    pub channels_api: usize,
    pub channels_internal: usize,
    pub internal_rate: i32,
    pub payload_ms: i32,
}

/// Decodificador SILK de uno o dos canales, con salida a 48 kHz en `i16`.
pub struct SilkDecoder {
    ch: [Channel; 2],
    stereo: Stereo,
    n_channels_api: usize,
    n_channels_internal: usize,
    prev_decode_only_middle: bool,
}

impl Default for SilkDecoder {
    fn default() -> Self {
        Self::new()
    }
}

impl SilkDecoder {
    pub fn new() -> SilkDecoder {
        SilkDecoder {
            ch: [Channel::new(), Channel::new()],
            stereo: Stereo::default(),
            n_channels_api: 0,
            n_channels_internal: 0,
            prev_decode_only_middle: false,
        }
    }

    pub fn reset(&mut self) {
        *self = SilkDecoder::new();
    }

    /// Decodifica (o, si `lost`, oculta) 10 o 20 ms. `out` recibe las muestras a 48 kHz
    /// entrelazadas segun `ctrl.channels_api`; devuelve cuantas por canal.
    pub fn decode(&mut self, ctrl: &DecControl, lost: bool, new_packet: bool, rd: &mut RangeDecoder, out: &mut [i16]) -> Result<usize, ()> {
        const API_RATE: i32 = 48000;
        let nci = ctrl.channels_internal.clamp(1, 2);
        let nca = ctrl.channels_api.clamp(1, 2);
        if new_packet {
            for c in self.ch.iter_mut().take(nci) {
                c.n_frames_decoded = 0;
            }
        }
        if nci > self.n_channels_internal {
            self.ch[1] = Channel::new();
        }
        let stereo_to_mono = nci == 1 && self.n_channels_internal == 2 && ctrl.internal_rate == 1000 * self.ch[0].fs_khz as i32;
        if self.ch[0].n_frames_decoded == 0 {
            for c in self.ch.iter_mut().take(nci) {
                let (frames, subfr) = match ctrl.payload_ms {
                    0 | 10 => (1, 2),
                    20 => (1, 4),
                    40 => (2, 4),
                    60 => (3, 4),
                    _ => return Err(()),
                };
                c.n_frames_per_packet = frames;
                c.nb_subfr = subfr;
                let fs = ((ctrl.internal_rate >> 10) + 1) as usize;
                if fs != 8 && fs != 12 && fs != 16 {
                    return Err(());
                }
                c.set_fs(fs, API_RATE);
            }
        }
        if nca == 2 && nci == 2 && (self.n_channels_api == 1 || self.n_channels_internal == 1) {
            self.stereo.pred_prev_q13 = [0; 2];
            self.stereo.s_side = [0; 2];
            self.ch[1].resampler = self.ch[0].resampler;
        }
        self.n_channels_api = nca;
        self.n_channels_internal = nci;

        let mut decode_only_middle = false;
        let mut ms_pred_q13 = [0i32; 2];
        if !lost && self.ch[0].n_frames_decoded == 0 {
            for c in self.ch.iter_mut().take(nci) {
                for i in 0..c.n_frames_per_packet {
                    c.vad_flags[i] = rd.bit_logp(1);
                }
                c.lbrr_flag = rd.bit_logp(1);
            }
            for c in self.ch.iter_mut().take(nci) {
                c.lbrr_flags = [false; 3];
                if c.lbrr_flag {
                    if c.n_frames_per_packet == 1 {
                        c.lbrr_flags[0] = true;
                    } else {
                        let tab: &[u8] = if c.n_frames_per_packet == 2 { &t::LBRR_FLAGS_2_ICDF } else { &t::LBRR_FLAGS_3_ICDF };
                        let sym = rd.icdf(tab, 8) + 1;
                        for i in 0..c.n_frames_per_packet {
                            c.lbrr_flags[i] = (sym >> i) & 1 != 0;
                        }
                    }
                }
            }
            // Las tramas de redundancia (FEC) se leen para saltarlas.
            for i in 0..self.ch[0].n_frames_per_packet {
                for n in 0..nci {
                    if self.ch[n].lbrr_flags[i] {
                        if nci == 2 && n == 0 {
                            let _ = stereo_decode_pred(rd);
                            if !self.ch[1].lbrr_flags[i] {
                                let _ = rd.icdf(&t::STEREO_ONLY_CODE_MID_ICDF, 8);
                            }
                        }
                        let cond = if i > 0 && self.ch[n].lbrr_flags[i - 1] { Cond::Conditionally } else { Cond::Independently };
                        let c = &mut self.ch[n];
                        c.decode_indices(rd, i, true, cond);
                        let mut pulses = [0i32; MAX_FRAME_LENGTH];
                        decode_pulses(rd, &mut pulses, c.indices.signal_type, c.indices.quant_offset_type, c.frame_length);
                    }
                }
            }
        }
        if nci == 2 {
            if !lost {
                ms_pred_q13 = stereo_decode_pred(rd);
                let fi = self.ch[0].n_frames_decoded.min(2);
                if !self.ch[1].vad_flags[fi] {
                    decode_only_middle = rd.icdf(&t::STEREO_ONLY_CODE_MID_ICDF, 8) != 0;
                }
            } else {
                ms_pred_q13 = self.stereo.pred_prev_q13;
            }
        }
        if nci == 2 && !decode_only_middle && self.prev_decode_only_middle {
            let c = &mut self.ch[1];
            c.out_buf = [0; MAX_FRAME_LENGTH + 2 * MAX_SUB_FRAME_LENGTH];
            c.s_lpc_q14_buf = [0; MAX_LPC_ORDER];
            c.lag_prev = 100;
            c.last_gain_index = 10;
            c.prev_signal_type = TYPE_NO_VOICE_ACTIVITY;
            c.first_frame_after_reset = true;
        }
        let has_side = if !lost { !decode_only_middle } else { !self.prev_decode_only_middle };
        let mut tmp = [[0i16; MAX_FRAME_LENGTH + 2]; 2];
        let mut n_out_dec = 0;
        for n in 0..nci {
            if n == 0 || has_side {
                let frame_index = self.ch[0].n_frames_decoded as isize - n as isize;
                let cond = if frame_index <= 0 {
                    Cond::Independently
                } else if n > 0 && self.prev_decode_only_middle {
                    Cond::IndependentlyNoLtpScaling
                } else {
                    Cond::Conditionally
                };
                let c = &mut self.ch[n];
                if c.n_frames_decoded >= c.n_frames_per_packet && !lost {
                    return Err(());
                }
                n_out_dec = c.decode_frame(rd, &mut tmp[n][2..], lost, cond);
            } else {
                tmp[n][2..2 + n_out_dec].fill(0);
            }
            self.ch[n].n_frames_decoded += 1;
        }
        let fs_khz = self.ch[0].fs_khz;
        if nca == 2 && nci == 2 {
            let (a, b) = tmp.split_at_mut(1);
            stereo_ms_to_lr(&mut self.stereo, &mut a[0], &mut b[0], ms_pred_q13, fs_khz, n_out_dec);
        } else {
            tmp[0][..2].copy_from_slice(&self.stereo.s_mid);
            self.stereo.s_mid.copy_from_slice(&tmp[0][n_out_dec..n_out_dec + 2]);
        }
        let n_out = n_out_dec * API_RATE as usize / (fs_khz * 1000);
        let mut res = [0i16; 48 * 20];
        let out_len = out.len();
        for n in 0..nca.min(nci) {
            let w = self.ch[n].resampler.process(&mut res[..n_out], &tmp[n][1..1 + n_out_dec]);
            for i in 0..w.min(n_out) {
                if nca * i + n < out_len {
                    out[nca * i + n] = res[i];
                }
            }
        }
        if nca == 2 && nci == 1 {
            if stereo_to_mono {
                let w = self.ch[1].resampler.process(&mut res[..n_out], &tmp[0][1..1 + n_out_dec]);
                for i in 0..w.min(n_out) {
                    if 2 * i + 1 < out_len {
                        out[2 * i + 1] = res[i];
                    }
                }
            } else {
                for i in 0..n_out {
                    if 2 * i + 1 < out_len {
                        out[2 * i + 1] = out[2 * i];
                    }
                }
            }
        }
        if lost {
            for c in self.ch.iter_mut().take(self.n_channels_internal) {
                c.last_gain_index = 10;
            }
        } else {
            self.prev_decode_only_middle = decode_only_middle;
        }
        Ok(n_out)
    }
}
