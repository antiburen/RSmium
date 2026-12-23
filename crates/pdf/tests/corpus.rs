//! Suite externa: el corpus de pruebas de pdf.js (`test/pdfs`, Apache 2.0; version en
//! `pruebas/suites.txt`, se descarga aparte y nunca entra en el repositorio ni en el binario).
//! Cada archivo debe procesarse sin panico y dentro de su presupuesto. Imprime lineas
//! `SUITE pdfjs <clave> <valor>` para `cargo x suites`: `lexico` (todos los tokens), `abiertos`,
//! `paginas` (al menos una), `contenidos` (todas las paginas decodificadas), `con_contrasena` y
//! `contrasena_correcta` (los cifrados de contrasena conocida, que la norma obliga a abrir con ella) y
//! `pintados` (documentos cuyas primeras paginas se pintan sin error, a escala 1 y rasterizadas;
//! `RSM_PDF_ESCALA` cambia la escala).
#![forbid(unsafe_code)]

mod common;

use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Limits};
use std::collections::BTreeMap;

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

/// Paginas que se pintan de cada documento.
const PAINTED_PAGES: usize = 3;

#[test]
fn pdfjs_corpus() {
    let files = common::corpus_files();
    if files.is_empty() {
        omitida("sin RSM_PDFJS_DIR (corpus de pdf.js)");
        return;
    }
    let limits = Limits::default();
    let scale: f64 = std::env::var("RSM_PDF_ESCALA").ok().and_then(|v| v.parse().ok()).unwrap_or(1.0);
    let (mut lexed, mut opened, mut paged, mut contents, mut password, mut painted) = (0u64, 0u64, 0u64, 0u64, 0u64, 0u64);
    let (mut inked, mut skipped) = (0u64, 0u64);
    let fonts = common::raster::system_fonts();
    let mut errors: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for p in &files {
        let data = std::fs::read(p).unwrap();
        let mut budget = Budget::new(&limits, 2 * data.len() as u64 + 16);
        let mut lx = Lexer::new(&data, &limits);
        let finished = loop {
            if budget.steps(1).is_err() {
                break false;
            }
            match lx.next_token() {
                Ok(Some(_)) => {}
                Ok(None) => break true,
                Err(_) => {
                    let at = lx.pos();
                    lx.set_pos(at + 1);
                }
            }
        };
        assert!(finished, "{}: el lexico no termino dentro de su presupuesto", p.display());
        lexed += 1;
        let w = common::walk::walk(data.clone(), limits.clone(), 64);
        let pw = common::walk::walk_with(data, limits.clone(), PAINTED_PAGES, Some(common::walk::Paint { scale, fonts }));
        painted += u64::from(pw.pages > 0 && pw.painted == pw.pages.min(PAINTED_PAGES));
        inked += u64::from(pw.inked > 0);
        skipped += pw.skipped;
        if pw.skipped > 0 && std::env::var_os("RSM_PDF_TODOS").is_some() {
            eprintln!("{} cosas sin pintar: {}", pw.skipped, p.display());
        }
        if pw.pages > 0
            && pw.painted < pw.pages.min(PAINTED_PAGES)
            && let Some(e) = &pw.error
        {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            errors.entry(format!("al pintar: {e}")).or_default().push(name);
        }
        opened += u64::from(w.opened);
        paged += u64::from(w.pages > 0);
        contents += u64::from(w.contents_ok);
        password += u64::from(w.password);
        if w.opened && w.pages == 0 && std::env::var_os("RSM_PDF_TODOS").is_some() {
            eprintln!("sin paginas: {}", p.display());
        }
        if let Some(e) = w.error {
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            errors.entry(e.to_string()).or_default().push(name);
        }
    }
    for (e, names) in &errors {
        eprintln!(
            "{:5} {e}: {}",
            names.len(),
            names.iter().take(if std::env::var_os("RSM_PDF_TODOS").is_some() { usize::MAX } else { 6 }).cloned().collect::<Vec<_>>().join(" ")
        );
    }
    println!("SUITE pdfjs lexico {lexed}");
    println!("SUITE pdfjs abiertos {opened}");
    println!("SUITE pdfjs paginas {paged}");
    println!("SUITE pdfjs contenidos {contents}");
    println!("SUITE pdfjs con_contrasena {password}");
    println!("SUITE pdfjs pintados {painted}");
    println!("SUITE pdfjs con_tinta {inked}");
    eprintln!("{skipped} cosas sin pintar en total");
    // Contrasenas de `test/test_manifest.json` y `test/unit/api_spec.js` de pdf.js (las ASCII): con
    // ellas, los documentos deben abrir y dar sus paginas. Comprueba el cifrado contra archivos reales.
    let known: [(&str, &[u8]); 5] = [
        ("issue15893_reduced.pdf", b"test"),
        ("issue3371.pdf", b"ELXRTQWS"),
        ("issue6010_1.pdf", b"abc"),
        ("bug1782186.pdf", b"Hello"),
        ("encrypted-attachment.pdf", b"000000"),
    ];
    let mut right = 0;
    for (name, pw) in known {
        let Some(p) = files.iter().find(|p| p.file_name().is_some_and(|n| n == name)) else { continue };
        match rsm_pdf::Document::open_with_password(std::fs::read(p).unwrap(), limits.clone(), pw).and_then(|d| d.pages()) {
            Ok(pages) if !pages.is_empty() => right += 1,
            r => eprintln!("{name}: con su contrasena: {:?}", r.err()),
        }
    }
    println!("SUITE pdfjs contrasena_correcta {right}");
}
