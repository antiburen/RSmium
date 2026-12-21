//! Filtro de bucle de VP9 (seccion 8.8).

use super::decode::{MiInfo, NEARESTMV, NEARMV, NEWMV, uv_tx_size};
use super::frame::Frame;
use super::tables as t;
use super::{Header, Persist, SEG_LVL_ALT_L};
use crate::dsp::kernels::{loop_filter_cols, loop_filter_lanes, loop_filter_rows};
use crate::dsp::lf16::{Half, lf_cols_strip, lf_cols16, lf_rows16};
use rsm_arch::simd::{Avx2, Ssse3};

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

/// Parametros de un tramo de borde: 8 muestras seguidas con el mismo bloque.
#[derive(Clone, Copy)]
pub(crate) struct Seg {
    pub size: usize,
    pub limit: i16,
    pub blimit: i16,
    pub thresh: i16,
}

/// Lo que el filtro necesita de cada bloque de 8x8, calculado una vez por fotograma.
#[derive(Clone, Copy, Default)]
struct LfInfo {
    level: u8,
    /// Transformada de luma y de croma.
    tx: [u8; 2],
    /// Sin residuo e inter: solo se filtran sus bordes de bloque.
    skip_inter: bool,
    /// Ancho y alto del bloque en unidades de 8 (para luma y, con minimo 16x16, para croma).
    w8: [u8; 2],
    h8: [u8; 2],
}

/// Filtro de bucle de un fotograma, de fila en fila de superbloques: se puede llamar en cuanto
/// la fila esta decodificada y la siguiente ya no necesita sus muestras sin filtrar.
pub(crate) struct LoopFilter {
    lvl: [[[u8; 2]; 4]; 8],
    /// Umbrales por nivel (8.8.4).
    limits: [(i16, i16, i16); 64],
    mi_cols: usize,
    mi_rows: usize,
    simd: Option<Ssse3>,
    avx2: Option<Avx2>,
    /// `LfInfo` de las filas de bloques de 8x8 de la fila de superbloques en curso.
    info: Vec<LfInfo>,
}

impl LoopFilter {
    pub(crate) fn new(h: &Header, p: &Persist) -> LoopFilter {
        let sharp = h.lf_sharpness;
        let shift = if sharp > 4 {
            2
        } else if sharp > 0 {
            1
        } else {
            0
        };
        let mi_cols = (h.width + 7) >> 3;
        LoopFilter {
            lvl: lvl_lookup(h, p),
            limits: std::array::from_fn(|level| {
                let level = level as i32;
                let limit = if sharp > 0 { (level >> shift).clamp(1, 9 - sharp) } else { (level >> shift).max(1) };
                (limit as i16, (2 * (level + 2) + limit) as i16, (level >> 4) as i16)
            }),
            mi_cols,
            mi_rows: (h.height + 7) >> 3,
            simd: Ssse3::detect(),
            avx2: Avx2::detect(),
            info: Vec::with_capacity(8 * mi_cols),
        }
    }

    /// Filtra la fila de superbloques que empieza en la fila de bloques `row` (multiplo de 8).
    pub(crate) fn filter_row(&mut self, mi: &[MiInfo], frame: &mut Frame, row: usize) {
        let (mi_cols, mi_rows) = (self.mi_cols, self.mi_rows);
        let (ssx, ssy) = (frame.ss_x, frame.ss_y);
        let rows = row..(row + 8).min(mi_rows);
        let Some(src) = mi.get(rows.start * mi_cols..rows.end * mi_cols) else { return };
        let lvl = &self.lvl;
        self.info.clear();
        self.info.extend(src.iter().map(|m| {
            let mode_type = usize::from(m.y_mode == NEARESTMV || m.y_mode == NEARMV || m.y_mode == NEWMV);
            let s = usize::from(m.size);
            let s16 = usize::from(m.size.max(BLOCK_16X16));
            LfInfo {
                level: lvl[usize::from(m.seg_id) & 7][m.ref_frame[0].clamp(0, 3) as usize][mode_type],
                tx: [m.tx_size, uv_tx_size(m.size, m.tx_size, ssx, ssy) as u8],
                skip_inter: m.skip && m.ref_frame[0] > 0,
                w8: [t::NUM_8X8_WIDE[s], t::NUM_8X8_WIDE[s16]],
                h8: [t::NUM_8X8_HIGH[s], t::NUM_8X8_HIGH[s16]],
            }
        }));
        let info = &self.info[..];
        let limits = &self.limits;
        let (simd, avx2) = (self.simd, self.avx2);
        // Mismo orden que la especificacion (superbloque, plano, pasada, borde); dentro de un
        // borde los tramos de 8 muestras son independientes.
        for col in (0..mi_cols).step_by(8) {
            for plane in 0..3 {
                let (sub_x, sub_y) = if plane > 0 { (ssx, ssy) } else { (0, 0) };
                let pi = usize::from(plane > 0);
                for pass in 0..2 {
                    // `sub_e`: submuestreo a traves del borde; `sub_s`: a lo largo.
                    let (sub_e, sub_s) = if pass == 0 { (sub_x, sub_y) } else { (sub_y, sub_x) };
                    let n_edges = 16 >> sub_e;
                    let n_segs = 8 >> sub_s;
                    let tab = edge_table(info, row, col, pass, (sub_x, sub_y), pi, (mi_cols, mi_rows));
                    let pl = &mut frame.planes[plane];
                    // Posicion en el plano del tramo `s` del borde `e`.
                    let (bx, by) = ((col * 8) >> sub_x, (row * 8) >> sub_y);
                    if pass == 0
                        && let Some(a) = avx2
                        && n_segs % 2 == 0
                    {
                        // Bordes verticales por tiras de 16 filas: con muchos bordes, trasponer la
                        // tira una vez sale mas barato que trasponer cada borde.
                        for pair in 0..n_segs / 2 {
                            let s0 = 2 * pair;
                            let mut edges = [(0usize, [Half::default(); 2]); 16];
                            let (mut n, mut whole) = (0, true);
                            for e in 0..n_edges {
                                let (v0, v1) = (tab[e][s0], tab[e][s0 + 1]);
                                if v0 | v1 == 0 {
                                    continue;
                                }
                                whole &= (v0 == 0 || v0 >> 8 == 8) && (v1 == 0 || v1 >> 8 == 8);
                                edges[n] = (4 * e, [half(v0, limits), half(v1, limits)]);
                                n += 1;
                            }
                            let q0 = (by + 8 * s0) * pl.stride + bx;
                            if whole && n * 4 >= n_edges + 8 && lf_cols_strip(a, &mut pl.data, q0, pl.stride, 4 * n_edges, &edges[..n]) {
                                continue;
                            }
                            for e in 0..n_edges {
                                let segs = &tab[e][s0..s0 + 2];
                                if segs[0] | segs[1] != 0 {
                                    filter_edge(pl, segs, |s| (bx + 4 * e, by + 8 * (s0 + s)), true, limits, simd, avx2);
                                }
                            }
                        }
                        continue;
                    }
                    for (e, segs) in tab.iter().enumerate().take(n_edges) {
                        if segs[..n_segs].iter().all(|&v| v == 0) {
                            continue;
                        }
                        let at = |s: usize| if pass == 0 { (bx + 4 * e, by + 8 * s) } else { (bx + 8 * s, by + 4 * e) };
                        filter_edge(pl, &segs[..n_segs], at, pass == 0, limits, simd, avx2);
                    }
                }
            }
        }
    }
}

/// Que filtrar en cada tramo de 8 muestras de una pasada de un plano de un superbloque:
/// `tab[borde][tramo]` (bordes de 4 en 4 muestras del plano) con el tamano del filtro mas uno
/// en los bits 0-1 (0: nada), el nivel en los 2-7 y las muestras validas del tramo en los 8-11.
/// Cada bloque de 8x8 del plano decide su borde de la izquierda (o de arriba) y el interior de
/// 4 muestras con una sola consulta: los dos caen en el mismo bloque.
fn edge_table(
    info: &[LfInfo],
    row: usize,
    col: usize,
    pass: usize,
    (sub_x, sub_y): (usize, usize),
    pi: usize,
    (mi_cols, mi_rows): (usize, usize),
) -> [[u16; 8]; 16] {
    let mut tab = [[0u16; 8]; 16];
    let sub_e = if pass == 0 { sub_x } else { sub_y };
    let n_units = 8 >> sub_e;
    let n_segs = if pass == 0 { 8 >> sub_y } else { 8 >> sub_x };
    let si = usize::from(sub_e != 0);
    let entry = |size: usize, level: u8, valid: usize| (size as u16 + 1) | (u16::from(level) << 2) | ((valid as u16) << 8);
    for s in 0..n_segs {
        for u in 0..n_units {
            // Esquina en luma del bloque de 8x8 del plano: borde par `2u` y tramo `s`.
            let (x, y) =
                if pass == 0 { (col * 8 + u * (8 << sub_x), row * 8 + s * (8 << sub_y)) } else { (col * 8 + s * (8 << sub_x), row * 8 + u * (8 << sub_y)) };
            if x >= 8 * mi_cols || y >= 8 * mi_rows {
                continue;
            }
            let loop_col = ((x >> 3) >> sub_x) << sub_x;
            let loop_row = ((y >> 3) >> sub_y) << sub_y;
            let Some(m) = info.get((loop_row - row) * mi_cols + loop_col) else { continue };
            if m.level == 0 {
                continue;
            }
            let tx_sz = usize::from(m.tx[pi]);
            // Muestras validas del tramo (las de fuera del fotograma decodificado no).
            let valid = if pass == 0 { ((8 * mi_rows - y + (1 << sub_y) - 1) >> sub_y).min(8) } else { ((8 * mi_cols - x + (1 << sub_x) - 1) >> sub_x).min(8) };
            let e = 2 * u;
            if (pass == 0 && x > 0) || (pass == 1 && y > 0) {
                // Bloques y transformadas miden potencias de dos: mascaras en vez de divisiones.
                let is_block_edge = if pass == 0 { x & (8 * usize::from(m.w8[si]) - 1) == 0 } else { y & (8 * usize::from(m.h8[si]) - 1) == 0 };
                let is_tx_edge = e & ((1 << tx_sz) - 1) == 0;
                if is_block_edge || (is_tx_edge && !m.skip_inter) {
                    // Tamano del filtro (8.8.3).
                    let base = if tx_sz == 0 && e % 8 == 0 { 1 } else { tx_sz.min(2) };
                    let at_last_col = pass == 0 && sub_x == 1 && (x >> 3) == mi_cols - 1;
                    let at_last_row = pass == 1 && sub_y == 1 && (y >> 3) == mi_rows - 1;
                    let size = if base == 2 && (at_last_col || at_last_row) { 1 } else { base };
                    tab[e][s] = entry(size, m.level, valid);
                }
            }
            // Borde impar, 4 muestras del plano mas alla: nunca es borde de bloque (los bloques
            // miden 8 o mas) y solo es de transformada con 4x4; su filtro es siempre el de 4.
            let (x1, y1) = if pass == 0 { (x + (4 << sub_x), y) } else { (x, y + (4 << sub_y)) };
            if tx_sz == 0 && !m.skip_inter && x1 < 8 * mi_cols && y1 < 8 * mi_rows {
                // Excepcion de la especificacion: croma con columnas de bloques impares.
                let odd_chroma_end = pass == 1 && sub_x == 1 && mi_cols & 1 == 1 && (x1 + 8) >= mi_cols * 8;
                if !odd_chroma_end {
                    tab[e + 1][s] = entry(0, m.level, valid);
                }
            }
        }
    }
    tab
}

/// Parametros de un tramo de `edge_table` para los nucleos de 16 carriles.
fn half(v: u16, limits: &[(i16, i16, i16); 64]) -> Half {
    let (limit, blimit, thresh) = limits[usize::from((v >> 2) & 63)];
    Half { on: v != 0, size: (v & 3).saturating_sub(1) as u8, limit: limit as u8, blimit: blimit as u8, thresh: thresh as u8 }
}

/// Filtra los tramos de un borde (vertical con `across_x`) segun su `edge_table`, de dos en dos
/// con AVX2 cuando estan enteros; `at(s)` es la posicion del tramo `s` en el plano.
fn filter_edge(
    p: &mut super::frame::Plane,
    segs: &[u16],
    at: impl Fn(usize) -> (usize, usize),
    across_x: bool,
    limits: &[(i16, i16, i16); 64],
    simd: Option<Ssse3>,
    avx2: Option<Avx2>,
) {
    let seg = |v: u16| {
        let (limit, blimit, thresh) = limits[usize::from((v >> 2) & 63)];
        Seg { size: usize::from(v & 3).saturating_sub(1), limit, blimit, thresh }
    };
    let valid = |v: u16| usize::from(v >> 8);
    let half = |v: u16| half(v, limits);
    let mut i = 0;
    while i < segs.len() {
        if let Some(a) = avx2
            && i + 1 < segs.len()
            && (segs[i] | segs[i + 1]) != 0
            && (segs[i] == 0 || valid(segs[i]) == 8)
            && (segs[i + 1] == 0 || valid(segs[i + 1]) == 8)
        {
            let (x, y) = at(i);
            let halves = [half(segs[i]), half(segs[i + 1])];
            let done = y
                .checked_mul(p.stride)
                .and_then(|o| o.checked_add(x))
                .is_some_and(|q0| if across_x { lf_cols16(a, &mut p.data, q0, p.stride, &halves) } else { lf_rows16(a, &mut p.data, q0, p.stride, &halves) });
            if done {
                i += 2;
                continue;
            }
        }
        if segs[i] != 0 {
            let (x, y) = at(i);
            filter_segment(p, x, y, across_x, seg(segs[i]), valid(segs[i]), simd);
        }
        i += 1;
    }
}

/// Filtra `n` muestras de un borde: vertical (`across_x`, el borde esta a la izquierda de `x`
/// y las muestras bajan desde `y`) u horizontal (el borde esta encima de `y`).
fn filter_segment(p: &mut super::frame::Plane, x: usize, y: usize, across_x: bool, sg: Seg, n: usize, simd: Option<Ssse3>) {
    let stride = p.stride;
    if let (Some(t), 8) = (simd, n) {
        let q0 = y * stride + x;
        let done = if across_x {
            loop_filter_cols(t, &mut p.data, q0, stride, sg.size, sg.limit, sg.blimit, sg.thresh)
        } else {
            loop_filter_rows(t, &mut p.data, q0, stride, sg.size, sg.limit, sg.blimit, sg.thresh)
        };
        if done {
            return;
        }
    }
    let (k0, k1) = if sg.size == 2 { (0, 16) } else { (4, 12) };
    // Posicion de la muestra k (0..16, la 8 es q0) del carril c.
    let at = |k: usize, c: usize| if across_x { (y + c) * stride + x + k - 8 } else { (y + k - 8) * stride + x + c };
    if (across_x && x < 8 - k0) || (!across_x && y < 8 - k0) || at(k1 - 1, n.max(1) - 1) >= p.data.len() {
        return;
    }
    let mut v = [[0i16; 8]; 16];
    for k in k0..k1 {
        for c in 0..n {
            v[k][c] = i16::from(p.data[at(k, c)]);
        }
    }
    let changed = match simd {
        Some(t) => {
            loop_filter_lanes(t, &mut v, sg.size, sg.limit, sg.blimit, sg.thresh);
            if sg.size == 2 { (1, 15) } else { (5, 11) }
        }
        None => filter_lanes(&mut v, sg),
    };
    for k in changed.0..changed.1 {
        for c in 0..n {
            p.data[at(k, c)] = v[k][c] as u8;
        }
    }
}

/// Filtro de 8 carriles a la vez (8.8.5): `v[k][c]`, con `p_j = v[7 - j]` y `q_j = v[8 + j]`.
/// Devuelve el intervalo de `k` que puede haber cambiado.
pub(crate) fn filter_lanes(v: &mut [[i16; 8]; 16], sg: Seg) -> (usize, usize) {
    let ad = |a: i16, b: i16| (a - b).abs();
    let mut filt = [false; 8];
    let mut hev = [false; 8];
    let mut flat = [false; 8];
    let mut flat2 = [false; 8];
    for c in 0..8 {
        let p = |j: usize| v[7 - j][c];
        let q = |j: usize| v[8 + j][c];
        hev[c] = ad(p(1), p(0)) > sg.thresh || ad(q(1), q(0)) > sg.thresh;
        let exceed = ad(p(3), p(2)) > sg.limit
            || ad(p(2), p(1)) > sg.limit
            || ad(p(1), p(0)) > sg.limit
            || ad(q(1), q(0)) > sg.limit
            || ad(q(2), q(1)) > sg.limit
            || ad(q(3), q(2)) > sg.limit
            || ad(p(0), q(0)) * 2 + ad(p(1), q(1)) / 2 > sg.blimit;
        filt[c] = !exceed;
        flat[c] = sg.size >= 1 && (1..4).all(|k| ad(p(k), p(0)) <= 1 && ad(q(k), q(0)) <= 1);
        flat2[c] = sg.size >= 2 && (4..8).all(|k| ad(p(k), p(0)) <= 1 && ad(q(k), q(0)) <= 1);
    }
    let src = *v;
    let at = |k: isize, c: usize| src[(k + 8) as usize][c];
    for c in 0..8 {
        if !filt[c] {
            continue;
        }
        if sg.size == 0 || !flat[c] {
            let cl = |x: i16| x.clamp(-128, 127);
            let ps1 = at(-2, c) - 128;
            let ps0 = at(-1, c) - 128;
            let qs0 = at(0, c) - 128;
            let qs1 = at(1, c) - 128;
            let mut f = if hev[c] { cl(ps1 - qs1) } else { 0 };
            f = cl(f + 3 * (qs0 - ps0));
            let f1 = cl(f + 4) >> 3;
            let f2 = cl(f + 3) >> 3;
            v[8][c] = cl(qs0 - f1) + 128;
            v[7][c] = cl(ps0 + f2) + 128;
            if !hev[c] {
                let f = (f1 + 1) >> 1;
                v[9][c] = cl(qs1 - f) + 128;
                v[6][c] = cl(ps1 + f) + 128;
            }
        } else {
            let (log2, n): (u32, isize) = if sg.size == 1 || !flat2[c] { (3, 3) } else { (4, 7) };
            for i in -n..n {
                let mut sum = i32::from(at(i, c));
                for j in -n..=n {
                    sum += i32::from(at((i + j).clamp(-(n + 1), n), c));
                }
                v[(i + 8) as usize][c] = ((sum + (1 << (log2 - 1))) >> log2) as i16;
            }
        }
    }
    if sg.size == 2 { (1, 15) } else { (5, 11) }
}
