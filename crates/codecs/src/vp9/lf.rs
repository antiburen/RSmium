//! Filtro de bucle de VP9 (seccion 8.8).

use super::decode::{BLOCK_8X8, MiInfo, NEARESTMV, NEARMV, NEWMV, uv_tx_size};
use super::frame::Frame;
use super::tables as t;
use super::{Header, Persist, SEG_LVL_ALT_L};

const MAX_LOOP_FILTER: i32 = 63;
const BLOCK_16X16: u8 = 6;

/// `LvlLookup[segmento][referencia][tipo de modo]` (8.8.1).
fn lvl_lookup(h: &Header, p: &Persist) -> [[[u8; 2]; 4]; 8] {
    let mut out = [[[0u8; 2]; 4]; 8];
    let n_shift = h.lf_level >> 5;
    for (seg, lv) in out.iter_mut().enumerate() {
        let mut lvl_seg = h.lf_level;
        if h.seg_enabled && p.feature_enabled[seg][SEG_LVL_ALT_L] {
            let d = p.feature_data[seg][SEG_LVL_ALT_L];
            lvl_seg = if p.seg_abs_delta { d } else { d + h.lf_level };
            lvl_seg = lvl_seg.clamp(0, MAX_LOOP_FILTER);
        }
        if !p.lf_delta_enabled {
            *lv = [[lvl_seg as u8; 2]; 4];
        } else {
            let intra = lvl_seg + (p.lf_ref_deltas[0] << n_shift);
            lv[0] = [intra.clamp(0, MAX_LOOP_FILTER) as u8; 2];
            for rf in 1..4 {
                for mode in 0..2 {
                    let v = lvl_seg + (p.lf_ref_deltas[rf] << n_shift) + (p.lf_mode_deltas[mode] << n_shift);
                    lv[rf][mode] = v.clamp(0, MAX_LOOP_FILTER) as u8;
                }
            }
        }
    }
    out
}

pub(crate) fn loop_filter(h: &Header, p: &Persist, mi: &[MiInfo], frame: &mut Frame, _threads: usize) {
    let lvl = lvl_lookup(h, p);
    let mi_cols = (h.width + 7) >> 3;
    let mi_rows = (h.height + 7) >> 3;
    let (ssx, ssy) = (frame.ss_x, frame.ss_y);
    let sharp = h.lf_sharpness;
    let shift = if sharp > 4 {
        2
    } else if sharp > 0 {
        1
    } else {
        0
    };
    for row in (0..mi_rows).step_by(8) {
        for col in (0..mi_cols).step_by(8) {
            for plane in 0..3 {
                for pass in 0..2 {
                    let (sub_x, sub_y) = if plane > 0 { (ssx, ssy) } else { (0, 0) };
                    let (dx, dy, sub, edge_len) = if pass == 0 { (1isize, 0isize, sub_x, 64 >> sub_y) } else { (0, 1, sub_y, 64 >> sub_x) };
                    let pl = &mut frame.planes[plane];
                    for edge in 0..(16usize >> sub) {
                        for i in 0..edge_len {
                            let (x, y) = if pass == 0 {
                                (col * 8 + edge * (4 << sub_x), row * 8 + (i << sub_y))
                            } else {
                                (col * 8 + (i << sub_x), row * 8 + edge * (4 << sub_y))
                            };
                            if x >= 8 * mi_cols || y >= 8 * mi_rows || (pass == 0 && x == 0) || (pass == 1 && y == 0) {
                                continue;
                            }
                            let loop_col = ((x >> 3) >> sub_x) << sub_x;
                            let loop_row = ((y >> 3) >> sub_y) << sub_y;
                            let m = &mi[loop_row * mi_cols + loop_col];
                            let tx_sz = if plane > 0 { uv_tx_size(m.size, m.tx_size, ssx, ssy) } else { usize::from(m.tx_size) };
                            let sb_size = if sub == 0 { m.size } else { m.size.max(BLOCK_16X16) };
                            let is_intra = m.ref_frame[0] <= 0;
                            let is_block_edge = if pass == 0 {
                                x % (8 * usize::from(t::NUM_8X8_WIDE[usize::from(sb_size)])) == 0
                            } else {
                                y % (8 * usize::from(t::NUM_8X8_HIGH[usize::from(sb_size)])) == 0
                            };
                            let is_tx_edge = if pass == 1 && sub_x == 1 && mi_cols & 1 == 1 && edge & 1 == 1 && (x + 8) >= mi_cols * 8 {
                                false
                            } else {
                                edge % (1 << tx_sz) == 0
                            };
                            let is32 = edge % 8 == 0;
                            let apply = is_block_edge || (is_tx_edge && (is_intra || !m.skip));
                            if !apply {
                                continue;
                            }
                            // Tamano del filtro (8.8.3).
                            let base = if tx_sz == 0 && is32 { 1 } else { tx_sz.min(2) };
                            let at_last_col = pass == 0 && sub_x == 1 && (x >> 3) == mi_cols - 1;
                            let at_last_row = pass == 1 && sub_y == 1 && (y >> 3) == mi_rows - 1;
                            let filter_size = if base == 2 && (at_last_col || at_last_row) { 1 } else { base };
                            // Fuerza (8.8.4).
                            let mode_type = usize::from(m.y_mode == NEARESTMV || m.y_mode == NEARMV || m.y_mode == NEWMV);
                            let level = i32::from(lvl[usize::from(m.seg_id)][m.ref_frame[0].max(0) as usize][mode_type]);
                            if level == 0 {
                                continue;
                            }
                            let limit = if sharp > 0 { (level >> shift).clamp(1, 9 - sharp) } else { (level >> shift).max(1) };
                            let blimit = 2 * (level + 2) + limit;
                            let thresh = level >> 4;
                            filter_sample(pl, x >> sub_x, y >> sub_y, dx, dy, filter_size, limit, blimit, thresh);
                        }
                    }
                }
            }
        }
    }
    let _ = BLOCK_8X8;
}

#[allow(clippy::too_many_arguments)]
fn filter_sample(p: &mut super::frame::Plane, x: usize, y: usize, dx: isize, dy: isize, filter_size: usize, limit: i32, blimit: i32, thresh: i32) {
    let stride = p.stride as isize;
    let center = (y as isize) * stride + x as isize;
    let step = dy * stride + dx;
    let len = p.data.len() as isize;
    let px = |k: isize| -> i32 {
        let o = center + k * step;
        if o >= 0 && o < len { i32::from(p.data[o as usize]) } else { 0 }
    };
    // q[k] = px(k), p[k] = px(-k-1)
    let q: [i32; 8] = std::array::from_fn(|k| px(k as isize));
    let pp: [i32; 8] = std::array::from_fn(|k| px(-(k as isize) - 1));
    let hev = (pp[1] - pp[0]).abs() > thresh || (q[1] - q[0]).abs() > thresh;
    let mask = (pp[3] - pp[2]).abs() > limit
        || (pp[2] - pp[1]).abs() > limit
        || (pp[1] - pp[0]).abs() > limit
        || (q[1] - q[0]).abs() > limit
        || (q[2] - q[1]).abs() > limit
        || (q[3] - q[2]).abs() > limit
        || (pp[0] - q[0]).abs() * 2 + (pp[1] - q[1]).abs() / 2 > blimit;
    if mask {
        return;
    }
    let flat = filter_size >= 1 && (1..4).all(|k| (pp[k] - pp[0]).abs() <= 1 && (q[k] - q[0]).abs() <= 1);
    let flat2 = filter_size >= 2 && (4..8).all(|k| (pp[k] - pp[0]).abs() <= 1 && (q[k] - q[0]).abs() <= 1);
    let mut set = |k: isize, v: i32| {
        let o = center + k * step;
        if o >= 0 && o < len {
            p.data[o as usize] = v as u8;
        }
    };
    if filter_size == 0 || !flat {
        let c = |v: i32| v.clamp(-128, 127);
        let ps1 = pp[1] - 128;
        let ps0 = pp[0] - 128;
        let qs0 = q[0] - 128;
        let qs1 = q[1] - 128;
        let mut filter = if hev { c(ps1 - qs1) } else { 0 };
        filter = c(filter + 3 * (qs0 - ps0));
        let f1 = c(filter + 4) >> 3;
        let f2 = c(filter + 3) >> 3;
        set(0, c(qs0 - f1) + 128);
        set(-1, c(ps0 + f2) + 128);
        if !hev {
            let f = (f1 + 1) >> 1;
            set(1, c(qs1 - f) + 128);
            set(-2, c(ps1 + f) + 128);
        }
    } else {
        let log2 = if filter_size == 1 || !flat2 { 3 } else { 4 };
        let n = (1isize << (log2 - 1)) - 1;
        let at = |k: isize| if k >= 0 { q[k as usize] } else { pp[(-k - 1) as usize] };
        let mut out = [0i32; 16];
        for i in -n..n {
            let mut tsum = at(i);
            for j in -n..=n {
                let pos = (i + j).clamp(-(n + 1), n);
                tsum += at(pos);
            }
            out[(i + n) as usize] = (tsum + (1 << (log2 - 1))) >> log2;
        }
        for i in -n..n {
            set(i, out[(i + n) as usize]);
        }
    }
}
