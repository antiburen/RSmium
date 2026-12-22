//! Decodificador Zstandard (RFC 8878) reanudable, sin diccionarios.
//!
//! Las unidades atomicas son la cabecera de trama, la cabecera de bloque, cada bloque
//! comprimido entero (como mucho 128 KiB de entrada) y la suma final; los bloques crudos y
//! las tramas saltables se consumen a trozos. Si falta entrada, `run` dice cuanta hace falta
//! para la siguiente unidad y no deja nada a medias.
//!
//! Como Chrome (medido: `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`), la ventana no pasa de 8 MiB, tambien
//! en tramas de un solo segmento, donde la ventana es el tamano del contenido. Una trama con
//! diccionario es un error (Chrome no anuncia diccionarios sin su transporte).

use crate::Error;
use crate::window::Window;
use std::borrow::Cow;
use std::sync::OnceLock;

/// Ventana maxima: la de Chrome en la web.
pub(crate) const MAX_WINDOW: u64 = 8 << 20;
const BLOCK_MAX: usize = 128 << 10;
const MAGIC: u32 = 0xFD2F_B528;
const FLUSH_AT: usize = 1 << 18;

/// Fallo de ventana: un error propio para que la red pueda distinguirlo.
pub(crate) const WINDOW_TOO_BIG: Error = Error::Unsupported("ventana zstd mayor de 8 MiB");

// --- Tablas de la especificacion (RFC 8878, 3.1.1.3.2.1 y 3.1.1.3.2.2) ---

const LL_BASE: [u32; 36] =
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 18, 20, 22, 24, 28, 32, 40, 48, 64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384, 32768, 65536];
const LL_BITS: [u8; 36] = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16];
const ML_BASE: [u32; 53] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31, 32, 33, 34, 35, 37, 39, 41, 43, 47, 51, 59,
    67, 83, 99, 131, 259, 515, 1027, 2051, 4099, 8195, 16387, 32771, 65539,
];
const ML_BITS: [u8; 53] = [
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 4, 4, 5, 7, 8, 9, 10, 11, 12, 13,
    14, 15, 16,
];
const LL_DEFAULT: [i16; 36] = [4, 3, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 2, 1, 1, 1, 2, 2, 2, 2, 2, 2, 2, 2, 2, 3, 2, 1, 1, 1, 1, 1, -1, -1, -1, -1];
const ML_DEFAULT: [i16; 53] = [
    1, 4, 3, 2, 2, 2, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1,
    -1, -1, -1,
];
const OF_DEFAULT: [i16; 29] = [1, 1, 1, 1, 1, 1, 2, 2, 2, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, 1, -1, -1, -1, -1, -1];

/// Clase de codigo de una secuencia.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Ll,
    Of,
    Ml,
}

impl Kind {
    fn max_symbol(self) -> usize {
        match self {
            Kind::Ll => 35,
            Kind::Of => 31,
            Kind::Ml => 52,
        }
    }
    fn max_log(self) -> u32 {
        match self {
            Kind::Ll | Kind::Ml => 9,
            Kind::Of => 8,
        }
    }
    fn value(self, sym: usize) -> (u32, u8) {
        match self {
            Kind::Ll => (LL_BASE[sym], LL_BITS[sym]),
            Kind::Ml => (ML_BASE[sym], ML_BITS[sym]),
            Kind::Of => (1u32 << sym, sym as u8),
        }
    }
}

/// Entrada de una tabla FSE de secuencias: valor base y bits extra del codigo, bits del
/// siguiente estado y su base.
#[derive(Clone, Copy, Default)]
struct SeqEntry {
    base: u32,
    extra: u8,
    nb: u8,
    next: u16,
}

#[derive(Clone)]
struct SeqTable {
    log: u32,
    /// `1 << log` entradas: el coste de cada tabla es su tamano, como en la referencia.
    t: Vec<SeqEntry>,
}

// --- Lectura hacia atras (flujos de bits de Huffman y FSE) ---

/// Lector de bits desde el final del flujo, como `BIT_DStream` de la referencia: el ultimo
/// byte lleva un 1 de marca; los bits se leen del mas alto al mas bajo.
struct Back<'a> {
    d: &'a [u8],
    ptr: usize,
    acc: u64,
    used: u32,
}

impl<'a> Back<'a> {
    fn new(d: &'a [u8]) -> Result<Back<'a>, Error> {
        let last = *d.last().ok_or(Error::Corrupt("flujo de bits vacio"))?;
        if last == 0 {
            return Err(Error::Corrupt("flujo de bits sin marca"));
        }
        let skip = last.leading_zeros() + 1;
        if d.len() >= 8 {
            let ptr = d.len() - 8;
            Ok(Back { d, ptr, acc: le64(d, ptr), used: skip })
        } else {
            let mut acc = 0u64;
            for (i, &b) in d.iter().enumerate() {
                acc |= u64::from(b) << (8 * i);
            }
            let pad = 8 * (8 - d.len() as u32);
            Ok(Back { d, ptr: 0, acc, used: skip + pad })
        }
    }

    /// Recarga el acumulador; no hace nada al principio del flujo ni tras pasarse.
    #[inline(always)]
    fn reload(&mut self) {
        if self.used > 64 {
            return;
        }
        if self.ptr >= 8 {
            self.ptr -= (self.used >> 3) as usize;
            self.used &= 7;
            self.acc = le64(self.d, self.ptr);
        } else if self.ptr > 0 {
            let n = ((self.used >> 3) as usize).min(self.ptr);
            self.ptr -= n;
            self.used -= 8 * n as u32;
            self.acc = le64(self.d, self.ptr);
        }
    }

    /// Lee `n` (<= 56) bits; con el flujo agotado devuelve basura que `finished` detecta.
    #[inline(always)]
    fn read(&mut self, n: u32) -> u32 {
        let v = ((self.acc << (self.used & 63)) >> 1) >> (63 - n);
        self.used += n;
        v as u32
    }

    /// Los `n` (1..=12) bits siguientes sin consumirlos.
    #[inline(always)]
    fn peek(&self, n: u32) -> usize {
        ((self.acc << (self.used & 63)) >> (64 - n)) as usize
    }

    fn finished(&self) -> bool {
        self.ptr == 0 && self.used == 64
    }

    fn overflowed(&self) -> bool {
        self.used > 64
    }
}

#[inline(always)]
fn le64(d: &[u8], p: usize) -> u64 {
    let mut w = [0u8; 8];
    w.copy_from_slice(&d[p..p + 8]);
    u64::from_le_bytes(w)
}

// --- FSE ---

/// Lee una descripcion de tabla FSE (4.1.1). Devuelve las probabilidades normalizadas, el
/// logaritmo de precision y los bytes consumidos.
///
/// Sigue a `FSE_readNCount` de la referencia en su version estricta (posterior a libzstd
/// 1.6.0): un contador puede asomarse a los bits que siguen al final (se leen como ceros), pero
/// la descripcion no puede consumir ninguno de ellos; y hacen falta al menos dos simbolos con
/// probabilidad.
fn read_fse_description(d: &[u8], max_log: u32, max_symbol: usize) -> Result<(Norm, u32, usize), Error> {
    // Hasta 16 bits desde el bit `pos`; lo que pase del final se lee como ceros.
    let bits = |pos: usize, n: u32| -> u32 {
        let b = pos >> 3;
        if let Some(w) = d.get(b..b + 8) {
            let w = u64::from_le_bytes([w[0], w[1], w[2], w[3], w[4], w[5], w[6], w[7]]);
            return ((w >> (pos & 7)) & ((1 << n) - 1)) as u32;
        }
        let mut w = [0u8; 8];
        if b < d.len() {
            let end = (b + 8).min(d.len());
            w[..end - b].copy_from_slice(&d[b..end]);
        }
        ((u64::from_le_bytes(w) >> (pos & 7)) & ((1 << n) - 1)) as u32
    };
    let log = bits(0, 4) + 5;
    if log > max_log {
        return Err(Error::Corrupt("precision FSE"));
    }
    let mut pos = 4usize;
    let mut remaining: i32 = (1 << log) + 1;
    let mut threshold: i32 = 1 << log;
    let mut nbits = log + 1;
    let max_sv1 = max_symbol + 1;
    let mut norm = Norm { c: [0; NORM_MAX], n: 0 };
    let mut prev0 = false;
    loop {
        if prev0 {
            // Ceros repetidos: cada `11` son tres mas; el primer par distinto, los ultimos.
            loop {
                let r = bits(pos, 2);
                pos += 2;
                // Los ceros ya estan: solo se avanza.
                norm.n += r as usize;
                if r < 3 || norm.n >= max_sv1 {
                    break;
                }
            }
            if norm.n >= max_sv1 {
                break;
            }
        }
        let max = (2 * threshold - 1) - remaining;
        let v = bits(pos, nbits) as i32;
        let low = v & (threshold - 1);
        let mut count = if low < max {
            pos += nbits as usize - 1;
            low
        } else {
            pos += nbits as usize;
            let c = v & (2 * threshold - 1);
            if c >= threshold { c - max } else { c }
        };
        count -= 1;
        remaining -= count.abs();
        norm.c[norm.n] = count as i16;
        norm.n += 1;
        prev0 = count == 0;
        if remaining < threshold {
            if remaining <= 1 {
                break;
            }
            nbits = 32 - (remaining as u32).leading_zeros();
            threshold = 1 << (nbits - 1);
        }
        if norm.n >= max_sv1 {
            break;
        }
    }
    if remaining != 1 || norm.n > max_sv1 {
        return Err(Error::Corrupt("probabilidades FSE"));
    }
    // Hacen falta al menos dos simbolos con probabilidad.
    if norm.get().last().is_some_and(|&c| c == 1 << log) {
        return Err(Error::Corrupt("probabilidades FSE"));
    }
    let used = pos.div_ceil(8);
    if used > d.len() {
        return Err(Error::Corrupt("descripcion FSE truncada"));
    }
    Ok((norm, log, used))
}

/// Construye la tabla de decodificacion FSE: (simbolo, bits, base del siguiente estado).
/// Probabilidades normalizadas de una descripcion FSE, sin reservar (hasta 256 simbolos y los
/// ceros de mas que puede anadir la ultima repeticion).
struct Norm {
    c: [i16; NORM_MAX],
    n: usize,
}

const NORM_MAX: usize = 260;

impl Norm {
    fn get(&self) -> &[i16] {
        &self.c[..self.n]
    }
}

/// Tabla FSE (4.1.1) de `1 << log` entradas: cada una pasa por `f(simbolo, bits, base)` y se
/// anade a `out`. Sin otras reservas: simbolos y contadores van en la pila.
fn build_fse<T>(norm: &[i16], log: u32, out: &mut Vec<T>, f: impl Fn(u8, u8, u16) -> T) {
    debug_assert!(log <= 9 && norm.len() <= 256);
    let size = 1usize << log;
    let mut syms = [0u8; 1 << 9];
    let mut next = [0u32; 256];
    // Simbolos de probabilidad "menos que 1" al final; si todos lo son, llenan la tabla.
    let mut high = size;
    for (s, &c) in norm.iter().enumerate() {
        if c == -1 {
            high -= 1;
            syms[high] = s as u8;
            next[s] = 1;
        } else {
            next[s] = c.max(0) as u32;
        }
    }
    let step = (size >> 1) + (size >> 3) + 3;
    let mask = size - 1;
    let mut pos = 0usize;
    if high == size {
        // Sin simbolos "menos que 1" (lo normal): ninguna celda que saltar.
        for (s, &c) in norm.iter().enumerate() {
            for _ in 0..c.max(0) {
                syms[pos] = s as u8;
                pos = (pos + step) & mask;
            }
        }
    } else {
        for (s, &c) in norm.iter().enumerate() {
            for _ in 0..c.max(0) {
                syms[pos] = s as u8;
                pos = (pos + step) & mask;
                while pos >= high {
                    pos = (pos + step) & mask;
                }
            }
        }
    }
    // Las probabilidades suman `size` (lo comprueba la lectura): se recorre cada celda una vez.
    debug_assert_eq!(pos, 0);
    out.clear();
    out.extend(syms[..size].iter().map(|&s| {
        let n = next[s as usize];
        next[s as usize] += 1;
        let nb = log - (31 - n.leading_zeros());
        f(s, nb as u8, ((n << nb) - size as u32) as u16)
    }));
}

/// `t`: la tabla anterior, si la hay, para no reservar otra en cada bloque.
fn seq_table(kind: Kind, norm: &[i16], log: u32, mut t: Vec<SeqEntry>) -> Result<SeqTable, Error> {
    build_fse(norm, log, &mut t, |s, nb, next| {
        let (base, extra) = kind.value(s as usize);
        SeqEntry { base, extra, nb, next }
    });
    Ok(SeqTable { log, t })
}

fn rle_table(kind: Kind, sym: usize) -> Result<SeqTable, Error> {
    if sym > kind.max_symbol() {
        return Err(Error::Corrupt("simbolo RLE de secuencias"));
    }
    let (base, extra) = kind.value(sym);
    Ok(SeqTable { log: 0, t: vec![SeqEntry { base, extra, nb: 0, next: 0 }] })
}

fn predefined(kind: Kind) -> &'static SeqTable {
    static T: OnceLock<[SeqTable; 3]> = OnceLock::new();
    let t = T.get_or_init(|| {
        let mk = |k, n: &[i16], l| seq_table(k, n, l, Vec::new()).unwrap_or(SeqTable { log: 0, t: vec![SeqEntry::default()] });
        [mk(Kind::Ll, &LL_DEFAULT, 6), mk(Kind::Of, &OF_DEFAULT, 5), mk(Kind::Ml, &ML_DEFAULT, 6)]
    });
    &t[kind as usize]
}

// --- Huffman ---

#[derive(Clone)]
struct HufTable {
    bits: u32,
    /// (simbolo, bits) por cada prefijo de `bits` bits.
    t: Vec<(u8, u8)>,
}

/// Descripcion del arbol de Huffman (4.2.1); devuelve la tabla y los bytes consumidos.
fn read_huffman(d: &[u8]) -> Result<(HufTable, usize), Error> {
    let h = *d.first().ok_or(Error::Corrupt("arbol de Huffman"))? as usize;
    let mut w = [0u8; 256];
    let (n, used) = if h < 128 {
        let src = d.get(1..1 + h).ok_or(Error::Corrupt("arbol de Huffman truncado"))?;
        // Los simbolos son los propios pesos: en una trama, de 0 a 11.
        let (norm, log, k) = read_fse_description(src, 6, 11)?;
        let mut t = Vec::with_capacity(64);
        build_fse(norm.get(), log, &mut t, |s, nb, next| (s, nb, next));
        let stream = src.get(k..).filter(|s| !s.is_empty()).ok_or(Error::Corrupt("pesos de Huffman"))?;
        let mut b = Back::new(stream)?;
        let mut s1 = b.read(log) as usize;
        let mut s2 = b.read(log) as usize;
        // Como la referencia: los estados iniciales no pueden pasar del principio del flujo.
        b.reload();
        if b.overflowed() {
            return Err(Error::Corrupt("pesos de Huffman"));
        }
        let mut n = 0usize;
        // Dos estados alternos, como `FSE_decompress`: se para al pasarse del principio.
        // Como la referencia: antes de cada simbolo debe caber otro mas (255 pesos como mucho).
        loop {
            if n > 253 {
                return Err(Error::Corrupt("demasiados pesos de Huffman"));
            }
            let e = t[s1];
            w[n] = e.0;
            n += 1;
            b.reload();
            s1 = e.2 as usize + b.read(u32::from(e.1)) as usize;
            b.reload();
            if b.overflowed() {
                w[n] = t[s2].0;
                n += 1;
                break;
            }
            if n > 253 {
                return Err(Error::Corrupt("demasiados pesos de Huffman"));
            }
            let e = t[s2];
            w[n] = e.0;
            n += 1;
            s2 = e.2 as usize + b.read(u32::from(e.1)) as usize;
            b.reload();
            if b.overflowed() {
                w[n] = t[s1].0;
                n += 1;
                break;
            }
        }
        (n, 1 + h)
    } else {
        let n = h - 127;
        let bytes = n.div_ceil(2);
        let src = d.get(1..1 + bytes).ok_or(Error::Corrupt("arbol de Huffman truncado"))?;
        for i in 0..n {
            w[i] = if i % 2 == 0 { src[i / 2] >> 4 } else { src[i / 2] & 15 };
        }
        (n, 1 + bytes)
    };
    Ok((huffman_from_weights(&mut w, n)?, used))
}

fn huffman_from_weights(w: &mut [u8; 256], n: usize) -> Result<HufTable, Error> {
    if n == 0 || n > 255 {
        return Err(Error::Corrupt("pesos de Huffman"));
    }
    // En una trama el arbol no pasa de 11 bits (12 solo en diccionarios).
    let mut rank = [0u32; 13];
    let mut total = 0u32;
    for &x in &w[..n] {
        if x > 11 {
            return Err(Error::Corrupt("peso de Huffman"));
        }
        rank[x as usize] += 1;
        if x > 0 {
            total += 1 << (x - 1);
        }
    }
    if total == 0 {
        return Err(Error::Corrupt("pesos de Huffman"));
    }
    let bits = 32 - total.leading_zeros(); // highbit + 1
    if bits > 11 {
        return Err(Error::Corrupt("arbol de Huffman demasiado profundo"));
    }
    let rest = (1u32 << bits) - total;
    if !rest.is_power_of_two() {
        return Err(Error::Corrupt("pesos de Huffman"));
    }
    let last = (31 - rest.leading_zeros()) + 1;
    w[n] = last as u8;
    rank[last as usize] += 1;
    if rank[1] < 2 || rank[1] & 1 != 0 {
        return Err(Error::Corrupt("pesos de Huffman"));
    }
    // Entradas en orden de peso creciente; dentro del mismo peso, por simbolo.
    let mut start = [0usize; 14];
    for x in 1..=12usize {
        start[x + 1] = start[x] + ((rank[x] as usize) << (x - 1));
    }
    let mut t = vec![(0u8, 0u8); 1 << bits];
    for (s, &x) in w[..=n].iter().enumerate() {
        if x == 0 {
            continue;
        }
        let len = 1usize << (x - 1);
        let nb = (bits + 1 - u32::from(x)) as u8;
        let p = start[x as usize];
        for e in &mut t[p..p + len] {
            *e = (s as u8, nb);
        }
        start[x as usize] += len;
    }
    Ok(HufTable { bits, t })
}

/// Decodifica un flujo de Huffman en `out`, que debe quedar exactamente consumido.
fn huffman_stream(h: &HufTable, src: &[u8], out: &mut [u8]) -> Result<(), Error> {
    let mut b = Back::new(src)?;
    let mb = h.bits;
    let mut i = 0usize;
    while i < out.len() {
        b.reload();
        let k = ((64u32.saturating_sub(b.used)) / mb).max(1) as usize;
        let end = (i + k).min(out.len());
        while i < end {
            let e = h.t[b.peek(mb)];
            out[i] = e.0;
            b.used += u32::from(e.1);
            i += 1;
        }
    }
    b.reload();
    if !b.finished() {
        return Err(Error::Corrupt("flujo de Huffman"));
    }
    Ok(())
}

/// Cuatro flujos entrelazados (mas paralelismo de instrucciones que uno detras de otro).
fn huffman_4(h: &HufTable, srcs: [&[u8]; 4], out: &mut [u8], seg: usize) -> Result<(), Error> {
    let (a, rest) = out.split_at_mut(seg);
    let (bq, rest) = rest.split_at_mut(seg);
    let (c, dq) = rest.split_at_mut(seg);
    let mut bs = [Back::new(srcs[0])?, Back::new(srcs[1])?, Back::new(srcs[2])?, Back::new(srcs[3])?];
    let mb = h.bits;
    // Por recarga caben `57 / mb` simbolos de cada flujo sin comprobar.
    let k = (57 / mb).max(1) as usize;
    let common = seg.min(dq.len());
    let mut i = 0usize;
    while i + k <= common && bs.iter().all(|b| b.ptr >= 8) {
        for b in bs.iter_mut() {
            b.reload();
        }
        for _ in 0..k {
            let outs: [&mut [u8]; 4] = [&mut *a, &mut *bq, &mut *c, &mut *dq];
            for (o, b) in outs.into_iter().zip(bs.iter_mut()) {
                let e = h.t[b.peek(mb)];
                o[i] = e.0;
                b.used += u32::from(e.1);
            }
            i += 1;
        }
    }
    // Resto de cada flujo, uno a uno.
    let outs: [&mut [u8]; 4] = [a, bq, c, dq];
    for (o, b) in outs.into_iter().zip(bs.iter_mut()) {
        let mut j = i;
        while j < o.len() {
            b.reload();
            let k = ((64u32.saturating_sub(b.used)) / mb).max(1) as usize;
            let end = (j + k).min(o.len());
            while j < end {
                let e = h.t[b.peek(mb)];
                o[j] = e.0;
                b.used += u32::from(e.1);
                j += 1;
            }
        }
        b.reload();
        if !b.finished() {
            return Err(Error::Corrupt("flujo de Huffman"));
        }
    }
    Ok(())
}

// --- XXH64 (suma de contenido de la trama) ---

const P1: u64 = 0x9E37_79B1_85EB_CA87;
const P2: u64 = 0xC2B2_AE3D_27D4_EB4F;
const P3: u64 = 0x1656_67B1_9E37_79F9;
const P4: u64 = 0x85EB_CA77_C2B2_AE63;
const P5: u64 = 0x27D4_EB2F_1656_67C5;

#[derive(Clone)]
pub(crate) struct Xxh64 {
    v: [u64; 4],
    total: u64,
    buf: [u8; 32],
    n: usize,
}

#[inline(always)]
fn xround(acc: u64, x: u64) -> u64 {
    acc.wrapping_add(x.wrapping_mul(P2)).rotate_left(31).wrapping_mul(P1)
}

impl Xxh64 {
    pub fn new() -> Xxh64 {
        Xxh64 { v: [P1.wrapping_add(P2), P2, 0, 0u64.wrapping_sub(P1)], total: 0, buf: [0; 32], n: 0 }
    }

    pub fn update(&mut self, mut d: &[u8]) {
        self.total += d.len() as u64;
        if self.n > 0 {
            let k = (32 - self.n).min(d.len());
            self.buf[self.n..self.n + k].copy_from_slice(&d[..k]);
            self.n += k;
            d = &d[k..];
            if self.n < 32 {
                return;
            }
            let b = self.buf;
            self.stripe(&b);
            self.n = 0;
        }
        let mut chunks = d.chunks_exact(32);
        for c in &mut chunks {
            self.stripe(c);
        }
        let r = chunks.remainder();
        self.buf[..r.len()].copy_from_slice(r);
        self.n = r.len();
    }

    #[inline(always)]
    fn stripe(&mut self, c: &[u8]) {
        for i in 0..4 {
            self.v[i] = xround(self.v[i], le64(c, i * 8));
        }
    }

    pub fn digest(&self) -> u64 {
        let mut h = if self.total >= 32 {
            let [v1, v2, v3, v4] = self.v;
            let mut h = v1.rotate_left(1).wrapping_add(v2.rotate_left(7)).wrapping_add(v3.rotate_left(12)).wrapping_add(v4.rotate_left(18));
            for v in self.v {
                h = (h ^ xround(0, v)).wrapping_mul(P1).wrapping_add(P4);
            }
            h
        } else {
            P5
        };
        h = h.wrapping_add(self.total);
        let mut r = &self.buf[..self.n];
        while r.len() >= 8 {
            h ^= xround(0, le64(r, 0));
            h = h.rotate_left(27).wrapping_mul(P1).wrapping_add(P4);
            r = &r[8..];
        }
        if r.len() >= 4 {
            let x = u32::from_le_bytes([r[0], r[1], r[2], r[3]]);
            h ^= u64::from(x).wrapping_mul(P1);
            h = h.rotate_left(23).wrapping_mul(P2).wrapping_add(P3);
            r = &r[4..];
        }
        for &b in r {
            h ^= u64::from(b).wrapping_mul(P5);
            h = h.rotate_left(11).wrapping_mul(P1);
        }
        h ^= h >> 33;
        h = h.wrapping_mul(P2);
        h ^= h >> 29;
        h = h.wrapping_mul(P3);
        h ^ (h >> 32)
    }
}

// --- Tramas y bloques ---

#[derive(Clone, Copy, PartialEq, Eq)]
enum Ph {
    /// Entre tramas: lo siguiente es un numero magico o el final.
    Magic,
    /// Trama saltable: bytes que faltan por saltar.
    Skip(u32),
    Header,
    BlockHeader,
    Raw(u32),
    Compressed(u32),
    Checksum,
}

/// Estado del decodificador entre llamadas.
pub(crate) struct State {
    ph: Ph,
    window: u64,
    block_max: usize,
    checksum: bool,
    fcs: Option<u64>,
    frame_out: u64,
    last_block: bool,
    hash: Xxh64,
    rep: [u32; 3],
    huf: Option<HufTable>,
    /// Tablas de secuencias vigentes; las predefinidas se usan por referencia, sin copiarlas.
    seq: [Option<Cow<'static, SeqTable>>; 3],
    lits: Vec<u8>,
}

impl State {
    pub fn new() -> State {
        State {
            ph: Ph::Magic,
            window: 0,
            block_max: 0,
            checksum: false,
            fcs: None,
            frame_out: 0,
            last_block: false,
            hash: Xxh64::new(),
            rep: [1, 4, 8],
            huf: None,
            seq: [None, None, None],
            lits: Vec::new(),
        }
    }

    /// `true` si esta entre tramas (el flujo puede terminar aqui).
    pub fn between_frames(&self) -> bool {
        self.ph == Ph::Magic
    }

    /// Consume lo que pueda de `d`. Devuelve los bytes consumidos y, si se paro por falta de
    /// entrada, cuantos bytes hacen falta (desde lo no consumido) para seguir.
    pub fn run(&mut self, d: &[u8], win: &mut Window, out: &mut Vec<u8>, max: u64) -> (usize, Result<usize, Error>) {
        let mut pos = 0usize;
        loop {
            if win.pending() >= FLUSH_AT {
                win.flush(out);
            }
            let rest = &d[pos..];
            // Pieza de salida llena: se sigue en la llamada siguiente (ver `Window::set_stop`).
            if !rest.is_empty() && win.pause_if_done() {
                return (pos, Ok(0));
            }
            let r = match self.ph {
                Ph::Magic => {
                    if rest.is_empty() {
                        return (pos, Ok(0));
                    }
                    if rest.len() < 4 {
                        // Como la referencia, lo que haya debe empezar como un numero magico.
                        let zstd = rest.iter().zip(MAGIC.to_le_bytes()).all(|(a, b)| *a == b);
                        let skip = rest.iter().zip([0x50, 0x2A, 0x4D, 0x18]).enumerate().all(|(i, (a, b))| if i == 0 { a & 0xF0 == 0x50 } else { *a == b });
                        if !zstd && !skip {
                            return (pos, Err(Error::Corrupt("numero magico zstd")));
                        }
                        return (pos, Ok(4));
                    }
                    let m = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
                    if m == MAGIC {
                        self.ph = Ph::Header;
                        Ok(4)
                    } else if m & 0xFFFF_FFF0 == 0x184D_2A50 {
                        if rest.len() < 8 {
                            return (pos, Ok(8));
                        }
                        self.ph = Ph::Skip(u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]));
                        Ok(8)
                    } else {
                        Err(Error::Corrupt("numero magico zstd"))
                    }
                }
                Ph::Skip(n) => {
                    let k = rest.len().min(n as usize);
                    if k == 0 && n > 0 {
                        return (pos, Ok(1));
                    }
                    self.ph = if k == n as usize { Ph::Magic } else { Ph::Skip(n - k as u32) };
                    Ok(k)
                }
                Ph::Header => match self.frame_header(rest, win) {
                    Ok(Some(n)) => Ok(n),
                    Ok(None) => return (pos, Ok(frame_header_len(rest))),
                    Err(e) => Err(e),
                },
                Ph::BlockHeader => {
                    if rest.len() < 3 {
                        return (pos, Ok(3));
                    }
                    let h = u32::from(rest[0]) | u32::from(rest[1]) << 8 | u32::from(rest[2]) << 16;
                    self.last_block = h & 1 == 1;
                    let size = h >> 3;
                    match (h >> 1) & 3 {
                        0 if size == 0 => self.end_block().map(|()| 3),
                        0 => {
                            if size as usize > self.block_max {
                                Err(Error::Corrupt("bloque crudo demasiado grande"))
                            } else {
                                self.ph = Ph::Raw(size);
                                Ok(3)
                            }
                        }
                        1 => {
                            // El limite vale para lo que ocupa (1 byte) y para lo que regenera:
                            // es un error en cuanto se sabe, sin esperar al byte.
                            if self.block_max == 0 || size as usize > self.block_max {
                                Err(Error::Corrupt("bloque RLE demasiado grande"))
                            } else if rest.len() < 4 {
                                return (pos, Ok(4));
                            } else {
                                self.rle_block(rest[3], size as usize, win, max).map(|()| 4)
                            }
                        }
                        // Un bloque comprimido lleva al menos las cabeceras de literales y de
                        // secuencias (3.1.1.3); la referencia de una pasada tambien lo rechaza.
                        2 if size == 0 => Err(Error::Corrupt("bloque comprimido vacio")),
                        2 => {
                            if size as usize > self.block_max {
                                Err(Error::Corrupt("bloque comprimido demasiado grande"))
                            } else {
                                self.ph = Ph::Compressed(size);
                                Ok(3)
                            }
                        }
                        _ => Err(Error::Corrupt("tipo de bloque reservado")),
                    }
                }
                Ph::Raw(n) => {
                    let k = rest.len().min(n as usize);
                    if k == 0 && n > 0 {
                        return (pos, Ok(1));
                    }
                    self.emit(win, max, |buf| buf.extend_from_slice(&rest[..k])).and_then(|()| {
                        if k == n as usize {
                            self.end_block()?;
                        } else {
                            self.ph = Ph::Raw(n - k as u32);
                        }
                        Ok(k)
                    })
                }
                Ph::Compressed(n) => {
                    if rest.len() < n as usize {
                        return (pos, Ok(n as usize));
                    }
                    let start = win.buf.len();
                    match self.compressed_block(&rest[..n as usize], win) {
                        Ok(()) => self.account(win, start, max).and_then(|()| self.end_block()).map(|()| n as usize),
                        Err(e) => Err(e),
                    }
                }
                Ph::Checksum => {
                    if rest.len() < 4 {
                        return (pos, Ok(4));
                    }
                    let want = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
                    if want != self.hash.digest() as u32 {
                        Err(Error::ChecksumMismatch)
                    } else {
                        self.ph = Ph::Magic;
                        Ok(4)
                    }
                }
            };
            match r {
                Ok(n) => pos += n,
                Err(e) => return (pos, Err(e)),
            }
        }
    }

    /// Cabecera de trama; `None` si falta entrada.
    fn frame_header(&mut self, d: &[u8], win: &mut Window) -> Result<Option<usize>, Error> {
        let Some(&fhd) = d.first() else { return Ok(None) };
        let need = frame_header_len(d);
        if d.len() < need {
            return Ok(None);
        }
        if fhd & 8 != 0 {
            return Err(Error::Corrupt("bit reservado de la cabecera zstd"));
        }
        let single = fhd & 0x20 != 0;
        let mut p = 1usize;
        let mut window = 0u64;
        if !single {
            let wd = d[p];
            p += 1;
            let log = 10 + u32::from(wd >> 3);
            let base = 1u64 << log;
            window = base + (base >> 3) * u64::from(wd & 7);
        }
        let did_len = [0usize, 1, 2, 4][(fhd & 3) as usize];
        let mut did = 0u32;
        for i in 0..did_len {
            did |= u32::from(d[p + i]) << (8 * i);
        }
        p += did_len;
        if did != 0 {
            return Err(Error::Unsupported("diccionario zstd"));
        }
        let fcs = match (fhd >> 6, single) {
            (0, false) => None,
            (0, true) => Some(u64::from(d[p])),
            (1, _) => Some(u64::from(u16::from_le_bytes([d[p], d[p + 1]])) + 256),
            (2, _) => Some(u64::from(u32::from_le_bytes([d[p], d[p + 1], d[p + 2], d[p + 3]]))),
            _ => Some(le64(d, p)),
        };
        // Los dos valores mas altos no son tamanos: la referencia los usa como "desconocido" y
        // "error", y desde 1.6.0 los rechaza en la cabecera.
        if fcs.is_some_and(|f| f >= u64::MAX - 1) {
            return Err(Error::Corrupt("tamano de contenido reservado"));
        }
        if single {
            window = fcs.unwrap_or(0);
        }
        if window > MAX_WINDOW {
            return Err(WINDOW_TOO_BIG);
        }
        self.window = window;
        self.block_max = (window as usize).min(BLOCK_MAX);
        self.checksum = fhd & 4 != 0;
        self.fcs = fcs;
        self.frame_out = 0;
        self.hash = Xxh64::new();
        self.rep = [1, 4, 8];
        self.huf = None;
        self.seq = [None, None, None];
        // Lo que no se entrega aun mas la ventana: las copias nunca salen de la trama.
        win.set_keep(window as usize);
        self.ph = Ph::BlockHeader;
        Ok(Some(need))
    }

    /// Fin de bloque; en el ultimo, el contenido debe medir lo declarado.
    /// Fin de bloque. El tamano declarado se comprueba al acabar la trama, no antes, como la
    /// referencia (que con un ultimo bloque vacio solo lo comprueba si decodifica la trama de
    /// una vez; aqui siempre).
    fn end_block(&mut self) -> Result<(), Error> {
        if !self.last_block {
            self.ph = Ph::BlockHeader;
            return Ok(());
        }
        if self.fcs.is_some_and(|f| f != self.frame_out) {
            return Err(Error::Corrupt("contenido distinto del declarado"));
        }
        self.ph = if self.checksum { Ph::Checksum } else { Ph::Magic };
        Ok(())
    }

    fn rle_block(&mut self, b: u8, n: usize, win: &mut Window, max: u64) -> Result<(), Error> {
        self.emit(win, max, |buf| buf.resize(buf.len() + n, b))?;
        self.end_block()
    }

    /// Anade salida de bloque crudo o RLE con las comprobaciones de tope y de suma.
    fn emit(&mut self, win: &mut Window, max: u64, f: impl FnOnce(&mut Vec<u8>)) -> Result<(), Error> {
        let start = win.buf.len();
        f(&mut win.buf);
        self.account(win, start, max)
    }

    /// Cuenta la salida nueva (desde `start`): tope, tamano declarado y suma.
    fn account(&mut self, win: &mut Window, start: usize, max: u64) -> Result<(), Error> {
        if win.total() > max {
            let over = (win.total() - max) as usize;
            win.buf.truncate(win.buf.len() - over);
            return Err(Error::OutputLimit);
        }
        let new = &win.buf[start..];
        self.frame_out += new.len() as u64;
        if self.checksum {
            self.hash.update(new);
        }
        Ok(())
    }
}

/// Longitud de la cabecera de trama (sin el numero magico) segun su primer byte.
fn frame_header_len(d: &[u8]) -> usize {
    let Some(&fhd) = d.first() else { return 1 };
    let single = fhd & 0x20 != 0;
    let fcs = match fhd >> 6 {
        0 => usize::from(single),
        1 => 2,
        2 => 4,
        _ => 8,
    };
    1 + usize::from(!single) + [0, 1, 2, 4][(fhd & 3) as usize] + fcs
}

#[inline(always)]
fn load16(b: &[u8], p: usize) -> [u8; 16] {
    let mut v = [0u8; 16];
    v.copy_from_slice(&b[p..p + 16]);
    v
}

/// Limites de un bloque para validar sus secuencias.
struct SeqCtx {
    /// Donde empieza el bloque en la ventana y hasta donde puede llegar.
    start: usize,
    limit: usize,
    /// Literales del bloque (sin la holgura).
    lits: usize,
    /// Largo de la mitad anterior de la ventana (`prev`), que va delante de `buf`.
    prev: usize,
    /// Primera posicion de `prev` + `buf` que pertenece a la trama: una copia no puede leer antes.
    low: usize,
    /// Ventana declarada.
    window: usize,
}

/// Decodifica, valida y ejecuta las secuencias de un bloque (3.1.1.3.2 y 3.2.1) sobre `buf`,
/// que lleva `SLACK` bytes de holgura tras `limit`, igual que `lits` tras sus literales. Las
/// copias pueden leer tambien de `prev`, la mitad anterior de la ventana.
/// Devuelve el lector, las distancias repetidas, el final de la salida y los literales usados.
/// Va aparte (`inline(never)`) para que el bucle tenga los registros para el solo.
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn run_sequences<'a>(
    mut b: Back<'a>,
    t: [&[SeqEntry]; 3],
    logs: [u32; 3],
    mut rep: [u32; 3],
    prev: &[u8],
    buf: &mut Vec<u8>,
    lits: &[u8],
    c: &SeqCtx,
    nseq: usize,
) -> Result<(Back<'a>, [u32; 3], usize, usize), Error> {
    let [ll, of, ml] = t;
    // Los estados siempre caben en su tabla (`1 << log` entradas); la mascara lo asegura.
    let (mll, mof, mml) = (ll.len() - 1, of.len() - 1, ml.len() - 1);
    let mut sl = b.read(logs[0]) as usize;
    let mut so = b.read(logs[1]) as usize;
    let mut sm = b.read(logs[2]) as usize;
    let mut op = c.start;
    let mut lp = 0usize;
    for i in 0..nseq {
        b.reload();
        let eo = of[so & mof];
        let em = ml[sm & mml];
        let el = ll[sl & mll];
        let ov = eo.base + b.read(u32::from(eo.extra));
        let mlen = em.base + b.read(u32::from(em.extra));
        // Con 7 bits ya usados como mucho caben 31 bits de extras y 26 de estados.
        if u32::from(eo.extra) + u32::from(em.extra) + u32::from(el.extra) > 31 {
            b.reload();
        }
        let llen = el.base + b.read(u32::from(el.extra));
        let off = if ov > 3 {
            let o = ov - 3;
            rep = [o, rep[0], rep[1]];
            o
        } else {
            let idx = if llen == 0 { ov } else { ov - 1 };
            match idx {
                0 => rep[0],
                1 => {
                    rep = [rep[1], rep[0], rep[2]];
                    rep[0]
                }
                2 => {
                    rep = [rep[2], rep[0], rep[1]];
                    rep[0]
                }
                _ => {
                    let o = rep[0].wrapping_sub(1);
                    rep = [o, rep[0], rep[1]];
                    o
                }
            }
        };
        if i + 1 < nseq {
            sl = el.next as usize + b.read(u32::from(el.nb)) as usize;
            sm = em.next as usize + b.read(u32::from(em.nb)) as usize;
            so = eo.next as usize + b.read(u32::from(eo.nb)) as usize;
        }
        let (l, m, o) = (llen as usize, mlen as usize, off as usize);
        let lend = lp + l;
        let end = op + l + m;
        if lend > c.lits || end > c.limit {
            return Err(Error::Corrupt("secuencia mayor que el bloque"));
        }
        if end + SLACK > buf.len() {
            grow(buf, c, end);
        }
        // Literales, de 16 en 16 (la holgura de `lits` y `buf` cubre lo de mas).
        let mut k = 0;
        loop {
            let v = load16(lits, lp + k);
            buf[op + k..op + k + 16].copy_from_slice(&v);
            k += 16;
            if k >= l {
                break;
            }
        }
        op += l;
        lp = lend;
        // La copia debe quedar dentro de la trama y de la ventana.
        if o == 0 || o > op + c.prev - c.low || o > c.window {
            return Err(Error::Corrupt("distancia zstd fuera de la ventana"));
        }
        if o <= op {
            copy_match(buf, op, o, m);
        } else {
            copy_from_prev(prev, buf, op, o, m);
        }
        op = end;
    }
    Ok((b, rep, op, lp))
}

/// Holgura tras el maximo de un bloque para las copias de 16 en 16.
const SLACK: usize = 32;

/// Copia `len` bytes desde `off` atras hasta `op` en `buf` (con solapamiento si `off < len`).
/// Puede escribir hasta 15 bytes de mas tras `op + len`, dentro de la holgura.
#[inline(always)]
fn copy_match(buf: &mut [u8], op: usize, off: usize, len: usize) {
    let src = op - off;
    if off >= 16 {
        // Sin solape dentro de cada trozo de 16: cada uno lee lo ya escrito si hace falta.
        let mut k = 0;
        while k < len {
            let v = load16(buf, src + k);
            buf[op + k..op + k + 16].copy_from_slice(&v);
            k += 16;
        }
    } else if off >= 8 {
        // Trozos de 8: cada uno lee bytes ya escritos.
        let mut k = 0;
        while k < len {
            let mut v = [0u8; 8];
            v.copy_from_slice(&buf[src + k..src + k + 8]);
            buf[op + k..op + k + 8].copy_from_slice(&v);
            k += 8;
        }
    } else if off == 1 {
        let v = buf[src];
        buf[op..op + len].fill(v);
    } else {
        // Patron corto: se dobla lo copiado en cada vuelta.
        let mut done = 0;
        while done < len {
            let n = (len - done).min(op + done - src);
            buf.copy_within(src..src + n, op + done);
            done += n;
        }
    }
}

/// Agranda la salida del bloque para que quepa hasta `end` (mas la holgura), al menos al doble
/// de lo que ya lleva el bloque y nunca mas alla de su maximo.
#[cold]
#[inline(never)]
fn grow(buf: &mut Vec<u8>, c: &SeqCtx, end: usize) {
    let used = buf.len() - c.start;
    let want = (c.start + 2 * used).max(end).min(c.limit);
    buf.resize(want + SLACK, 0);
}

/// Copia que empieza en la mitad anterior de la ventana (`prev`, antes de `buf`): pocas, solo
/// cerca de cada cambio de mitad.
#[inline(never)]
#[cold]
fn copy_from_prev(prev: &[u8], buf: &mut [u8], op: usize, off: usize, len: usize) {
    let back = off - op;
    let p = prev.len() - back;
    let n = len.min(back);
    buf[op..op + n].copy_from_slice(&prev[p..p + n]);
    if len > n {
        // El resto sale del principio de `buf`, a la misma distancia.
        copy_match(buf, op + n, off, len - n);
    }
}

// --- Bloques comprimidos ---

impl State {
    fn compressed_block(&mut self, d: &[u8], win: &mut Window) -> Result<(), Error> {
        let used = self.literals(d)?;
        self.sequences(&d[used..], win)
    }

    /// Seccion de literales (3.1.1.3.1): los deja en `self.lits`; devuelve los bytes leidos.
    fn literals(&mut self, d: &[u8]) -> Result<usize, Error> {
        let b0 = *d.first().ok_or(Error::Corrupt("literales"))?;
        let ty = b0 & 3;
        let sf = (b0 >> 2) & 3;
        let byte = |i: usize| -> Result<u32, Error> { d.get(i).map(|&b| u32::from(b)).ok_or(Error::Corrupt("cabecera de literales")) };
        if ty < 2 {
            let (regen, hl) = match sf {
                0 | 2 => (u32::from(b0) >> 3, 1),
                1 => ((u32::from(b0) >> 4) | byte(1)? << 4, 2),
                _ => ((u32::from(b0) >> 4) | byte(1)? << 4 | byte(2)? << 12, 3),
            };
            let regen = regen as usize;
            if regen > self.block_max {
                return Err(Error::Corrupt("demasiados literales"));
            }
            self.lits.clear();
            if ty == 0 {
                let src = d.get(hl..hl + regen).ok_or(Error::Corrupt("literales crudos"))?;
                self.lits.extend_from_slice(src);
                return Ok(hl + regen);
            }
            let b = *d.get(hl).ok_or(Error::Corrupt("literales RLE"))?;
            self.lits.resize(regen, b);
            return Ok(hl + 1);
        }
        let (regen, comp, hl, four) = match sf {
            0 | 1 => {
                let h = u32::from(b0) | byte(1)? << 8 | byte(2)? << 16;
                ((h >> 4) & 0x3FF, h >> 14, 3, sf == 1)
            }
            2 => {
                let h = u32::from(b0) | byte(1)? << 8 | byte(2)? << 16 | byte(3)? << 24;
                ((h >> 4) & 0x3FFF, h >> 18, 4, true)
            }
            _ => {
                let h = u64::from(b0) | u64::from(byte(1)?) << 8 | u64::from(byte(2)?) << 16 | u64::from(byte(3)?) << 24 | u64::from(byte(4)?) << 32;
                (((h >> 4) & 0x3FFFF) as u32, (h >> 22) as u32, 5, true)
            }
        };
        let (regen, comp) = (regen as usize, comp as usize);
        if regen > self.block_max {
            return Err(Error::Corrupt("demasiados literales"));
        }
        if four && regen < 6 {
            return Err(Error::Corrupt("pocos literales para cuatro flujos"));
        }
        let mut src = d.get(hl..hl + comp).ok_or(Error::Corrupt("literales comprimidos"))?;
        if ty == 2 {
            let (t, n) = read_huffman(src)?;
            self.huf = Some(t);
            src = &src[n..];
        }
        let h = self.huf.as_ref().ok_or(Error::Corrupt("literales sin arbol previo"))?;
        self.lits.clear();
        self.lits.resize(regen, 0);
        if !four {
            huffman_stream(h, src, &mut self.lits)?;
        } else {
            if src.len() < 10 {
                return Err(Error::Corrupt("tabla de saltos"));
            }
            let s1 = usize::from(u16::from_le_bytes([src[0], src[1]]));
            let s2 = usize::from(u16::from_le_bytes([src[2], src[3]]));
            let s3 = usize::from(u16::from_le_bytes([src[4], src[5]]));
            let body = &src[6..];
            if s1 + s2 + s3 > body.len() {
                return Err(Error::Corrupt("tabla de saltos"));
            }
            let (a, r) = body.split_at(s1);
            let (b, r) = r.split_at(s2);
            let (c, e) = r.split_at(s3);
            let seg = regen.div_ceil(4);
            huffman_4(h, [a, b, c, e], &mut self.lits, seg)?;
        }
        Ok(hl + comp)
    }

    /// Seccion de secuencias (3.1.1.3.2) y su ejecucion sobre la ventana.
    fn sequences(&mut self, d: &[u8], win: &mut Window) -> Result<(), Error> {
        let start = win.buf.len();
        let b0 = *d.first().ok_or(Error::Corrupt("secuencias"))?;
        let byte = |i: usize| -> Result<usize, Error> { d.get(i).map(|&b| usize::from(b)).ok_or(Error::Corrupt("cabecera de secuencias")) };
        let (nseq, mut p) = match b0 {
            0..=127 => (usize::from(b0), 1),
            128..=254 => (((usize::from(b0) - 128) << 8) + byte(1)?, 2),
            255 => (byte(1)? + (byte(2)? << 8) + 0x7F00, 3),
        };
        if nseq == 0 {
            // Sin secuencias la seccion acaba aqui: solo literales.
            if d.len() != p {
                return Err(Error::Corrupt("secuencias de mas"));
            }
            if self.lits.len() > self.block_max {
                return Err(Error::Corrupt("bloque mayor que el maximo"));
            }
            win.buf.extend_from_slice(&self.lits);
            return self.check_block(win, start);
        }
        let modes = byte(p)?;
        p += 1;
        if modes & 3 != 0 {
            return Err(Error::Corrupt("modos de secuencias reservados"));
        }
        for (i, kind) in [(0usize, Kind::Ll), (1, Kind::Of), (2, Kind::Ml)] {
            let mode = (modes >> (6 - 2 * i)) & 3;
            let t = match mode {
                0 => Cow::Borrowed(predefined(kind)),
                1 => {
                    let s = byte(p)?;
                    p += 1;
                    Cow::Owned(rle_table(kind, s)?)
                }
                2 => {
                    let (norm, log, n) = read_fse_description(&d[p..], kind.max_log(), kind.max_symbol())?;
                    p += n;
                    let old = match self.seq[i].take() {
                        Some(Cow::Owned(t)) => t.t,
                        _ => Vec::new(),
                    };
                    Cow::Owned(seq_table(kind, norm.get(), log, old)?)
                }
                _ => self.seq[i].take().ok_or(Error::Corrupt("tabla de secuencias repetida sin previa"))?,
            };
            self.seq[i] = Some(t);
        }
        let (Some(ll), Some(of), Some(ml)) = (&self.seq[0], &self.seq[1], &self.seq[2]) else {
            return Err(Error::Corrupt("tablas de secuencias"));
        };
        let b = Back::new(&d[p..])?;
        let n_lits = self.lits.len();
        let ctx = SeqCtx {
            start,
            limit: start + self.block_max,
            lits: n_lits,
            prev: win.prev.len(),
            low: (win.prev.len() + start).saturating_sub(usize::try_from(self.frame_out).unwrap_or(usize::MAX)),
            window: usize::try_from(self.window).unwrap_or(usize::MAX),
        };
        // Holgura tras los literales y la salida para copiar a golpes de 16 bytes aunque se pase
        // un poco (lo de mas se recorta al final). La salida crece segun hace falta: rellenar de
        // golpe los 128 KiB maximos costaba lo mismo en un bloque de 9 bytes.
        self.lits.resize(n_lits + SLACK, 0);
        win.buf.resize(start + (n_lits + 4096).min(self.block_max) + SLACK, 0);
        let r = run_sequences(b, [&ll.t, &of.t, &ml.t], [ll.log, of.log, ml.log], self.rep, &win.prev, &mut win.buf, &self.lits, &ctx, nseq);
        self.lits.truncate(n_lits);
        let (mut b, rep, op, lp) = match r {
            Ok(v) => v,
            Err(e) => {
                win.buf.truncate(start);
                return Err(e);
            }
        };
        b.reload();
        let rest = n_lits - lp;
        if !b.finished() || op + rest > ctx.limit {
            win.buf.truncate(start);
            return Err(Error::Corrupt("flujo de secuencias"));
        }
        let (buf, lits) = (&mut win.buf, &self.lits);
        if buf.len() < op + rest {
            buf.resize(op + rest, 0);
        }
        buf[op..op + rest].copy_from_slice(&lits[lp..n_lits]);
        buf.truncate(op + rest);
        self.rep = rep;
        self.check_block(win, start)
    }

    fn check_block(&self, win: &Window, start: usize) -> Result<(), Error> {
        if win.buf.len() - start > self.block_max {
            return Err(Error::Corrupt("bloque mayor que el maximo"));
        }
        Ok(())
    }
}
