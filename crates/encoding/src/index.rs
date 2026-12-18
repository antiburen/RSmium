//! Lector de `data/indices.bin`: los indices de varios bytes del Encoding Standard.
//!
//! El formato lo describe `crates/xtask/src/codificaciones.rs`, que lo genera. Los datos van en el
//! ejecutable, de solo lectura y compartidos entre procesos; se leen en su sitio sin copiarlos.
//! Puntero -> punto de codigo es una busqueda binaria entre los tramos del indice. Para codificar
//! (punto de codigo -> puntero) cada indice construye, la primera vez que se usa, una lista de sus
//! punteros literales ordenada por punto de codigo: 2 bytes por literal (de 12 a 37 KB por indice,
//! [`reverse_bytes`]); las series consecutivas se recorren sin tabla.

use std::sync::OnceLock;

static BLOB: &[u8] = include_bytes!("../data/indices.bin");

/// Indices, en el orden del archivo.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Index {
    Jis0208 = 0,
    Jis0212 = 1,
    Gb18030 = 2,
    Big5 = 3,
    EucKr = 4,
    Katakana = 5,
}

const COUNT: usize = 6;
const LITERAL: u32 = 0x8000_0000;

struct Block {
    segs: &'static [u8],
    lits: &'static [u8],
    planes: &'static [u8],
}

struct Parsed {
    blocks: [Block; COUNT],
    ranges: &'static [u8],
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    match b.get(i..i + 2) {
        Some(s) => u16::from_le_bytes([s[0], s[1]]),
        None => 0,
    }
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    match b.get(i..i + 4) {
        Some(s) => u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
        None => 0,
    }
}

/// Lee la cabecera del archivo. Un archivo mal formado (no deberia pasar: lo genera
/// `cargo x codificaciones` y las pruebas lo leen entero) deja los indices vacios.
fn parse(blob: &'static [u8]) -> Option<Parsed> {
    let rest = blob.strip_prefix(b"RSMIDX01")?;
    if usize::from(u16_at(rest, 0)) != COUNT {
        return None;
    }
    let mut pos = 2;
    let empty = || Block { segs: &[], lits: &[], planes: &[] };
    let mut blocks = [empty(), empty(), empty(), empty(), empty(), empty()];
    for b in &mut blocks {
        let len = u32_at(rest, pos) as usize;
        let blk = rest.get(pos + 4..pos + 4 + len)?;
        pos += 4 + len;
        let nsegs = usize::from(u16_at(blk, 0));
        let nlits = usize::from(u16_at(blk, 2));
        let planes = *blk.get(4)? & 1 != 0;
        let segs = blk.get(6..6 + nsegs * 8)?;
        let lits = blk.get(6 + nsegs * 8..6 + nsegs * 8 + nlits * 2)?;
        let after = 6 + nsegs * 8 + nlits * 2;
        let planes = if planes { blk.get(after..after + nlits.div_ceil(8))? } else { &[] };
        *b = Block { segs, lits, planes };
    }
    let n = usize::from(u16_at(rest, pos));
    let ranges = rest.get(pos + 2..pos + 2 + n * 8)?;
    Some(Parsed { blocks, ranges })
}

fn parsed() -> &'static Parsed {
    static P: OnceLock<Parsed> = OnceLock::new();
    P.get_or_init(|| parse(BLOB).unwrap_or_else(|| Parsed { blocks: [(); COUNT].map(|_| Block { segs: &[], lits: &[], planes: &[] }), ranges: &[] }))
}

impl Block {
    fn nsegs(&self) -> usize {
        self.segs.len() / 8
    }
    fn seg(&self, i: usize) -> (u32, u32, u32) {
        let o = i * 8;
        (u32::from(u16_at(self.segs, o)), u32::from(u16_at(self.segs, o + 2)), u32_at(self.segs, o + 4))
    }
    fn literal(&self, i: usize) -> Option<u32> {
        let c = u32::from(u16_at(self.lits, i * 2));
        if c == 0 {
            return None;
        }
        let plane2 = self.planes.get(i / 8).is_some_and(|b| b >> (i % 8) & 1 != 0);
        Some(if plane2 { c | 0x20000 } else { c })
    }
    fn code_point(&self, pointer: u32) -> Option<u32> {
        // Ultimo tramo que empieza en `pointer` o antes.
        let (mut lo, mut hi) = (0, self.nsegs());
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.seg(mid).0 <= pointer {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        let (start, len, val) = self.seg(lo.checked_sub(1)?);
        let off = pointer - start;
        if off >= len {
            return None;
        }
        if val & LITERAL != 0 { self.literal((val & !LITERAL) as usize + off as usize) } else { Some(val + off) }
    }
}

/// "Index code point": el punto de codigo de `pointer`.
pub(crate) fn code_point(index: Index, pointer: u32) -> Option<u32> {
    if pointer > u32::from(u16::MAX) {
        return None;
    }
    parsed().blocks[index as usize].code_point(pointer)
}

/// Tabla inversa de un indice: punteros de los literales ordenados por (punto de codigo, puntero)
/// y tramos que son series.
struct Reverse {
    lits: Vec<u16>,
    runs: Vec<(u32, u32, u32)>,
}

static REVERSE: [OnceLock<Reverse>; COUNT] = [const { OnceLock::new() }; COUNT];

fn reverse(index: Index) -> &'static Reverse {
    REVERSE[index as usize].get_or_init(|| {
        let b = &parsed().blocks[index as usize];
        let mut lits = Vec::with_capacity(b.lits.len() / 2);
        let mut runs = Vec::new();
        for i in 0..b.nsegs() {
            let (start, len, val) = b.seg(i);
            if val & LITERAL == 0 {
                runs.push((start, len, val));
                continue;
            }
            let first = (val & !LITERAL) as usize;
            for off in 0..len {
                if b.literal(first + off as usize).is_some() {
                    lits.push((start + off) as u16);
                }
            }
        }
        let key = |p: &u16| (b.code_point(u32::from(*p)).unwrap_or(0), *p);
        lits.sort_unstable_by_key(key);
        lits.shrink_to_fit();
        Reverse { lits, runs }
    })
}

/// Bytes de las tablas inversas ya construidas (para medir la memoria).
pub fn reverse_bytes() -> usize {
    REVERSE.iter().filter_map(OnceLock::get).map(|r| r.lits.capacity() * 2 + r.runs.capacity() * 12).sum()
}

/// Punteros de `cp` en el indice que cumplen `keep`: el menor ("index pointer") o el mayor.
pub(crate) fn pointer(index: Index, cp: u32, last: bool, keep: impl Fn(u32) -> bool) -> Option<u32> {
    let r = reverse(index);
    let b = &parsed().blocks[index as usize];
    let mut best: Option<u32> = None;
    let mut consider = |p: u32| {
        if keep(p) {
            best = Some(match best {
                Some(x) if last => x.max(p),
                Some(x) => x.min(p),
                None => p,
            });
        }
    };
    let from = r.lits.partition_point(|p| b.code_point(u32::from(*p)).unwrap_or(0) < cp);
    for &p in &r.lits[from..] {
        if b.code_point(u32::from(p)) != Some(cp) {
            break;
        }
        consider(u32::from(p));
    }
    for &(start, len, val) in &r.runs {
        if cp >= val && cp - val < len {
            consider(start + (cp - val));
        }
    }
    best
}

/// "Index gb18030 ranges code point".
pub(crate) fn gb18030_ranges_code_point(pointer: u32) -> Option<u32> {
    if (pointer > 39419 && pointer < 189000) || pointer > 1237575 {
        return None;
    }
    if pointer >= 189000 {
        return Some(0x10000 + pointer - 189000);
    }
    if pointer == 7457 {
        return Some(0xE7C7);
    }
    let r = parsed().ranges;
    let (mut lo, mut hi) = (0, r.len() / 8);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if u32_at(r, mid * 8) <= pointer {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    let i = lo.checked_sub(1)?;
    Some(u32_at(r, i * 8 + 4) + pointer - u32_at(r, i * 8))
}

/// "Index gb18030 ranges pointer".
pub(crate) fn gb18030_ranges_pointer(cp: u32) -> u32 {
    if cp >= 0x10000 {
        return 189000 + cp - 0x10000;
    }
    if cp == 0xE7C7 {
        return 7457;
    }
    let r = parsed().ranges;
    let n = r.len() / 8;
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if u32_at(r, mid * 8 + 4) <= cp {
            lo = mid + 1;
        } else {
            hi = mid;
        }
    }
    match lo.checked_sub(1) {
        Some(i) => u32_at(r, i * 8) + cp - u32_at(r, i * 8 + 4),
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blob_is_well_formed() {
        let p = parse(BLOB).expect("indices.bin valido");
        for (i, b) in p.blocks.iter().enumerate() {
            assert!(b.nsegs() > 0, "indice {i}");
            // Tramos ordenados y sin solaparse; los literales caben en su tabla.
            for s in 1..b.nsegs() {
                let (a, l, _) = b.seg(s - 1);
                assert!(a + l <= b.seg(s).0, "indice {i} tramo {s}");
            }
            for s in 0..b.nsegs() {
                let (_, l, v) = b.seg(s);
                if v & LITERAL != 0 {
                    assert!(((v & !LITERAL) + l) as usize <= b.lits.len() / 2, "indice {i} tramo {s}");
                }
            }
        }
        assert_eq!(p.ranges.len() / 8, 207);
        assert!(parse(b"RSMIDX01").is_none());
        assert!(parse(&BLOB[..BLOB.len() / 2]).is_none());
    }

    #[test]
    fn lookups() {
        assert_eq!(code_point(Index::Jis0208, 0), Some(0x3000));
        assert_eq!(code_point(Index::Jis0208, 11104), None);
        assert_eq!(code_point(Index::Big5, 947), Some(0x27267));
        assert_eq!(code_point(Index::Big5, 0), None);
        assert_eq!(code_point(Index::Katakana, 0), Some(0x3002));
        assert_eq!(code_point(Index::Gb18030, 1 << 20), None);
        assert_eq!(pointer(Index::Big5, 0x2550, false, |_| true), Some(5247));
        assert_eq!(pointer(Index::Big5, 0x2550, true, |_| true), Some(18991));
        assert_eq!(gb18030_ranges_code_point(0), Some(0x80));
        assert_eq!(gb18030_ranges_code_point(39420), None);
        assert_eq!(gb18030_ranges_pointer(0x80), 0);
        assert_eq!(gb18030_ranges_pointer(0xFFFF), 39419);
    }

    #[test]
    fn reverse_tables_memory() {
        // Construir todas las tablas inversas cuesta lo que se dice en la cabecera del modulo.
        for i in [Index::Jis0208, Index::Jis0212, Index::Gb18030, Index::Big5, Index::EucKr, Index::Katakana] {
            let _ = pointer(i, 0x4E00, false, |_| true);
        }
        let bytes = reverse_bytes();
        eprintln!("tablas inversas: {bytes} bytes");
        assert!(bytes < 160 * 1024, "{bytes} bytes");
        assert!(bytes > 60 * 1024, "{bytes} bytes");
    }
}
