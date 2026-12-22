//! Compara la geometria con la que dio Chrome para los mismos casos (`tests/cases`). Los
//! valores esperados se generan con `tools/expected.py`.
//!
//! Con `LAYOUT_VERBOSE=1` muestra las diferencias; con `LAYOUT_CASE=texto`, solo esos casos.
#![forbid(unsafe_code)]

mod common;
use common::*;

const TOLERANCE: f32 = 1.0;

fn parse(line: &str) -> (&str, Vec<f32>) {
    let mut p = line.split(' ');
    let name = p.next().unwrap_or("");
    (name, p.filter_map(|v| v.parse().ok()).collect())
}

/// Compara un archivo y devuelve (casos iguales, casos, nombres de los que difieren).
fn compare(cases_text: &str, expected_text: &str) -> (usize, usize, Vec<String>) {
    let verbose = std::env::var("LAYOUT_VERBOSE").is_ok();
    let only = std::env::var("LAYOUT_CASE").unwrap_or_default();
    let expected = cases(expected_text);
    let (mut ok, mut total, mut bad) = (0, 0, Vec::new());
    for (name, body) in cases(cases_text) {
        if !name.contains(&only) {
            continue;
        }
        let Some((_, want)) = expected.iter().find(|e| e.0 == name) else {
            bad.push(format!("{name} (sin valores)"));
            continue;
        };
        total += 1;
        let got = page(&body).dump();
        let same = |a: &str, b: &str| {
            let ((na, va), (nb, vb)) = (parse(a), parse(b));
            na == nb && va.iter().zip(&vb).all(|(x, y)| (x - y).abs() <= TOLERANCE)
        };
        let pairs: Vec<(&str, &str)> = got.lines().zip(want.lines()).collect();
        if got.lines().count() == want.lines().count() && pairs.iter().all(|(a, b)| same(a, b)) {
            ok += 1;
            continue;
        }
        if verbose {
            println!("--- {name}");
            for (a, b) in pairs {
                println!("{} {a:40} | {b}", if same(a, b) { ' ' } else { '*' });
            }
        }
        bad.push(name);
    }
    (ok, total, bad)
}

// Los casos llegan como argumento: un `include_str!` dentro de `macro_rules!` se resolveria desde quien la llama.
macro_rules! sections {
    ($($name:ident $min:literal $txt:expr, $expected:expr;)*) => {$(
        #[test]
        fn $name() {
            if !has_fonts() {
                return;
            }
            let (ok, total, bad) = compare($txt, $expected);
            println!("{}: {ok}/{total}; difieren: {bad:?}", stringify!($name));
            if std::env::var("LAYOUT_CASE").is_err() {
                assert!(ok >= $min, "{ok}/{total} (minimo {}): {bad:?}", $min);
            }
        }
    )*};
}

sections! {
    block 80 include_str!("cases/block.txt"), include_str!("cases/block.expected");
    inline 71 include_str!("cases/inline.txt"), include_str!("cases/inline.expected");
    flex 52 include_str!("cases/flex.txt"), include_str!("cases/flex.expected");
    table 48 include_str!("cases/table.txt"), include_str!("cases/table.expected");
    grid 53 include_str!("cases/grid.txt"), include_str!("cases/grid.expected");
    multicol 5 include_str!("cases/multicol.txt"), include_str!("cases/multicol.expected");
    wrap 15 include_str!("cases/wrap.txt"), include_str!("cases/wrap.expected");
    // Combinaciones generadas al azar con semilla fija.
    random 693 include_str!("cases/random.txt"), include_str!("cases/random.expected");
}

/// Elementos de todo el documento, en el orden de `querySelectorAll('*')`.
fn elements(p: &Page) -> Vec<rsm_dom::NodeId> {
    // Chrome anade un `<meta>` propio al principio de la cabecera.
    p.doc.descendants(p.doc.root()).filter(|n| p.doc.element(*n).is_some()).collect()
}

/// `elementFromPoint` en una reticula de 10 px.
#[test]
fn hit() {
    if !has_fonts() {
        return;
    }
    let expected = cases(include_str!("cases/hit.expected"));
    let (mut ok, mut total) = (0, 0);
    for (name, body) in cases(include_str!("cases/hit.txt")) {
        let p = page(&body);
        let all = elements(&p);
        let want = &expected.iter().find(|e| e.0 == name).unwrap().1;
        let (mut good, mut n) = (0, 0);
        for (j, row) in want.lines().enumerate() {
            for (i, w) in row.split(' ').enumerate() {
                let (x, y) = (5.0 + 10.0 * i as f32, 5.0 + 10.0 * j as f32);
                let hit = p.layout.hit_test(x, y).map(|h| h.element);
                let got = hit.and_then(|h| all.iter().position(|e| *e == h)).map_or(-1, |v| v as i32);
                // El `<meta>` ocupa la posicion 2 en Chrome.
                let got = if got >= 2 { got + 1 } else { got };
                n += 1;
                if got.to_string() == w {
                    good += 1;
                } else if std::env::var("LAYOUT_VERBOSE").is_ok() {
                    println!("{name} ({x}, {y}): {got}, Chrome {w}");
                }
            }
        }
        println!("{name}: {good}/{n}");
        (ok, total) = (ok + good, total + n);
    }
    println!("punteria: {ok}/{total}");
    assert!(ok as f32 >= total as f32 * 0.999);
}

/// `offset*`, `client*` y `scroll*`, redondeados como en los scripts.
#[test]
fn metrics() {
    if !has_fonts() {
        return;
    }
    let expected = cases(include_str!("cases/metrics.expected"));
    let (mut ok, mut total) = (0, 0);
    for (name, body) in cases(include_str!("cases/metrics.txt")) {
        let p = page(&body);
        let want = &expected.iter().find(|e| e.0 == name).unwrap().1;
        let body = p.doc.descendants(p.doc.root());
        let mut body = body.filter(|n| p.doc.element(*n).is_some_and(|e| e.is_html("body")));
        let nodes = p.doc.descendants(body.next().unwrap());
        let nodes = nodes.filter(|n| p.doc.element(*n).is_some());
        for (n, w) in nodes.zip(want.lines()) {
            let o = p.layout.offset_rect(&p.doc, n).unwrap_or_default();
            let (c, s) = (p.layout.client_rect(n), p.layout.scroll_metrics(n));
            let got: Vec<f32> = vec![o.x, o.y, o.w, o.h, c.x, c.y, c.w, c.h, s.width, s.height];
            let want: Vec<f32> = w.split(' ').skip(1).map(|v| v.parse().unwrap()).collect();
            total += 1;
            if got.iter().zip(&want).all(|(a, b)| (a - b).abs() <= 1.0) {
                ok += 1;
            } else {
                println!("{name}: {got:?}\n   Chrome {want:?}");
            }
        }
    }
    println!("medidas: {ok}/{total}");
    assert_eq!(ok, total);
}
