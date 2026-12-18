use super::*;

fn decode_all(enc: Encoding, bytes: &[u8]) -> String {
    let mut out = String::new();
    Decoder::new(enc).decode(bytes, true, &mut out);
    out
}

fn decode_split(enc: Encoding, bytes: &[u8], at: &[usize]) -> String {
    let mut out = String::new();
    let mut d = Decoder::new(enc);
    let mut prev = 0;
    for &i in at {
        d.decode(&bytes[prev..i], false, &mut out);
        prev = i;
    }
    d.decode(&bytes[prev..], true, &mut out);
    out
}

fn fatal(enc: Encoding, bytes: &[u8]) -> Result<String, DecodeError> {
    let mut out = String::new();
    Decoder::with_options(enc, true, Bom::Keep).try_decode(bytes, true, &mut out)?;
    Ok(out)
}

#[test]
fn utf8_split_everywhere() {
    let text = "a\u{e9}\u{20ac}\u{1F600}z \u{ff}";
    let mut bytes = text.as_bytes().to_vec();
    bytes.extend_from_slice(b"\xE2\x82\xF0\x9F\x98\xED\xA0\x80\xC0\xAF\x80");
    bytes.extend_from_slice("fin\u{1F600}".as_bytes());
    let whole = decode_all(Encoding::Utf8, &bytes);
    for i in 0..=bytes.len() {
        assert_eq!(decode_split(Encoding::Utf8, &bytes, &[i]), whole, "corte en {i}");
        for j in i..=bytes.len() {
            assert_eq!(decode_split(Encoding::Utf8, &bytes, &[i, j]), whole);
        }
    }
    // Byte a byte.
    let every: Vec<usize> = (1..bytes.len()).collect();
    assert_eq!(decode_split(Encoding::Utf8, &bytes, &every), whole);
}

#[test]
fn utf8_replacement_counts() {
    let r = |b: &[u8]| decode_all(Encoding::Utf8, b).chars().filter(|&c| c == REPLACEMENT).count();
    assert_eq!(r(b"\x80"), 1);
    assert_eq!(r(b"\xE2\x82"), 1);
    assert_eq!(r(b"\xE2\x82A"), 1);
    assert_eq!(r(b"\xF0\x9F\x98"), 1);
    assert_eq!(r(b"\xED\xA0\x80"), 3);
    assert_eq!(r(b"\xC0\xAF"), 2);
    assert_eq!(r(b"\xF4\x90\x80\x80"), 4);
    assert_eq!(r(b"\xE0\x80"), 2);
    assert_eq!(r(b"\xFF\xFE"), 2);
    assert_eq!(decode_all(Encoding::Utf8, b"\xE2\x82A"), "\u{FFFD}A");
    // Secuencia incompleta al final de un trozo no final: se guarda.
    let mut out = String::new();
    let mut d = Decoder::new(Encoding::Utf8);
    d.decode(b"\xE2", false, &mut out);
    assert_eq!(out, "");
    d.decode(b"", false, &mut out);
    d.decode(b"\x82", false, &mut out);
    d.decode(b"\xAC", true, &mut out);
    assert_eq!(out, "\u{20AC}");
    let mut out = String::new();
    let mut d = Decoder::new(Encoding::Utf8);
    d.decode(b"\xE2\x82", false, &mut out);
    d.decode(b"", true, &mut out);
    assert_eq!(out, "\u{FFFD}");
}

#[test]
fn utf16() {
    let s = "a\u{e9}\u{1F600}z";
    let le: Vec<u8> = s.encode_utf16().flat_map(u16::to_le_bytes).collect();
    let be: Vec<u8> = s.encode_utf16().flat_map(u16::to_be_bytes).collect();
    for i in 0..=le.len() {
        assert_eq!(decode_split(Encoding::Utf16Le, &le, &[i]), s);
        assert_eq!(decode_split(Encoding::Utf16Be, &be, &[i]), s);
    }
    let every: Vec<usize> = (1..le.len()).collect();
    assert_eq!(decode_split(Encoding::Utf16Le, &le, &every), s);
    // Sustitutos sin pareja.
    assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8A\x00"), "\u{FFFD}A");
    assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xDCA\x00"), "\u{FFFD}A");
    assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8\x00\xD8\x00\xDC"), "\u{FFFD}\u{10000}");
    assert_eq!(decode_all(Encoding::Utf16Le, b"\x00\xD8"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::Utf16Le, b"A\x00B"), "A\u{FFFD}");
    assert_eq!(decode_split(Encoding::Utf16Be, b"\xD8\x00\xDC\x00", &[1, 2, 3]), "\u{10000}");
}

#[test]
fn single_byte_encodings() {
    assert_eq!(decode_all(Encoding::Windows1252, b"\x80"), "\u{20AC}");
    assert_eq!(decode_all(Encoding::Windows1252, b"a\xE9b\x81"), "a\u{e9}b\u{81}");
    assert_eq!(decode_all(Encoding::Iso8859_5, b"\xB0"), "\u{410}");
    assert_eq!(decode_all(Encoding::Koi8R, b"\xC1"), "\u{430}");
    assert_eq!(decode_all(Encoding::Iso8859_8I, b"\xE0"), "\u{5D0}");
    // Byte sin asignar.
    assert_eq!(decode_all(Encoding::Windows874, b"\xDB"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::XUserDefined, b"a\x80\xFF"), "a\u{F780}\u{F7FF}");
    let mut out = String::new();
    let mut d = Decoder::new(Encoding::Replacement);
    d.decode(b"", false, &mut out);
    d.decode(b"abc", false, &mut out);
    d.decode(b"def", true, &mut out);
    assert_eq!(out, "\u{FFFD}");
    // Todas las tablas cubren los 256 bytes sin fallar.
    let all: Vec<u8> = (0..=255).collect();
    for (_, e) in crate::tables::LABELS {
        let _ = decode_all(*e, &all);
    }
}

#[test]
fn cjk_known_sequences() {
    assert_eq!(decode_all(Encoding::ShiftJis, b"\x93\xFA\x96\x7B\x8C\xEA\xB1\\\x80"), "日本語\u{ff71}\\\u{80}");
    // EUDC de Windows: area de uso privado.
    assert_eq!(decode_all(Encoding::ShiftJis, b"\xF0\x40\xF9\xFC"), "\u{e000}\u{e757}");
    assert_eq!(decode_all(Encoding::EucJp, b"\xC6\xFC\xCB\xDC\xB8\xEC\x8E\xB1\x8F\xB0\xA1\x8F\xA2\xAF"), "日本語\u{ff71}\u{4e02}\u{2d8}");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"a\x1B$BF|K\\8l\x1B(Bb\x1B(J\\~\x1B(I1\x1B(B"), "a日本語b\u{a5}\u{203e}\u{ff71}");
    assert_eq!(decode_all(Encoding::Gbk, b"\xD6\xD0\xCE\xC4\x80"), "中文\u{20ac}");
    assert_eq!(decode_all(Encoding::Gb18030, b"\x81\x30\x81\x30\x84\x31\xA4\x39\x90\x30\x81\x30\xE3\x32\x9A\x35"), "\u{80}\u{ffff}\u{10000}\u{10ffff}");
    assert_eq!(decode_all(Encoding::Gb18030, b"\x81\x35\xF4\x37\xA3\xA0"), "\u{e7c7}\u{3000}");
    assert_eq!(decode_all(Encoding::Big5, b"\xA4\xA4\xA4\xE5\x87\x45\x88\x62\x88\x64"), "中文\u{27267}\u{ca}\u{304}\u{ca}\u{30c}");
    assert_eq!(decode_all(Encoding::EucKr, b"\xC7\xD1\xB1\xB9\xBE\xEE"), "한국어");
}

#[test]
fn cjk_errors() {
    // Byte final invalido: error y el ASCII se vuelve a leer.
    assert_eq!(decode_all(Encoding::ShiftJis, b"\x81\x20a"), "\u{FFFD} a");
    assert_eq!(decode_all(Encoding::ShiftJis, b"\xA0\xFD\x81"), "\u{FFFD}\u{FFFD}\u{FFFD}");
    assert_eq!(decode_all(Encoding::EucJp, b"\xA1\x41\x8E\x41\x8F\xA1"), "\u{FFFD}A\u{FFFD}A\u{FFFD}");
    assert_eq!(decode_all(Encoding::EucKr, b"\x81\x20\xFF"), "\u{FFFD} \u{FFFD}");
    assert_eq!(decode_all(Encoding::Big5, b"\x81\x40\xA4"), "\u{FFFD}@\u{FFFD}");
    // gb18030: cuarto byte invalido devuelve el segundo, el tercero y el cuarto.
    assert_eq!(decode_all(Encoding::Gb18030, b"\x81\x30\x81\x20"), "\u{FFFD}0\u{FFFD} ");
    assert_eq!(decode_all(Encoding::Gb18030, b"\x81\x30\x20"), "\u{FFFD}0 ");
    assert_eq!(decode_all(Encoding::Gb18030, b"\x81\x30\x81"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::Gb18030, b"\x84\x31\xA5\x30"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::Gb18030, b"\xFF\x81\x7F"), "\u{FFFD}\u{FFFD}\u{7f}");
    // ISO-2022-JP: escape incompleto o desconocido, salida vacia entre dos escapes.
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B$"), "\u{FFFD}$");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B(Xa"), "\u{FFFD}(Xa");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B(J\x1B(Ba"), "\u{FFFD}a");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B$BF"), "\u{FFFD}");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x0E\x80"), "\u{FFFD}\u{FFFD}");
    assert_eq!(decode_all(Encoding::Iso2022Jp, b"\x1B$BF\x1B(Ba"), "\u{FFFD}a");
}

#[test]
fn fatal_mode() {
    assert_eq!(fatal(Encoding::ShiftJis, b"\x93\xFA"), Ok("日".into()));
    assert_eq!(fatal(Encoding::ShiftJis, b"\x93"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Utf8, b"a\xFFb"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Utf8, b"a\xE2\x82"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Utf16Le, b"\x00\xD8"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Windows874, b"\xDB"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Replacement, b"a"), Err(DecodeError));
    assert_eq!(fatal(Encoding::Replacement, b""), Ok(String::new()));
    // Tras un error, el decodificador vuelve a empezar.
    let mut d = Decoder::with_options(Encoding::Utf8, true, Bom::Keep);
    let mut out = String::new();
    assert!(d.try_decode(b"\xE2\x82", false, &mut out).is_ok());
    assert!(d.try_decode(b"A", false, &mut out).is_err());
    out.clear();
    assert!(d.try_decode(b"ok", true, &mut out).is_ok());
    assert_eq!(out, "ok");
}

#[test]
fn bom_modes() {
    let run = |e, bom, chunks: &[&[u8]]| {
        let mut d = Decoder::with_options(e, false, bom);
        let mut out = String::new();
        for (i, c) in chunks.iter().enumerate() {
            d.decode(c, i + 1 == chunks.len(), &mut out);
        }
        (out, d.encoding())
    };
    assert_eq!(run(Encoding::Utf8, Bom::Strip, &[b"\xEF\xBB\xBFa\xEF\xBB\xBF"]).0, "a\u{feff}");
    assert_eq!(run(Encoding::Utf8, Bom::Strip, &[b"\xEF", b"\xBB", b"\xBF", b"a"]).0, "a");
    assert_eq!(run(Encoding::Utf8, Bom::Keep, &[b"\xEF\xBB\xBFa"]).0, "\u{feff}a");
    assert_eq!(run(Encoding::Utf16Le, Bom::Strip, &[b"\xFF\xFEa\x00"]).0, "a");
    // La marca de otra codificacion no se quita en Strip.
    assert_eq!(run(Encoding::Utf16Le, Bom::Strip, &[b"\xFE\xFF"]).0, "\u{fffe}");
    assert_eq!(run(Encoding::Windows1252, Bom::Strip, &[b"\xEF\xBB\xBF"]).0, "\u{ef}\u{bb}\u{bf}");
    // Sniff: la marca manda, troceada o no.
    assert_eq!(run(Encoding::Windows1252, Bom::Sniff, &[b"\xFE\xFF\x00a"]), ("a".into(), Encoding::Utf16Be));
    assert_eq!(run(Encoding::Windows1252, Bom::Sniff, &[b"\xEF", b"\xBB\xBF\xC3", b"\xA9"]), ("\u{e9}".into(), Encoding::Utf8));
    assert_eq!(run(Encoding::Windows1252, Bom::Sniff, &[b"\xEF", b"\xBBx"]), ("\u{ef}\u{bb}x".into(), Encoding::Windows1252));
    assert_eq!(run(Encoding::Windows1252, Bom::Sniff, &[b"\xEF", b""]), ("\u{ef}".into(), Encoding::Windows1252));
    assert_eq!(decode_bytes(b"\xFF\xFEa\x00", Encoding::ShiftJis), ("a".into(), Encoding::Utf16Le));
    assert_eq!(decode_bytes(b"\x93\xFA", Encoding::ShiftJis), ("日".into(), Encoding::ShiftJis));
    assert_eq!(decode_without_bom(b"\xEF\xBB\xBFa", Encoding::Utf8), "\u{feff}a");
}

/// Mezcla de secuencias validas, invalidas y cortadas para cada codificacion de varios bytes.
fn mixed(e: Encoding) -> Vec<u8> {
    let mut b = Vec::new();
    for x in [0x81u8, 0x8E, 0x8F, 0xA1, 0xA4, 0xB0, 0xC7, 0xE0, 0xFE, 0xFF] {
        for y in [0x20u8, 0x30, 0x39, 0x40, 0x41, 0x5C, 0x7E, 0x7F, 0x80, 0x81, 0xA1, 0xA4, 0xFE] {
            b.extend_from_slice(&[x, y]);
        }
        b.extend_from_slice(&[x, 0x30, 0x81, 0x30, x, 0x31, b'a']);
    }
    if e == Encoding::Iso2022Jp {
        b.extend_from_slice(b"\x1B$BF|K\\\x1B(J\\\x1B(I1\x1B$\x1B(\x1B(B\x1BX\x1B$@0!");
    }
    b
}

#[test]
fn cjk_split_everywhere() {
    for e in [Encoding::ShiftJis, Encoding::EucJp, Encoding::Iso2022Jp, Encoding::Gbk, Encoding::Gb18030, Encoding::Big5, Encoding::EucKr] {
        let bytes = mixed(e);
        let whole = decode_all(e, &bytes);
        for i in 0..=bytes.len() {
            assert_eq!(decode_split(e, &bytes, &[i]), whole, "{e:?} corte en {i}");
        }
        let every: Vec<usize> = (1..bytes.len()).collect();
        assert_eq!(decode_split(e, &bytes, &every), whole, "{e:?} byte a byte");
    }
}

#[test]
fn every_two_byte_sequence_is_safe() {
    // Todos los pares (y tres y cuatro bytes de gb18030 en sus rangos): sin panicos, y cada
    // decodificacion produce al menos un caracter por cada par que no es de continuacion.
    for e in [Encoding::ShiftJis, Encoding::EucJp, Encoding::Iso2022Jp, Encoding::Gbk, Encoding::Big5, Encoding::EucKr] {
        let mut b = Vec::with_capacity(256 * 256 * 3);
        for x in 0..=255u8 {
            for y in 0..=255u8 {
                b.extend_from_slice(&[x, y, b'\n']);
            }
        }
        let s = decode_all(e, &b);
        assert!(s.chars().filter(|&c| c == '\n').count() >= 65_000, "{e:?}");
    }
    let mut b = Vec::new();
    for a in [0x81u8, 0x84, 0x85, 0x8F, 0x90, 0xE3, 0xE4, 0xFE] {
        for c in 0x81..=0xFEu8 {
            for d in [0x30u8, 0x35, 0x39] {
                b.extend_from_slice(&[a, 0x30, c, d, a, 0x39, c, d]);
            }
        }
    }
    let _ = decode_all(Encoding::Gb18030, &b);
}
