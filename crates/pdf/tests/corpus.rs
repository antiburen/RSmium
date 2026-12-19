//! Suite externa: el corpus de pruebas de pdf.js (`test/pdfs`, Apache 2.0; version en
//! `pruebas/suites.txt`, se descarga aparte y nunca entra en el repositorio ni en el binario).
//! Cada archivo debe procesarse sin panico y dentro de su presupuesto. Imprime lineas
//! `SUITE pdfjs <clave> <valor>` para `cargo x suites`: `lexico` (todos los tokens), `abiertos`,
//! `paginas` (al menos una), `contenidos` (todas las paginas decodificadas), `con_contrasena` y
//! `contrasena_correcta` (los cifrados de contrasena conocida, que la norma obliga a abrir con ella).

mod common;

use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Limits};
use std::collections::BTreeMap;

#[test]
fn pdfjs_corpus() {
    let files = common::corpus_files();
    if files.is_empty() {
        eprintln!("sin RSM_PDFJS_DIR: se omite el corpus de pdf.js");
        return;
    }
    let limits = Limits::default();
    let (mut lexed, mut opened, mut paged, mut contents, mut password) = (0u64, 0u64, 0u64, 0u64, 0u64);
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
        let w = common::walk::walk(data, limits.clone(), 64);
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
