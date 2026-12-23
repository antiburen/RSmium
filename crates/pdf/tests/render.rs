//! Pintura de paginas: cada prueba pinta una pagina de 100 x 100 puntos a un pixel por punto y
//! mira pixeles concretos. El origen de PDF esta abajo a la izquierda: el punto (x, y) cae en el
//! pixel (x, 100 - y).
#![forbid(unsafe_code)]
mod common;

use common::PdfWriter;
use common::fonts;
use common::raster::{Pixels, raster, render_page, system_fonts};
use rsm_pdf::{Document, Error, FontSource, Limits, NoFonts};

/// Dice que la prueba (o parte de ella) se omite. Por `stderr` directo: lo de `println!` y
/// `eprintln!` lo retiene el arnes y una omitida pasaria por verde. `cargo x probar` las lista.
fn omitida(motivo: impl std::fmt::Display) {
    let prueba = std::thread::current().name().unwrap_or("?").to_string();
    let _ = std::io::Write::write_all(&mut std::io::stderr(), format!("OMITIDA {prueba}: {motivo}\n").as_bytes());
}

const RED: (u8, u8, u8) = (255, 0, 0);
const GREEN: (u8, u8, u8) = (0, 255, 0);
const BLUE: (u8, u8, u8) = (0, 0, 255);
const WHITE: (u8, u8, u8) = (255, 255, 255);
const BLACK: (u8, u8, u8) = (0, 0, 0);

/// Documento de una pagina con `content`, los recursos `res` y objetos extra (desde el 10).
fn doc_with(content: &[u8], res: &str, page_extra: &str, objs: &[(u32, &str)], streams: &[(u32, &str, &[u8])]) -> Vec<u8> {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {res} >> {page_extra} >>"));
    w.stream(4, "", content);
    for (n, o) in objs {
        w.obj(*n, o);
    }
    for (n, extra, data) in streams {
        w.stream(*n, extra, data);
    }
    w.finish("/Root 1 0 R")
}

fn paint(content: &[u8], res: &str) -> Pixels {
    render_page(doc_with(content, res, "", &[], &[]), 0, 1.0)
}

/// El pixel `(x, y)` (de dispositivo) vale `c` con tolerancia `tol` por canal.
#[track_caller]
fn near(p: &Pixels, x: u32, y: u32, c: (u8, u8, u8), tol: u8) {
    let got = p.rgb(x, y);
    let ok = got.0.abs_diff(c.0) <= tol && got.1.abs_diff(c.1) <= tol && got.2.abs_diff(c.2) <= tol;
    assert!(ok, "pixel ({x}, {y}) = {got:?}, se esperaba {c:?}");
}

#[test]
fn fills_rectangles_in_page_coordinates() {
    let p = paint(b"1 0 0 rg 10 10 30 30 re f", "");
    assert_eq!((p.w, p.h), (100, 100));
    assert!(p.rendered.error.is_none());
    near(&p, 20, 80, RED, 0);
    near(&p, 60, 50, WHITE, 0);
    near(&p, 20, 20, WHITE, 0);
}

#[test]
fn even_odd_and_nonzero_rules() {
    let eo = paint(b"0 0 1 rg 10 10 80 80 re 30 30 40 40 re f*", "");
    near(&eo, 50, 50, WHITE, 0);
    near(&eo, 20, 50, BLUE, 0);
    let nz = paint(b"0 0 1 rg 10 10 80 80 re 30 30 40 40 re f", "");
    near(&nz, 50, 50, BLUE, 0);
}

#[test]
fn strokes_widths_and_dashes() {
    let p = paint(b"0 G 10 w 10 50 m 90 50 l S", "");
    near(&p, 50, 47, BLACK, 0);
    near(&p, 50, 60, WHITE, 0);
    let d = paint(b"0 G 10 w [10 10] 0 d 0 50 m 100 50 l S", "");
    near(&d, 5, 50, BLACK, 0);
    near(&d, 15, 50, WHITE, 0);
    near(&d, 25, 50, BLACK, 0);
}

#[test]
fn clips_and_graphics_state_stack() {
    let p = paint(b"q 0 0 50 100 re W n 1 0 0 rg 0 0 100 100 re f Q 0 0 1 rg 60 0 40 10 re f", "");
    near(&p, 25, 50, RED, 0);
    near(&p, 75, 50, WHITE, 0);
    // Tras `Q` el recorte ya no vale.
    near(&p, 80, 95, BLUE, 0);
}

#[test]
fn transformation_matrix() {
    let p = paint(b"1 0 0 1 50 50 cm 1 0 0 rg 0 0 10 10 re f", "");
    near(&p, 55, 45, RED, 0);
    near(&p, 5, 95, WHITE, 0);
    // Escala y giro de 90 grados: (x, y) -> (-y, x) desplazado a (100, 0).
    let r = paint(b"0 1 -1 0 100 0 cm 1 0 0 rg 0 0 20 10 re f", "");
    near(&r, 95, 90, RED, 0);
    near(&r, 85, 90, WHITE, 0);
}

#[test]
fn page_rotation_crop_and_scale() {
    let pdf = doc_with(b"1 0 0 rg 50 50 25 25 re f", "", "/CropBox [50 50 100 100]", &[], &[]);
    let p = render_page(pdf, 0, 2.0);
    assert_eq!((p.w, p.h), (100, 100));
    near(&p, 10, 90, RED, 0);
    near(&p, 60, 40, WHITE, 0);
    // /Rotate 90 en una pagina apaisada la pone vertical.
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 /Rotate 90 >>");
    w.obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 100] /Contents 4 0 R >>");
    w.stream(4, "", b"1 0 0 rg 0 0 20 20 re f");
    let p = render_page(w.finish("/Root 1 0 R"), 0, 1.0);
    assert_eq!((p.w, p.h), (100, 200));
    // Girada 90 grados en el sentido de las agujas: la esquina de abajo a la izquierda pasa
    // arriba a la izquierda.
    near(&p, 10, 10, RED, 0);
    near(&p, 90, 190, WHITE, 0);
}

#[test]
fn constant_alpha_and_blend_modes() {
    let res = "/ExtGState << /A << /ca 0.5 >> /M << /BM /Multiply >> >>";
    let p = paint(b"/A gs 1 0 0 rg 0 0 100 100 re f", res);
    near(&p, 50, 50, (255, 128, 128), 2);
    // Rojo y, encima, verde multiplicado: negro donde se solapan.
    let m = paint(b"1 0 0 rg 0 0 60 100 re f /M gs 0 1 0 rg 40 0 60 100 re f", res);
    near(&m, 20, 50, RED, 0);
    near(&m, 50, 50, BLACK, 0);
    near(&m, 80, 50, GREEN, 0);
}

#[test]
fn image_xobjects() {
    // 2 x 2 RGB: rojo, verde / azul, blanco. La primera fila es la de arriba.
    let data = [255u8, 0, 0, 0, 255, 0, 0, 0, 255, 255, 255, 255];
    let pdf = doc_with(
        b"q 100 0 0 100 0 0 cm /Im Do Q",
        "/XObject << /Im 10 0 R >>",
        "",
        &[],
        &[(10, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8", &data)],
    );
    let p = render_page(pdf, 0, 1.0);
    near(&p, 20, 20, RED, 8);
    near(&p, 80, 20, GREEN, 8);
    near(&p, 20, 80, BLUE, 8);
    near(&p, 80, 80, WHITE, 8);
}

#[test]
fn inline_images_and_stencil_masks() {
    let mut c = b"q 100 0 0 100 0 0 cm BI /W 2 /H 1 /CS /RGB /BPC 8 ID ".to_vec();
    c.extend_from_slice(&[255, 0, 0, 0, 0, 255]);
    c.extend_from_slice(b" EI Q");
    let p = paint(&c, "");
    near(&p, 20, 50, RED, 8);
    near(&p, 80, 50, BLUE, 8);
    // Mascara de stencil: los bits 0 pintan con el color de relleno.
    let mut c = b"1 0 0 rg q 100 0 0 100 0 0 cm BI /W 8 /H 1 /IM true ID ".to_vec();
    c.push(0x0f);
    c.extend_from_slice(b" EI Q");
    let p = paint(&c, "");
    near(&p, 20, 50, RED, 8);
    near(&p, 80, 50, WHITE, 8);
}

#[test]
fn soft_masks_and_color_key_masks() {
    let pdf = doc_with(
        b"q 100 0 0 100 0 0 cm /Im Do Q",
        "/XObject << /Im 10 0 R >>",
        "",
        &[],
        &[
            (10, "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 11 0 R", &[255, 0, 0]),
            (11, "/Type /XObject /Subtype /Image /Width 1 /Height 1 /ColorSpace /DeviceGray /BitsPerComponent 8", &[128]),
        ],
    );
    near(&render_page(pdf, 0, 1.0), 50, 50, (255, 127, 127), 3);
    // Clave de color: el negro no se pinta.
    let pdf = doc_with(
        b"q 100 0 0 100 0 0 cm /Im Do Q",
        "/XObject << /Im 10 0 R >>",
        "",
        &[],
        &[(10, "/Type /XObject /Subtype /Image /Width 2 /Height 1 /ColorSpace /DeviceRGB /BitsPerComponent 8 /Mask [0 0 0 0 0 0]", &[0, 0, 0, 255, 0, 0])],
    );
    let p = render_page(pdf, 0, 1.0);
    near(&p, 20, 50, WHITE, 8);
    near(&p, 80, 50, RED, 8);
}

#[test]
fn form_xobjects_and_recursion() {
    let pdf = doc_with(
        b"/Fm Do /Loop Do",
        "/XObject << /Fm 10 0 R /Loop 11 0 R >>",
        "",
        &[],
        &[
            (10, "/Type /XObject /Subtype /Form /BBox [0 0 50 50] /Matrix [1 0 0 1 0 0]", b"0 1 0 rg 0 0 100 100 re f"),
            // Un formulario que se llama a si mismo termina.
            (11, "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Resources << /XObject << /Loop 11 0 R >> >>", b"/Loop Do"),
        ],
    );
    let p = render_page(pdf, 0, 1.0);
    near(&p, 25, 75, GREEN, 0);
    // El /BBox recorta.
    near(&p, 75, 25, WHITE, 0);
}

const AXIAL: &str = "<< /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Extend [true true] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >>";

#[test]
fn axial_and_radial_shadings() {
    let p = paint(b"/S sh", &format!("/Shading << /S {AXIAL} >>"));
    near(&p, 1, 50, RED, 8);
    near(&p, 98, 50, BLUE, 8);
    near(&p, 50, 50, (128, 0, 127), 10);
    let radial = "<< /ShadingType 3 /ColorSpace /DeviceGray /Coords [50 50 0 50 50 40] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >>";
    let p = paint(b"/S sh", &format!("/Shading << /S {radial} >>"));
    near(&p, 50, 50, BLACK, 10);
    near(&p, 70, 50, (128, 128, 128), 12);
    // Sin /Extend, fuera del circulo mayor no se pinta.
    near(&p, 2, 2, WHITE, 0);
}

#[test]
fn shading_and_tiling_patterns() {
    let res = format!("/Pattern << /P << /PatternType 2 /Shading {AXIAL} >> >>");
    let p = paint(b"/Pattern cs /P scn 0 0 100 50 re f", &res);
    near(&p, 2, 75, RED, 8);
    near(&p, 97, 75, BLUE, 8);
    near(&p, 50, 25, WHITE, 0);
    // Tesela de 20 x 20 con un cuadrado rojo de 10 x 10 en su esquina.
    let pdf = doc_with(
        b"/Pattern cs /T scn 0 0 100 100 re f",
        "/Pattern << /T 10 0 R >>",
        "",
        &[],
        &[(10, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 20 20] /XStep 20 /YStep 20 /Resources << >>", b"1 0 0 rg 0 0 10 10 re f")],
    );
    let p = render_page(pdf, 0, 1.0);
    near(&p, 5, 95, RED, 0);
    near(&p, 15, 95, WHITE, 0);
    near(&p, 25, 95, RED, 0);
    near(&p, 45, 55, RED, 0);
    near(&p, 45, 45, WHITE, 0);
}

#[test]
fn special_color_spaces() {
    let sep = "/ColorSpace << /S [/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>] /I [/Indexed /DeviceRGB 1 <ff000000ff00>] >>";
    let p = paint(b"/S cs 1 scn 0 0 50 100 re f /I cs 1 sc 50 0 50 50 re f", sep);
    near(&p, 25, 50, RED, 0);
    near(&p, 75, 75, GREEN, 0);
    // La funcion PostScript va en un stream; aqui se prueba aparte.
    let pdf = doc_with(
        b"/P cs 1 scn 0 0 100 100 re f",
        "/ColorSpace << /P [/Separation /Mag /DeviceRGB 10 0 R] >>",
        "",
        &[],
        &[(10, "/FunctionType 4 /Domain [0 1] /Range [0 1 0 1 0 1]", b"{ dup 0 exch }")],
    );
    near(&render_page(pdf, 0, 1.0), 50, 50, (255, 0, 255), 0);
}

/// Fuente Type3 con un solo glifo `a`: un cuadrado lleno de 1 x 1 em.
const TYPE3: &str = "/Font << /F 10 0 R >>";
const TYPE3_OBJS: &[(u32, &str)] = &[(
    10,
    "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 11 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>",
)];

fn type3(content: &[u8]) -> Pixels {
    render_page(doc_with(content, TYPE3, "", TYPE3_OBJS, &[(11, "", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f")]), 0, 1.0)
}

#[test]
fn type3_text_positioning() {
    let p = type3(b"BT /F 20 Tf 10 10 Td (aa) Tj ET");
    near(&p, 20, 80, BLACK, 0);
    near(&p, 40, 80, BLACK, 0);
    near(&p, 60, 80, WHITE, 0);
    // Espaciado entre caracteres y TJ con desplazamiento.
    let p = type3(b"BT /F 10 Tf 10 Tc 0 0 Td (aa) Tj ET BT /F 10 Tf 0 Tc 0 50 Td [(a) -1000 (a)] TJ ET");
    near(&p, 5, 95, BLACK, 0);
    near(&p, 15, 95, WHITE, 0);
    near(&p, 25, 95, BLACK, 0);
    near(&p, 5, 45, BLACK, 0);
    near(&p, 15, 45, WHITE, 0);
    near(&p, 25, 45, BLACK, 0);
}

#[test]
fn text_render_mode_clip() {
    // Modo 7: el glifo 'A' (cuadrado de 50 x 70) recorta el relleno que sigue.
    let p = truetype_page(b"BT 7 Tr /F 100 Tf 0 0 Td (A) Tj ET 1 0 0 rg 0 0 100 100 re f");
    near(&p, 25, 65, RED, 0);
    near(&p, 75, 50, WHITE, 0);
    // Modo 3: invisible.
    let p = truetype_page(b"BT 3 Tr /F 100 Tf 0 0 Td (A) Tj ET");
    near(&p, 25, 65, WHITE, 0);
    // Modo 1: solo el contorno.
    let p = truetype_page(b"BT 1 Tr 4 w /F 100 Tf 0 0 Td (A) Tj ET");
    near(&p, 25, 65, WHITE, 0);
    near(&p, 1, 65, BLACK, 0);
}

fn truetype_page(content: &[u8]) -> Pixels {
    embedded(
        "<< /Type /Font /Subtype /TrueType /BaseFont /Prueba /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 11 0 R >>",
        "/FontFile2 12 0 R",
        ("", fonts::truetype()),
        content,
    )
}

fn embedded(font: &str, descriptor: &str, file: (&str, Vec<u8>), content: &[u8]) -> Pixels {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /Font << /F 10 0 R >> >> >>");
    w.stream(4, "", content);
    w.obj(10, font);
    w.obj(11, &format!("<< /Type /FontDescriptor /FontName /Prueba /Flags 32 /FontBBox [0 0 1000 1000] /ItalicAngle 0 /Ascent 700 /Descent 0 /CapHeight 700 /StemV 80 {descriptor} >>"));
    w.stream(12, file.0, &file.1);
    render_page(w.finish("/Root 1 0 R"), 0, 1.0)
}

#[test]
fn embedded_truetype_and_cff_fonts() {
    let tt = truetype_page(b"BT /F 100 Tf 0 0 Td (A) Tj ET");
    let cff = embedded(
        "<< /Type /Font /Subtype /Type1 /BaseFont /Prueba /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 11 0 R >>",
        "/FontFile3 12 0 R",
        ("/Subtype /Type1C", fonts::cff()),
        b"BT /F 100 Tf 0 0 Td (A) Tj ET",
    );
    for p in [tt, cff] {
        assert!(p.rendered.error.is_none(), "{:?}", p.rendered.error);
        // 'A' es un cuadrado de 500 x 700 unidades: 50 x 70 pixeles a 100 puntos.
        near(&p, 25, 65, BLACK, 0);
        near(&p, 75, 65, WHITE, 0);
        near(&p, 25, 10, WHITE, 0);
    }
}

fn font_available(family: &str) -> bool {
    system_fonts().font(family, false, false).is_some()
}

#[test]
fn standard_fonts_are_substituted() {
    if !font_available("Arial") {
        omitida("sin Arial en el sistema");
        return;
    }
    let pdf = doc_with(b"BT /F 40 Tf 5 30 Td (Hola) Tj ET", "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>", "", &[], &[]);
    let p = render_page(pdf, 0, 1.0);
    assert!(p.rendered.error.is_none());
    assert!(p.ink(0, 30, 100, 70) > 200, "{}", p.ink(0, 30, 100, 70));
    assert_eq!(p.ink(0, 0, 100, 25), 0);
    // Sin fuentes del sistema el texto no se pinta, pero la pagina si.
    let doc = Document::open(
        doc_with(
            b"BT /F 40 Tf 5 30 Td (Hola) Tj ET 1 0 0 rg 0 0 10 10 re f",
            "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>",
            "",
            &[],
            &[],
        ),
        Limits::default(),
    )
    .unwrap();
    let p = raster(doc.render(&doc.pages().unwrap()[0], 1.0, &NoFonts));
    near(&p, 5, 95, RED, 0);
}

#[test]
fn luminosity_soft_masks() {
    // La mascara es un grupo que pinta de blanco la mitad izquierda (luminosidad 1) sobre negro.
    let pdf = doc_with(
        b"/M gs 1 0 0 rg 0 0 100 100 re f",
        "/ExtGState << /M << /SMask << /S /Luminosity /G 10 0 R >> >> >>",
        "",
        &[],
        &[(10, "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency /CS /DeviceGray >>", b"1 g 0 0 50 100 re f")],
    );
    let p = render_page(pdf, 0, 1.0);
    near(&p, 25, 50, RED, 4);
    near(&p, 75, 50, WHITE, 4);
}

#[test]
fn optional_content_off_is_hidden() {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R /OCProperties << /OCGs [5 0 R] /D << /OFF [5 0 R] >> >> >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /Properties << /oc 5 0 R >> >> >>");
    w.stream(4, "", b"/OC /oc BDC 1 0 0 rg 0 0 50 100 re f EMC 0 0 1 rg 50 0 50 100 re f");
    w.obj(5, "<< /Type /OCG /Name (Capa) >>");
    let p = render_page(w.finish("/Root 1 0 R"), 0, 1.0);
    near(&p, 25, 50, WHITE, 0);
    near(&p, 75, 50, BLUE, 0);
}

#[test]
fn annotation_appearances() {
    let pdf = doc_with(
        b"",
        "",
        "/Annots [10 0 R 12 0 R]",
        &[
            (10, "<< /Type /Annot /Subtype /Square /Rect [0 0 50 50] /AP << /N 11 0 R >> >>"),
            (12, "<< /Type /Annot /Subtype /Square /Rect [50 50 100 100] /F 2 /AP << /N 11 0 R >> >>"),
        ],
        &[(11, "/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"0 1 0 rg 0 0 10 10 re f")],
    );
    let p = render_page(pdf, 0, 1.0);
    // La apariencia de 10 x 10 se ajusta al /Rect.
    near(&p, 25, 75, GREEN, 0);
    near(&p, 45, 55, GREEN, 0);
    // /F 2: oculta.
    near(&p, 75, 25, WHITE, 0);
}

#[test]
fn page_limits_cut_the_page_but_keep_what_was_painted() {
    // Mas operadores que el maximo: lo de antes queda y se dice por que se corto.
    let mut c = b"1 0 0 rg 0 0 10 10 re f ".to_vec();
    c.extend(b"0 0 m ".repeat(100));
    c.extend(b"0 0 1 rg 50 50 10 10 re f");
    let doc = Document::open(doc_with(&c, "", "", &[], &[]), Limits { max_ops_per_page: 50, ..Limits::default() }).unwrap();
    let p = raster(doc.render(&doc.pages().unwrap()[0], 1.0, &NoFonts));
    assert!(matches!(p.rendered.error, Some(Error::Limit(_))), "{:?}", p.rendered.error);
    near(&p, 5, 95, RED, 0);
    near(&p, 55, 45, WHITE, 0);
    // `q` sin fin: la pila se acota.
    let doc = Document::open(doc_with(&b"q ".repeat(5000), "", "", &[], &[]), Limits::default()).unwrap();
    let r = doc.render(&doc.pages().unwrap()[0], 1.0, &NoFonts);
    assert!(matches!(r.error, Some(Error::Limit(_))), "{:?}", r.error);
    // Escalas absurdas se acotan.
    let doc = Document::open(doc_with(b"", "", "", &[], &[]), Limits::default()).unwrap();
    let page = &doc.pages().unwrap()[0];
    assert_eq!(doc.page_size(page, 1e9), (6400, 6400));
    assert_eq!(doc.page_size(page, f64::NAN), (100, 100));
    assert_eq!(doc.page_size(page, -5.0), (1, 1));
}

#[test]
fn repainting_does_not_spend_the_document_budget() {
    let doc = Document::open(doc_with(b"1 0 0 rg 0 0 10 10 re f", "", "", &[], &[]), Limits::default()).unwrap();
    let page = doc.pages().unwrap().remove(0);
    let before = doc.work();
    for _ in 0..5 {
        assert!(doc.render(&page, 1.0, &NoFonts).error.is_none());
    }
    assert_eq!(doc.work(), before);
}
