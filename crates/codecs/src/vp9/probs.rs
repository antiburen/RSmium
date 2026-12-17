//! Probabilidades de VP9: contextos guardados, valores por defecto (seccion 10.5), actualizaciones
//! de la cabecera comprimida (6.3) y adaptacion hacia atras con los recuentos (8.4).

use super::bits::BoolDecoder;
use super::tables as t;

// Arboles de la seccion 9.3.1 (las hojas son valores negados; el 0 de la raiz es hoja).
pub const PARTITION_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
pub const INTRA_MODE_TREE: [i8; 18] = [0, 2, -9, 4, -1, 6, 8, 12, -2, 10, -4, -5, -3, 14, -8, 16, -6, -7];
pub const SEGMENT_TREE: [i8; 14] = [2, 4, 6, 8, 10, 12, 0, -1, -2, -3, -4, -5, -6, -7];
pub const TX_SIZE_32_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
pub const TX_SIZE_16_TREE: [i8; 4] = [0, 2, -1, -2];
pub const TX_SIZE_8_TREE: [i8; 2] = [0, -1];
pub const INTER_MODE_TREE: [i8; 6] = [-2, 2, 0, 4, -1, -3];
pub const INTERP_FILTER_TREE: [i8; 4] = [0, 2, -1, -2];
pub const MV_JOINT_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
pub const MV_CLASS_TREE: [i8; 20] = [0, 2, -1, 4, 6, 8, -2, -3, 10, 12, -4, -5, -6, 14, 16, 18, -7, -8, -9, -10];
pub const MV_FR_TREE: [i8; 6] = [0, 2, -1, 4, -2, -3];
pub const TOKEN_TREE: [i8; 20] = [0, 2, -1, 4, 6, 10, -2, 8, -3, -4, 12, 14, -5, -6, 16, 18, -7, -8, -9, -10];
const SMALL_TOKEN_TREE: [i8; 6] = [0, 0, 0, 4, -1, -2];
const BINARY_TREE: [i8; 2] = [0, -1];

pub type CoefProbs = [[[[[[u8; 3]; 6]; 6]; 2]; 2]; 4];

#[derive(Clone)]
pub struct Probs {
    pub tx8: [[u8; 1]; 2],
    pub tx16: [[u8; 2]; 2],
    pub tx32: [[u8; 3]; 2],
    pub coef: CoefProbs,
    pub skip: [u8; 3],
    pub inter_mode: [[u8; 3]; 7],
    pub interp_filter: [[u8; 2]; 4],
    pub is_inter: [u8; 4],
    pub comp_mode: [u8; 5],
    pub single_ref: [[u8; 2]; 5],
    pub comp_ref: [u8; 5],
    pub y_mode: [[u8; 9]; 4],
    pub uv_mode: [[u8; 9]; 10],
    pub partition: [[u8; 3]; 16],
    pub mv_joint: [u8; 3],
    pub mv_sign: [u8; 2],
    pub mv_class: [[u8; 10]; 2],
    pub mv_class0_bit: [u8; 2],
    pub mv_bits: [[u8; 10]; 2],
    pub mv_class0_fr: [[[u8; 3]; 2]; 2],
    pub mv_fr: [[u8; 3]; 2],
    pub mv_class0_hp: [u8; 2],
    pub mv_hp: [u8; 2],
}

fn fill<const N: usize>(src: &[u8]) -> [u8; N] {
    std::array::from_fn(|i| src[i])
}

impl Default for Probs {
    fn default() -> Probs {
        let mut coef: CoefProbs = [[[[[[0; 3]; 6]; 6]; 2]; 2]; 4];
        let mut k = 0;
        for a in coef.iter_mut() {
            for b in a.iter_mut() {
                for c in b.iter_mut() {
                    for d in c.iter_mut() {
                        for e in d.iter_mut() {
                            for f in e.iter_mut() {
                                *f = t::DEFAULT_COEF_PROBS[k];
                                k += 1;
                            }
                        }
                    }
                }
            }
        }
        let tx = &t::DEFAULT_TX_PROBS;
        Probs {
            tx8: [[tx[6]], [tx[9]]],
            tx16: [[tx[12], tx[13]], [tx[15], tx[16]]],
            tx32: [[tx[18], tx[19], tx[20]], [tx[21], tx[22], tx[23]]],
            coef,
            skip: t::DEFAULT_SKIP_PROB,
            inter_mode: std::array::from_fn(|i| fill(&t::DEFAULT_INTER_MODE_PROBS[i * 3..])),
            interp_filter: std::array::from_fn(|i| fill(&t::DEFAULT_INTERP_FILTER_PROBS[i * 2..])),
            is_inter: t::DEFAULT_IS_INTER_PROB,
            comp_mode: t::DEFAULT_COMP_MODE_PROB,
            single_ref: std::array::from_fn(|i| fill(&t::DEFAULT_SINGLE_REF_PROB[i * 2..])),
            comp_ref: t::DEFAULT_COMP_REF_PROB,
            y_mode: std::array::from_fn(|i| fill(&t::DEFAULT_Y_MODE_PROBS[i * 9..])),
            uv_mode: std::array::from_fn(|i| fill(&t::DEFAULT_UV_MODE_PROBS[i * 9..])),
            partition: std::array::from_fn(|i| fill(&t::DEFAULT_PARTITION_PROBS[i * 3..])),
            mv_joint: t::DEFAULT_MV_JOINT_PROBS,
            mv_sign: t::DEFAULT_MV_SIGN_PROB,
            mv_class: std::array::from_fn(|i| fill(&t::DEFAULT_MV_CLASS_PROBS[i * 10..])),
            mv_class0_bit: t::DEFAULT_MV_CLASS0_BIT_PROB,
            mv_bits: std::array::from_fn(|i| fill(&t::DEFAULT_MV_BITS_PROB[i * 10..])),
            mv_class0_fr: std::array::from_fn(|i| std::array::from_fn(|j| fill(&t::DEFAULT_MV_CLASS0_FR_PROBS[i * 6 + j * 3..]))),
            mv_fr: std::array::from_fn(|i| fill(&t::DEFAULT_MV_FR_PROBS[i * 3..])),
            mv_class0_hp: t::DEFAULT_MV_CLASS0_HP_PROB,
            mv_hp: t::DEFAULT_MV_HP_PROB,
        }
    }
}

impl Probs {
    /// `load_probs` (todo salvo tx y skip) seguido o no de `load_probs2`.
    pub fn load(&mut self, saved: &Probs, with_tx_skip: bool) {
        let (tx8, tx16, tx32, skip) = (self.tx8, self.tx16, self.tx32, self.skip);
        *self = saved.clone();
        if !with_tx_skip {
            self.tx8 = tx8;
            self.tx16 = tx16;
            self.tx32 = tx32;
            self.skip = skip;
        }
    }
}

/// Recuentos de coeficientes: `[tx][plano>0][inter][banda][contexto][valor]`.
pub type CoefCounts<const N: usize> = [[[[[[u32; N]; 6]; 6]; 2]; 2]; 4];

/// Recuentos de la seccion 8.3.
#[derive(Clone, Default)]
pub struct Counts {
    pub intra_mode: [[u32; 10]; 4],
    pub uv_mode: [[u32; 10]; 10],
    pub partition: [[u32; 4]; 16],
    pub interp_filter: [[u32; 3]; 4],
    pub inter_mode: [[u32; 4]; 7],
    pub tx32: [[u32; 4]; 2],
    pub tx16: [[u32; 3]; 2],
    pub tx8: [[u32; 2]; 2],
    pub is_inter: [[u32; 2]; 4],
    pub comp_mode: [[u32; 2]; 5],
    pub single_ref: [[[u32; 2]; 2]; 5],
    pub comp_ref: [[u32; 2]; 5],
    pub skip: [[u32; 2]; 3],
    pub mv_joint: [u32; 4],
    pub mv_sign: [[u32; 2]; 2],
    pub mv_class: [[u32; 11]; 2],
    pub mv_class0_bit: [[u32; 2]; 2],
    pub mv_class0_fr: [[[u32; 4]; 2]; 2],
    pub mv_class0_hp: [[u32; 2]; 2],
    pub mv_bits: [[[u32; 2]; 10]; 2],
    pub mv_fr: [[u32; 4]; 2],
    pub mv_hp: [[u32; 2]; 2],
    pub token: CoefCounts<3>,
    pub more_coefs: CoefCounts<2>,
}

// ---------------------------------------------------------------------------------------
// Cabecera comprimida (6.3)

fn inv_recenter_nonneg(v: i32, m: i32) -> i32 {
    if v > 2 * m {
        v
    } else if v & 1 != 0 {
        m - ((v + 1) >> 1)
    } else {
        m + (v >> 1)
    }
}

fn decode_term_subexp(d: &mut BoolDecoder) -> i32 {
    if !d.read_bit() {
        return d.literal(4) as i32;
    }
    if !d.read_bit() {
        return d.literal(4) as i32 + 16;
    }
    if !d.read_bit() {
        return d.literal(5) as i32 + 32;
    }
    let v = d.literal(7) as i32;
    if v < 65 {
        return v + 64;
    }
    let bit = d.read_bit() as i32;
    (v << 1) - 1 + bit
}

fn inv_remap_prob(delta: i32, prob: u8) -> u8 {
    let v = t::INV_MAP_TABLE[(delta.clamp(0, t::INV_MAP_TABLE.len() as i32 - 1)) as usize] as i32;
    let m = i32::from(prob) - 1;
    let r = if (m << 1) <= 255 { 1 + inv_recenter_nonneg(v, m) } else { 255 - inv_recenter_nonneg(v, 255 - 1 - m) };
    r.clamp(1, 255) as u8
}

pub fn diff_update_prob(d: &mut BoolDecoder, p: &mut u8) {
    if d.read(252) {
        let delta = decode_term_subexp(d);
        *p = inv_remap_prob(delta, *p);
    }
}

fn update_mv_prob(d: &mut BoolDecoder, p: &mut u8) {
    if d.read(252) {
        *p = ((d.literal(7) << 1) | 1) as u8;
    }
}

pub fn read_coef_probs(d: &mut BoolDecoder, p: &mut Probs, max_tx: usize) {
    for tx in 0..=max_tx.min(3) {
        if d.read_bit() {
            for i in 0..2 {
                for j in 0..2 {
                    for k in 0..6 {
                        let max_l = if k == 0 { 3 } else { 6 };
                        for l in 0..max_l {
                            for m in 0..3 {
                                diff_update_prob(d, &mut p.coef[tx][i][j][k][l][m]);
                            }
                        }
                    }
                }
            }
        }
    }
}

pub fn read_mv_probs(d: &mut BoolDecoder, p: &mut Probs, allow_hp: bool) {
    for v in p.mv_joint.iter_mut() {
        update_mv_prob(d, v);
    }
    for i in 0..2 {
        update_mv_prob(d, &mut p.mv_sign[i]);
        for v in p.mv_class[i].iter_mut() {
            update_mv_prob(d, v);
        }
        update_mv_prob(d, &mut p.mv_class0_bit[i]);
        for v in p.mv_bits[i].iter_mut() {
            update_mv_prob(d, v);
        }
    }
    for i in 0..2 {
        for j in 0..2 {
            for v in p.mv_class0_fr[i][j].iter_mut() {
                update_mv_prob(d, v);
            }
        }
        for v in p.mv_fr[i].iter_mut() {
            update_mv_prob(d, v);
        }
    }
    if allow_hp {
        for i in 0..2 {
            update_mv_prob(d, &mut p.mv_class0_hp[i]);
            update_mv_prob(d, &mut p.mv_hp[i]);
        }
    }
}

// ---------------------------------------------------------------------------------------
// Adaptacion (8.4)

const COUNT_SAT: u32 = 20;
const MAX_UPDATE_FACTOR: u32 = 128;

fn merge_prob(pre: u8, ct0: u32, ct1: u32, count_sat: u32, max_update: u32) -> u8 {
    let den = ct0 + ct1;
    let prob = if den == 0 { 128 } else { ((u64::from(ct0) * 256 + u64::from(den >> 1)) / u64::from(den)).clamp(1, 255) as u32 };
    let count = den.min(count_sat);
    let factor = max_update * count / count_sat;
    ((u32::from(pre) * (256 - factor) + prob * factor + 128) >> 8) as u8
}

fn merge_probs(tree: &[i8], i: usize, probs: &mut [u8], counts: &[u32], count_sat: u32, max_update: u32) -> u32 {
    let s = tree[i];
    let left = if s <= 0 { counts[(-s) as usize] } else { merge_probs(tree, s as usize, probs, counts, count_sat, max_update) };
    let r = tree[i + 1];
    let right = if r <= 0 { counts[(-r) as usize] } else { merge_probs(tree, r as usize, probs, counts, count_sat, max_update) };
    probs[i >> 1] = merge_prob(probs[i >> 1], left, right, count_sat, max_update);
    left + right
}

fn adapt_probs(tree: &[i8], probs: &mut [u8], counts: &[u32]) {
    merge_probs(tree, 0, probs, counts, COUNT_SAT, MAX_UPDATE_FACTOR);
}

fn adapt_prob(p: &mut u8, c: &[u32; 2]) {
    *p = merge_prob(*p, c[0], c[1], COUNT_SAT, MAX_UPDATE_FACTOR);
}

pub fn adapt_coef_probs(p: &mut Probs, c: &Counts, update_factor: u32) {
    for tx in 0..4 {
        for i in 0..2 {
            for j in 0..2 {
                for k in 0..6 {
                    let max_l = if k == 0 { 3 } else { 6 };
                    for l in 0..max_l {
                        let probs = &mut p.coef[tx][i][j][k][l];
                        merge_probs(&SMALL_TOKEN_TREE, 2, probs, &c.token[tx][i][j][k][l], 24, update_factor);
                        merge_probs(&BINARY_TREE, 0, probs, &c.more_coefs[tx][i][j][k][l], 24, update_factor);
                    }
                }
            }
        }
    }
}

pub fn adapt_noncoef_probs(p: &mut Probs, c: &Counts, switchable_filter: bool, tx_select: bool, allow_hp: bool) {
    for i in 0..4 {
        adapt_prob(&mut p.is_inter[i], &c.is_inter[i]);
    }
    for i in 0..5 {
        adapt_prob(&mut p.comp_mode[i], &c.comp_mode[i]);
        adapt_prob(&mut p.comp_ref[i], &c.comp_ref[i]);
        for j in 0..2 {
            adapt_prob(&mut p.single_ref[i][j], &c.single_ref[i][j]);
        }
    }
    for i in 0..7 {
        adapt_probs(&INTER_MODE_TREE, &mut p.inter_mode[i], &c.inter_mode[i]);
    }
    for i in 0..4 {
        adapt_probs(&INTRA_MODE_TREE, &mut p.y_mode[i], &c.intra_mode[i]);
    }
    for i in 0..10 {
        adapt_probs(&INTRA_MODE_TREE, &mut p.uv_mode[i], &c.uv_mode[i]);
    }
    for i in 0..16 {
        adapt_probs(&PARTITION_TREE, &mut p.partition[i], &c.partition[i]);
    }
    for i in 0..3 {
        adapt_prob(&mut p.skip[i], &c.skip[i]);
    }
    if switchable_filter {
        for i in 0..4 {
            adapt_probs(&INTERP_FILTER_TREE, &mut p.interp_filter[i], &c.interp_filter[i]);
        }
    }
    if tx_select {
        for i in 0..2 {
            adapt_probs(&TX_SIZE_8_TREE, &mut p.tx8[i], &c.tx8[i]);
            adapt_probs(&TX_SIZE_16_TREE, &mut p.tx16[i], &c.tx16[i]);
            adapt_probs(&TX_SIZE_32_TREE, &mut p.tx32[i], &c.tx32[i]);
        }
    }
    adapt_probs(&MV_JOINT_TREE, &mut p.mv_joint, &c.mv_joint);
    for i in 0..2 {
        adapt_prob(&mut p.mv_sign[i], &c.mv_sign[i]);
        adapt_probs(&MV_CLASS_TREE, &mut p.mv_class[i], &c.mv_class[i]);
        adapt_prob(&mut p.mv_class0_bit[i], &c.mv_class0_bit[i]);
        for j in 0..10 {
            adapt_prob(&mut p.mv_bits[i][j], &c.mv_bits[i][j]);
        }
        for j in 0..2 {
            adapt_probs(&MV_FR_TREE, &mut p.mv_class0_fr[i][j], &c.mv_class0_fr[i][j]);
        }
        adapt_probs(&MV_FR_TREE, &mut p.mv_fr[i], &c.mv_fr[i]);
        if allow_hp {
            adapt_prob(&mut p.mv_class0_hp[i], &c.mv_class0_hp[i]);
            adapt_prob(&mut p.mv_hp[i], &c.mv_hp[i]);
        }
    }
}
