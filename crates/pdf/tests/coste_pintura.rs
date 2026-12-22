//! Calibracion del coste de pintar una pagina: cada operacion cara se cobra lo que cuesta (pasos
//! de unos 10 ns medidos en release), para que el peor caso por pagina con el tope de pasos quede
//! en uno o dos segundos. Cada prueba fija el valor medido y comprueba que se cobra: sin el cobro,
//! falla. Las paginas miden 100 x 100 puntos.
#![forbid(unsafe_code)]
mod common;

use common::PdfWriter;
use rsm_pdf::render::{self, AREA_PER_STEP};
use rsm_pdf::{Document, Error, Limits, NoFonts, Rendered};

const BUDGET: Error = Error::Limit("trabajo de la pagina");

fn z(data: &[u8]) -> Vec<u8> {
    rsm_codec::deflate::zlib_compress(data)
}

/// Documento de una pagina con `content`, recursos `res` y streams extra (desde el 10).
fn doc_with(content: &[u8], res: &str, objs: &[(u32, String)], streams: &[(u32, String, Vec<u8>)]) -> Vec<u8> {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {res} >> >>"));
    w.stream(4, "/Filter /FlateDecode", &z(content));
    for (n, o) in objs {
        w.obj(*n, o);
    }
    for (n, extra, data) in streams {
        w.stream(*n, extra, data);
    }
    w.finish("/Root 1 0 R")
}

fn render_at(pdf: Vec<u8>, scale: f64) -> Rendered {
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let page = doc.pages().unwrap().remove(0);
    doc.render(&page, scale, &NoFonts)
}

/// Pasos de pintar `content` menos los de una pagina vacia.
fn steps(content: &str, res: &str, objs: &[(u32, String)], streams: &[(u32, String, Vec<u8>)], scale: f64) -> u64 {
    let r = render_at(doc_with(content.as_bytes(), res, objs, streams), scale);
    assert!(r.error.is_none(), "{:?}", r.error);
    let empty = render_at(doc_with(b"", res, objs, streams), scale);
    r.work.0 - empty.work.0
}

#[test]
fn content_tokens_and_operators_are_charged() {
    assert_eq!(rsm_pdf::content::TOKEN_STEPS, 12);
    assert_eq!(render::OP_STEPS, 40);
    // Cien mil numeros sin operador: cada uno se convierte en operando.
    let n = steps(&format!("{}n", "0 ".repeat(100_000)), "", &[], &[], 1.0);
    assert!(n >= 100_000 * 12, "{n}");
    // Diez mil `q Q`: cada operador cuesta ejecutarlo.
    let n = steps(&"q Q\n".repeat(10_000), "", &[], &[], 1.0);
    assert!(n >= 20_000 * (12 + 40), "{n}");
}

#[test]
fn graphics_states_and_fonts_are_charged() {
    assert_eq!(render::GS_STEPS, 160);
    assert_eq!(render::TF_STEPS, 100);
    let n = steps(&"/G gs\n".repeat(1000), "/ExtGState << /G << /LW 2 >> >>", &[], &[], 1.0);
    assert!(n >= 1000 * 160, "{n}");
    // Cada entrada se busca en el diccionario: con muchas, cuadratico.
    let many: String = (0..2000).map(|i| format!("/K{i} 1 ")).collect();
    let n = steps(&"/G gs\n".repeat(10), &format!("/ExtGState << /G << {many} >> >>"), &[], &[], 1.0);
    assert!(n >= 10 * 2000 * 2000, "{n}");
    let n = steps(&"/F 12 Tf\n".repeat(1000), "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>", &[], &[], 1.0);
    assert!(n >= 1000 * 100, "{n}");
}

#[test]
fn resource_lookups_are_charged_by_their_category() {
    assert_eq!(render::RESOURCE_ENTRY_STEPS, 2);
    let fonts: String = (0..80_000).map(|i| format!("/F{i} 1 ")).collect();
    // Un nombre que no esta: se recorre la categoria entera.
    let n = steps(&"/X 12 Tf\n".repeat(1000), &format!("/Font << {fonts} >>"), &[], &[], 1.0);
    assert!(n >= 1000 * 80_000 * 2, "{n}");
}

#[test]
fn color_spaces_are_charged() {
    assert_eq!(rsm_pdf::color::COLORSPACE_STEPS, 300);
    let n = steps(&"/C cs\n".repeat(1000), "/ColorSpace << /C [/Indexed /DeviceRGB 255 10 0 R] >>", &[], &[(10, String::new(), vec![7; 768])], 1.0);
    assert!(n >= 1000 * (300 + 768 / 2), "{n}");
    // DeviceN analiza ademas su funcion.
    let devn = "/ColorSpace << /C [/DeviceN [/a /b] /DeviceGray << /FunctionType 2 /Domain [0 1 0 1] /C0 [0] /C1 [1] /N 1 >>] >>";
    let n = steps(&"/C cs\n".repeat(1000), devn, &[], &[], 1.0);
    assert!(n >= 1000 * 2 * 300, "{n}");
}

#[test]
fn glyphs_are_charged() {
    assert_eq!(render::GLYPH_STEPS, 130);
    let text = format!("BT /F 12 Tf ({}) Tj ET", "a".repeat(10_000));
    let n = steps(&text, "/Font << /F << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>", &[], &[], 1.0);
    assert!(n >= 10_000 * 130, "{n}");
}

#[test]
fn fills_are_charged_by_what_the_rasterizer_walks() {
    assert_eq!(render::FILL_STEPS, 200);
    assert_eq!(render::SEGMENT_STEPS, 2);
    assert_eq!(render::CROSSING_STEPS, 1.5);
    assert_eq!(render::SHAPE_WEIGHT, 1.25);
    // Un relleno diminuto: su parte fija.
    let n = steps(&"0 0 1 1 re f\n".repeat(1000), "", &[], &[], 1.0);
    assert!(n >= 1000 * 200, "{n}");
    // Doscientos lados de cien filas cada uno en una caja de un pixel de ancho.
    let zig: Vec<String> = (0..200).map(|i| format!("{} {} l", i as f64 * 0.005, if i % 2 == 0 { 100 } else { 0 })).collect();
    let n = steps(&format!("0 0 m {} h f\n", zig.join(" ")).repeat(10), "", &[], &[], 1.0);
    assert!(n >= 10 * 200 * 99 * 3 / 2, "{n}");
    // Curvas muy combadas fuera de la pagina: no cruzan filas ni cubren nada, pero cada una se
    // aplana en 256 segmentos.
    let fill = steps(&"0 1000 m 0 9000 100 2000 100 9000 c f\n".repeat(100), "", &[], &[], 1.0);
    let none = steps(&"0 1000 m 0 9000 100 2000 100 9000 c n\n".repeat(100), "", &[], &[], 1.0);
    assert!(fill - none >= 100 * (200 + 256 * 2), "{fill} {none}");
    // Un lado curvo (aunque se aplane en un segmento) hace que la caja cueste 2,25 veces la de un
    // rectangulo.
    let n = steps(&"0 0 m 100 0 l 100 100 l 0 100 0 100 0 100 c h f\n".repeat(100), "", &[], &[], 1.0);
    assert!(n >= 100 * (200 + 9 * (100 * 100) as u64 / 4 / AREA_PER_STEP as u64), "{n}");
}

#[test]
fn fills_are_charged_per_tile_they_touch() {
    assert_eq!(render::SEGMENTS_PER_TILE_STEP, 8);
    // Treinta mil triangulos diminutos repartidos por toda la pagina en un solo relleno: a
    // escala 8 su caja toca unas 100 baldosas y cada una recorre sus 90 000 segmentos.
    let tris: Vec<String> = (0..30_000)
        .map(|i| {
            let (x, y) = ((i % 200) as f64 * 0.5, (i / 200) as f64 * 0.6);
            format!("{x} {y} m {} {y} l {x} {} l h", x + 0.01, y + 0.01)
        })
        .collect();
    let fill = steps(&format!("{} f", tris.join(" ")), "", &[], &[], 8.0);
    // Lo mismo sin pintar: solo el analisis.
    let none = steps(&format!("{} n", tris.join(" ")), "", &[], &[], 8.0);
    let (side, segs) = (700.0f64, 90_000u64);
    let area = (2.0 * side * side / AREA_PER_STEP) as u64;
    assert!(fill - none >= segs * 2 + segs * 100 / 8 + area, "{fill} {none}");
}

#[test]
fn clips_are_charged_like_fills() {
    let n = steps(&"q 0 0 100 100 re W n Q\n".repeat(1000), "", &[], &[], 4.0);
    assert!(n >= 1000 * (200 + (400 * 400) as u64 / AREA_PER_STEP as u64), "{n}");
}

#[test]
fn strokes_are_charged_by_their_box() {
    assert_eq!(render::STROKE_STEPS, 400);
    let n = steps(&"0 0 m 1 1 l S\n".repeat(1000), "", &[], &[], 1.0);
    assert!(n >= 1000 * 400, "{n}");
    // Una diagonal fina de la pagina: su mascara cubre toda la caja.
    let n = steps(&"0 0 m 100 100 l S\n".repeat(100), "", &[], &[], 4.0);
    assert!(n >= 100 * 2 * (400 * 400) as u64 / AREA_PER_STEP as u64, "{n}");
}

const IMG: &str = "/Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8";

#[test]
fn drawn_images_are_charged_by_their_area_and_turn() {
    assert_eq!(render::IMAGE_WEIGHT, 4.0);
    assert_eq!(render::TURNED_IMAGE_WEIGHT, 9.0);
    let img = [(10, IMG.to_string(), vec![9; 12])];
    let upright = steps(&"q 100 0 0 100 0 0 cm /I Do Q\n".repeat(100), "/XObject << /I 10 0 R >>", &[], &img, 4.0);
    assert!(upright >= 100 * (1 + 4) * (400 * 400) as u64 / AREA_PER_STEP as u64, "{upright}");
    // Girada 45 grados: su caja es el doble del cuadrado, cuesta como un trazado que no es un
    // rectangulo y cada pixel de la imagen cuesta mas.
    let turned = steps(&"q 50 50 -50 50 50 0 cm /I Do Q\n".repeat(100), "/XObject << /I 10 0 R >>", &[], &img, 4.0);
    assert!(turned >= 100 * (2 + 9) * (400 * 400) as u64 / AREA_PER_STEP as u64, "{turned}");
}

#[test]
fn distinct_images_are_charged_for_the_recorder_search() {
    assert_eq!(render::IMAGES_PER_STEP, 16);
    // Cada imagen en linea es distinta: el grabador la busca entre todas las anteriores.
    let n = 4000u64;
    let one = steps("q 0.01 0 0 0.01 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q\n", "", &[], &[], 1.0);
    let all = steps(&"q 0.01 0 0 0.01 0 0 cm BI /W 1 /H 1 /CS /G /BPC 8 ID x EI Q\n".repeat(n as usize), "", &[], &[], 1.0);
    // Cada grabacion cobra las anteriores entre 16, redondeando hacia abajo. `one` lleva ademas
    // leer su contenido comprimido (unos pasos), que repetido se comprime casi a nada.
    assert!(all >= n * (one - 8) + n * (n - 16) / 2 / 16, "{all} {one}");
}

#[test]
fn image_pixels_are_charged_at_their_calibration() {
    assert_eq!(rsm_pdf::image::PIXEL_STEPS, 3);
    assert_eq!(rsm_pdf::image::WIDE_PIXEL_STEPS, 2);
    let gray =
        [(10, "/Subtype /Image /Width 1024 /Height 1024 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".to_string(), z(&[0; 1 << 20]))];
    let n = steps("q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &gray, 1.0);
    assert!(n >= 3 << 20, "{n}");
    let wide = [(10, "/Subtype /Image /Width 512 /Height 512 /ColorSpace /DeviceGray /BitsPerComponent 16 /Filter /FlateDecode".to_string(), z(&[0; 1 << 19]))];
    let n = steps("q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &wide, 1.0);
    assert!(n >= 5 << 18, "{n}");
    // La mascara suave se decodifica aparte.
    let masked = [
        (10, "/Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 11 0 R".to_string(), vec![0; 4]),
        (11, "/Subtype /Image /Width 1024 /Height 1024 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode".to_string(), z(&[0; 1 << 20])),
    ];
    let n = steps("q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &masked, 1.0);
    assert!(n >= 3 << 20, "{n}");
}

/// JPEG gris de `w` x `h` con coeficientes nulos: dos bits por bloque, o, progresivo, un scan de
/// continua y `scans` scans de alterna con rachas de fin de bloque de 16384 bloques.
fn jpeg(w: u32, h: u32, scans: usize) -> Vec<u8> {
    let mut j = vec![0xff, 0xd8, 0xff, 0xdb, 0, 67, 0];
    j.extend([1u8; 64]);
    j.extend([0xff, if scans > 0 { 0xc2 } else { 0xc0 }, 0, 11, 8, (h >> 8) as u8, h as u8, (w >> 8) as u8, w as u8, 1, 1, 0x11, 0]);
    for (class, symbol) in [(0x00, 0x00), (0x10, if scans > 0 { 0xe0 } else { 0x00 })] {
        j.extend([0xff, 0xc4, 0, 20, class, 1]);
        j.extend([0; 15]);
        j.push(symbol);
    }
    let blocks = (w.div_ceil(8) * h.div_ceil(8)) as usize;
    if scans == 0 {
        j.extend([0xff, 0xda, 0, 8, 1, 1, 0x00, 0, 63, 0]);
        j.extend(vec![0; blocks / 4 + 8]);
    } else {
        j.extend([0xff, 0xda, 0, 8, 1, 1, 0x00, 0, 0, 0]);
        j.extend(vec![0; blocks / 8 + 8]);
        for _ in 0..scans {
            j.extend([0xff, 0xda, 0, 8, 1, 1, 0x00, 1, 63, 0]);
            j.extend(vec![0; (blocks / 16384 + 2) * 2 + 4]);
        }
    }
    j.extend([0xff, 0xd9]);
    j
}

#[test]
fn jpeg_blocks_and_scans_are_charged() {
    assert_eq!(rsm_pdf::image::JPEG_BLOCK_STEPS, 9);
    assert_eq!(rsm_pdf::image::JPEG_PIXEL_STEPS, 2);
    let dct = |j: Vec<u8>| [(10, "/Subtype /Image /Width 2048 /Height 2048 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /DCTDecode".to_string(), j)];
    let blocks = 256 * 256u64;
    let base = steps("q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &dct(jpeg(2048, 2048, 0)), 1.0);
    assert!(base >= blocks * (9 + 1) + 2048 * 2048 * 2, "{base}");
    // Mil scans casi vacios: cada uno recorre todos los bloques.
    let pdf = doc_with(b"q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &dct(jpeg(2048, 2048, 3100)));
    let r = render_at(pdf, 1.0);
    assert_eq!(r.error, Some(BUDGET), "{:?}", r.work);
    // Los coeficientes de toda la imagen: 128 bytes por bloque, ademas del RGBA y su copia.
    let pdf = doc_with(b"q 0.01 0 0 0.01 0 0 cm /I Do Q", "/XObject << /I 10 0 R >>", &[], &dct(jpeg(2048, 2048, 0)));
    let bytes = render_at(pdf, 1.0).work.1;
    assert!(bytes >= 2048 * 2048 * 8 + blocks * 128, "{bytes}");
}

#[test]
fn shadings_are_charged_to_analyze_and_paint() {
    assert_eq!(render::SHADING_STEPS, 2000);
    assert_eq!(render::GRADIENT_WEIGHT, 5.0);
    let sh = "/Shading << /S << /ShadingType 2 /ColorSpace /DeviceRGB /Coords [0 0 100 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [1 0 0] /C1 [0 0 1] /N 1 >> >> >>";
    // Dentro de un recorte de un pixel: lo fijo de analizarlo y de pintarlo.
    let n = steps(&"q 0 0 1 1 re W n /S sh Q\n".repeat(1000), sh, &[], &[], 1.0);
    assert!(n >= 1000 * 2 * 2000, "{n}");
    // En toda la pagina: el color de cada pixel.
    let n = steps(&"/S sh\n".repeat(100), sh, &[], &[], 4.0);
    assert!(n >= 100 * (1 + 5) * (400 * 400) as u64 / AREA_PER_STEP as u64, "{n}");
}

#[test]
fn stroke_bodies_are_charged_by_length_and_width() {
    // Lejos de la pagina no hay caja que pintar, pero el trazo se ensancha entero: 99 000 px de
    // largo por 10 de ancho.
    let n = steps(&"10 w 0 -1000 m 0 -100000 l S\n".repeat(10), "", &[], &[], 1.0);
    assert!(n >= 10 * 99_000 * 10 / AREA_PER_STEP as u64, "{n}");
}

#[test]
fn do_is_charged_even_without_an_object() {
    let n = steps(&"/X Do\n".repeat(1000), "", &[], &[], 1.0);
    assert!(n >= 1000 * (256 + 40), "{n}");
}

#[test]
fn glyph_outline_points_are_charged() {
    // La misma fuente, fuera de la pagina: el cuadrado 'A' (4 puntos y 4 lados) y el triangulo
    // 'B' (3 y 3). Cada glifo cobra sus puntos y, al rellenar, dos pasos por lado: 1 + 2 mas por 'A'.
    let font = |c: &str| {
        let text = format!("BT /F 12 Tf -500 -500 Td ({}) Tj ET", c.repeat(10_000));
        steps(
            &text,
            "/Font << /F 10 0 R >>",
            &[
                (10, "<< /Type /Font /Subtype /TrueType /BaseFont /T /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 11 0 R >>".into()),
                (11, "<< /Type /FontDescriptor /FontName /T /Flags 32 /FontFile2 12 0 R >>".into()),
            ],
            &[(12, String::new(), common::fonts::truetype())],
            1.0,
        )
    };
    let (a, b) = (font("A"), font("B"));
    assert!(a >= b + 10_000 * 3, "{a} {b}");
}

/// Stream de `blank` blancos y `body` en hexadecimal (ASCIIHexDecode).
fn hex_blanks(blank: usize, body: &[u8]) -> Vec<u8> {
    let mut v = vec![b' '; blank];
    for b in body {
        v.extend(format!("{b:02x}").bytes());
    }
    v.push(b'>');
    v
}

#[test]
fn filters_are_charged_by_their_input() {
    // Un formulario de 4 MB de blancos que no pinta nada: se cobra lo que se lee.
    let n = steps(
        "/X Do",
        "/XObject << /X 10 0 R >>",
        &[],
        &[(10, "/Subtype /Form /BBox [0 0 1 1] /Filter /ASCIIHexDecode".into(), hex_blanks(4 << 20, b""))],
        1.0,
    );
    assert!(n >= (4 << 20) / rsm_pdf::filters::HEX_BYTES_PER_STEP, "{n}");
    // Sin filtro, copiarlo.
    let n = steps("/X Do", "/XObject << /X 10 0 R >>", &[], &[(10, "/Subtype /Form /BBox [0 0 1 1]".into(), vec![b' '; 16 << 20])], 1.0);
    assert!(n >= (16 << 20) / rsm_pdf::filters::INPUT_BYTES_PER_STEP, "{n}");
    // Flate: su salida.
    let n =
        steps("/X Do", "/XObject << /X 10 0 R >>", &[], &[(10, "/Subtype /Form /BBox [0 0 1 1] /Filter /FlateDecode".into(), z(&vec![b' '; 16 << 20]))], 1.0);
    assert!(n >= (16 << 20) / rsm_pdf::filters::OUTPUT_BYTES_PER_STEP, "{n}");
}

#[test]
fn streams_used_again_in_a_page_are_decoded_once() {
    let big = 2 << 20;
    let once = big as u64 / rsm_pdf::filters::HEX_BYTES_PER_STEP;
    // Glifo de Type3 doscientas veces.
    let t3 = |glyphs: usize| {
        steps(
            &format!("BT /T 12 Tf 10 10 Td ({}) Tj ET", "a".repeat(glyphs)),
            "/Font << /T 10 0 R >>",
            &[(10, "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1 1] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 11 0 R >> /Encoding << /Type /Encoding /Differences [97 /a] >> /FirstChar 97 /LastChar 97 /Widths [1000] >>".into())],
            &[(11, "/Filter /ASCIIHexDecode".into(), hex_blanks(big, b"0 0 m 1 1 l S"))],
            1.0,
        )
    };
    let (one, many) = (t3(1), t3(200));
    assert!(one >= once, "{one}");
    assert!(many < one + once, "{one} {many}");
    // Celda de patron doscientas veces.
    let cell = |fills: usize| {
        steps(
            &"/Pattern cs /P scn 0 0 10 10 re f\n".repeat(fills),
            "/Pattern << /P 10 0 R >>",
            &[],
            &[(
                10,
                "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 10 10] /XStep 10 /YStep 10 /Filter /ASCIIHexDecode".into(),
                hex_blanks(big, b"0 0 5 5 re f"),
            )],
            1.0,
        )
    };
    let (one, many) = (cell(1), cell(200));
    assert!(many < one + once, "{one} {many}");
    // Tabla de un Indexed en un stream, con un `cs` doscientas veces.
    let table: Vec<u8> = (0..768).map(|i| i as u8).collect();
    let idx = |uses: usize| {
        steps(
            &"/C cs 3 sc 0 0 1 1 re f\n".repeat(uses),
            "/ColorSpace << /C [/Indexed /DeviceRGB 255 10 0 R] >>",
            &[],
            &[(10, "/Filter /ASCIIHexDecode".into(), hex_blanks(big, &table))],
            1.0,
        )
    };
    let (one, many) = (idx(1), idx(200));
    assert!(many < one + once, "{one} {many}");
}

#[test]
fn resource_categories_are_charged_by_the_resources_they_skip() {
    let junk: String = (0..100_000).map(|i| format!("/J{i} 0 ")).collect();
    let n = steps(&"/G gs\n".repeat(10), &format!("{junk} /ExtGState << /G << /LW 1 >> >>"), &[], &[], 1.0);
    assert!(n >= 10 * 100_000 * render::RESOURCE_ENTRY_STEPS, "{n}");
}

/// Formulario de `n` blancos comprimidos que no pinta nada.
fn blank_form(n: usize) -> (String, Vec<u8>) {
    ("/Subtype /Form /BBox [0 0 1 1] /Filter /FlateDecode".into(), z(&vec![b' '; n]))
}

#[test]
fn the_stream_cache_has_a_cap() {
    // Dos formularios de 20 MB: solo cabe uno en la cache (32 MB), el otro se infla en cada uso.
    let big = 20 << 20;
    let (a, b) = (blank_form(big), blank_form(big));
    let streams = [(10, a.0, a.1), (11, b.0, b.1)];
    let uses = |n: usize| steps(&"/A Do /B Do\n".repeat(n), "/XObject << /A 10 0 R /B 11 0 R >>", &[], &streams, 1.0);
    let (one, four) = (uses(1), uses(4));
    assert!(four >= one + 3 * big as u64 / 4, "{one} {four}");
}

#[test]
fn the_stream_cache_is_emptied_between_pages() {
    // Dos paginas con el mismo formulario: la segunda lo infla otra vez (y la memoria de la
    // cache no pasa de una pagina a otra).
    let big = 4 << 20;
    let f = blank_form(big);
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R 5 0 R] /Count 2 >>");
    for p in [3, 5] {
        w.obj(p, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /XObject << /X 10 0 R >> >> >>");
    }
    w.stream(4, "", b"/X Do");
    w.stream(10, &f.0, &f.1);
    let doc = Document::open(w.finish("/Root 1 0 R"), Limits::default()).unwrap();
    let pages = doc.pages().unwrap();
    for p in &pages {
        let r = doc.render(p, 1.0, &NoFonts);
        assert!(r.error.is_none(), "{:?}", r.error);
        assert!(r.work.0 >= big as u64 / 4, "{:?}", r.work);
    }
}

#[test]
fn a_page_does_not_start_with_streams_cached_outside_it() {
    // Una tabla de Indexed leida fuera de una pagina (con la API publica) no le sale gratis a la
    // pagina siguiente: la pintura empieza con la cache de streams vacia.
    let big = 4 << 20;
    let table: Vec<u8> = (0..768).map(|i| i as u8).collect();
    let res = "/ColorSpace << /C [/Indexed /DeviceRGB 255 10 0 R] >>";
    let pdf = doc_with(b"/C cs 3 sc 0 0 1 1 re f", res, &[], &[(10, "/Filter /ASCIIHexDecode".into(), hex_blanks(big, &table))]);
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let page = doc.pages().unwrap().remove(0);
    let alone = doc.render(&page, 1.0, &NoFonts);
    assert!(alone.error.is_none(), "{:?}", alone.error);
    let cs = rsm_pdf::Object::Array(vec![
        rsm_pdf::Object::Name(b"Indexed".to_vec()),
        rsm_pdf::Object::Name(b"DeviceRGB".to_vec()),
        rsm_pdf::Object::Int(255),
        rsm_pdf::Object::Ref(rsm_pdf::Ref { num: 10, generation: 0 }),
    ]);
    rsm_pdf::color::ColorSpace::parse(&doc, &cs, None).unwrap();
    let after = doc.render(&page, 1.0, &NoFonts);
    assert!(after.error.is_none(), "{:?}", after.error);
    // Lo mismo salvo los objetos ya leidos (que guarda el documento): el stream se cobra entero.
    assert!(after.work.0 >= big as u64 / 3 && after.work.0 + 1000 >= alone.work.0, "{:?} {:?}", alone.work, after.work);
}

#[test]
fn decryption_is_charged() {
    use common::enc::{Enc, ID0, Kind, hex};
    // Un formulario de 4 MB sin filtro: cifrado cuesta ademas un paso por cada 4 bytes con RC4 y
    // por cada 8 con AES.
    let big = 4 << 20;
    let render_with = |enc: Option<&Enc>| {
        let data = |num: u32, d: &[u8]| enc.map_or(d.to_vec(), |e| e.data(num, d));
        let mut w = PdfWriter::new("1.7");
        w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        w.obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /XObject << /X 10 0 R >> >> >>");
        w.stream(4, "", &data(4, b"/X Do"));
        w.stream(10, "/Subtype /Form /BBox [0 0 1 1]", &data(10, &vec![b' '; big]));
        let trailer = match enc {
            Some(e) => {
                w.obj(5, &e.dict);
                format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0))
            }
            None => "/Root 1 0 R".into(),
        };
        let r = render_at(w.finish(&trailer), 1.0);
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0
    };
    let plain = render_with(None);
    for (kind, per) in [(Kind::Rc4R3, 4), (Kind::Aes128R4, 8)] {
        let e = Enc::new(kind, b"", b"propietario");
        let enc = render_with(Some(&e));
        assert!(enc >= plain + big as u64 / per, "{plain} {enc}");
    }
    // Con su propio filtro `Identity` no se descifra: cuesta la copia, un paso por cada 16 bytes
    // (no lo del RC4 del documento).
    let identity = |enc: Option<&Enc>| {
        let mut w = PdfWriter::new("1.7");
        w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
        w.obj(3, "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << /XObject << /X 10 0 R >> >> >>");
        w.stream(4, "", &enc.map_or(b"/X Do".to_vec(), |e| e.data(4, b"/X Do")));
        w.stream(10, "/Subtype /Form /BBox [0 0 1 1] /Filter /Crypt /DecodeParms << /Name /Identity >>", &vec![b' '; big]);
        let trailer = match enc {
            Some(e) => {
                w.obj(5, &e.dict);
                format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0))
            }
            None => "/Root 1 0 R".into(),
        };
        let r = render_at(w.finish(&trailer), 1.0);
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0
    };
    let e = Enc::new(Kind::Rc4R3, b"", b"propietario");
    let (plain, enc) = (identity(None), identity(Some(&e)));
    assert!(enc >= plain + big as u64 / 16 && enc < plain + big as u64 / 8, "{plain} {enc}");
}
