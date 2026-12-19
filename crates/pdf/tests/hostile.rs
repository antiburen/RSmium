//! Entradas hostiles: fuzz por mutacion con semilla fija sobre documentos generados (tabla
//! clasica, stream de xref con object streams y cifrados) y, si se da `RSM_PDFJS_DIR`, sobre una
//! muestra del corpus de pdf.js. `RSM_FUZZ_ITERS` sube las iteraciones. Cada caso debe terminar
//! sin panico y dentro de su presupuesto (lo comprueba `walk`).

mod common;

use common::enc::{Enc, ID0, Kind, hex};
use common::{PdfWriter, Rng, mutate, simple_pdf};
use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Limits};

fn iters() -> u32 {
    std::env::var("RSM_FUZZ_ITERS").ok().and_then(|v| v.parse().ok()).unwrap_or(300)
}

/// Limites estrechos: el fuzz busca errores de logica, no agotar la memoria de la maquina.
fn small() -> Limits {
    Limits { max_stream_bytes: 1 << 20, max_decoded_total: 8 << 20, max_steps: 2_000_000, max_parsed_items: 1 << 16, ..Limits::default() }
}

fn seeds() -> Vec<Vec<u8>> {
    let mut w = PdfWriter::new("1.5");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.objstm(10, &[(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>"), (3, "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /Resources << /X [1 2 (s)] >> >>")]);
    let z = rsm_codec::deflate::zlib_compress(&[0, 1, 2, 3, 4, 2, 1, 1, 1, 1]);
    let hexed: String = z.iter().map(|b| format!("{b:02x}")).collect();
    w.stream(5, "/Filter [/ASCIIHexDecode /FlateDecode] /DecodeParms [null << /Predictor 12 /Columns 4 >>]", hexed.as_bytes());
    let xs = w.finish_xref_stream(11, &[(2, 10, 0), (3, 10, 1)], "/Root 1 0 R");
    let e = Enc::new(Kind::Aes128R4, b"", b"o");
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, &format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /T {} >>", e.string(2, b"x")));
    w.obj(3, "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    w.stream(4, "", &e.data(4, b"0 0 m 1 1 l S"));
    w.obj(5, &e.dict);
    let enc = w.finish(&format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0)));
    vec![simple_pdf(1), simple_pdf(4), xs, enc]
}

#[test]
fn documents_survive_mutation() {
    let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
    let mut opened = 0;
    for seed in seeds() {
        for _ in 0..iters() {
            let mut m = mutate(&mut rng, &seed);
            if rng.next().is_multiple_of(3) {
                m = mutate(&mut rng, &m);
            }
            opened += u32::from(common::walk::walk(m, small(), 8).opened);
        }
    }
    // Muchas mutaciones son inocuas: si nada abre, el arnes no esta probando el lector.
    assert!(opened > iters());
}

#[test]
fn lexer_survives_mutated_documents() {
    let limits = Limits { max_token_bytes: 1 << 16, ..Limits::default() };
    let mut rng = Rng(0x2545_f491_4f6c_dd1d);
    for seed in seeds() {
        for _ in 0..iters() {
            let m = mutate(&mut rng, &seed);
            let mut budget = Budget::new(&limits, 2 * m.len() as u64 + 16);
            let mut lx = Lexer::new(&m, &limits);
            loop {
                budget.steps(1).expect("dos pasos por byte bastan");
                match lx.next_token() {
                    Ok(Some(_)) => {}
                    Ok(None) => break,
                    Err(_) => {
                        let p = lx.pos();
                        lx.set_pos(p + 1);
                    }
                }
            }
        }
    }
}

#[test]
fn corpus_sample_survives_mutation() {
    let files = common::corpus_files();
    if files.is_empty() {
        eprintln!("sin RSM_PDFJS_DIR: se omite la muestra del corpus");
        return;
    }
    let mut rng = Rng(0x1234_5678_9abc_def1);
    // Una muestra fija pequena: el corpus entero va en la suite nocturna (`tests/corpus.rs`).
    for p in files.iter().step_by((files.len() / 24).max(1)) {
        let data = std::fs::read(p).unwrap();
        if data.len() > 2 << 20 {
            continue;
        }
        for _ in 0..(iters() / 30).max(2) {
            common::walk::walk(mutate(&mut rng, &data), small(), 4);
        }
    }
}
