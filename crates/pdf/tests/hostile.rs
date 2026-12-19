//! Entradas hostiles: fuzz por mutacion con semilla fija sobre documentos generados y, si se da
//! `RSM_PDFJS_DIR`, sobre una muestra del corpus de pdf.js. `RSM_FUZZ_ITERS` sube las iteraciones.

mod common;

use common::{Rng, mutate, simple_pdf};
use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Error, Limits};

/// Recorre todos los tokens; ante un error se salta un byte, como hara el lector al reparar.
/// Devuelve los tokens leidos. El trabajo se cobra al presupuesto.
fn lex_all(data: &[u8], limits: &Limits, budget: &mut Budget) -> Result<u64, Error> {
    let mut lx = Lexer::new(data, limits);
    let mut n = 0u64;
    loop {
        budget.steps(1)?;
        match lx.next_token() {
            Ok(Some(_)) => n += 1,
            Ok(None) => return Ok(n),
            Err(_) => {
                let p = lx.pos();
                lx.set_pos(p + 1);
            }
        }
    }
}

fn iters() -> u32 {
    std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(400)
}

#[test]
fn lexer_survives_mutated_documents() {
    let limits = Limits { max_token_bytes: 1 << 16, ..Limits::default() };
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let seeds = [simple_pdf(1), simple_pdf(3)];
    let mut total = 0u64;
    for seed in &seeds {
        for _ in 0..iters() {
            let m = mutate(&mut rng, seed);
            // El trabajo esta acotado por el tamano: un token por byte como mucho, mas los saltos.
            let mut budget = Budget::new(&limits, 2 * m.len() as u64 + 16);
            total += lex_all(&m, &limits, &mut budget).expect("el trabajo no puede pasar de dos pasos por byte");
        }
    }
    assert!(total > 0);
}

#[test]
fn lexer_survives_corpus_sample() {
    let files = common::corpus_files();
    if files.is_empty() {
        eprintln!("sin RSM_PDFJS_DIR: se omite la muestra del corpus");
        return;
    }
    let limits = Limits::default();
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    // Una muestra fija pequena: el corpus entero va en la suite nocturna (`tests/corpus.rs`).
    for p in files.iter().step_by((files.len() / 16).max(1)) {
        let data = std::fs::read(p).unwrap();
        if data.len() > 4 << 20 {
            continue;
        }
        for _ in 0..(iters() / 40).max(2) {
            let m = mutate(&mut rng, &data);
            let mut budget = Budget::new(&limits, 2 * m.len() as u64 + 16);
            lex_all(&m, &limits, &mut budget).unwrap_or_else(|e| panic!("{}: {e}", p.display()));
        }
    }
}
