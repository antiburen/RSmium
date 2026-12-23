//! Conformidad con los archivos de prueba del UCD. Se omite si `RSM_UCD_DIR` no esta definido
//! (los archivos de prueba no se incluyen en el repositorio).
#![forbid(unsafe_code)]

use rsm_text::unicode::{bidi::BidiInfo, linebreak::line_breaks, segment};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

fn load(name: &str) -> Option<String> {
    let dir = std::env::var("RSM_UCD_DIR").ok()?;
    std::fs::read_to_string(std::path::Path::new(&dir).join(name)).ok()
}

/// Devuelve (texto, fronteras esperadas en bytes, sin 0).
fn parse_break_line(line: &str) -> Option<(String, Vec<usize>)> {
    let line = line.split('#').next()?.trim();
    if line.is_empty() {
        return None;
    }
    let mut s = String::new();
    let mut b = Vec::new();
    for tok in line.split_whitespace() {
        match tok {
            "÷" => {
                if !s.is_empty() {
                    b.push(s.len());
                }
            }
            "×" => {}
            h => s.push(char::from_u32(u32::from_str_radix(h, 16).ok()?)?),
        }
    }
    Some((s, b))
}

fn run_breaks(file: &str, f: &dyn Fn(&str) -> Vec<usize>) {
    let Some(data) = load(file) else {
        omitida(format_args!("falta {file} (RSM_UCD_DIR)"));
        return;
    };
    let (mut ok, mut bad) = (0, 0);
    for line in data.lines() {
        let Some((s, want)) = parse_break_line(line) else { continue };
        let got = f(&s);
        if got == want {
            ok += 1;
        } else {
            if bad < 10 {
                eprintln!("{file}: {line}\n  esperado {want:?}\n  obtenido {got:?}");
            }
            bad += 1;
        }
    }
    eprintln!("{file}: {ok} bien, {bad} mal");
    assert_eq!(bad, 0);
}

#[test]
fn grapheme_test() {
    run_breaks("GraphemeBreakTest.txt", &|s| segment::grapheme_boundaries(s).into_iter().filter(|&x| x > 0).collect());
}

#[test]
fn word_test() {
    run_breaks("WordBreakTest.txt", &|s| segment::word_boundaries(s).into_iter().filter(|&x| x > 0).collect());
}

#[test]
fn line_test() {
    run_breaks("LineBreakTest.txt", &|s| line_breaks(s).into_iter().map(|b| b.pos).collect());
}

#[test]
fn bidi_character_test() {
    let Some(data) = load("BidiCharacterTest.txt") else {
        omitida("falta BidiCharacterTest (RSM_UCD_DIR)");
        return;
    };
    let (mut ok, mut bad) = (0, 0);
    for line in data.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split(';').collect();
        if f.len() < 5 {
            continue;
        }
        let cps: Vec<char> = f[0].split_whitespace().filter_map(|h| u32::from_str_radix(h, 16).ok().and_then(char::from_u32)).collect();
        let s: String = cps.iter().collect();
        let base = match f[1] {
            "0" => Some(0),
            "1" => Some(1),
            _ => None,
        };
        let info = BidiInfo::new(&s, base);
        let want: Vec<&str> = f[3].split_whitespace().collect();
        let mut good = info.paragraphs[0].1.to_string() == f[2];
        let mut off = 0;
        for (k, c) in cps.iter().enumerate() {
            if want[k] != "x" && want[k] != info.levels[off].to_string() {
                good = false;
            }
            off += c.len_utf8();
        }
        if good {
            ok += 1;
        } else {
            if bad < 10 {
                let got: Vec<u8> = s.char_indices().map(|(i, _)| info.levels[i]).collect();
                eprintln!("bidi: {line}\n  obtenido {got:?} par {}", info.paragraphs[0].1);
            }
            bad += 1;
        }
    }
    eprintln!("bidi: {ok} bien, {bad} mal");
    assert_eq!(bad, 0);
}
