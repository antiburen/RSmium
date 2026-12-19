//! Propiedades Unicode compactas (generadas desde el UCD) y algoritmos UAX 9, 14 y 29.

pub mod bidi;
pub mod linebreak;
pub mod segment;
#[rustfmt::skip]
mod tables;

pub use tables::*;

/// Registro empaquetado de propiedades de un punto de codigo.
#[inline]
fn record(c: u32) -> u64 {
    let c = if c > 0x10FFFF { 0x10FFFF } else { c } as usize;
    let s1 = tables::STAGE1[c >> 8] as usize;
    let s2 = tables::STAGE2[s1 * tables::BLOCK2 + ((c >> 4) & 15)] as usize;
    let v = tables::STAGE3[s2 * tables::BLOCK3 + (c & 15)] as usize;
    tables::RECORDS[v]
}

/// Clases bidi (indices del generador).
pub mod bc {
    pub const L: u8 = 0;
    pub const R: u8 = 1;
    pub const AL: u8 = 2;
    pub const EN: u8 = 3;
    pub const ES: u8 = 4;
    pub const ET: u8 = 5;
    pub const AN: u8 = 6;
    pub const CS: u8 = 7;
    pub const NSM: u8 = 8;
    pub const BN: u8 = 9;
    pub const B: u8 = 10;
    pub const S: u8 = 11;
    pub const WS: u8 = 12;
    pub const ON: u8 = 13;
    pub const LRE: u8 = 14;
    pub const LRO: u8 = 15;
    pub const RLE: u8 = 16;
    pub const RLO: u8 = 17;
    pub const PDF: u8 = 18;
    pub const LRI: u8 = 19;
    pub const RLI: u8 = 20;
    pub const FSI: u8 = 21;
    pub const PDI: u8 = 22;
}

/// Grapheme_Cluster_Break.
pub mod gcb {
    pub const XX: u8 = 0;
    pub const CR: u8 = 1;
    pub const LF: u8 = 2;
    pub const CN: u8 = 3;
    pub const EX: u8 = 4;
    pub const ZWJ: u8 = 5;
    pub const RI: u8 = 6;
    pub const PP: u8 = 7;
    pub const SM: u8 = 8;
    pub const L: u8 = 9;
    pub const V: u8 = 10;
    pub const T: u8 = 11;
    pub const LV: u8 = 12;
    pub const LVT: u8 = 13;
}

/// Word_Break.
pub mod wb {
    pub const XX: u8 = 0;
    pub const CR: u8 = 1;
    pub const LF: u8 = 2;
    pub const NL: u8 = 3;
    pub const EXTEND: u8 = 4;
    pub const ZWJ: u8 = 5;
    pub const RI: u8 = 6;
    pub const FO: u8 = 7;
    pub const KA: u8 = 8;
    pub const HL: u8 = 9;
    pub const LE: u8 = 10;
    pub const SQ: u8 = 11;
    pub const DQ: u8 = 12;
    pub const MN: u8 = 13;
    pub const ML: u8 = 14;
    pub const MB: u8 = 15;
    pub const NU: u8 = 16;
    pub const EX: u8 = 17;
    pub const WSEG: u8 = 18;
}

/// Line_Break.
pub mod lb {
    pub const XX: u8 = 0;
    pub const BK: u8 = 1;
    pub const CR: u8 = 2;
    pub const LF: u8 = 3;
    pub const NL: u8 = 4;
    pub const SP: u8 = 5;
    pub const ZW: u8 = 6;
    pub const ZWJ: u8 = 7;
    pub const CM: u8 = 8;
    pub const WJ: u8 = 9;
    pub const GL: u8 = 10;
    pub const BA: u8 = 11;
    pub const BB: u8 = 12;
    pub const B2: u8 = 13;
    pub const HY: u8 = 14;
    pub const HH: u8 = 15;
    pub const CB: u8 = 16;
    pub const CL: u8 = 17;
    pub const CP: u8 = 18;
    pub const EX: u8 = 19;
    pub const IN: u8 = 20;
    pub const NS: u8 = 21;
    pub const OP: u8 = 22;
    pub const QU: u8 = 23;
    pub const IS: u8 = 24;
    pub const NU: u8 = 25;
    pub const PO: u8 = 26;
    pub const PR: u8 = 27;
    pub const SY: u8 = 28;
    pub const AI: u8 = 29;
    pub const AL: u8 = 30;
    pub const CJ: u8 = 31;
    pub const EB: u8 = 32;
    pub const EM: u8 = 33;
    pub const H2: u8 = 34;
    pub const H3: u8 = 35;
    pub const HL: u8 = 36;
    pub const ID: u8 = 37;
    pub const JL: u8 = 38;
    pub const JV: u8 = 39;
    pub const JT: u8 = 40;
    pub const RI: u8 = 41;
    pub const SA: u8 = 42;
    pub const SG: u8 = 43;
    pub const AK: u8 = 44;
    pub const AP: u8 = 45;
    pub const AS: u8 = 46;
    pub const VF: u8 = 47;
    pub const VI: u8 = 48;
}

/// General_Category.
pub mod gc {
    pub const CN: u8 = 0;
    pub const LU: u8 = 1;
    pub const LL: u8 = 2;
    pub const LT: u8 = 3;
    pub const LM: u8 = 4;
    pub const LO: u8 = 5;
    pub const MN: u8 = 6;
    pub const MC: u8 = 7;
    pub const ME: u8 = 8;
    pub const ND: u8 = 9;
    pub const NL: u8 = 10;
    pub const NO: u8 = 11;
    pub const PC: u8 = 12;
    pub const PD: u8 = 13;
    pub const PS: u8 = 14;
    pub const PE: u8 = 15;
    pub const PI: u8 = 16;
    pub const PF: u8 = 17;
    pub const PO: u8 = 18;
    pub const SM: u8 = 19;
    pub const SC: u8 = 20;
    pub const SK: u8 = 21;
    pub const SO: u8 = 22;
    pub const ZS: u8 = 23;
    pub const ZL: u8 = 24;
    pub const ZP: u8 = 25;
    pub const CC: u8 = 26;
    pub const CF: u8 = 27;
    pub const CS: u8 = 28;
    pub const CO: u8 = 29;
}

/// Joining_Type.
pub mod jt {
    pub const U: u8 = 0;
    pub const C: u8 = 1;
    pub const D: u8 = 2;
    pub const R: u8 = 3;
    pub const L: u8 = 4;
    pub const T: u8 = 5;
}

#[inline]
pub fn bidi_class(c: u32) -> u8 {
    (record(c) & 0x1F) as u8
}
#[inline]
pub fn grapheme_break(c: u32) -> u8 {
    ((record(c) >> 5) & 0xF) as u8
}
#[inline]
pub fn word_break(c: u32) -> u8 {
    ((record(c) >> 9) & 0x1F) as u8
}
#[inline]
pub fn line_break(c: u32) -> u8 {
    ((record(c) >> 14) & 0x3F) as u8
}
/// East_Asian_Width en {F, W, H}.
#[inline]
pub fn is_east_asian(c: u32) -> bool {
    (record(c) >> 20) & 1 != 0
}
#[inline]
pub fn is_extended_pictographic(c: u32) -> bool {
    (record(c) >> 21) & 1 != 0
}
/// Indic_Conjunct_Break: 0 None, 1 Linker, 2 Consonant, 3 Extend.
#[inline]
pub fn incb(c: u32) -> u8 {
    ((record(c) >> 22) & 3) as u8
}
#[inline]
pub fn script(c: u32) -> Script {
    Script(((record(c) >> 24) & 0xFF) as u8)
}
#[inline]
pub fn joining_type(c: u32) -> u8 {
    ((record(c) >> 32) & 7) as u8
}
#[inline]
pub fn general_category(c: u32) -> u8 {
    ((record(c) >> 35) & 0x1F) as u8
}
#[inline]
pub fn combining_class(c: u32) -> u8 {
    ((record(c) >> 40) & 0xFF) as u8
}
#[inline]
pub fn is_mark(c: u32) -> bool {
    matches!(general_category(c), gc::MN | gc::MC | gc::ME)
}

/// Caracter espejo (Bidi_Mirroring_Glyph).
pub fn mirror(c: u32) -> Option<u32> {
    tables::MIRRORS.binary_search_by_key(&c, |m| m.0).ok().map(|i| tables::MIRRORS[i].1)
}

/// Par de corchete: (pareja, es_apertura).
pub fn bracket(c: u32) -> Option<(u32, bool)> {
    tables::BRACKETS.binary_search_by_key(&c, |m| m.0).ok().map(|i| (tables::BRACKETS[i].1, tables::BRACKETS[i].2 == 1))
}

/// Ignorable por defecto (no se dibuja si la fuente no lo tiene).
pub fn is_default_ignorable(c: u32) -> bool {
    matches!(c, 0xAD | 0x34F | 0x61C | 0x115F | 0x1160 | 0x17B4 | 0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F | 0x202A..=0x202E
        | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF | 0xFFA0 | 0xFFF0..=0xFFF8 | 0x1BCA0..=0x1BCA3
        | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

/// Escritura Unicode (indice en la tabla generada).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Script(pub u8);

impl Script {
    pub const UNKNOWN: Script = Script(SC_ZZZZ);
    pub const COMMON: Script = Script(SC_ZYYY);
    pub const INHERITED: Script = Script(SC_ZINH);
    pub const LATIN: Script = Script(SC_LATN);
    pub const GREEK: Script = Script(SC_GREK);
    pub const CYRILLIC: Script = Script(SC_CYRL);
    pub const ARABIC: Script = Script(SC_ARAB);
    pub const HEBREW: Script = Script(SC_HEBR);
    pub const HAN: Script = Script(SC_HANI);
    pub const HIRAGANA: Script = Script(SC_HIRA);
    pub const KATAKANA: Script = Script(SC_KANA);
    pub const HANGUL: Script = Script(SC_HANG);
    pub const THAI: Script = Script(SC_THAI);
    pub const DEVANAGARI: Script = Script(SC_DEVA);
    pub const SYRIAC: Script = Script(SC_SYRC);
    pub const NKO: Script = Script(SC_NKOO);
    pub const MONGOLIAN: Script = Script(SC_MONG);

    /// Codigo ISO 15924 (p. ej. "Latn").
    pub fn iso(self) -> [u8; 4] {
        tables::SCRIPT_ISO.get(self.0 as usize).copied().unwrap_or(*b"Zzzz")
    }
    /// True para Common, Inherited y Unknown.
    pub fn is_neutral(self) -> bool {
        self.0 == SC_ZZZZ || self.0 == SC_ZYYY || self.0 == SC_ZINH
    }
    /// Escritura con direccion natural derecha a izquierda.
    pub fn is_rtl(self) -> bool {
        matches!(&self.iso(), b"Arab" | b"Hebr" | b"Syrc" | b"Thaa" | b"Nkoo" | b"Adlm" | b"Mand" | b"Samr" | b"Rohg" | b"Yezi")
    }
    /// Escritura brahmica que necesita reordenacion (no soportada aun).
    pub fn is_indic(self) -> bool {
        matches!(
            &self.iso(),
            b"Deva" | b"Beng" | b"Guru" | b"Gujr" | b"Orya" | b"Taml" | b"Telu" | b"Knda" | b"Mlym" | b"Sinh" | b"Mymr" | b"Khmr" | b"Tibt" | b"Laoo"
        )
    }
    /// Escritura que usa union cursiva tipo arabe.
    pub fn uses_joining(self) -> bool {
        matches!(&self.iso(), b"Arab" | b"Syrc" | b"Nkoo" | b"Mong" | b"Mand" | b"Phag" | b"Adlm" | b"Rohg" | b"Mani" | b"Hmnp" | b"Sogd" | b"Chrs")
    }
    /// Etiquetas OpenType de script en orden de preferencia.
    pub fn ot_tags(self) -> Vec<crate::font::Tag> {
        use crate::font::Tag;
        let iso = self.iso();
        match &iso {
            b"Hira" | b"Kana" => vec![Tag(*b"kana")],
            b"Hani" => vec![Tag(*b"hani")],
            b"Hang" => vec![Tag(*b"hang")],
            b"Deva" => vec![Tag(*b"dev2"), Tag(*b"deva")],
            b"Beng" => vec![Tag(*b"bng2"), Tag(*b"beng")],
            b"Guru" => vec![Tag(*b"gur2"), Tag(*b"guru")],
            b"Gujr" => vec![Tag(*b"gjr2"), Tag(*b"gujr")],
            b"Orya" => vec![Tag(*b"ory2"), Tag(*b"orya")],
            b"Taml" => vec![Tag(*b"tml2"), Tag(*b"taml")],
            b"Telu" => vec![Tag(*b"tel2"), Tag(*b"telu")],
            b"Knda" => vec![Tag(*b"knd2"), Tag(*b"knda")],
            b"Mlym" => vec![Tag(*b"mlm2"), Tag(*b"mlym")],
            b"Mymr" => vec![Tag(*b"mym2"), Tag(*b"mymr")],
            b"Laoo" => vec![Tag(*b"lao ")],
            b"Yiii" => vec![Tag(*b"yi  ")],
            b"Nkoo" => vec![Tag(*b"nko ")],
            b"Vaii" => vec![Tag(*b"vai ")],
            _ => vec![Tag([iso[0].to_ascii_lowercase(), iso[1], iso[2], iso[3]])],
        }
    }
}
