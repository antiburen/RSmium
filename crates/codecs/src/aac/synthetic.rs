//! Generador de flujos AAC-LC al azar para las pruebas: recorre toda la sintaxis que se admite
//! (secuencias y formas de ventana, grupos, los once libros con sus escapes, pulsos, TNS, M/S,
//! intensidad, PNS, DSE, FIL, PCE y las configuraciones de canales).
use super::huffman::tests::by_symbol;
use super::tables::{SCALE, SPECTRAL, SWB_LONG, SWB_SHORT, TNS_MAX_ORDER_LONG, TNS_MAX_ORDER_SHORT};

/// Escritor de bits (del mas significativo al menos).
#[derive(Default)]
pub(super) struct W {
    pub out: Vec<u8>,
    bit: usize,
}

impl W {
    pub fn put(&mut self, v: u32, n: u32) {
        for i in (0..n).rev() {
            if self.bit.is_multiple_of(8) {
                self.out.push(0);
            }
            if (v >> i) & 1 == 1 {
                *self.out.last_mut().expect("un byte") |= 0x80 >> (self.bit % 8);
            }
            self.bit += 1;
        }
    }

    pub fn align(&mut self) {
        self.put(0, ((8 - self.bit % 8) % 8) as u32);
    }
}

pub(super) struct Rng(pub u32);

impl Rng {
    pub fn below(&mut self, n: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        (self.0 >> 4) % n.max(1)
    }

    pub fn chance(&mut self, percent: u32) -> bool {
        self.below(100) < percent
    }
}

/// Que herramientas se usan.
#[derive(Clone, Copy, Debug)]
pub(super) struct Tools {
    pub short: bool,
    pub kbd: bool,
    pub pulses: bool,
    pub tns: bool,
    pub mid_side: bool,
    pub intensity: bool,
    pub noise: bool,
    pub common_window: bool,
    pub escapes: bool,
    pub extras: bool,
}

pub(super) const ALL: Tools =
    Tools { short: true, kbd: true, pulses: true, tns: true, mid_side: true, intensity: true, noise: true, common_window: true, escapes: true, extras: true };

pub(super) const NONE: Tools = Tools {
    short: false,
    kbd: false,
    pulses: false,
    tns: false,
    mid_side: false,
    intensity: false,
    noise: false,
    common_window: false,
    escapes: false,
    extras: false,
};

#[derive(Clone, Copy)]
struct Info {
    sequence: u32,
    shape: u32,
    max_sfb: usize,
    grouping: u32,
    groups: usize,
    group_len: [usize; 8],
}

pub(super) struct Gen {
    pub rng: Rng,
    pub tools: Tools,
    pub rate_index: usize,
    books: Vec<Vec<(u32, u8)>>,
    scale: Vec<(u32, u8)>,
    /// Ultima `window_sequence` de cada canal (dos por elemento), para que las transiciones
    /// sean las de un codificador real.
    previous: [u32; 16],
}

impl Gen {
    pub fn new(seed: u32, rate_index: usize, tools: Tools) -> Gen {
        Gen {
            rng: Rng(seed.wrapping_mul(2_654_435_761) | 1),
            tools,
            rate_index,
            books: SPECTRAL.iter().map(|b| by_symbol(b)).collect(),
            scale: by_symbol(SCALE),
            previous: [0; 16],
        }
    }

    fn offsets(&self, info: &Info) -> &'static [u16] {
        if info.sequence == 2 { SWB_SHORT[self.rate_index] } else { SWB_LONG[self.rate_index] }
    }

    fn info(&mut self, channel: usize) -> Info {
        let sequence = match (self.tools.short, self.previous[channel]) {
            (false, _) => 0,
            // Tras una de arranque o una corta van cortas o la de parada.
            (true, 1 | 2) => [2, 2, 3][self.rng.below(3) as usize],
            (true, _) => u32::from(self.rng.chance(30)),
        };
        self.previous[channel] = sequence;
        let shape = if self.tools.kbd { self.rng.below(2) } else { 0 };
        let mut info = Info { sequence, shape, max_sfb: 0, grouping: 0, groups: 1, group_len: [1, 0, 0, 0, 0, 0, 0, 0] };
        let bands = self.offsets(&info).len() - 1;
        info.max_sfb = if self.rng.chance(5) { 0 } else { bands - self.rng.below(bands as u32 / 2) as usize };
        if sequence == 2 {
            info.grouping = self.rng.below(128);
            for i in 0..7 {
                if info.grouping & (64 >> i) != 0 {
                    info.group_len[info.groups - 1] += 1;
                } else {
                    info.group_len[info.groups] = 1;
                    info.groups += 1;
                }
            }
        }
        info
    }

    fn write_info(w: &mut W, i: &Info) {
        w.put(0, 1);
        w.put(i.sequence, 2);
        w.put(i.shape, 1);
        if i.sequence == 2 {
            w.put(i.max_sfb as u32, 4);
            w.put(i.grouping, 7);
        } else {
            w.put(i.max_sfb as u32, 6);
            w.put(0, 1);
        }
    }

    /// Un `individual_channel_stream`. `right`: el segundo canal de un par con ventana comun.
    fn channel(&mut self, w: &mut W, info: &Info, common: bool, right: bool) {
        let gain = 110 + self.rng.below(30);
        w.put(gain, 8);
        if !common {
            Self::write_info(w, info);
        }
        // Secciones: tramos de bandas con el mismo libro.
        let short = info.sequence == 2;
        let bits = if short { 3 } else { 5 };
        let escape = (1u32 << bits) - 1;
        let mut books = vec![0u8; info.groups * info.max_sfb];
        for g in 0..info.groups {
            let mut k = 0;
            while k < info.max_sfb {
                let len = 1 + self.rng.below((info.max_sfb - k) as u32) as usize;
                let len = if self.rng.chance(60) { len.min(4) } else { len };
                let book = match self.rng.below(16) {
                    0 => 0,
                    13 if self.tools.noise => 13,
                    14 if right && self.tools.intensity => 14,
                    15 if right && self.tools.intensity => 15,
                    n => 1 + (n % 11) as u8,
                };
                w.put(u32::from(book), 4);
                let mut rest = len as u32;
                while rest >= escape {
                    w.put(escape, bits);
                    rest -= escape;
                }
                w.put(rest, bits);
                books[g * info.max_sfb + k..g * info.max_sfb + k + len].fill(book);
                k += len;
            }
        }
        // Factores de escala: pasos pequenos sin salirse.
        let mut sf = gain as i32;
        let mut first_noise = true;
        for &book in &books {
            match book {
                0 => {}
                13 if first_noise => {
                    first_noise = false;
                    w.put(256 + 40 + self.rng.below(10) - gain + 90, 9);
                }
                13 => {
                    let d = self.rng.signed(5);
                    self.delta(w, d);
                }
                14 | 15 => {
                    let d = self.rng.signed(9);
                    self.delta(w, d);
                }
                _ => {
                    let mut d = self.rng.below(9) as i32 - 4;
                    if !(105..=145).contains(&(sf + d)) {
                        d = -d;
                    }
                    sf += d;
                    self.delta(w, d);
                }
            }
        }
        // Pulsos (solo ventanas largas).
        let pulses = self.tools.pulses && !short && info.max_sfb > 0 && self.rng.chance(30);
        w.put(u32::from(pulses), 1);
        if pulses {
            let count = self.rng.below(4);
            w.put(count, 2);
            w.put(self.rng.below(info.max_sfb as u32), 6);
            for _ in 0..=count {
                w.put(self.rng.below(16), 5);
                w.put(self.rng.below(16), 4);
            }
        }
        let tns = self.tools.tns && self.rng.chance(40);
        w.put(u32::from(tns), 1);
        if tns {
            self.tns(w, short);
        }
        // `gain_control_data_present`.
        w.put(0, 1);
        self.spectrum(w, info, &books);
    }

    fn delta(&mut self, w: &mut W, d: i32) {
        let (code, len) = self.scale[(d + 60) as usize];
        w.put(code, u32::from(len));
    }

    fn tns(&mut self, w: &mut W, short: bool) {
        let (windows, count_bits, length_bits, order_bits, max_order, most) =
            if short { (8, 1, 4, 3, TNS_MAX_ORDER_SHORT, 1) } else { (1, 2, 6, 5, TNS_MAX_ORDER_LONG, 3) };
        for _ in 0..windows {
            let count = self.rng.below(most + 1);
            w.put(count, count_bits);
            if count == 0 {
                continue;
            }
            let res = self.rng.below(2);
            w.put(res, 1);
            for _ in 0..count {
                w.put(self.rng.below(1 << length_bits), length_bits);
                let order = self.rng.below(max_order as u32 + 1);
                w.put(order, order_bits);
                if order == 0 {
                    continue;
                }
                w.put(self.rng.below(2), 1);
                let compress = self.rng.below(2);
                w.put(compress, 1);
                let bits = 3 + res - compress;
                for _ in 0..order {
                    // Indices pequenos: filtros de poca ganancia.
                    let v = self.rng.below(5) as i32 - 2;
                    let v = v.clamp(-(1 << (bits - 1)), (1 << (bits - 1)) - 1);
                    w.put(v as u32 & ((1 << bits) - 1), bits);
                }
            }
        }
    }

    fn spectrum(&mut self, w: &mut W, info: &Info, books: &[u8]) {
        let offsets = self.offsets(info);
        for g in 0..info.groups {
            for sfb in 0..info.max_sfb {
                let book = books[g * info.max_sfb + sfb];
                if book == 0 || book > 11 {
                    continue;
                }
                let width = usize::from(offsets[sfb + 1] - offsets[sfb]);
                for _ in 0..info.group_len[g] {
                    let step = if book <= 4 { 4 } else { 2 };
                    for _ in 0..width / step {
                        self.tuple(w, book);
                    }
                }
            }
        }
    }

    fn tuple(&mut self, w: &mut W, book: u8) {
        let table = &self.books[usize::from(book - 1)];
        // Los simbolos de palabra corta salen mas, como en el audio real.
        let mut symbol = self.rng.below(table.len() as u32) as usize;
        for _ in 0..3 {
            let other = self.rng.below(table.len() as u32) as usize;
            if table[other].1 < table[symbol].1 {
                symbol = other;
            }
        }
        if book == 11 && self.tools.escapes && self.rng.chance(3) {
            symbol = [16, 16 * 17, 16 * 17 + 16, 16 * 17 + 3][self.rng.below(4) as usize];
        } else if book == 11 && !self.tools.escapes && (symbol % 17 == 16 || symbol / 17 == 16) {
            symbol = 0;
        }
        let (code, len) = table[symbol];
        w.put(code, u32::from(len));
        let i = symbol as i32;
        let values = match book {
            3 | 4 => vec![i / 27, i / 9 % 3, i / 3 % 3, i % 3],
            7 | 8 => vec![i / 8, i % 8],
            9 | 10 => vec![i / 13, i % 13],
            11 => vec![i / 17, i % 17],
            _ => return,
        };
        for &v in &values {
            if v != 0 {
                w.put(self.rng.below(2), 1);
            }
        }
        if book == 11 {
            for v in values {
                if v == 16 {
                    // Sobre todo pequenos; alguna vez, hasta el mayor.
                    let n = if self.rng.chance(2) { 8 } else { self.rng.below(3) };
                    w.put((1 << (n + 1)) - 2, n + 1);
                    w.put(self.rng.below(1 << (n + 4)), n + 4);
                }
            }
        }
    }

    /// Un SCE o LFE (`id` 0 o 3).
    pub fn single(&mut self, w: &mut W, id: u32, tag: u32, element: usize) {
        w.put(id, 3);
        w.put(tag, 4);
        let mut info = self.info(2 * element);
        if id == 3 {
            self.previous[2 * element] = 0;
            info = Info { sequence: 0, shape: 0, max_sfb: 8.min(info.max_sfb), grouping: 0, groups: 1, group_len: [1, 0, 0, 0, 0, 0, 0, 0] };
        }
        self.channel(w, &info, false, false);
    }

    pub fn pair(&mut self, w: &mut W, tag: u32, element: usize) {
        w.put(1, 3);
        w.put(tag, 4);
        // La ventana comun pide que los dos canales vengan de secuencias compatibles.
        let after_short = |s: u32| s == 1 || s == 2;
        let compatible = after_short(self.previous[2 * element]) == after_short(self.previous[2 * element + 1]);
        let common = self.tools.common_window && compatible && self.rng.chance(75);
        w.put(u32::from(common), 1);
        let info = self.info(2 * element);
        if common {
            self.previous[2 * element + 1] = info.sequence;
            Self::write_info(w, &info);
            let present = if self.tools.mid_side { self.rng.below(3) } else { 0 };
            w.put(present, 2);
            if present == 1 {
                for _ in 0..info.groups * info.max_sfb {
                    w.put(self.rng.below(2), 1);
                }
            }
            self.channel(w, &info, true, false);
            self.channel(w, &info, true, true);
        } else {
            self.channel(w, &info, false, false);
            let other = self.info(2 * element + 1);
            self.channel(w, &other, false, true);
        }
    }

    /// DSE y FIL, que no llevan sonido.
    pub fn extras(&mut self, w: &mut W) {
        if !self.tools.extras {
            return;
        }
        if self.rng.chance(30) {
            w.put(4, 3);
            w.put(self.rng.below(16), 4);
            let align = self.rng.below(2);
            w.put(align, 1);
            let count = if self.rng.chance(20) { 255 + self.rng.below(20) } else { self.rng.below(12) };
            w.put(count.min(255), 8);
            if count >= 255 {
                w.put(count - 255, 8);
            }
            if align == 1 {
                w.align();
            }
            for _ in 0..count {
                w.put(self.rng.below(256), 8);
            }
        }
        if self.rng.chance(30) {
            w.put(6, 3);
            let count = if self.rng.chance(20) { 15 + self.rng.below(30) } else { self.rng.below(15) };
            if count >= 15 {
                w.put(15, 4);
                w.put(count - 14, 8);
            } else {
                w.put(count, 4);
            }
            if count > 0 {
                // Relleno (`EXT_FILL`).
                w.put(0, 4);
                w.put(0, 4);
                for _ in 1..count {
                    w.put(0xA5, 8);
                }
            }
        }
    }

    /// Los elementos de una `channelConfiguration` (1 a 7), con su END.
    pub fn block(&mut self, configuration: u8) -> Vec<u8> {
        // 0: SCE; 1: CPE; 3: LFE.
        let elements: &[u32] = match configuration {
            1 => &[0],
            2 => &[1],
            3 => &[0, 1],
            4 => &[0, 1, 0],
            5 => &[0, 1, 1],
            6 => &[0, 1, 1, 3],
            _ => &[0, 1, 1, 1, 3],
        };
        let mut w = W::default();
        let mut tags = [0u32; 4];
        for (i, &id) in elements.iter().enumerate() {
            let tag = tags[id as usize];
            tags[id as usize] += 1;
            if id == 1 {
                self.pair(&mut w, tag, i);
            } else {
                self.single(&mut w, id, tag, i);
            }
            self.extras(&mut w);
        }
        w.put(7, 3);
        w.align();
        w.out
    }

    /// Un `program_config_element` y despues sus elementos con canales y el END. Las etiquetas
    /// van al reves para comprobar que se buscan por ellas.
    pub fn pce_block(&mut self, pce: &Pce) -> Vec<u8> {
        let mut w = W::default();
        w.put(5, 3);
        pce.write(&mut w, self.rate_index as u32);
        let mut i = 0;
        for &(pair, tag) in pce.front.iter().chain(&pce.side).chain(&pce.back) {
            if pair {
                self.pair(&mut w, tag, i);
            } else {
                self.single(&mut w, 0, tag, i);
            }
            i += 1;
        }
        for &tag in &pce.lfe {
            self.single(&mut w, 3, tag, i);
            i += 1;
        }
        w.put(7, 3);
        w.align();
        w.out
    }

    /// Flujo ADTS con `channel_configuration` 0: cada trama lleva su PCE.
    pub fn adts_pce(&mut self, pce: &Pce, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..frames {
            let block = self.pce_block(pce);
            out.extend(adts_frame(2, self.rate_index as u8, 0, &block));
        }
        out
    }

    /// Flujo ADTS de `frames` tramas.
    pub fn adts(&mut self, configuration: u8, frames: usize) -> Vec<u8> {
        let mut out = Vec::new();
        for _ in 0..frames {
            // La longitud de ADTS tiene 13 bits: una trama mayor se repite con otra.
            let block = loop {
                let b = self.block(configuration);
                if b.len() < 8000 {
                    break b;
                }
            };
            out.extend(adts_frame(2, self.rate_index as u8, configuration, &block));
        }
        out
    }
}

impl Rng {
    /// Un valor centrado en cero de entre `n` (impar).
    fn signed(&mut self, n: u32) -> i32 {
        self.below(n) as i32 - (n / 2) as i32
    }
}

/// Lo que declara un `program_config_element`: (es par, etiqueta) de cada elemento.
#[derive(Clone, Default)]
pub(super) struct Pce {
    pub front: Vec<(bool, u32)>,
    pub side: Vec<(bool, u32)>,
    pub back: Vec<(bool, u32)>,
    pub lfe: Vec<u32>,
    pub comment: usize,
}

impl Pce {
    pub fn write(&self, w: &mut W, rate_index: u32) {
        w.put(0, 4);
        w.put(1, 2);
        w.put(rate_index, 4);
        w.put(self.front.len() as u32, 4);
        w.put(self.side.len() as u32, 4);
        w.put(self.back.len() as u32, 4);
        w.put(self.lfe.len() as u32, 2);
        w.put(0, 3);
        w.put(0, 4);
        w.put(0, 3);
        for &(pair, tag) in self.front.iter().chain(&self.side).chain(&self.back) {
            w.put(u32::from(pair), 1);
            w.put(tag, 4);
        }
        for &tag in &self.lfe {
            w.put(tag, 4);
        }
        w.align();
        w.put(self.comment as u32, 8);
        for _ in 0..self.comment {
            w.put(u32::from(b'x'), 8);
        }
    }

    /// Las disposiciones de las pruebas, con sus canales.
    pub fn layouts() -> Vec<(&'static str, Pce, usize)> {
        let p = |front: &[(bool, u32)], side: &[(bool, u32)], back: &[(bool, u32)], lfe: &[u32]| Pce {
            front: front.to_vec(),
            side: side.to_vec(),
            back: back.to_vec(),
            lfe: lfe.to_vec(),
            comment: 3,
        };
        vec![
            ("pce_estereo", p(&[(true, 2)], &[], &[], &[]), 2),
            ("pce_51", p(&[(false, 1), (true, 1)], &[], &[(true, 0)], &[0]), 6),
            ("pce_cuatro", p(&[(true, 1)], &[], &[(true, 0)], &[]), 4),
            ("pce_71", p(&[(false, 0), (true, 3)], &[(true, 2)], &[(true, 1)], &[5]), 8),
            ("pce_dual", p(&[(false, 1), (false, 0)], &[], &[], &[]), 2),
            ("pce_30", p(&[(true, 0), (false, 0)], &[], &[], &[]), 3),
            ("pce_40", p(&[(false, 0), (true, 0)], &[], &[(false, 1)], &[]), 4),
        ]
    }
}

/// Una trama ADTS sin CRC.
pub(super) fn adts_frame(object: u8, rate_index: u8, channels: u8, block: &[u8]) -> Vec<u8> {
    let len = block.len() + 7;
    let mut f = vec![
        0xFF,
        0xF1,
        ((object - 1) << 6) | (rate_index << 2) | (channels >> 2),
        ((channels & 3) << 6) | ((len >> 11) as u8 & 3),
        (len >> 3) as u8,
        ((len as u8 & 7) << 5) | 0x1F,
        0xFC,
    ];
    f.extend_from_slice(block);
    f
}
