//! Suite externa: el corpus de pruebas de pdf.js (`test/pdfs`, Apache 2.0; version en
//! `pruebas/suites.txt`, se descarga aparte y nunca entra en el repositorio ni en el binario).
//! Cada archivo debe procesarse sin panico y dentro de su presupuesto. Imprime lineas
//! `SUITE pdfjs <clave> <valor>` para `cargo x suites`.

mod common;

use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Limits};

#[test]
fn pdfjs_corpus() {
    let files = common::corpus_files();
    if files.is_empty() {
        eprintln!("sin RSM_PDFJS_DIR: se omite el corpus de pdf.js");
        return;
    }
    let limits = Limits::default();
    let mut lexed = 0u64;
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
    }
    println!("SUITE pdfjs lexico {lexed}");
}
