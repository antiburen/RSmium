//! Un granulo de un canal de la capa III: factores de escala, Huffman, cuantizacion inversa,
//! estereo, reordenacion, antialias e IMDCT (ISO/IEC 11172-3, 2.4.3.4, y 13818-3 para MPEG-2).
use super::bits::Bits;
use super::huffman;
use super::tables::{ALIAS_CI, LINBITS, LONG_WIDTHS, MIXED_LONG, MIXED_SHORT, NR_OF_SFB, PRETAB, SHORT_WIDTHS, SLEN};
use super::{GRANULE, Granule, Header, Version};
use std::f64::consts::PI;
use std::sync::OnceLock;

/// Factores de escala de un granulo y un canal.
#[derive(Clone, Copy, Default)]
pub(super) struct Scalefactors {
    pub(super) l: [u8; 22],
    pub(super) s: [[u8; 3]; 13],
    /// `preflag` (de la informacion lateral en MPEG-1; de `scalefac_compress` en MPEG-2).
    pub(super) preflag: bool,
    /// `intensity_scale` de MPEG-2 (canal derecho con estereo intensidad).
    pub(super) intensity_scale: bool,
}

/// Donde empieza cada banda en la disposicion de un granulo (sin memoria dinamica: se rehace en
/// cada granulo).
pub(super) struct Layout {
    /// Bandas largas: inicio y fin.
    long: [(u16, u16); 22],
    n_long: usize,
    /// Bandas cortas: indice de banda, inicio (en el orden antes de reordenar: tres ventanas
    /// seguidas) y ancho por ventana.
    short: [(u8, u16, u16); 13],
    n_short: usize,
    /// Fin de las primeras bandas en el orden del flujo (largas, y cada corta tres veces), para
    /// las regiones de Huffman: `ends[k]` es donde acaban las `k + 1` primeras.
    ends: [u16; 39],
    n_ends: usize,
}

impl Layout {
    pub(super) fn new(ri: usize, g: &Granule) -> Layout {
        let (lw, sw, first_short): (&[u8], &[u8], usize) = match (g.block_type, g.mixed_block) {
            (2, false) => (&[], &SHORT_WIDTHS[ri], 0),
            (2, true) => (MIXED_LONG[ri], MIXED_SHORT[ri], 13 - MIXED_SHORT[ri].len()),
            _ => (&LONG_WIDTHS[ri], &[], 13),
        };
        let mut l = Layout { long: [(0, 0); 22], n_long: 0, short: [(0, 0, 0); 13], n_short: 0, ends: [0; 39], n_ends: 0 };
        let mut at = 0u16;
        for &w in lw {
            l.long[l.n_long] = (at, at + u16::from(w));
            l.n_long += 1;
            at += u16::from(w);
            l.ends[l.n_ends] = at;
            l.n_ends += 1;
        }
        for (k, &w) in sw.iter().enumerate() {
            l.short[l.n_short] = ((first_short + k) as u8, at, u16::from(w));
            l.n_short += 1;
            for _ in 0..3 {
                at += u16::from(w);
                l.ends[l.n_ends] = at;
                l.n_ends += 1;
            }
        }
        l
    }

    /// Bandas largas: `(inicio, fin)`.
    pub(super) fn long(&self) -> impl DoubleEndedIterator<Item = (usize, usize)> + ExactSizeIterator + Clone + '_ {
        self.long[..self.n_long].iter().map(|&(a, b)| (usize::from(a), usize::from(b)))
    }

    /// Bandas cortas: `(banda, inicio, ancho por ventana)`.
    pub(super) fn short(&self) -> impl DoubleEndedIterator<Item = (usize, usize, usize)> + ExactSizeIterator + Clone + '_ {
        self.short[..self.n_short].iter().map(|&(k, s, w)| (usize::from(k), usize::from(s), usize::from(w)))
    }

    /// Donde acaban las `n` primeras bandas del flujo (todas si hay menos).
    pub(super) fn end_of(&self, n: usize) -> usize {
        match n {
            0 => 0,
            _ => usize::from(self.ends[n.min(self.n_ends) - 1]),
        }
    }
}

/// Lee los factores de escala (MPEG-1). `prev`: los del granulo 0, para `scfsi` en el 1.
pub(super) fn scalefactors_v1(r: &mut Bits, g: &Granule, scfsi: &[bool; 4], gr: usize, prev: &Scalefactors) -> Scalefactors {
    let (slen1, slen2) = SLEN[(g.scalefac_compress & 15) as usize];
    let (slen1, slen2) = (u32::from(slen1), u32::from(slen2));
    let mut s = Scalefactors { preflag: g.preflag, ..Scalefactors::default() };
    if g.block_type == 2 {
        let first = if g.mixed_block {
            for l in &mut s.l[..8] {
                *l = r.read(slen1) as u8;
            }
            3
        } else {
            0
        };
        for (sfb, band) in s.s.iter_mut().enumerate().take(12).skip(first) {
            let n = if sfb < 6 { slen1 } else { slen2 };
            for v in band {
                *v = r.read(n) as u8;
            }
        }
    } else {
        const GROUPS: [(usize, usize); 4] = [(0, 6), (6, 11), (11, 16), (16, 21)];
        for (k, &(a, b)) in GROUPS.iter().enumerate() {
            let n = if k < 2 { slen1 } else { slen2 };
            for sfb in a..b {
                s.l[sfb] = if gr == 1 && scfsi[k] { prev.l[sfb] } else { r.read(n) as u8 };
            }
        }
    }
    s
}

/// `slen` de las cuatro particiones, fila de `NR_OF_SFB` y `preflag` de MPEG-2 (13818-3,
/// 2.4.3.2) segun `scalefac_compress`; `intensity` en el canal derecho con estereo intensidad.
pub(super) fn lsf_slen(sfc: usize, intensity: bool) -> ([usize; 4], usize, bool) {
    if !intensity {
        if sfc < 400 {
            ([(sfc >> 4) / 5, (sfc >> 4) % 5, (sfc & 15) >> 2, sfc & 3], 0, false)
        } else if sfc < 500 {
            let c = sfc - 400;
            ([(c >> 2) / 5, (c >> 2) % 5, c & 3, 0], 1, false)
        } else {
            let c = sfc - 500;
            ([c / 3, c % 3, 0, 0], 2, true)
        }
    } else {
        let c = sfc >> 1;
        if c < 180 {
            ([c / 36, (c % 36) / 6, (c % 36) % 6, 0], 3, false)
        } else if c < 244 {
            let c = c - 180;
            ([(c % 64) >> 4, (c % 16) >> 2, c & 3, 0], 4, false)
        } else {
            let c = c - 244;
            ([c / 3, c % 3, 0, 0], 5, false)
        }
    }
}

/// Tipo de bloque para `NR_OF_SFB`: largo 0, corto 1, mixto 2.
pub(super) fn block_kind(g: &Granule) -> usize {
    match (g.block_type, g.mixed_block) {
        (2, false) => 1,
        (2, true) => 2,
        _ => 0,
    }
}

/// Lee los factores de escala de MPEG-2 (13818-3, 2.4.3.2): `intensity` si es el canal derecho
/// con estereo intensidad.
pub(super) fn scalefactors_v2(r: &mut Bits, g: &Granule, ri: usize, intensity: bool) -> Scalefactors {
    let sfc = g.scalefac_compress as usize;
    let (slen, row, preflag) = lsf_slen(sfc, intensity);
    let kind = block_kind(g);
    let counts = NR_OF_SFB[row][kind];
    let mut s = Scalefactors { preflag, intensity_scale: intensity && sfc & 1 == 1, ..Scalefactors::default() };
    // Huecos en el orden del flujo: largas, y cortas por banda y ventana.
    let mut slot = 0usize;
    let long_slots = match kind {
        0 => 21,
        2 => MIXED_LONG[ri].len(),
        _ => 0,
    };
    let first_short = if kind == 2 { 13 - MIXED_SHORT[ri].len() } else { 0 };
    for (p, &n) in counts.iter().enumerate() {
        let bits = slen[p].min(5) as u32;
        for _ in 0..n {
            let v = r.read(bits) as u8;
            if slot < long_slots {
                s.l[slot] = v;
            } else {
                let k = slot - long_slots;
                let sfb = first_short + k / 3;
                if sfb < 13 {
                    s.s[sfb][k % 3] = v;
                }
            }
            slot += 1;
        }
    }
    s
}

/// Huffman de un granulo: los valores cuantizados en `is`; da cuantas lineas pueden no ser 0.
/// Lee hasta `end` (en bits del lector).
pub(super) fn huffman(r: &mut Bits, g: &Granule, layout: &Layout, end: usize, is: &mut [i32; GRANULE]) -> usize {
    is.fill(0);
    let big = (g.big_values as usize * 2).min(GRANULE);
    let r1 = layout.end_of(g.region0_count as usize + 1).min(big);
    // Con conmutacion de ventana no hay region 2: la 1 llega hasta el final. Si las regiones
    // pasan de las bandas que hay, acaban en la ultima (como Chrome; Media Foundation lee de mas).
    let r2 = if g.block_type != 0 { big } else { layout.end_of(g.region0_count as usize + g.region1_count as usize + 2).min(big) };
    let tables = huffman::pairs();
    let mut i = 0;
    for (region_end, sel) in [(r1, 0), (r2, 1), (big, 2)] {
        let t = g.table_select[sel] as usize;
        let lin = u32::from(LINBITS[t]);
        match &tables[t] {
            None => {
                // Tabla 0: todo ceros (y 4 y 14, que no existen, las rechaza la informacion lateral).
                i = region_end.max(i);
            }
            Some(lut) => {
                while i < region_end {
                    let v = lut.decode(r);
                    let (mut x, mut y) = (i32::from(v >> 4), i32::from(v & 15));
                    if x == 15 && lin > 0 {
                        x += r.read(lin) as i32;
                    }
                    if x != 0 && r.bit() == 1 {
                        x = -x;
                    }
                    if y == 15 && lin > 0 {
                        y += r.read(lin) as i32;
                    }
                    if y != 0 && r.bit() == 1 {
                        y = -y;
                    }
                    is[i] = x;
                    is[i + 1] = y;
                    i += 2;
                }
            }
        }
    }
    // Region de cuartetos hasta acabar los bits del granulo.
    let quad = huffman::quad_a();
    while i + 4 <= GRANULE && r.pos() < end {
        let v = if g.count1table_select { 15 - r.read(4) as u16 } else { quad.decode(r) };
        let mut q = [0i32; 4];
        for (k, item) in q.iter_mut().enumerate() {
            if v & (8 >> k) != 0 {
                *item = if r.bit() == 1 { -1 } else { 1 };
            }
        }
        if r.pos() > end {
            // El ultimo cuarteto se sale de los bits del granulo: no vale.
            break;
        }
        is[i..i + 4].copy_from_slice(&q);
        i += 4;
    }
    i
}

/// `|k|^(4/3)` de los valores que da Huffman (hasta 15 + 2^13 - 1).
fn pow43_table() -> &'static [f32] {
    static T: OnceLock<Vec<f32>> = OnceLock::new();
    T.get_or_init(|| (0..8207).map(|k| (k as f64).powf(4.0 / 3.0) as f32).collect())
}

/// `|v|^(4/3)` con signo.
#[inline]
fn pow43(t: &[f32], v: i32) -> f32 {
    let a = v.unsigned_abs() as usize;
    let m = t.get(a).copied().unwrap_or_else(|| (a as f64).powf(4.0 / 3.0) as f32);
    if v < 0 { -m } else { m }
}

/// `2^(e/4)`: la parte fraccionaria de una tabla de cuatro y la entera exacta.
fn exp2_q2(e: i32) -> f32 {
    const FRAC: [f64; 4] = [1.0, 1.189_207_115_002_721, std::f64::consts::SQRT_2, 1.681_792_830_507_429];
    (FRAC[(e & 3) as usize] * 2f64.powi(e >> 2)) as f32
}

#[cfg(test)]
pub(super) fn exp2_q2_matches_powf() {
    for e in -400..200 {
        assert_eq!(exp2_q2(e), (2f64).powf(f64::from(e) / 4.0) as f32, "{e}");
    }
}

/// Cuantizacion inversa de las `n` primeras lineas en `xr`.
pub(super) fn requantize(g: &Granule, sf: &Scalefactors, layout: &Layout, is: &[i32; GRANULE], n: usize, xr: &mut [f32; GRANULE]) {
    xr.fill(0.0);
    let t = pow43_table();
    let shift = if g.scalefac_scale { 2 } else { 1 };
    let global = g.global_gain as i32 - 210;
    for (sfb, (a, b)) in layout.long().enumerate() {
        let pre = if sf.preflag && (11..21).contains(&sfb) { i32::from(PRETAB[sfb - 11]) } else { 0 };
        let scf = i32::from(sf.l[sfb]);
        let gain = exp2_q2(global - 2 * shift * (scf + pre));
        for k in a..b.min(n) {
            xr[k] = pow43(t, is[k]) * gain;
        }
    }
    for (sfb, start, w) in layout.short() {
        for win in 0..3 {
            let scf = i32::from(sf.s[sfb][win]);
            let gain = exp2_q2(global - 8 * i32::from(g.subblock_gain[win]) - 2 * shift * scf);
            let a = start + win * w;
            for k in a..(a + w).min(n) {
                xr[k] = pow43(t, is[k]) * gain;
            }
        }
    }
}

/// Lineas de bloques cortos en el orden de las subbandas (cada una con sus tres ventanas
/// intercaladas: ventana `w`, linea `k` en `3 * k + w`).
pub(super) fn reorder(layout: &Layout, xr: &mut [f32; GRANULE]) {
    let Some((_, first, _)) = layout.short().next() else {
        return;
    };
    let mut tmp = [0f32; GRANULE];
    for (_, start, w) in layout.short() {
        // Posicion de la banda dentro de cada ventana.
        let base = (start - first) / 3 + first / 3;
        for win in 0..3 {
            for j in 0..w {
                let to = 3 * (base + j) + win;
                if to < GRANULE {
                    tmp[to] = xr[start + win * w + j];
                }
            }
        }
    }
    xr[first..].copy_from_slice(&tmp[first..]);
}

/// Antialias entre subbandas de bloques largos (en mixtos, solo entre las dos primeras).
pub(super) fn antialias(g: &Granule, xr: &mut [f32; GRANULE]) {
    let limit = match (g.block_type, g.mixed_block) {
        (2, false) => return,
        (2, true) => 2,
        _ => 32,
    };
    let (cs, ca) = alias();
    for sb in 1..limit {
        for i in 0..8 {
            let up = 18 * sb - 1 - i;
            let dn = 18 * sb + i;
            let (bu, bd) = (xr[up], xr[dn]);
            xr[up] = bu * cs[i] - bd * ca[i];
            xr[dn] = bd * cs[i] + bu * ca[i];
        }
    }
}

fn alias() -> &'static ([f32; 8], [f32; 8]) {
    static T: OnceLock<([f32; 8], [f32; 8])> = OnceLock::new();
    T.get_or_init(|| {
        let cs = ALIAS_CI.map(|c| (1.0 / (1.0 + c * c).sqrt()) as f32);
        let ca = ALIAS_CI.map(|c| (c / (1.0 + c * c).sqrt()) as f32);
        (cs, ca)
    })
}

/// Numero complejo para la DCT-IV rapida.
#[derive(Clone, Copy, Default)]
struct Cx {
    re: f32,
    im: f32,
}

impl Cx {
    fn new(re: f32, im: f32) -> Cx {
        Cx { re, im }
    }

    /// `e^(-i a)`.
    fn turn(a: f64) -> Cx {
        Cx::new(a.cos() as f32, -a.sin() as f32)
    }

    fn mul(self, o: Cx) -> Cx {
        Cx::new(self.re * o.re - self.im * o.im, self.re * o.im + self.im * o.re)
    }

    fn add(self, o: Cx) -> Cx {
        Cx::new(self.re + o.re, self.im + o.im)
    }

    fn sub(self, o: Cx) -> Cx {
        Cx::new(self.re - o.re, self.im - o.im)
    }
}

/// DFT de 3: `X[k] = sum x[n] e^(-2 pi i n k / 3)`.
fn dft3(a: Cx, b: Cx, c: Cx) -> [Cx; 3] {
    const S: f32 = 0.866_025_4;
    let sum = b.add(c);
    let mid = Cx::new(a.re - 0.5 * sum.re, a.im - 0.5 * sum.im);
    let d = b.sub(c);
    // -i (sqrt(3) / 2) (b - c)
    let rot = Cx::new(S * d.im, -S * d.re);
    [a.add(sum), mid.add(rot), mid.sub(rot)]
}

/// Giros de la DCT-IV de `2m` valores por una DFT de `m`: antes, `e^(-i pi (4n + 1) / 8m)`; despues,
/// `e^(-i pi k / 2m)`.
fn dct4_turns<const M: usize>() -> ([Cx; M], [Cx; M]) {
    let n = (2 * M) as f64;
    (std::array::from_fn(|j| Cx::turn(PI * (4 * j + 1) as f64 / (4.0 * n))), std::array::from_fn(|k| Cx::turn(PI * k as f64 / n)))
}

/// DCT-IV `y[n] = sum x[k] cos(pi (2n + 1)(2k + 1) / 8m)` de `2m` valores con una DFT compleja de
/// `m`: se juntan `x[2j]` y `x[2m-1-2j]` en un complejo, se gira, se transforma y se vuelve a girar.
fn dct4<const M: usize, const N: usize>(x: &[f32; N], pre: &[Cx; M], post: &[Cx; M], dft: impl Fn(&[Cx; M]) -> [Cx; M]) -> [f32; N] {
    let z: [Cx; M] = std::array::from_fn(|j| Cx::new(x[2 * j], x[N - 1 - 2 * j]).mul(pre[j]));
    let w = dft(&z);
    let mut y = [0f32; N];
    for k in 0..M {
        let v = w[k].mul(post[k]);
        y[2 * k] = v.re;
        y[N - 1 - 2 * k] = -v.im;
    }
    y
}

/// DFT de 9 como dos pasadas de DFT de 3 (`n = 3 n1 + n2`, `k = k1 + 3 k2`) con los giros entre
/// ellas.
fn dft9(z: &[Cx; 9], tw: &[Cx; 4]) -> [Cx; 9] {
    let mut a = [[Cx::default(); 3]; 3];
    for (n2, row) in a.iter_mut().enumerate() {
        *row = dft3(z[n2], z[3 + n2], z[6 + n2]);
    }
    // Giros W9^(n2 k1) con n2, k1 en 1..3: W^1, W^2, W^2, W^4.
    a[1][1] = a[1][1].mul(tw[0]);
    a[1][2] = a[1][2].mul(tw[1]);
    a[2][1] = a[2][1].mul(tw[2]);
    a[2][2] = a[2][2].mul(tw[3]);
    let mut out = [Cx::default(); 9];
    for k1 in 0..3 {
        let r = dft3(a[0][k1], a[1][k1], a[2][k1]);
        for (k2, v) in r.into_iter().enumerate() {
            out[k1 + 3 * k2] = v;
        }
    }
    out
}

/// Tablas de la IMDCT: giros de las DCT-IV de 18 y de 6, y las ventanas de los tipos de bloque 0,
/// 1 y 3 (36) y del corto (12).
struct Imdct {
    pre18: [Cx; 9],
    post18: [Cx; 9],
    tw9: [Cx; 4],
    pre6: [Cx; 3],
    post6: [Cx; 3],
    windows: [[f32; 36]; 4],
    short_window: [f32; 12],
}

fn imdct_tables() -> &'static Imdct {
    static T: OnceLock<Imdct> = OnceLock::new();
    T.get_or_init(|| {
        let sin36 = |i: usize| (PI / 36.0 * (i as f64 + 0.5)).sin() as f32;
        let sin12 = |i: usize| (PI / 12.0 * (i as f64 + 0.5)).sin() as f32;
        let mut windows = [[0f32; 36]; 4];
        for i in 0..36 {
            windows[0][i] = sin36(i);
            windows[1][i] = match i {
                0..18 => sin36(i),
                18..24 => 1.0,
                24..30 => sin12(i - 18),
                _ => 0.0,
            };
            windows[3][i] = match i {
                0..6 => 0.0,
                6..12 => sin12(i - 6),
                12..18 => 1.0,
                _ => sin36(i),
            };
        }
        let (pre18, post18) = dct4_turns::<9>();
        let (pre6, post6) = dct4_turns::<3>();
        let w9 = |e: usize| Cx::turn(2.0 * PI * e as f64 / 9.0);
        Imdct { pre18, post18, tw9: [w9(1), w9(2), w9(2), w9(4)], pre6, post6, windows, short_window: std::array::from_fn(sin12) }
    })
}

/// IMDCT larga sin ventana: `out[i] = sum x[k] cos(pi / 72 (2i + 1 + 18)(2k + 1))`, 36 valores de 18.
/// Sale de la DCT-IV de 18 (`y`): `out[i]` es `y[i + 9]`, `-y[26 - i]` o `-y[i - 27]`.
fn imdct36(t: &Imdct, x: &[f32; 18]) -> [f32; 36] {
    let y = dct4(x, &t.pre18, &t.post18, |z| dft9(z, &t.tw9));
    std::array::from_fn(|i| match i {
        0..9 => y[i + 9],
        9..27 => -y[26 - i],
        _ => -y[i - 27],
    })
}

/// IMDCT corta sin ventana: `out[i] = sum x[k] cos(pi / 24 (2i + 1 + 6)(2k + 1))`, 12 valores de 6.
fn imdct12(t: &Imdct, x: &[f32; 6]) -> [f32; 12] {
    let y = dct4(x, &t.pre6, &t.post6, |z| dft3(z[0], z[1], z[2]));
    std::array::from_fn(|i| match i {
        0..3 => y[i + 3],
        3..9 => -y[8 - i],
        _ => -y[i - 9],
    })
}

/// Las dos IMDCT por su definicion, para las pruebas.
#[cfg(test)]
pub(super) fn imdct_by_definition(x: &[f32]) -> Vec<f32> {
    let n = x.len();
    (0..2 * n).map(|i| (0..n).map(|k| x[k] * (PI / (4 * n) as f64 * (2 * i + 1 + n) as f64 * (2 * k + 1) as f64).cos() as f32).sum()).collect()
}

#[cfg(test)]
pub(super) fn imdct_fast(x: &[f32]) -> Vec<f32> {
    let t = imdct_tables();
    match x.len() {
        18 => imdct36(t, x.try_into().unwrap()).to_vec(),
        _ => imdct12(t, x.try_into().unwrap()).to_vec(),
    }
}

/// IMDCT, ventana y solapamiento de las 32 subbandas: `xr` pasa a tener las muestras de cada
/// subbanda (18 por subbanda) con la inversion de frecuencia hecha. Una subbanda a cero no se
/// transforma (da cero).
pub(super) fn imdct(g: &Granule, xr: &mut [f32; GRANULE], overlap: &mut [f32; GRANULE]) {
    let t = imdct_tables();
    for sb in 0..32 {
        let x: &[f32; 18] = xr[18 * sb..18 * sb + 18].try_into().expect("18 valores");
        let mut out = [0f32; 36];
        let short = g.block_type == 2 && !(g.mixed_block && sb < 2);
        if x.iter().all(|&v| v == 0.0) {
            // Sin coeficientes, la IMDCT da cero con cualquier ventana.
        } else if short {
            for w in 0..3 {
                let y = imdct12(t, &std::array::from_fn(|k| x[3 * k + w]));
                for i in 0..12 {
                    out[6 + 6 * w + i] += y[i] * t.short_window[i];
                }
            }
        } else {
            let win = &t.windows[if g.block_type == 2 { 0 } else { usize::from(g.block_type) }];
            let y = imdct36(t, x);
            for i in 0..36 {
                out[i] = y[i] * win[i];
            }
        }
        let ov = &mut overlap[18 * sb..18 * sb + 18];
        let dst = &mut xr[18 * sb..18 * sb + 18];
        for i in 0..18 {
            dst[i] = out[i] + ov[i];
            ov[i] = out[18 + i];
        }
        if sb % 2 == 1 {
            for i in (1..18).step_by(2) {
                dst[i] = -dst[i];
            }
        }
    }
}

/// Estereo medio/lado e intensidad sobre los dos canales ya cuantizados, antes de reordenar
/// (como Chrome; Media Foundation reordena antes, y con tipos de bloque distintos en los dos
/// canales sale otra cosa). `sf` y `layout` son los del canal derecho.
pub(super) fn stereo(h: &Header, sf: &Scalefactors, layout: &Layout, xr: &mut [[f32; GRANULE]; 2]) {
    let ms = h.mode == super::Mode::JointStereo && h.mode_ext & 2 != 0;
    let intensity = h.mode == super::Mode::JointStereo && h.mode_ext & 1 != 0;
    // Lineas en estereo intensidad (marcadas) y sus factores.
    let mut is_line = [false; GRANULE];
    let mut kl = [1f32; GRANULE];
    let mut kr = [0f32; GRANULE];
    if intensity {
        let right = &xr[1];
        let lsf = h.version != Version::Mpeg1;
        let ratio = |pos: u8| -> Option<(f32, f32)> {
            // MPEG-1: posiciones de 0 a 6 (7 y mas, que caben con 4 bits, no son intensidad). En
            // MPEG-2 todas valen, tambien `2^slen - 1`, que la norma da por no valida: asi lo
            // hace Chrome (Media Foundation sigue la norma).
            if !lsf && pos >= 7 {
                return None;
            }
            if lsf {
                let io = if sf.intensity_scale { 0.5f64.sqrt() } else { 0.5f64.sqrt().sqrt() };
                let p = i32::from(pos);
                Some(if p == 0 {
                    (1.0, 1.0)
                } else if p % 2 == 1 {
                    (io.powi((p + 1) / 2) as f32, 1.0)
                } else {
                    (1.0, io.powi(p / 2) as f32)
                })
            } else {
                let t = (f64::from(pos) * PI / 12.0).tan();
                Some(((t / (1.0 + t)) as f32, (1.0 / (1.0 + t)) as f32))
            }
        };
        // Bandas largas: desde la siguiente a la ultima con algo en el derecho.
        let short_has = layout.short().any(|(_, s, w)| right[s..s + 3 * w].iter().any(|&v| v != 0.0));
        if !short_has {
            let last = layout.long().rposition(|(a, b)| right[a..b].iter().any(|&v| v != 0.0));
            let from = last.map_or(0, |l| l + 1);
            for (sfb, (a, b)) in layout.long().enumerate().skip(from) {
                // La banda 21 no tiene factor: la de la 20, como Chrome (Media Foundation usa la
                // posicion 0).
                if let Some((l, r)) = ratio(sf.l[sfb.min(20)]) {
                    for i in a..b {
                        is_line[i] = true;
                        kl[i] = l;
                        kr[i] = r;
                    }
                }
            }
        }
        // Bandas cortas, por ventana.
        for win in 0..3 {
            let last = layout.short().rposition(|(_, s, w)| right[s + win * w..s + (win + 1) * w].iter().any(|&v| v != 0.0));
            let from = last.map_or(0, |l| l + 1);
            for (sfb, s, w) in layout.short().skip(from) {
                // Igual con la banda corta 12, que usa la 11.
                if let Some((l, r)) = ratio(sf.s[sfb.min(11)][win]) {
                    for i in s + win * w..s + (win + 1) * w {
                        is_line[i] = true;
                        kl[i] = l;
                        kr[i] = r;
                    }
                }
            }
        }
    }
    let [left, right] = xr;
    for i in 0..GRANULE {
        if is_line[i] {
            let v = left[i];
            left[i] = v * kl[i];
            right[i] = v * kr[i];
        } else if ms {
            let (m, s) = (left[i], right[i]);
            left[i] = (m + s) * std::f32::consts::FRAC_1_SQRT_2;
            right[i] = (m - s) * std::f32::consts::FRAC_1_SQRT_2;
        }
    }
}
