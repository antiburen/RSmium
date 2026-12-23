//! Entradas hostiles: fuzz por mutacion con semilla fija sobre documentos generados (tabla
//! clasica, stream de xref con object streams y cifrados) y, si se da `RSM_PDFJS_DIR`, sobre una
//! muestra del corpus de pdf.js, que tambien se pinta. `RSM_FUZZ_ITERS` sube las iteraciones. Cada
//! caso debe terminar sin panico y dentro de su presupuesto (lo comprueba `walk`).
#![forbid(unsafe_code)]

mod common;

use common::enc::{Enc, ID0, Kind, hex};
use common::{PdfWriter, Rng, mutate, simple_pdf};
use rsm_pdf::lexer::Lexer;
use rsm_pdf::{Budget, Limits, NoFonts};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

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
        omitida("sin RSM_PDFJS_DIR (muestra del corpus)");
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
            common::walk::walk_with(mutate(&mut rng, &data), small(), 2, Some(common::walk::Paint { scale: 0.25, fonts: &NoFonts }));
        }
    }
}

/// Documento que usa casi todo lo que se pinta: trazados, recortes, transparencia, imagenes (con
/// predictor, mascaras e imagen en linea), formularios, sombreados, patrones, espacios de color
/// especiales, funciones PostScript, texto Type3 y TrueType, contenido opcional y anotaciones.
fn painting_seed() -> Vec<u8> {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [30 0 R] /D << /OFF [30 0 R] >> >> >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    let res = "/Font << /T3 10 0 R /TT 13 0 R >> /XObject << /Im 20 0 R /Fm 22 0 R >> /ExtGState << /A << /ca 0.5 /BM /Multiply >> /M << /SMask << /S /Luminosity /G 22 0 R >> >> >> \
        /Shading << /G 26 0 R /S << /ShadingType 3 /ColorSpace /DeviceRGB /Coords [50 50 0 50 50 40] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >> \
        /Pattern << /P 24 0 R >> /ColorSpace << /Sep [/Separation /X /DeviceRGB 25 0 R] /Ix [/Indexed /DeviceRGB 1 <ff000000ff00>] >> /Properties << /oc 30 0 R >>";
    w.obj(3, &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {res} >> /Annots [31 0 R] >>"));
    let mut c = b"q 1 0 0 rg 10 10 30 30 re f 0 G 2 w [3 2] 0 d 10 50 m 90 50 l 50 90 c S Q \
        q 0 0 50 100 re W* n /A gs 0 0 1 rg 0 0 100 100 re f Q /S sh /G sh \
        q 50 0 0 50 0 0 cm /Im Do Q /Fm Do /M gs /Pattern cs /P scn 0 0 100 20 re f \
        /Sep cs 0.5 scn 60 60 10 10 re f /Ix cs 1 sc 70 70 10 10 re f /OC /oc BDC 0 g 0 0 5 5 re f EMC \
        BT /T3 12 Tf 5 80 Td (aa) Tj 2 Tr /TT 30 Tf 0 -40 Td [(A) -200 (B)] TJ 7 Tr (A) Tj ET \
        q 20 0 0 20 70 10 cm BI /W 2 /H 2 /CS /G /BPC 8 ID "
        .to_vec();
    c.extend_from_slice(&[0, 128, 255, 64]);
    c.extend_from_slice(b" EI Q");
    w.stream(4, "", &c);
    w.obj(10, "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 11 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>");
    w.stream(11, "", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f");
    w.obj(13, "<< /Type /Font /Subtype /TrueType /BaseFont /Prueba /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 14 0 R >>");
    w.obj(14, "<< /Type /FontDescriptor /FontName /Prueba /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 700 /Descent 0 /CapHeight 700 /StemV 80 /FontFile2 15 0 R >>");
    w.stream(15, "", &common::fonts::truetype());
    let rows = rsm_codec::deflate::zlib_compress(&[2, 255, 0, 0, 0, 255, 0, 1, 0, 0, 255, 255, 255, 255]);
    w.stream(20, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 21 0 R /Filter /FlateDecode /DecodeParms << /Predictor 12 /Colors 3 /Columns 2 >>", &rows);
    w.stream(21, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 1 /Decode [1 0]", &[0x40, 0x80]);
    w.stream(22, "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >>", b"1 g 0 0 50 100 re f");
    w.stream(24, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Resources << >>", b"0 1 0 rg 0 0 5 5 re f");
    w.stream(25, "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1]", b"{ dup 0.5 gt { 1 0 0 } { 0 exch 0 } ifelse }");
    // Malla de un triangulo: bandera, x, y y color de cada vertice.
    w.stream(
        26,
        "/ShadingType 4 /ColorSpace /DeviceRGB /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 100 0 100 0 1 0 1 0 1]",
        &[0, 0, 0, 255, 0, 0, 0, 255, 0, 0, 255, 0, 0, 0, 255, 0, 0, 0, 255],
    );
    w.obj(30, "<< /Type /OCG /Name (Capa) >>");
    w.obj(31, "<< /Type /Annot /Subtype /Square /Rect [80 80 100 100] /AP << /N 32 0 R >> >>");
    w.stream(32, "/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"0 0 1 rg 0 0 10 10 re f");
    w.finish("/Root 1 0 R")
}

#[test]
fn painting_survives_mutation() {
    let seed = painting_seed();
    let base = common::walk::walk_with(seed.clone(), small(), 1, Some(common::walk::Paint { scale: 1.0, fonts: &NoFonts }));
    assert_eq!((base.painted, base.inked, base.skipped), (1, 1, 0), "la semilla debe pintarse entera: {:?}", base.error);
    let mut rng = Rng(0x0dd_ba11_cafe_f00d);
    let mut painted = 0;
    for _ in 0..iters() {
        let mut m = mutate(&mut rng, &seed);
        if rng.next().is_multiple_of(3) {
            m = mutate(&mut rng, &m);
        }
        painted += common::walk::walk_with(m, small(), 1, Some(common::walk::Paint { scale: 0.5, fonts: &NoFonts })).painted;
    }
    assert!(painted as u32 > iters() / 4);
}
