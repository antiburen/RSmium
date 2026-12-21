//! Generador de tramas de capa III validas con contenido al azar (solo pruebas): cada campo de
//! la sintaxis toma valores al azar dentro de lo que admite la norma, y los codigos de Huffman se
//! escriben con las tablas. Sirve para comparar con otro decodificador todos los caminos (MPEG-2 y
//! 2.5, bloques cortos y mixtos, `scfsi`, medio/lado e intensidad), que un codificador de verdad
//! casi nunca usa.
// Los campos se escriben por granulo, canal y banda en el orden de la norma: los indices son
// mas claros que iteradores encadenados.
#![allow(clippy::needless_range_loop)]
use super::layer3::{Layout, block_kind, lsf_slen};
use super::tables::{LINBITS, NR_OF_SFB, PAIRS, QUAD_A, SLEN};
use super::{GRANULE, Granule, Header};

pub(crate) struct Rng(pub(crate) u64);

impl Rng {
    pub(crate) fn next(&mut self) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as u32
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n.max(1)
    }
    fn chance(&mut self, k: u32) -> bool {
        self.below(k) == 0
    }
}

/// Bits sueltos (lento, pero claro: solo para pruebas).
#[derive(Default)]
struct W {
    bits: Vec<u8>,
}

impl W {
    fn put(&mut self, v: u32, bits: u32) {
        self.bits.extend((0..bits).rev().map(|i| ((v >> i) & 1) as u8));
    }
    fn append(&mut self, o: &W) {
        self.bits.extend_from_slice(&o.bits);
    }
    fn len(&self) -> usize {
        self.bits.len()
    }
    fn bytes(self) -> Vec<u8> {
        self.bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | b << (7 - i))).collect()
    }
}

/// Opciones del flujo.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Opts {
    /// 1, 2 o 25.
    pub(crate) version: u8,
    /// Indice de la frecuencia dentro de la version (0 a 2).
    pub(crate) rate: u32,
    /// 0 estereo, 1 conjunto, 2 dos canales, 3 mono.
    pub(crate) mode: u32,
    pub(crate) crc: bool,
    /// `mode_extension` fijo (si no, al azar en cada trama).
    pub(crate) mode_ext: Option<u32>,
    /// Bloques mixtos (Chrome los decodifica de otra forma: ver `docs/estado`).
    pub(crate) mixed: bool,
    /// El mismo tipo de bloque en los dos canales (Media Foundation hace el estereo tras
    /// reordenar: con tipos distintos sale otra cosa).
    pub(crate) same_blocks: bool,
    /// Solo bloques largos sin conmutacion.
    pub(crate) long_only: bool,
    /// Regiones de Huffman que pasan de las 22 bandas.
    pub(crate) region_overflow: bool,
    /// A veces el ultimo cuarteto se sale de `part2_3_length` (le faltan bits).
    pub(crate) cut_quad: bool,
}

impl Opts {
    pub(crate) fn new(version: u8, rate: u32, mode: u32) -> Opts {
        Opts { version, rate, mode, crc: false, mode_ext: None, mixed: true, same_blocks: false, long_only: false, region_overflow: false, cut_quad: false }
    }
}

/// `frames` tramas seguidas.
pub(crate) fn stream(r: &mut Rng, o: Opts, frames: usize) -> Vec<u8> {
    (0..frames).flat_map(|_| frame(r, o)).collect()
}

fn frame(r: &mut Rng, o: Opts) -> Vec<u8> {
    let vbits = match o.version {
        1 => 3,
        2 => 2,
        _ => 0,
    };
    // La tasa mas alta, para que quepa lo que se genere.
    let bi = 14;
    let mode_ext = if o.mode == 1 { o.mode_ext.unwrap_or_else(|| r.below(4)) } else { 0 };
    let mut hw = W::default();
    hw.put(0x7FF, 11);
    hw.put(vbits, 2);
    hw.put(1, 2);
    hw.put(u32::from(!o.crc), 1);
    hw.put(bi, 4);
    hw.put(o.rate, 2);
    hw.put(0, 2);
    hw.put(o.mode, 2);
    hw.put(mode_ext, 2);
    hw.put(0, 4);
    let head = hw.bytes();
    let h = Header::parse(&head).expect("cabecera");
    let room_bits = (h.len - 4 - if o.crc { 2 } else { 0 } - h.side_len()) * 8;
    loop {
        let scale = 1 + r.below(3);
        if let Some((side, main)) = attempt(r, o, &h, room_bits / scale as usize) {
            let mut f = head.clone();
            if o.crc {
                // CRC-16 de los dos ultimos bytes de la cabecera y la informacion lateral.
                let mut c = 0xFFFFu16;
                for &b in head[2..4].iter().chain(&side) {
                    c ^= u16::from(b) << 8;
                    for _ in 0..8 {
                        c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
                    }
                }
                f.extend(c.to_be_bytes());
            }
            f.extend(&side);
            f.extend(&main);
            f.resize(h.len, 0);
            return f;
        }
    }
}

fn attempt(r: &mut Rng, o: Opts, h: &Header, room: usize) -> Option<(Vec<u8>, Vec<u8>)> {
    let v1 = o.version == 1;
    let (nch, ngr) = (h.channels(), h.granules());
    let intensity = h.mode == super::Mode::JointStereo && h.mode_ext & 1 != 0;
    let mut grs = [[Granule::default(); 2]; 2];
    let mut scfsi = [[false; 4]; 2];
    let mut chunks: Vec<W> = Vec::new();
    for gr in 0..ngr {
        for ch in 0..nch {
            let mut g = Granule::default();
            let same = o.same_blocks && ch == 1;
            let switching = if o.long_only {
                false
            } else if same {
                grs[gr][0].block_type != 0
            } else {
                r.chance(3)
            };
            if switching {
                g.block_type = if same { grs[gr][0].block_type } else { [1, 2, 2, 3][r.below(4) as usize] };
                g.mixed_block = if same { grs[gr][0].mixed_block } else { g.block_type == 2 && o.mixed && r.chance(3) };
                g.region0_count = if g.block_type == 2 && !g.mixed_block { 8 } else { 7 };
                g.region1_count = 20 - g.region0_count;
                for k in 0..3 {
                    g.subblock_gain[k] = r.below(8) as u8;
                }
            } else {
                // Regiones dentro de las 22 bandas, salvo que se pida: con mas, Media Foundation
                // lee fuera de su tabla (nosotros, como Chrome, acabamos en la ultima banda).
                g.region0_count = r.below(16);
                g.region1_count = if o.region_overflow { r.below(8) } else { r.below(8.min(21 - g.region0_count)) };
            }
            let ntab = if switching { 2 } else { 3 };
            for k in 0..ntab {
                g.table_select[k] = loop {
                    let t = r.below(32) as u8;
                    if t != 4 && t != 14 {
                        break t;
                    }
                };
            }
            g.global_gain = 140 + r.below(25);
            g.scalefac_compress = if v1 { r.below(16) } else { r.below(512) };
            g.scalefac_scale = r.chance(2);
            g.preflag = v1 && r.chance(3);
            g.count1table_select = r.chance(2);
            g.big_values = r.below(289);
            if v1 && gr == 0 && ch < nch {
                for k in 0..4 {
                    scfsi[ch][k] = r.chance(2);
                }
            }
            grs[gr][ch] = g;
        }
    }
    // `scfsi` solo con bloques no cortos en los dos granulos.
    if v1 {
        for ch in 0..nch {
            if grs[0][ch].block_type == 2 || grs[1][ch].block_type == 2 {
                scfsi[ch] = [false; 4];
            }
        }
    }
    let ri = h.rate_index;
    for gr in 0..ngr {
        for ch in 0..nch {
            let g = &mut grs[gr][ch];
            let mut w = W::default();
            // Factores de escala.
            if v1 {
                let (s1, s2) = SLEN[g.scalefac_compress as usize];
                let (s1, s2) = (u32::from(s1), u32::from(s2));
                if g.block_type == 2 {
                    if g.mixed_block {
                        for _ in 0..8 {
                            w.put(r.below(1 << s1), s1);
                        }
                    }
                    for sfb in if g.mixed_block { 3 } else { 0 }..12 {
                        let n = if sfb < 6 { s1 } else { s2 };
                        for _ in 0..3 {
                            w.put(r.below(1 << n), n);
                        }
                    }
                } else {
                    const GROUPS: [(usize, usize); 4] = [(0, 6), (6, 11), (11, 16), (16, 21)];
                    for (k, &(a, b)) in GROUPS.iter().enumerate() {
                        let n = if k < 2 { s1 } else { s2 };
                        for _ in a..b {
                            if gr == 1 && scfsi[ch][k] {
                                continue;
                            }
                            w.put(r.below(1 << n), n);
                        }
                    }
                }
            } else {
                let (slen, row, _) = lsf_slen(g.scalefac_compress as usize, intensity && ch == 1);
                // Valores de 5 bits como mucho (las combinaciones de mas no existen).
                if slen.iter().any(|&s| s > 4 && row < 3) {
                    return None;
                }
                for (p, &n) in NR_OF_SFB[row][block_kind(g)].iter().enumerate() {
                    for _ in 0..n {
                        let b = slen[p] as u32;
                        w.put(r.below(1 << b), b);
                    }
                }
            }
            // Huffman: pares.
            let layout = Layout::new(ri, g);
            let big = g.big_values as usize * 2;
            let r1 = layout.end_of(g.region0_count as usize + 1).min(big);
            let r2 = if g.block_type != 0 { big } else { layout.end_of(g.region0_count as usize + g.region1_count as usize + 2).min(big) };
            let mut i = 0;
            for (end, sel) in [(r1, 0), (r2, 1), (big, 2)] {
                let t = g.table_select[sel] as usize;
                let lin = u32::from(LINBITS[t]);
                match &PAIRS[t] {
                    None => i = end.max(i),
                    Some(p) => {
                        let maxv = if lin > 0 { 15 + (1 << lin) - 1 } else { p.n as u32 - 1 };
                        while i < end {
                            let mut val = || if r.chance(8) { r.below(maxv.min(40) + 1) } else { r.below(maxv.min(3) + 1) };
                            let (x, y) = (val(), val());
                            let (cx, cy) = (x.min(15), y.min(15));
                            let (code, len) = p.codes[cx as usize * p.n + cy as usize];
                            w.put(code, u32::from(len));
                            for (v, c) in [(x, cx), (y, cy)] {
                                if lin > 0 && c == 15 {
                                    w.put(v - 15, lin);
                                }
                                if v != 0 {
                                    w.put(r.below(2), 1);
                                }
                            }
                            i += 2;
                        }
                    }
                }
            }
            // Cuartetos.
            let quads = r.below(((GRANULE - big.min(GRANULE)) / 4) as u32 + 1);
            let mut last = 0;
            for _ in 0..quads {
                let before = w.len();
                let v = r.below(16);
                if g.count1table_select {
                    w.put(15 - v, 4);
                } else {
                    let (c, l) = QUAD_A[v as usize];
                    w.put(u32::from(c), u32::from(l));
                }
                for k in 0..4 {
                    if v & (8 >> k) != 0 {
                        w.put(r.below(2), 1);
                    }
                }
                last = w.len() - before;
            }
            if o.cut_quad && last > 0 && r.chance(2) {
                // Se le quitan de 1 a todos sus bits: el decodificador lee los del granulo siguiente
                // y no debe usarlo.
                let cut = 1 + r.below(last as u32) as usize;
                w.bits.truncate(w.len() - cut);
            }
            if w.len() > 4095 {
                return None;
            }
            g.part2_3_length = w.len() as u32;
            chunks.push(w);
        }
    }
    let total: usize = chunks.iter().map(W::len).sum();
    if total > room {
        return None;
    }
    // Informacion lateral.
    let mut s = W::default();
    s.put(0, if v1 { 9 } else { 8 });
    s.put(
        0,
        match (v1, nch) {
            (true, 1) => 5,
            (true, _) => 3,
            (false, 1) => 1,
            (false, _) => 2,
        },
    );
    if v1 {
        for c in &scfsi[..nch] {
            for &b in c {
                s.put(u32::from(b), 1);
            }
        }
    }
    for gr in &grs[..ngr] {
        for g in &gr[..nch] {
            s.put(g.part2_3_length, 12);
            s.put(g.big_values, 9);
            s.put(g.global_gain, 8);
            s.put(g.scalefac_compress, if v1 { 4 } else { 9 });
            let switching = g.block_type != 0;
            s.put(u32::from(switching), 1);
            if switching {
                s.put(u32::from(g.block_type), 2);
                s.put(u32::from(g.mixed_block), 1);
                s.put(u32::from(g.table_select[0]), 5);
                s.put(u32::from(g.table_select[1]), 5);
                for k in 0..3 {
                    s.put(u32::from(g.subblock_gain[k]), 3);
                }
            } else {
                for k in 0..3 {
                    s.put(u32::from(g.table_select[k]), 5);
                }
                s.put(g.region0_count, 4);
                s.put(g.region1_count, 3);
            }
            if v1 {
                s.put(u32::from(g.preflag), 1);
            }
            s.put(u32::from(g.scalefac_scale), 1);
            s.put(u32::from(g.count1table_select), 1);
        }
    }
    let mut m = W::default();
    for c in &chunks {
        m.append(c);
    }
    Some((s.bytes(), m.bytes()))
}
