//! Encoding Standard (WHATWG): etiquetas, decodificadores y codificadores de todas sus
//! codificaciones, y la deteccion previa al analisis de HTML (BOM, prescan y heuristica).
//!
//! - [`Encoding::for_label`]: "get an encoding" (recorta solo espacios ASCII).
//! - [`Decoder`]: decodificacion por trozos, con modo `replacement` o `fatal` y BOM opcional.
//! - [`Encoder`] y [`encode`]: codificacion con modo `fatal` o `html` (`&#NNNN;`).
//! - [`prescan`], [`sniff_bom`] y [`detect`]: lo que decide la codificacion de un documento.
//!
//! Las tablas de indices vienen del estandar (`data/`, con su aviso de licencia) y se generan con
//! `cargo x codificaciones`. Toda entrada se trata como hostil: sin panicos y en tiempo lineal.
#![doc(test(attr(forbid(unsafe_code))))]
#![forbid(unsafe_code)]

mod decode;
mod detect;
mod encode;
mod index;
mod prescan;
#[rustfmt::skip]
mod tables;

pub use decode::{Bom, DecodeError, Decoder, decode_bytes, decode_without_bom};
pub use detect::{Detection, MIN_CHARS, MIN_CHARS_WITH_HINT, detect};
pub use encode::{EncodeError, Encoder, encode, encode_or_fail, encode_or_fail_for_url};
pub use index::reverse_bytes as encoder_table_bytes;
pub use prescan::prescan;

/// Una codificacion del estandar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Encoding {
    Utf8,
    Utf16Le,
    Utf16Be,
    Replacement,
    XUserDefined,
    Ibm866,
    Iso8859_2,
    Iso8859_3,
    Iso8859_4,
    Iso8859_5,
    Iso8859_6,
    Iso8859_7,
    Iso8859_8,
    Iso8859_8I,
    Iso8859_10,
    Iso8859_13,
    Iso8859_14,
    Iso8859_15,
    Iso8859_16,
    Koi8R,
    Koi8U,
    Macintosh,
    Windows874,
    Windows1250,
    Windows1251,
    Windows1252,
    Windows1253,
    Windows1254,
    Windows1255,
    Windows1256,
    Windows1257,
    Windows1258,
    XMacCyrillic,
    Gbk,
    Gb18030,
    Big5,
    EucJp,
    Iso2022Jp,
    ShiftJis,
    EucKr,
}

/// Longitud maxima de una etiqueta valida (con margen); las mas largas no pueden coincidir.
const MAX_LABEL_LEN: usize = 32;

impl Encoding {
    /// "Get an encoding": recorta espacios ASCII (tabulador, LF, FF, CR y espacio; nada mas) y
    /// compara sin distinguir mayusculas ASCII.
    pub fn for_label(label: &[u8]) -> Option<Encoding> {
        let start = label.iter().position(|&b| !is_ascii_ws(b))?;
        let end = label.iter().rposition(|&b| !is_ascii_ws(b))? + 1;
        let label = &label[start..end];
        if label.len() > MAX_LABEL_LEN {
            return None;
        }
        let mut buf = [0u8; MAX_LABEL_LEN];
        for (d, s) in buf.iter_mut().zip(label) {
            *d = s.to_ascii_lowercase();
        }
        let key = std::str::from_utf8(&buf[..label.len()]).ok()?;
        tables::LABELS.binary_search_by(|(l, _)| (*l).cmp(key)).ok().map(|i| tables::LABELS[i].1)
    }

    /// Nombre canonico segun el Encoding Standard.
    pub fn name(self) -> &'static str {
        match self {
            Encoding::Utf8 => "UTF-8",
            Encoding::Utf16Le => "UTF-16LE",
            Encoding::Utf16Be => "UTF-16BE",
            Encoding::Replacement => "replacement",
            Encoding::XUserDefined => "x-user-defined",
            Encoding::Ibm866 => "IBM866",
            Encoding::Iso8859_2 => "ISO-8859-2",
            Encoding::Iso8859_3 => "ISO-8859-3",
            Encoding::Iso8859_4 => "ISO-8859-4",
            Encoding::Iso8859_5 => "ISO-8859-5",
            Encoding::Iso8859_6 => "ISO-8859-6",
            Encoding::Iso8859_7 => "ISO-8859-7",
            Encoding::Iso8859_8 => "ISO-8859-8",
            Encoding::Iso8859_8I => "ISO-8859-8-I",
            Encoding::Iso8859_10 => "ISO-8859-10",
            Encoding::Iso8859_13 => "ISO-8859-13",
            Encoding::Iso8859_14 => "ISO-8859-14",
            Encoding::Iso8859_15 => "ISO-8859-15",
            Encoding::Iso8859_16 => "ISO-8859-16",
            Encoding::Koi8R => "KOI8-R",
            Encoding::Koi8U => "KOI8-U",
            Encoding::Macintosh => "macintosh",
            Encoding::Windows874 => "windows-874",
            Encoding::Windows1250 => "windows-1250",
            Encoding::Windows1251 => "windows-1251",
            Encoding::Windows1252 => "windows-1252",
            Encoding::Windows1253 => "windows-1253",
            Encoding::Windows1254 => "windows-1254",
            Encoding::Windows1255 => "windows-1255",
            Encoding::Windows1256 => "windows-1256",
            Encoding::Windows1257 => "windows-1257",
            Encoding::Windows1258 => "windows-1258",
            Encoding::XMacCyrillic => "x-mac-cyrillic",
            Encoding::Gbk => "GBK",
            Encoding::Gb18030 => "gb18030",
            Encoding::Big5 => "Big5",
            Encoding::EucJp => "EUC-JP",
            Encoding::Iso2022Jp => "ISO-2022-JP",
            Encoding::ShiftJis => "Shift_JIS",
            Encoding::EucKr => "EUC-KR",
        }
    }

    /// "Get an output encoding": la que usan las URL y los formularios.
    pub fn output_encoding(self) -> Encoding {
        match self {
            Encoding::Replacement | Encoding::Utf16Le | Encoding::Utf16Be => Encoding::Utf8,
            e => e,
        }
    }

    /// Los bytes ASCII significan lo mismo que en ASCII (no es asi en UTF-16, ISO-2022-JP ni
    /// `replacement`). Un `<meta>` tardio solo puede cambiar la codificacion al vuelo entre estas.
    pub fn is_ascii_compatible(self) -> bool {
        !matches!(self, Encoding::Utf16Le | Encoding::Utf16Be | Encoding::Iso2022Jp | Encoding::Replacement)
    }

    /// Tabla de los bytes 0x80..=0xFF para las codificaciones de un byte.
    pub(crate) fn single_byte_table(self) -> Option<&'static [u16; 128]> {
        use tables as t;
        Some(match self {
            Encoding::Ibm866 => &t::IBM866,
            Encoding::Iso8859_2 => &t::ISO8859_2,
            Encoding::Iso8859_3 => &t::ISO8859_3,
            Encoding::Iso8859_4 => &t::ISO8859_4,
            Encoding::Iso8859_5 => &t::ISO8859_5,
            Encoding::Iso8859_6 => &t::ISO8859_6,
            Encoding::Iso8859_7 => &t::ISO8859_7,
            Encoding::Iso8859_8 | Encoding::Iso8859_8I => &t::ISO8859_8,
            Encoding::Iso8859_10 => &t::ISO8859_10,
            Encoding::Iso8859_13 => &t::ISO8859_13,
            Encoding::Iso8859_14 => &t::ISO8859_14,
            Encoding::Iso8859_15 => &t::ISO8859_15,
            Encoding::Iso8859_16 => &t::ISO8859_16,
            Encoding::Koi8R => &t::KOI8R,
            Encoding::Koi8U => &t::KOI8U,
            Encoding::Macintosh => &t::MACINTOSH,
            Encoding::Windows874 => &t::WINDOWS874,
            Encoding::Windows1250 => &t::WINDOWS1250,
            Encoding::Windows1251 => &t::WINDOWS1251,
            Encoding::Windows1252 => &t::WINDOWS1252,
            Encoding::Windows1253 => &t::WINDOWS1253,
            Encoding::Windows1254 => &t::WINDOWS1254,
            Encoding::Windows1255 => &t::WINDOWS1255,
            Encoding::Windows1256 => &t::WINDOWS1256,
            Encoding::Windows1257 => &t::WINDOWS1257,
            Encoding::Windows1258 => &t::WINDOWS1258,
            Encoding::XMacCyrillic => &t::XMACCYRILLIC,
            _ => return None,
        })
    }

    /// Todas las codificaciones, en el orden del enum.
    pub fn all() -> &'static [Encoding] {
        use Encoding::*;
        &[
            Utf8,
            Utf16Le,
            Utf16Be,
            Replacement,
            XUserDefined,
            Ibm866,
            Iso8859_2,
            Iso8859_3,
            Iso8859_4,
            Iso8859_5,
            Iso8859_6,
            Iso8859_7,
            Iso8859_8,
            Iso8859_8I,
            Iso8859_10,
            Iso8859_13,
            Iso8859_14,
            Iso8859_15,
            Iso8859_16,
            Koi8R,
            Koi8U,
            Macintosh,
            Windows874,
            Windows1250,
            Windows1251,
            Windows1252,
            Windows1253,
            Windows1254,
            Windows1255,
            Windows1256,
            Windows1257,
            Windows1258,
            XMacCyrillic,
            Gbk,
            Gb18030,
            Big5,
            EucJp,
            Iso2022Jp,
            ShiftJis,
            EucKr,
        ]
    }
}

pub(crate) fn is_ascii_ws(b: u8) -> bool {
    matches!(b, b'\t' | b'\n' | 0x0C | b'\r' | b' ')
}

/// "BOM sniff": la codificacion que indica una marca de orden de bytes y la longitud de la marca.
pub fn sniff_bom(bytes: &[u8]) -> Option<(Encoding, usize)> {
    match bytes {
        [0xEF, 0xBB, 0xBF, ..] => Some((Encoding::Utf8, 3)),
        [0xFE, 0xFF, ..] => Some((Encoding::Utf16Be, 2)),
        [0xFF, 0xFE, ..] => Some((Encoding::Utf16Le, 2)),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels() {
        assert_eq!(Encoding::for_label(b"utf-8"), Some(Encoding::Utf8));
        assert_eq!(Encoding::for_label(b"  UTF8\t"), Some(Encoding::Utf8));
        assert_eq!(Encoding::for_label(b"\x0C\r\nutf8 "), Some(Encoding::Utf8));
        assert_eq!(Encoding::for_label(b"latin1"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"ISO-8859-1"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"ascii"), Some(Encoding::Windows1252));
        assert_eq!(Encoding::for_label(b"iso-8859-8-i"), Some(Encoding::Iso8859_8I));
        assert_eq!(Encoding::for_label(b"utf-16"), Some(Encoding::Utf16Le));
        assert_eq!(Encoding::for_label(b"iso-2022-kr"), Some(Encoding::Replacement));
        assert_eq!(Encoding::for_label(b"koi8-ru"), Some(Encoding::Koi8U));
        assert_eq!(Encoding::for_label(b"shift_jis"), Some(Encoding::ShiftJis));
        assert_eq!(Encoding::for_label(b"windows-31j"), Some(Encoding::ShiftJis));
        assert_eq!(Encoding::for_label(b"gbk"), Some(Encoding::Gbk));
        assert_eq!(Encoding::for_label(b"gb2312"), Some(Encoding::Gbk));
        assert_eq!(Encoding::for_label(b"GB18030"), Some(Encoding::Gb18030));
        assert_eq!(Encoding::for_label(b"big5-hkscs"), Some(Encoding::Big5));
        assert_eq!(Encoding::for_label(b"x-euc-jp"), Some(Encoding::EucJp));
        assert_eq!(Encoding::for_label(b"csiso2022jp"), Some(Encoding::Iso2022Jp));
        assert_eq!(Encoding::for_label(b"windows-949"), Some(Encoding::EucKr));
        assert_eq!(Encoding::for_label(b"utf-7"), None);
        assert_eq!(Encoding::for_label(b""), None);
        assert_eq!(Encoding::for_label(b"   "), None);
        assert_eq!(Encoding::for_label(&[b'a'; 1000]), None);
        assert_eq!(Encoding::for_label("utf-8\u{e9}".as_bytes()), None);
        // Solo espacios ASCII: ni el tabulador vertical ni los espacios Unicode.
        assert_eq!(Encoding::for_label(b"\x0Bunicode-1-1-utf-8"), None);
        assert_eq!(Encoding::for_label("\u{a0}utf-8".as_bytes()), None);
        assert_eq!(Encoding::for_label("utf-8\u{2028}".as_bytes()), None);
        assert_eq!(Encoding::Windows1252.name(), "windows-1252");
        // La tabla esta ordenada (requisito de la busqueda binaria) y cada etiqueta se encuentra.
        assert!(tables::LABELS.windows(2).all(|w| w[0].0 < w[1].0));
        for (l, e) in tables::LABELS {
            assert_eq!(Encoding::for_label(l.as_bytes()), Some(*e));
            assert_eq!(Encoding::for_label(l.to_ascii_uppercase().as_bytes()), Some(*e));
        }
        // Cada codificacion tiene al menos una etiqueta y su nombre la designa.
        for &e in Encoding::all() {
            assert_eq!(Encoding::for_label(e.name().as_bytes()), Some(e), "{e:?}");
        }
    }

    #[test]
    fn output_encoding() {
        assert_eq!(Encoding::Utf16Be.output_encoding(), Encoding::Utf8);
        assert_eq!(Encoding::Replacement.output_encoding(), Encoding::Utf8);
        assert_eq!(Encoding::ShiftJis.output_encoding(), Encoding::ShiftJis);
        assert_eq!(Encoding::XUserDefined.output_encoding(), Encoding::XUserDefined);
    }

    #[test]
    fn bom() {
        assert_eq!(sniff_bom(b"\xEF\xBB\xBFx"), Some((Encoding::Utf8, 3)));
        assert_eq!(sniff_bom(b"\xFE\xFF"), Some((Encoding::Utf16Be, 2)));
        assert_eq!(sniff_bom(b"\xFF\xFE\x00"), Some((Encoding::Utf16Le, 2)));
        assert_eq!(sniff_bom(b"\xEF\xBB"), None);
        assert_eq!(sniff_bom(b""), None);
    }
}
