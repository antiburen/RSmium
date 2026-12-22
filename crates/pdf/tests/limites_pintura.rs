//! Una prueba por cada limite de la pintura (F2) y por cada arreglo de la tercera revision de
//! seguridad: con el limite o el cobro, la prueba pasa; sin el, falla. Las paginas miden 100 x 100
//! puntos y se pintan a un pixel por punto salvo que se diga otra cosa.
#![forbid(unsafe_code)]
mod common;

use common::PdfWriter;
use rsm_gfx::Item;
use rsm_pdf::color::ColorSpace;
use rsm_pdf::content::{Content, Op};
use rsm_pdf::function::Function;
use rsm_pdf::shading::{Shade, Shading};
use rsm_pdf::{Document, Error, Limits, NoFonts, Object, Ref, Rendered};

const BUDGET: Error = Error::Limit("trabajo de la pagina");
const BYTES: Error = Error::Limit("bytes decodificados de la pagina");

fn z(data: &[u8]) -> Vec<u8> {
    rsm_codec::deflate::zlib_compress(data)
}

/// Documento de una pagina con `content`, recursos `res`, entradas extra de la pagina y objetos
/// extra (desde el 10). Los streams llevan su diccionario sin `/Length`.
fn doc_with(content: &[u8], res: &str, page_extra: &str, objs: &[(u32, String)], streams: &[(u32, String, Vec<u8>)]) -> Vec<u8> {
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, &format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Contents 4 0 R /Resources << {res} >> {page_extra} >>"));
    w.stream(4, "/Filter /FlateDecode", &z(content));
    for (n, o) in objs {
        w.obj(*n, o);
    }
    for (n, extra, data) in streams {
        w.stream(*n, extra, data);
    }
    w.finish("/Root 1 0 R")
}

fn render_with(pdf: Vec<u8>, l: Limits, scale: f64) -> Rendered {
    let doc = Document::open(pdf, l).unwrap();
    let page = doc.pages().unwrap().remove(0);
    doc.render(&page, scale, &NoFonts)
}

fn render(pdf: Vec<u8>) -> Rendered {
    render_with(pdf, Limits::default(), 1.0)
}

fn count(r: &Rendered, f: impl Fn(&Item) -> bool) -> usize {
    r.list.items.iter().filter(|i| f(i)).count()
}

fn fills(r: &Rendered) -> usize {
    count(r, |i| matches!(i, Item::FillPath { .. }))
}

/// Objeto y stream de prueba: numero, cuerpo o diccionario y datos.
type Obj = (u32, String);
type Strm = (u32, String, Vec<u8>);

fn obj(n: u32, s: &str) -> Obj {
    (n, s.to_string())
}

fn stream(n: u32, d: &str, data: &[u8]) -> Strm {
    (n, d.to_string(), data.to_vec())
}

/// Documento sin paginas con los objetos dados, para analizar funciones, colores y sombreados.
fn objects(objs: &[(u32, String)], streams: &[(u32, String, Vec<u8>)], l: Limits) -> Document {
    Document::open(doc_with(b"", "", "", objs, streams), l).unwrap()
}

fn r(n: u32) -> Object {
    Object::Ref(Ref::new(n, 0))
}

/// Funcion PostScript de una entrada y una salida con unas `ops` operaciones.
fn ps_function(ops: usize, inputs: usize) -> (String, Vec<u8>) {
    let domain = "0 1 ".repeat(inputs);
    let mut src = String::from("{ ");
    src.push_str(&"dup pop ".repeat(ops / 2));
    src.push_str(&"pop ".repeat(inputs));
    src.push_str("0.5 }");
    (format!("/FunctionType 4 /Domain [{domain}] /Range [0 1] /Filter /FlateDecode"), z(src.as_bytes()))
}

// --- Limites de la pagina ---

#[test]
fn open_clips_are_capped() {
    let r = render(doc_with(&b"q 0 0 100 100 re W n ".repeat(rsm_pdf::render::MAX_OPEN + 50), "", "", &[], &[]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(count(&r, |i| matches!(i, Item::PushClipPath(..))), rsm_pdf::render::MAX_OPEN);
}

#[test]
fn page_items_are_capped() {
    // Patron de 256 rellenos en teselas de un punto: unas 10 600 teselas dan 2,7 millones de
    // elementos.
    let cell = b"0 0 0.01 0.01 re f\n".repeat(256);
    let pdf = doc_with(
        b"/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(10, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << >>", &cell)],
    );
    assert_eq!(render(pdf).error, Some(Error::Limit("elementos de la pagina")));
}

/// Fuente Type3 con un glifo `a` (un cuadrado lleno) y recursos propios `res`.
fn type3(res: &str, proc_: &[u8]) -> (Vec<Obj>, Vec<Strm>) {
    (
        vec![obj(
            10,
            &format!(
                "<< /Type /Font /Subtype /Type3 /FontBBox [0 0 1000 1000] /FontMatrix [0.001 0 0 0.001 0 0] /CharProcs << /a 11 0 R >> /Encoding << /Differences [97 /a] >> /FirstChar 97 /LastChar 98 /Widths [1000 1000] /Resources << {res} >> >>"
            ),
        )],
        vec![stream(11, "", proc_)],
    )
}

#[test]
fn glyphs_count_as_operators() {
    // `b` no tiene glifo: solo cuenta como operador. Sin operadores detras: el `Tj` mismo se corta.
    let (o, s) = type3("", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f");
    let content = format!("BT /T 1 Tf ({}) Tj", "b".repeat(100));
    let pdf = doc_with(content.as_bytes(), "/Font << /T 10 0 R >>", "", &o, &s);
    let small = Limits { max_ops_per_page: 50, ..Limits::default() };
    assert_eq!(render_with(pdf.clone(), small, 1.0).error, Some(Error::Limit("operadores de la pagina")));
    assert!(render(pdf).error.is_none());
}

#[test]
fn path_segments_are_capped() {
    let n = rsm_pdf::render::MAX_PATH_SEGMENTS + 10;
    let mut c = b"0 0 m ".to_vec();
    c.extend(b"1 1 l ".repeat(n));
    assert_eq!(render(doc_with(&c, "", "", &[], &[])).error, Some(Error::Limit("segmentos de un trazado")));
}

const MASK_RES: &str = "/ExtGState << /M << /SMask << /S /Luminosity /G 20 0 R >> >> >>";

fn mask_group(content: &[u8]) -> (u32, String, Vec<u8>) {
    stream(20, "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency >>", content)
}

#[test]
fn soft_masks_are_capped() {
    let max = rsm_pdf::render::MAX_SOFT_MASKS;
    let content = b"q /M gs 0 0 1 1 re f Q ".repeat(max + 8);
    let r = render(doc_with(&content, MASK_RES, "", &[], &[mask_group(b"1 g 0 0 100 100 re f")]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(r.skipped, 8);
}

#[test]
fn masks_are_rasterized_small() {
    // A 30 pixeles por punto la pagina tiene 9 millones de pixeles; la mascara, como mucho
    // MAX_MASK_PIXELS.
    let r = render_with(doc_with(b"/M gs 0 0 100 100 re f", MASK_RES, "", &[], &[mask_group(b"1 g 0 0 100 100 re f")]), Limits::default(), 30.0);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(!r.list.images.is_empty());
    for img in &r.list.images {
        assert!(img.width as u64 * img.height as u64 <= rsm_pdf::render::MAX_MASK_PIXELS, "{}x{}", img.width, img.height);
    }
}

#[test]
fn tiles_are_capped() {
    // Teselas de 0,05 puntos: cuatro millones. Se salta el patron, sin cortar la pagina.
    let pdf = doc_with(
        b"/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(10, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 0.05 0.05] /XStep 0.05 /YStep 0.05 /Resources << >>", b"0 0 0.01 0.01 re f")],
    );
    let r = render(pdf);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!((r.skipped, fills(&r)), (1, 0));
}

#[test]
fn type3_glyphs_respect_the_form_depth() {
    // Pagina -> F1 -> F2 -> glifo: con profundidad 2 el glifo no se pinta; con 3, si.
    let (mut o, mut s) = type3("", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f");
    o.push(obj(30, "<< >>"));
    s.push(stream(20, "/Type /XObject /Subtype /Form", b"/F2 Do"));
    s.push(stream(21, "/Type /XObject /Subtype /Form", b"BT /T 10 Tf (a) Tj ET"));
    let pdf = doc_with(b"/F1 Do", "/XObject << /F1 20 0 R /F2 21 0 R >> /Font << /T 10 0 R >>", "", &o, &s);
    let depth = |d| fills(&render_with(pdf.clone(), Limits { max_form_depth: d, ..Limits::default() }, 1.0));
    assert_eq!(depth(2), 0);
    assert_eq!(depth(3), 1);
}

#[test]
fn recursive_type3_glyphs_stop() {
    // El glifo pinta y vuelve a escribirse a si mismo.
    let (o, s) = type3("/Font << /T 10 0 R >>", b"1000 0 0 0 1000 1000 d1 0 0 1000 1000 re f BT /T 1 Tf (a) Tj ET");
    let r = render(doc_with(b"BT /T 10 Tf (a) Tj ET", "/Font << /T 10 0 R >>", "", &o, &s));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(fills(&r), 1);
    assert!(r.skipped >= 1);
}

#[test]
fn forms_nest_only_to_the_form_depth() {
    let names: String = (0..6).map(|i| format!("/F{i} {} 0 R ", 20 + i)).collect();
    let s: Vec<_> = (0..6).map(|i| stream(20 + i, "/Type /XObject /Subtype /Form", format!("0 0 1 1 re f /F{} Do", i + 1).as_bytes())).collect();
    let pdf = doc_with(b"/F0 Do", &format!("/XObject << {names} >>"), "", &[], &s);
    assert_eq!(fills(&render_with(pdf.clone(), Limits { max_form_depth: 3, ..Limits::default() }, 1.0)), 3);
    assert_eq!(fills(&render(pdf)), 6);
}

#[test]
fn recursive_forms_stop() {
    let pdf = doc_with(b"/F Do", "/XObject << /F 20 0 R >>", "", &[], &[stream(20, "/Type /XObject /Subtype /Form", b"0 0 1 1 re f /F Do")]);
    let r = render(pdf);
    assert_eq!(fills(&r), 1);
    assert!(r.skipped >= 1);
}

#[test]
fn recursive_patterns_stop() {
    let cell = b"/Pattern cs /P scn 0 0 10 10 re f";
    let pdf = doc_with(
        cell,
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(10, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 100 100] /XStep 100 /YStep 100 /Resources << /Pattern << /P 10 0 R >> >>", cell)],
    );
    let r = render(pdf);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.skipped >= 1);
}

#[test]
fn annotations_are_capped() {
    let max = rsm_pdf::render::MAX_ANNOTS;
    let annots = format!("/Annots [{}]", "10 0 R ".repeat(max + 10));
    let pdf = doc_with(
        b"",
        "",
        &annots,
        &[obj(10, "<< /Type /Annot /Subtype /Square /Rect [0 0 10 10] /AP << /N 11 0 R >> >>")],
        &[stream(11, "/Type /XObject /Subtype /Form /BBox [0 0 10 10]", b"0 0 1 1 re f")],
    );
    assert_eq!(fills(&render(pdf)), max);
}

/// Pagina que pinta la imagen `/I` (stream 10) en el cuadrado de `side` puntos.
fn image_page(dict: &str, data: &[u8], side: u32) -> Vec<u8> {
    let content = format!("{side} 0 0 {side} 0 0 cm /I Do");
    doc_with(content.as_bytes(), "/XObject << /I 10 0 R >>", "", &[], &[stream(10, &format!("/Type /XObject /Subtype /Image {dict}"), data)])
}

fn images(r: &Rendered) -> usize {
    count(r, |i| matches!(i, Item::Image { .. }))
}

#[test]
fn image_pixels_are_capped() {
    let pdf = image_page("/Width 20 /Height 20 /ColorSpace /DeviceGray /BitsPerComponent 8", &[128; 400], 10);
    let small = render_with(pdf.clone(), Limits { max_image_pixels: 100, ..Limits::default() }, 1.0);
    assert_eq!(images(&small), 0);
    assert_eq!(images(&render(pdf)), 1);
}

const BIG_GRAY: &str = "/Width 1024 /Height 1024 /ColorSpace /DeviceGray /BitsPerComponent 8 /Filter /FlateDecode";

#[test]
fn images_charge_their_pixels() {
    // Pintada en un punto: lo que se cobra es decodificarla.
    let r = render(image_page(BIG_GRAY, &z(&[0; 1 << 20]), 1));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= (1 << 20) / 16, "{:?}", r.work);
}

#[test]
fn image_memory_is_charged() {
    // 1 MB de datos, 4 MB de RGBA y otros 4 de la copia que se pinta.
    let pdf = image_page(BIG_GRAY, &z(&[0; 1 << 20]), 1);
    let small = Limits { max_page_bytes: 6 << 20, ..Limits::default() };
    assert_eq!(render_with(pdf.clone(), small, 1.0).error, Some(BYTES));
    let r = render(pdf);
    assert!(r.error.is_none() && r.work.1 >= 9 << 20, "{:?} {:?}", r.error, r.work);
}

#[test]
fn soft_mask_rasterization_is_charged() {
    // Mascara vacia sobre una pagina de un millon de pixeles: solo se cobra rasterizarla.
    let r = render_with(doc_with(b"/M gs 0 0 1 1 re f", MASK_RES, "", &[], &[mask_group(b"")]), Limits::default(), 10.0);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 as f64 >= 1e6 / rsm_pdf::render::AREA_PER_STEP, "{:?}", r.work);
}

#[test]
fn painted_area_is_charged() {
    // Veinte mil rellenos de pagina entera (a 2 pixeles por punto): rasterizarlos llevaria
    // segundos; la pagina se corta antes.
    let pdf = doc_with(&b"0 0 100 100 re f\n".repeat(20_000), "", "", &[], &[]);
    let r = render_with(pdf, Limits::default(), 8.0);
    assert_eq!(r.error, Some(BUDGET));
    assert!(fills(&r) < 20_000);
    // Un trazo discontinuo de tramos diminutos cuesta lo que sus tramos.
    let r = render(doc_with(b"[0.01 0.01] 0 d 0 0 m 100 100 l S", "", "", &[], &[]));
    assert!(r.work.0 >= 20_000, "{:?}", r.work);
}

#[test]
fn tiles_are_charged() {
    // Unas 10 600 teselas de un punto: cada una cuesta lo que su celda.
    let pdf = doc_with(
        b"/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(10, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Resources << >>", b"0 0 0.5 0.5 re f")],
    );
    let r = render(pdf);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= 6 * 10_000, "{:?}", r.work);
}

#[test]
fn shadings_charge_the_area_they_paint() {
    let pdf = doc_with(
        &b"/S sh\n".repeat(10),
        "/Shading << /S 10 0 R >>",
        "",
        &[obj(10, "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 100 0] /Function << /FunctionType 2 /Domain [0 1] /N 1 >> >>")],
        &[],
    );
    let r = render_with(pdf, Limits::default(), 10.0);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 as f64 >= 10.0 * 1e6 / rsm_pdf::render::AREA_PER_STEP, "{:?}", r.work);
}

#[test]
fn form_xobjects_are_charged_and_decoded_once() {
    let n = 1000u64;
    let page = |form: &[u8]| {
        let pdf = doc_with(
            &b"/F Do\n".repeat(n as usize),
            "/XObject << /F 20 0 R >>",
            "",
            &[],
            &[stream(20, "/Type /XObject /Subtype /Form /Filter /FlateDecode", &z(form))],
        );
        render(pdf)
    };
    // Un formulario vacio cuesta su `Do`.
    let r = page(b" ");
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= n * rsm_pdf::render::DO_STEPS, "{:?}", r.work);
    // El contenido (100 KB) se decodifica una vez, no mil.
    let r = page(&b"% relleno\n".repeat(10_000));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 1 << 20, "{:?}", r.work);
}

#[test]
fn images_charge_the_area_they_paint() {
    // Una imagen de 2 x 2 sobre una pagina de un millon de pixeles.
    let r = render_with(image_page("/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8", &[0, 85, 170, 255], 100), Limits::default(), 10.0);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 as f64 >= 1e6 / rsm_pdf::render::AREA_PER_STEP, "{:?}", r.work);
}

// --- Fuentes ---

/// Pagina que escribe `A` con una TrueType incrustada (`prog`) como `/F`; `direct` la pone como
/// diccionario directo en los recursos.
fn truetype_page(prog: &[u8], content: &[u8], direct: bool) -> Vec<u8> {
    let font = "<< /Type /Font /Subtype /TrueType /BaseFont /T /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 11 0 R >>";
    let mut objs = vec![obj(11, "<< /Type /FontDescriptor /FontName /T /Flags 32 /FontFile2 12 0 R >>")];
    let res = if direct {
        format!("/Font << /F {font} >>")
    } else {
        objs.push(obj(10, font));
        objs.push(obj(13, font));
        "/Font << /F 10 0 R /G 13 0 R >>".to_string()
    };
    doc_with(content, &res, "", &objs, &[stream(12, "/Filter /FlateDecode", &z(prog))])
}

/// TrueType de prueba rellenada hasta `len` bytes.
fn padded_truetype(len: usize) -> Vec<u8> {
    let mut p = common::fonts::truetype();
    p.resize(len.max(p.len()), 0);
    p
}

#[test]
fn font_programs_are_capped() {
    let max = rsm_pdf::font::MAX_FONT_BYTES;
    let text = b"BT /F 50 Tf 10 10 Td (A) Tj ET";
    assert_eq!(fills(&render(truetype_page(&padded_truetype(1000), text, false))), 1);
    let r = render(truetype_page(&padded_truetype(max + 1), text, false));
    assert_eq!(fills(&r), 0);
    // No se analiza: se cobra solo decodificarlo (lo que infla Flate) y poco mas.
    let inflate = (max / 4) as u64;
    assert_eq!(rsm_pdf::filters::OUTPUT_BYTES_PER_STEP, 4);
    assert!(r.work.0 < inflate + (max / 64) as u64, "{:?}", r.work);
}

#[test]
fn direct_fonts_load_once() {
    let prog = padded_truetype(64 << 10);
    let r = render(truetype_page(&prog, &b"BT /F 10 Tf ET\n".repeat(100), true));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 3 * (64 << 10), "{:?}", r.work);
    // Ni el diccionario: cien `Tf` cuestan como una carga (y sus operadores).
    let one = render(truetype_page(&prog, b"BT /F 10 Tf ET\n", true));
    assert!(r.work.0 < one.work.0 + 99 * rsm_pdf::render::FONT_STEPS / 8, "{:?} {:?}", r.work, one.work);
}

#[test]
fn shared_font_programs_load_once() {
    // Dos fuentes con el mismo /FontFile2.
    let prog = padded_truetype(64 << 10);
    let r = render(truetype_page(&prog, b"BT /F 10 Tf /G 10 Tf ET", false));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 2 * (64 << 10), "{:?}", r.work);
}

#[test]
fn font_loading_is_charged() {
    let prog = padded_truetype(64 << 10);
    let r = render(truetype_page(&prog, b"BT /F 10 Tf ET", false));
    assert!(r.work.0 >= rsm_pdf::render::FONT_STEPS + (64 << 10) / 16, "{:?}", r.work);
}

/// CFF con `glyphs` glifos cuyo juego de caracteres apunta todo al mismo SID, una cadena de `len`
/// bytes.
fn cff_same_sid(len: usize, glyphs: usize) -> Vec<u8> {
    let custom: u16 = 391;
    let mut d = vec![1u8, 0, 4, 1];
    d.extend([0, 1, 1, 1, 2, b'A']);
    let top_len = 12;
    d.extend([0, 1, 1, 1, 1 + top_len as u8]);
    let top_at = d.len();
    d.extend(vec![0u8; top_len]);
    d.extend([0, 1, 4]);
    d.extend(1u32.to_be_bytes());
    d.extend((1 + len as u32).to_be_bytes());
    d.extend(vec![b'x'; len]);
    let charset = d.len();
    d.push(0);
    for _ in 1..glyphs {
        d.extend(custom.to_be_bytes());
    }
    let cs = d.len();
    d.extend((glyphs as u16).to_be_bytes());
    d.push(1);
    d.extend(vec![1u8; glyphs + 1]);
    let mut top = vec![29];
    top.extend((charset as u32).to_be_bytes());
    top.push(15);
    top.push(29);
    top.extend((cs as u32).to_be_bytes());
    top.push(17);
    d[top_at..top_at + top_len].copy_from_slice(&top);
    d
}

#[test]
fn cff_glyph_names_are_read_once() {
    // 4 000 glifos con el mismo nombre de 16 KB: el trabajo es lo que ocupa el programa.
    let d = cff_same_sid(16 << 10, 4000);
    let info = rsm_pdf::fontfile::cff_info(&d).unwrap();
    assert_eq!(info.glyphs, 4000);
    assert!(info.work < 2 * d.len() as u64, "{} para {} bytes", info.work, d.len());
}

// --- Funciones ---

#[test]
fn postscript_programs_are_capped() {
    let parse = |ops| {
        let (d, s) = ps_function(ops, 1);
        let doc = objects(&[], &[stream(10, &d, &s)], Limits::default());
        Function::parse(&doc, &r(10)).err()
    };
    assert_eq!(parse(rsm_pdf::function::MAX_PS_OPS + 10), Some(Error::Limit("programa PostScript")));
    assert_eq!(parse(60_000), None);
}

#[test]
fn postscript_nesting_is_capped() {
    let parse = |depth| {
        let src = format!("{{ {}0.5 {}}}", "true { ".repeat(depth), "} if ".repeat(depth));
        let doc = objects(&[], &[stream(10, "/FunctionType 4 /Domain [0 1] /Range [0 1]", src.as_bytes())], Limits::default());
        Function::parse(&doc, &r(10)).err()
    };
    assert_eq!(parse(rsm_pdf::function::MAX_STACK + 5), Some(Error::Limit("anidado de PostScript")));
    assert_eq!(parse(50), None);
}

/// Funcion de tramos con un tramo, anidada `depth` veces sobre una exponencial.
fn nested_stitching(depth: usize) -> String {
    let mut f = "<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>".to_string();
    for _ in 0..depth {
        f = format!("<< /FunctionType 3 /Domain [0 1] /Functions [{f}] /Bounds [] /Encode [0 1] >>");
    }
    f
}

#[test]
fn nested_functions_are_capped() {
    let parse = |depth| Function::parse(&objects(&[obj(10, &nested_stitching(depth))], &[], Limits::default()), &r(10)).err();
    assert_eq!(parse(rsm_pdf::function::MAX_DEPTH + 2), Some(Error::Limit("funciones anidadas")));
    assert_eq!(parse(5), None);
}

#[test]
fn stitching_pieces_are_capped() {
    let parse = |n: usize| {
        let f = format!(
            "<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{}] /Encode [{}] >>",
            "<< /FunctionType 2 /Domain [0 1] /N 1 >> ".repeat(n),
            (1..n).map(|i| format!("{} ", i as f64 / n as f64)).collect::<String>(),
            "0 1 ".repeat(n)
        );
        Function::parse(&objects(&[obj(10, &f)], &[], Limits::default()), &r(10)).err()
    };
    assert_eq!(parse(rsm_pdf::function::MAX_STITCH + 1), Some(Error::Limit("tramos de una funcion")));
    assert_eq!(parse(100), None);
}

#[test]
fn function_nodes_are_capped() {
    // 64 tramos de 64 tramos, todos directos: 4 161 funciones.
    let leaf = "<< /FunctionType 2 /Domain [0 1] /N 1 >> ".repeat(64);
    let bounds: String = (1..64).map(|i| format!("{} ", i as f64 / 64.0)).collect();
    let enc = "0 1 ".repeat(64);
    let mid = format!("<< /FunctionType 3 /Domain [0 1] /Functions [{leaf}] /Bounds [{bounds}] /Encode [{enc}] >> ");
    let top = format!("<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{bounds}] /Encode [{enc}] >>", mid.repeat(64));
    let doc = objects(&[obj(10, &top)], &[], Limits::default());
    assert_eq!(Function::parse(&doc, &r(10)).err(), Some(Error::Limit("nodos de una funcion")));
}

#[test]
fn shared_functions_are_parsed_once() {
    // Seis niveles de 16 tramos que repiten la misma referencia: 16^6 nodos si se expandiera.
    let fan = 16;
    let bounds: String = (1..fan).map(|i| format!("{} ", i as f64 / fan as f64)).collect();
    let enc = "0 1 ".repeat(fan);
    let mut objs: Vec<_> = (0..6)
        .map(|l| {
            obj(
                10 + l,
                &format!("<< /FunctionType 3 /Domain [0 1] /Functions [{}] /Bounds [{bounds}] /Encode [{enc}] >>", format!("{} 0 R ", 11 + l).repeat(fan)),
            )
        })
        .collect();
    objs.push(obj(16, "<< /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >>"));
    let doc = objects(&objs, &[], Limits::default());
    let f = Function::parse(&doc, &r(10)).unwrap();
    let mut out = Vec::new();
    f.eval(&[0.5], &mut out);
    assert_eq!(out.len(), 1);
    // Otra vez, de la cache: sin trabajo nuevo.
    let w = doc.work();
    Function::parse(&doc, &r(10)).unwrap();
    assert_eq!(doc.work(), w);
}

#[test]
fn sampled_inputs_are_capped() {
    let parse = |m: usize| {
        let d = format!("/FunctionType 0 /Domain [{}] /Range [0 1] /Size [{}] /BitsPerSample 8", "0 1 ".repeat(m), "2 ".repeat(m));
        Function::parse(&objects(&[], &[stream(10, &d, &vec![0; 1 << m])], Limits::default()), &r(10)).err()
    };
    let max = rsm_pdf::function::MAX_SAMPLED_INPUTS;
    assert_eq!(parse(max + 1), Some(Error::Limit("entradas o salidas de funcion muestreada")));
    assert_eq!(parse(max), None);
}

#[test]
fn sampled_functions_are_capped_and_charged() {
    let parse = |size: u64, bps: u32, l: Limits| {
        let data = z(&vec![0; (size * bps as u64).div_ceil(8) as usize]);
        let d = format!("/FunctionType 0 /Domain [0 1] /Range [0 1] /Size [{size}] /BitsPerSample {bps} /Filter /FlateDecode");
        Function::parse(&objects(&[], &[stream(10, &d, &data)], l), &r(10)).err()
    };
    // Mas muestras que el tope, aunque los datos sean pocos (un bit cada una).
    assert_eq!(parse(rsm_pdf::function::MAX_SAMPLES + 8, 1, Limits::default()), Some(Error::Limit("muestras de una funcion")));
    // Un millon de muestras: 1 MB de datos y 4 de muestras, mas que los 3 MB que se permiten.
    let small = Limits { max_decoded_total: 3 << 20, ..Limits::default() };
    assert_eq!(parse(1 << 20, 8, small.clone()), Some(Error::Limit("bytes decodificados del documento")));
    assert_eq!(parse(1 << 16, 8, small), None);
}

#[test]
fn functions_are_cached_by_reference() {
    let (d, s) = ps_function(1000, 1);
    let doc = objects(&[], &[stream(10, &d, &s)], Limits::default());
    Function::parse(&doc, &r(10)).unwrap();
    let w = doc.work();
    Function::parse(&doc, &r(10)).unwrap();
    assert_eq!(doc.work(), w);
}

#[test]
fn postscript_evaluation_is_charged() {
    // Sombreado de tipo 1 (128 x 128 evaluaciones) con 60 000 operaciones por evaluacion.
    let (d, s) = ps_function(60_000, 2);
    let pdf =
        doc_with(b"/S sh", "/Shading << /S 10 0 R >>", "", &[obj(10, "<< /ShadingType 1 /ColorSpace /DeviceGray /Function 11 0 R >>")], &[stream(11, &d, &s)]);
    assert_eq!(render(pdf).error, Some(BUDGET));
}

#[test]
fn shadings_are_analyzed_once() {
    // Cada analisis evalua 64 paradas de 60 000 operaciones: cien analisis no caben en la pagina.
    let (d, s) = ps_function(60_000, 1);
    let pdf = doc_with(
        &b"/S sh\n".repeat(100),
        "/Shading << /S 10 0 R >>",
        "",
        &[obj(10, "<< /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 100 0] /Function 11 0 R >>")],
        &[stream(11, &d, &s)],
    );
    let r = render(pdf);
    assert!(r.error.is_none(), "{:?}", r.error);
}

/// Imagen DeviceN de cinco tintas, 64 x 64, con una funcion de 60 000 operaciones.
fn devicen_image(pixels: &[u8]) -> Vec<u8> {
    let (d, s) = ps_function(60_000, 5);
    let content = b"100 0 0 100 0 0 cm /I Do";
    doc_with(
        content,
        "/XObject << /I 10 0 R >>",
        "",
        &[],
        &[
            stream(
                10,
                "/Type /XObject /Subtype /Image /Width 64 /Height 64 /ColorSpace [/DeviceN [/a /b /c /d /e] /DeviceGray 11 0 R] /BitsPerComponent 8 /Filter /FlateDecode",
                &z(pixels),
            ),
            stream(11, &d, &s),
        ],
    )
}

#[test]
fn devicen_images_charge_their_colors() {
    // Pixeles distintos: 4 096 evaluaciones caras no caben en la pagina.
    // Se corta al convertirla, no despues: la imagen no llega a pintarse.
    let px: Vec<u8> = (0..64 * 64u32).flat_map(|p| [p as u8, (p >> 8) as u8, 1, 2, 3]).collect();
    let r = render(devicen_image(&px));
    assert_eq!((images(&r), r.error), (0, Some(BUDGET)));
}

#[test]
fn devicen_images_remember_wide_colors() {
    // Todos iguales: una evaluacion.
    let r = render(devicen_image(&vec![7; 64 * 64 * 5]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(images(&r), 1);
}

// --- Espacios de color y contenido ---

#[test]
fn nested_color_spaces_are_capped() {
    // Pattern sobre Pattern sobre... (los demas espacios no se anidan en si mismos).
    let parse = |depth: usize| {
        let mut cs = "/DeviceGray".to_string();
        for _ in 0..depth {
            cs = format!("[/Pattern {cs}]");
        }
        let doc = objects(&[obj(10, &cs)], &[], Limits::default());
        ColorSpace::parse(&doc, &r(10), None).err()
    };
    assert_eq!(parse(rsm_pdf::color::MAX_DEPTH + 2), Some(Error::Limit("espacios de color anidados")));
    assert_eq!(parse(3), None);
}

#[test]
fn devicen_components_are_capped() {
    let parse = |n: usize| {
        let names: String = (0..n).map(|i| format!("/c{i} ")).collect();
        let doc = objects(&[obj(10, &format!("[/DeviceN [{names}] /DeviceGray << /FunctionType 2 /Domain [0 1] /N 1 >>]"))], &[], Limits::default());
        ColorSpace::parse(&doc, &r(10), None).err()
    };
    let max = rsm_pdf::color::MAX_COMPONENTS;
    assert_eq!(parse(max + 1), Some(Error::Limit("componentes de DeviceN")));
    assert_eq!(parse(max), None);
}

#[test]
fn operands_are_capped() {
    let doc = objects(&[], &[], Limits::default());
    let data = format!("{}m", "0 ".repeat(1000));
    let mut c = Content::new(data.as_bytes(), &doc);
    match c.next(&doc).unwrap() {
        Some(Op::Op(name, args)) => assert_eq!((name, args.len()), (&b"m"[..], rsm_pdf::content::MAX_OPERANDS)),
        _ => panic!("se esperaba un operador"),
    }
}

#[test]
fn inline_image_keys_are_capped() {
    let doc = objects(&[], &[], Limits::default());
    let keys: String = (0..200).map(|i| format!("/K{i} 1 ")).collect();
    let data = format!("BI {keys}/W 1 /H 1 /BPC 8 /CS /G ID x EI");
    let mut c = Content::new(data.as_bytes(), &doc);
    match c.next(&doc).unwrap() {
        Some(Op::InlineImage(dict, _)) => assert_eq!(dict.len(), rsm_pdf::content::MAX_INLINE_KEYS),
        _ => panic!("se esperaba una imagen en linea"),
    }
}

// --- Sombreados ---

/// Malla de tipo 4 (triangulos libres) en gris: bandera, x, y y gris de un byte cada uno.
fn free_mesh(vertices: &[(u8, u8, u8, u8)]) -> (u32, String, Vec<u8>) {
    let data: Vec<u8> = vertices.iter().flat_map(|&(f, x, y, g)| [f, x, y, g]).collect();
    stream(10, "/ShadingType 4 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 100 0 100 0 1]", &data)
}

fn polys(doc: &Document) -> usize {
    match Shading::parse(doc, &r(10), None).unwrap().shade {
        Shade::Polys(p) => p.len(),
        _ => panic!("se esperaba una malla"),
    }
}

#[test]
fn mesh_vertices_are_capped() {
    // Banderas 3 (sin triangulo previo: se saltan) hasta pasado el tope y luego un triangulo.
    let max = rsm_pdf::shading::MAX_VERTICES;
    let mut v = vec![(3, 0, 0, 0); max];
    v.extend([(0, 0, 0, 0), (0, 10, 0, 0), (0, 0, 10, 0)]);
    let doc = objects(&[], &[free_mesh(&v)], Limits::default());
    assert_eq!(polys(&doc), 0);
    let doc = objects(&[], &[free_mesh(&v[max - 10..])], Limits::default());
    assert_eq!(polys(&doc), 1);
}

#[test]
fn mesh_triangles_are_capped() {
    // Reticula (tipo 5) de dos filas de 70 000 vertices: 140 000 triangulos en una fila.
    let w = 70_000usize;
    let data: Vec<u8> = (0..2 * w).flat_map(|i| [(i % 256) as u8, (i / w) as u8, 0]).collect();
    let d = format!("/ShadingType 5 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 /VerticesPerRow {w} /Decode [0 100 0 100 0 1]");
    let doc = objects(&[], &[stream(10, &d, &data)], Limits::default());
    assert_eq!(polys(&doc), rsm_pdf::shading::MAX_POLYS);
}

#[test]
fn meshes_charge_their_work() {
    let v: Vec<_> = (0..3000).map(|i| (0, (i % 3 * 10) as u8, (i % 7) as u8, 0)).collect();
    let doc = objects(&[], &[free_mesh(&v)], Limits::default());
    let w = doc.work().0;
    assert_eq!(polys(&doc), 1000);
    assert!(doc.work().0 - w >= 4000, "{}", doc.work().0 - w);
}

#[test]
fn function_shadings_charge_their_pixels() {
    let side = rsm_pdf::shading::FUNCTION_SIDE as u64;
    let doc = objects(
        &[obj(10, "<< /ShadingType 1 /ColorSpace /DeviceGray /Function 11 0 R >>")],
        &[stream(11, "/FunctionType 4 /Domain [0 1 0 1] /Range [0 1]", b"{ pop }")],
        Limits::default(),
    );
    let w = doc.work().0;
    Shading::parse(&doc, &r(10), None).unwrap();
    // Un paso por pixel, mas lo que cuesta cada evaluacion.
    assert!(doc.work().0 - w >= 3 * side * side, "{}", doc.work().0 - w);
}

// --- Documento ---

#[test]
fn document_caches_are_capped() {
    let l = Limits { max_cache_bytes: 1 << 20, ..Limits::default() };
    let objs: Vec<_> = (0..20).map(|i| obj(10 + i, &format!("({})", "x".repeat(200 << 10)))).collect();
    let doc = objects(&objs, &[], l);
    for i in 0..20 {
        doc.get(Ref::new(10 + i, 0)).unwrap();
        assert!(doc.cache_bytes() <= 1 << 20, "{}", doc.cache_bytes());
    }
    // Lo que se vacio se vuelve a leer.
    assert_eq!(doc.resolve(&r(10)).unwrap().as_str().map(<[u8]>::len), Some(200 << 10));
}

// --- Cuarta revision ---

/// Patron de teselas de un punto cuya celda de origen cae fuera de la pagina (`/Matrix` la lleva
/// 50 puntos por unidad y 5 000 a la izquierda) y que cubre la pagina con teselas de 50 x 50.
fn offpage_pattern(cell: &[u8], res: &str) -> Vec<u8> {
    doc_with(
        b"/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(
            10,
            &format!("/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [50 0 0 50 -5000 0] /Resources << {res} >>"),
            cell,
        )],
    )
}

#[test]
fn tiles_charge_the_area_they_cover_on_the_page() {
    // 200 rellenos de celda entera: en cada una de las 4 teselas de la pagina cuestan 200 x 2 500
    // pixeles, aunque en la tesela de origen (fuera de la pagina) no ocupen nada.
    let per_tile = 200 * 2500 / rsm_pdf::render::AREA_PER_STEP as u64;
    let r = render(offpage_pattern(&b"0 0 1 1 re f\n".repeat(200), ""));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= 4 * per_tile, "{:?}", r.work);
    // Las imagenes de la celda, igual (el doble, como al pintarlas fuera de un patron).
    let img = stream(12, "/Type /XObject /Subtype /Image /Width 2 /Height 2 /BitsPerComponent 8 /ColorSpace /DeviceGray", &[0, 255, 255, 0]);
    let content = b"/Pattern cs /P scn 0 0 100 100 re f";
    let cell = b"q 1 0 0 1 0 0 cm /I Do Q\n".repeat(200);
    let pat =
        "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [50 0 0 50 -5000 0] /Resources << /XObject << /I 12 0 R >> >>";
    let r = render(doc_with(content, "/Pattern << /P 10 0 R >>", "", &[], &[stream(10, pat, &cell), img]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= 8 * per_tile, "{:?}", r.work);
}

#[test]
fn tiles_are_charged_before_they_are_recorded() {
    // Cada tesela en la pagina cuesta 625 pasos, mas de lo que queda: ninguna se graba (las de
    // los bordes, fuera de la pagina, si).
    let small = Limits { max_page_steps: 300, ..Limits::default() };
    let r = render_with(offpage_pattern(b"0 0 1 1 re f", ""), small, 1.0);
    assert_eq!(r.error, Some(BUDGET));
    let page = rsm_gfx::Rect::new(0.0, 0.0, 100.0, 100.0);
    let mut at = vec![(0.0f32, 0.0f32)];
    for it in &r.list.items {
        match it {
            Item::PushTransform(t) => {
                let (x, y) = *at.last().unwrap();
                at.push((x + t.e, y + t.f));
            }
            Item::PopTransform => {
                at.pop();
            }
            Item::FillPath { path, .. } => {
                let (x, y) = *at.last().unwrap();
                let b = path.bounds().translate(x, y).intersect(&page);
                assert!(b.is_empty(), "tesela grabada en la pagina: {b:?}");
            }
            _ => {}
        }
    }
}

#[test]
fn resource_categories_are_not_copied() {
    // Categoria con una entrada de 100 000 numeros: mil `gs` solo copian su entrada.
    let junk = "0 ".repeat(100_000);
    let r = render(doc_with(&b"/G gs\n".repeat(1000), &format!("/ExtGState << /G << /LW 2 >> /Junk [{junk}] >>"), "", &[], &[]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 1 << 20, "{:?}", r.work);
}

#[test]
fn direct_object_copies_are_charged() {
    let junk = "0 ".repeat(100_000);
    let doc = objects(&[obj(10, &format!("<< /A [{junk}] >>"))], &[], Limits::default());
    let d = doc.resolve(&r(10)).unwrap();
    let a = d.as_dict().unwrap().get("A").unwrap().clone();
    let w = doc.work().1;
    doc.resolve(&a).unwrap();
    assert!(doc.work().1 - w >= 100_000, "{}", doc.work().1 - w);
}

#[test]
fn direct_fonts_are_found_by_name() {
    // Fuente directa con una clave enorme: mil `Tf` ni la copian ni la comparan.
    let junk = "0 ".repeat(100_000);
    let font = format!("<< /Type /Font /Subtype /TrueType /BaseFont /X /Junk [{junk}] >>");
    let r = render(doc_with(&b"BT /F 12 Tf ET\n".repeat(1000), &format!("/Font << /F {font} >>"), "", &[], &[]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 16 << 20, "{:?}", r.work);
}

#[test]
fn direct_fonts_are_remembered_up_to_a_cap() {
    // Mas fuentes directas que el tope, usadas dos veces: las que no caben se cargan otra vez.
    let max = rsm_pdf::render::MAX_DIRECT_FONTS;
    let n = max + 16;
    let fonts: String = (0..n).map(|i| format!("/F{i} << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> ")).collect();
    let tfs: String = (0..n).map(|i| format!("BT /F{i} 12 Tf ET\n")).collect::<String>().repeat(2);
    let r = render(doc_with(tfs.as_bytes(), &format!("/Font << {fonts} >>"), "", &[], &[]));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= (n + 16) as u64 * rsm_pdf::render::FONT_STEPS, "{:?}", r.work);
}

/// Imagen DeviceN de `n` tintas y `side` x `side` pixeles iguales, con una funcion barata.
fn cheap_devicen(n: usize, side: usize) -> Vec<u8> {
    let (d, s) = ps_function(2, n);
    let names: String = (0..n).map(|i| format!("/t{i} ")).collect();
    let dict = format!(
        "/Type /XObject /Subtype /Image /Width {side} /Height {side} /ColorSpace [/DeviceN [{names}] /DeviceGray 11 0 R] /BitsPerComponent 8 /Filter /FlateDecode"
    );
    doc_with(b"100 0 0 100 0 0 cm /I Do", "/XObject << /I 10 0 R >>", "", &[], &[stream(10, &dict, &z(&vec![3; side * side * n])), stream(11, &d, &s)])
}

#[test]
fn wide_devicen_pixels_are_charged() {
    // Con mas de cuatro tintas cada pixel cuesta un paso mas, aunque todos sean del mismo color.
    let px = rsm_pdf::image::PIXEL_STEPS;
    let r = render(cheap_devicen(5, 512));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= 512 * 512 * (px + 1), "{:?}", r.work);
    // Con 32 (mas de 128 bits por pixel), uno por cada cuatro.
    let r = render(cheap_devicen(32, 256));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.0 >= 256 * 256 * (px + 8), "{:?}", r.work);
    // Con cuatro, no (mas inflar sus muestras).
    let r = render(cheap_devicen(4, 512));
    let inflate = 512 * 512 * 4 / rsm_pdf::filters::OUTPUT_BYTES_PER_STEP;
    assert!(r.work.0 < 512 * 512 * px + inflate + 512 * 512 / 4, "{:?}", r.work);
}

#[test]
fn display_list_memory_is_charged() {
    // Lo mismo con `f` (graba un elemento) que con `n` (no graba nada): la diferencia es lo que
    // ocupa lo grabado.
    let bytes = |content: &[u8]| render(doc_with(content, "", "", &[], &[])).work.1;
    // Diez mil rectangulos: cada uno, un elemento y sus cuatro puntos como poco.
    let rects = bytes(&b"0 0 1 1 re f\n".repeat(10_000)) - bytes(&b"0 0 1 1 re n\n".repeat(10_000));
    let per = rsm_pdf::render::LIST_ITEM_BYTES as u64 + 4 * 8;
    assert!(rects >= 10_000 * per, "{rects}");
    // Un trazado de 200 000 puntos.
    let path = |end: &str| format!("0 0 m\n{}{end}\n", "1 1 l 0 0 l\n".repeat(100_000));
    let points = bytes(path("f").as_bytes()) - bytes(path("n").as_bytes());
    assert!(points >= 200_000 * 8, "{points}");
}

#[test]
fn page_budget_errors_name_the_page() {
    let small = Limits { max_page_steps: 10, ..Limits::default() };
    let r = render_with(doc_with(&b"0 0 100 100 re f\n".repeat(10), "", "", &[], &[]), small, 1.0);
    assert_eq!(r.error, Some(Error::Limit("trabajo de la pagina")));
}

#[test]
fn sampled_evaluation_is_charged() {
    // Sombreado de tipo 1 con una funcion muestreada de dos entradas: cada evaluacion interpola
    // cuatro esquinas.
    let side = rsm_pdf::shading::FUNCTION_SIDE as u64;
    let doc = objects(
        &[obj(10, "<< /ShadingType 1 /ColorSpace /DeviceGray /Function 11 0 R >>")],
        &[stream(11, "/FunctionType 0 /Domain [0 1 0 1] /Range [0 1] /Size [2 2] /BitsPerSample 8", &[0, 255, 255, 0])],
        Limits::default(),
    );
    let w = doc.work().0;
    Shading::parse(&doc, &r(10), None).unwrap();
    assert!(doc.work().0 - w >= 5 * side * side, "{}", doc.work().0 - w);
}

#[test]
fn postscript_parsing_is_charged() {
    let (d, s) = ps_function(40_000, 1);
    let doc = objects(&[], &[stream(10, &d, &s)], Limits::default());
    let w = doc.work().0;
    Function::parse(&doc, &r(10)).unwrap();
    assert!(doc.work().0 - w >= 40_000, "{}", doc.work().0 - w);
}

#[test]
fn function_work_is_charged_after_each_operator() {
    // Cada relleno convierte su color con una funcion de 60 000 operaciones: la cuenta se pasa
    // aunque ningun otro cobro mire las funciones.
    let (d, s) = ps_function(60_000, 1);
    let content = [b"/C cs 0.5 scn\n".as_slice(), &b"0 0 1 1 re f\n".repeat(5000)].concat();
    let r = render(doc_with(&content, "/ColorSpace << /C [/Separation /a /DeviceGray 11 0 R] >>", "", &[], &[stream(11, &d, &s)]));
    assert_eq!(r.error, Some(BUDGET));
}

#[test]
fn cff_analysis_is_charged() {
    let d = cff_same_sid(16 << 10, 4000);
    let info = rsm_pdf::fontfile::cff_info(&d).unwrap();
    let font = "<< /Type /Font /Subtype /Type1 /BaseFont /X /FontDescriptor 11 0 R >>";
    let pdf = doc_with(
        b"BT /F 10 Tf ET",
        "/Font << /F 10 0 R >>",
        "",
        &[obj(10, font), obj(11, "<< /Type /FontDescriptor /FontName /X /Flags 32 /FontFile3 12 0 R >>")],
        &[stream(12, "/Subtype /Type1C", &d)],
    );
    let r = render(pdf);
    let want = rsm_pdf::render::FONT_STEPS + d.len() as u64 / 16 + info.work / 16;
    assert!(r.work.0 >= want, "{:?} < {want}", r.work);
}

#[test]
fn stroked_text_is_charged() {
    // Texto en modo 1 (trazado) a 80 puntos: cada glifo cuesta su area; en modo 3 (invisible), no.
    let text = |mode: u8| format!("BT {mode} Tr /F 80 Tf 0 10 Td (AAAAAAAAAA) Tj ET").into_bytes();
    let prog = common::fonts::truetype();
    let stroked = render_with(truetype_page(&prog, &text(1), false), Limits::default(), 4.0);
    let hidden = render_with(truetype_page(&prog, &text(3), false), Limits::default(), 4.0);
    assert!(stroked.error.is_none(), "{:?}", stroked.error);
    assert!(stroked.work.0 >= hidden.work.0 + 10_000, "{:?} {:?}", stroked.work, hidden.work);
}

#[test]
fn mesh_vertex_colors_are_charged_as_they_are_read() {
    // 100 000 vertices con una funcion de 1 000 operaciones: se corta a los pocos miles, no al
    // final de la malla.
    let (fd, fs) = ps_function(1000, 1);
    let data: Vec<u8> = (0..100_000u32).flat_map(|i| [0, (i % 3 * 10) as u8, (i % 7) as u8, 0]).collect();
    let l = Limits { max_steps: 4_000_000, ..Limits::default() };
    let doc = objects(
        &[],
        &[
            stream(
                10,
                "/ShadingType 4 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 /BitsPerFlag 8 /Decode [0 100 0 100 0 1] /Function 11 0 R",
                &data,
            ),
            stream(11, &fd, &fs),
        ],
        l,
    );
    assert!(Shading::parse(&doc, &r(10), None).is_err());
    assert!(doc.work().0 < 2 * 4_000_000, "{:?}", doc.work());
}

#[test]
fn eviction_keeps_failures() {
    // El objeto 10 no esta donde dice la tabla (que lo manda a la cadena del 20): leerlo cuesta
    // recorrer esa cadena, y el fallo se recuerda aunque las caches se vacien.
    let l = Limits { max_cache_bytes: 1 << 20, ..Limits::default() };
    let objs: Vec<_> = (0..8).map(|i| obj(20 + i, &format!("({})", "x".repeat(300 << 10)))).chain([obj(10, "[1 2 3]")]).collect();
    let mut pdf = doc_with(b"", "", "", &objs, &[]);
    let at10 = pdf.windows(9).position(|x| x == b"\n10 0 obj").unwrap() + 1;
    pdf[at10 + 7] = b'X';
    let at20 = pdf.windows(9).position(|x| x == b"\n20 0 obj").unwrap() + 1;
    let entry = format!("{at10:010} 00000 n ");
    let line = pdf.windows(entry.len()).rposition(|x| x == entry.as_bytes()).unwrap();
    pdf[line..line + 10].copy_from_slice(format!("{at20:010}").as_bytes());
    let doc = Document::open(pdf, l).unwrap();
    assert!(doc.get(Ref::new(10, 0)).is_err());
    for i in 0..8 {
        doc.get(Ref::new(20 + i, 0)).unwrap();
    }
    let w = doc.work();
    assert!(doc.get(Ref::new(10, 0)).is_err());
    assert_eq!(doc.work(), w);
}

#[test]
fn pages_do_not_pay_for_earlier_function_work() {
    // Lo que se evaluo fuera de una pintura no se cobra a la siguiente.
    let (d, s) = ps_function(60_000, 1);
    let pdf = doc_with(b"0 0 1 1 re f", "", "", &[], &[stream(10, &d, &s)]);
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let f = Function::parse(&doc, &r(10)).unwrap();
    let mut out = Vec::new();
    for _ in 0..100 {
        f.eval(&[0.5], &mut out);
    }
    let page = doc.pages().unwrap().remove(0);
    let r = doc.render(&page, 1.0, &NoFonts);
    assert!(r.work.0 < 100_000, "{:?}", r.work);
}

/// Calibracion, contando pasos: veinte mil rellenos de pagina entera a 8 pixeles por punto
/// (640 000 pixeles cada uno) se cortan hacia los 1 250.
#[test]
fn full_page_fills_are_calibrated() {
    let r = render_with(doc_with(&b"0 0 100 100 re f\n".repeat(20_000), "", "", &[], &[]), Limits::default(), 8.0);
    assert_eq!(r.error, Some(BUDGET));
    assert!((1000..1500).contains(&fills(&r)), "{}", fills(&r));
}

#[test]
fn operators_are_calibrated() {
    // Tres millones de operadores baratos pasan del tope de la pagina.
    let r = render(doc_with(&b"n ".repeat(3_000_000), "", "", &[], &[]));
    assert_eq!(r.error, Some(Error::Limit("operadores de la pagina")));
}

#[test]
fn tiles_never_overflow_the_list() {
    // Celda de 400 000 rellenos diminutos y 16 teselas en la pagina: la lista se corta antes de
    // grabar la tesela que no cabe.
    let pdf = doc_with(
        b"/Pattern cs /P scn 0 0 100 100 re f",
        "/Pattern << /P 10 0 R >>",
        "",
        &[],
        &[stream(
            10,
            "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [25 0 0 25 0 0] /Filter /FlateDecode",
            &z(&b"0 0 0.01 0.01 re f\n".repeat(400_000)),
        )],
    );
    let r = render(pdf);
    assert_eq!(r.error, Some(Error::Limit("elementos de la pagina")));
    assert!(r.list.items.len() <= rsm_pdf::render::MAX_ITEMS, "{}", r.list.items.len());
}

// --- Quinta revision ---

const ALPHA_RES: &str = "/ExtGState << /G << /ca 0.5 /BM /Multiply >> >>";

#[test]
fn layers_are_charged_by_what_they_paint() {
    // A 8 pixeles por punto. Cada relleno con mezcla abre una capa del tamano de lo que pinta,
    // dentro del recorte.
    // Una capa con mezcla, doce veces su area (medido frente a los rellenos); una normal, 1,5.
    assert_eq!(rsm_pdf::render::BLEND_LAYER_WEIGHT, 12.0);
    assert_eq!(rsm_pdf::render::LAYER_WEIGHT, 1.5);
    let weight = 12.0 / rsm_pdf::render::AREA_PER_STEP;
    let steps = |content: String| {
        let r = render_with(doc_with(content.as_bytes(), ALPHA_RES, "", &[], &[]), Limits::default(), 8.0);
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0 as f64
    };
    // Veinte rellenos de pagina entera: veinte capas de 640 000 pixeles.
    let full = steps(format!("/G gs\n{}", "0 0 100 100 re f\n".repeat(20))) - steps("0 0 100 100 re f\n".repeat(20));
    assert!(full >= 20.0 * 640_000.0 * weight, "{full}");
    // Rellenos diminutos: capas diminutas, aunque el recorte sea la pagina.
    let tiny = steps(format!("/G gs\n{}", "0 0 1 1 re f\n".repeat(100))) - steps("0 0 1 1 re f\n".repeat(100));
    assert!(tiny < 100.0 * 1000.0, "{tiny}");
    // Rellenos de pagina entera con un recorte de diez puntos: capas del recorte.
    let clipped = steps(format!("0 0 10 10 re W n /G gs\n{}", "0 0 100 100 re f\n".repeat(100)))
        - steps(format!("0 0 10 10 re W n\n{}", "0 0 100 100 re f\n".repeat(100)));
    assert!(clipped >= 100.0 * 6400.0 * weight && clipped < 100.0 * 2.0 * 6400.0 * weight + 1000.0, "{clipped}");
}

#[test]
fn layers_paint_only_inside_their_box() {
    // Fondo rojo y un cuadrado gris al 50 % que multiplica: fuera del cuadrado no cambia nada.
    let content = b"1 0 0 rg 0 0 100 100 re f /G gs 0.5 g 25 25 50 50 re f";
    let r = render(doc_with(content, ALPHA_RES, "", &[], &[]));
    // La capa va dentro de un recorte con la caja del cuadrado (y un pixel de margen): el
    // rasterizador no la crea en toda la pagina.
    let at = r.list.items.iter().position(|i| matches!(i, Item::PushLayer { .. })).expect("sin capa");
    match &r.list.items[at - 1] {
        Item::PushClipRect(c) => assert!(c.w <= 52.0 && c.h <= 52.0, "{c:?}"),
        other => panic!("{other:?}"),
    }
    let p = common::raster::raster(r);
    assert_eq!(p.rendered.error, None);
    assert_eq!(p.rgb(10, 10), (255, 0, 0));
    assert_eq!(p.rgb(90, 90), (255, 0, 0));
    let (r, g, b) = p.rgb(50, 50);
    assert!((150..230).contains(&r) && g < 10 && b < 10, "{:?}", (r, g, b));
}

#[test]
fn layers_in_tiles_are_charged() {
    // Celda de 10 x 10 puntos (80 x 80 pixeles) con veinte capas que la cubren, en cien teselas:
    // cada copia cobra sus capas.
    let cell = |alpha: bool| format!("{}{}", if alpha { "/G gs\n" } else { "" }, "0 0 1 1 re f\n".repeat(20));
    let steps = |alpha: bool| {
        let pdf = doc_with(
            b"/Pattern cs /P scn 0 0 100 100 re f",
            "/Pattern << /P 10 0 R >>",
            "",
            &[],
            &[stream(
                10,
                &format!(
                    "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 1 /YStep 1 /Matrix [10 0 0 10 0 0] /Resources << {ALPHA_RES} >> /Filter /FlateDecode"
                ),
                &z(cell(alpha).as_bytes()),
            )],
        );
        let r = render_with(pdf, Limits::default(), 8.0);
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0 as f64
    };
    let diff = steps(true) - steps(false);
    let per_layer = 6400.0 * rsm_pdf::render::BLEND_LAYER_WEIGHT / rsm_pdf::render::AREA_PER_STEP;
    assert!(diff >= 20.0 * 100.0 * per_layer, "{diff}");
}

#[test]
fn group_and_pattern_layers_are_charged() {
    let area = 640_000.0 * rsm_pdf::render::BLEND_LAYER_WEIGHT / rsm_pdf::render::AREA_PER_STEP;
    let normal = 640_000.0 * rsm_pdf::render::LAYER_WEIGHT / rsm_pdf::render::AREA_PER_STEP;
    let steps = |content: &[u8], res: &str, streams: &[Strm]| {
        let r = render_with(doc_with(content, res, "", &[], streams), Limits::default(), 8.0);
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0 as f64
    };
    // Formulario con grupo de transparencia pintado con opacidad: una capa del tamano de su caja.
    let form = stream(10, "/Type /XObject /Subtype /Form /BBox [0 0 100 100] /Group << /S /Transparency >>", b"0 0 1 1 re f");
    let res = format!("{ALPHA_RES} /XObject << /X 10 0 R >>");
    let diff = steps(b"/G gs /X Do", &res, std::slice::from_ref(&form)) - steps(b"/X Do", &res, std::slice::from_ref(&form));
    assert!(diff >= area, "{diff}");
    // Patron con opacidad: una capa en la zona que rellena.
    let pat = stream(11, "/PatternType 1 /PaintType 1 /TilingType 1 /BBox [0 0 1 1] /XStep 50 /YStep 50", b"0 0 1 1 re f");
    let res = format!("{ALPHA_RES} /Pattern << /P 11 0 R >>");
    let fill = b"/Pattern cs /P scn 0 0 100 100 re f";
    let diff = steps(&[b"/G gs ".as_slice(), fill].concat(), &res, std::slice::from_ref(&pat)) - steps(fill, &res, std::slice::from_ref(&pat));
    assert!(diff >= area, "{diff}");
    // Mascara suave: la capa del contenido y la de la mascara, ademas de rasterizarla.
    let masked = steps(b"/M gs 0 0 1 1 re f", MASK_RES, &[mask_group(b"")]);
    assert!(masked >= 640_000.0 / rsm_pdf::render::AREA_PER_STEP + 2.0 * normal, "{masked}");
}

#[test]
fn resource_entries_are_copied_with_charge() {
    // Una entrada directa grande: cada `BDC` que la nombra la copia y se cobra (sin contenido
    // opcional apagado no se mira mas).
    let junk = "0 ".repeat(100_000);
    let res = format!("/Properties << /P << /Type /OCG /Name (x) /Junk [{junk}] >> >>");
    let bytes = |n: usize| render(doc_with(&b"/OC /P BDC EMC\n".repeat(n), &res, "", &[], &[])).work.1;
    let diff = bytes(20) - bytes(10);
    let copy = 100_000 * std::mem::size_of::<Object>() as u64;
    assert!(diff >= 10 * copy, "{diff}");
}

/// Fuentes directas de prueba: una TrueType con programa (pinta) y una Type1 estandar sin
/// fuentes del sistema (no pinta nada).
const TT: &str = "<< /Type /Font /Subtype /TrueType /BaseFont /T /FirstChar 65 /LastChar 66 /Widths [600 600] /FontDescriptor 11 0 R >>";
const STD: &str = "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>";

fn fonts_page(content: &[u8], res: &str, forms: &[(u32, String, &[u8])], objs: &[Obj]) -> Rendered {
    let mut all = vec![obj(11, "<< /Type /FontDescriptor /FontName /T /Flags 32 /FontFile2 12 0 R >>")];
    all.extend_from_slice(objs);
    let mut streams = vec![stream(12, "/Filter /FlateDecode", &z(&common::fonts::truetype()))];
    for (n, d, c) in forms {
        streams.push(stream(*n, &format!("/Type /XObject /Subtype /Form /BBox [0 0 100 100] {d}"), c));
    }
    render(doc_with(content, res, "", &all, &streams))
}

const TEXT: &[u8] = b"BT /F 10 Tf 10 10 Td (A) Tj ET";

#[test]
fn forms_with_direct_fonts_paint_their_own() {
    // Dos formularios con una /F directa distinta cada uno, y la pagina con otra: cada uno pinta
    // con la suya aunque se llamen igual.
    let r = fonts_page(
        &[TEXT, b" /X Do /Y Do /X Do"].concat(),
        &format!("/Font << /F {STD} >> /XObject << /X 20 0 R /Y 21 0 R >>"),
        &[(20, format!("/Resources << /Font << /F {TT} >> >>"), TEXT), (21, format!("/Resources << /Font << /F {STD} >> >>"), TEXT)],
        &[],
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(fills(&r), 2);
}

#[test]
fn resources_borrowed_from_another_object_are_not_its_own() {
    // `Y` usa como recursos el objeto de `X` (que lleva sus recursos directos, no una /Font):
    // no ve la fuente directa de `X`.
    let r = fonts_page(
        b"/X Do /Y Do",
        "/XObject << /X 20 0 R /Y 21 0 R >>",
        &[(20, format!("/Resources << /Font << /F {TT} >> >>"), TEXT), (21, "/Resources 20 0 R".into(), TEXT)],
        &[],
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(fills(&r), 1);
}

#[test]
fn direct_fonts_of_shared_and_inherited_resources_load_once() {
    let font = rsm_pdf::render::FONT_STEPS;
    // Recursos indirectos con una fuente directa, en un formulario pintado cien veces.
    let r = fonts_page(
        &b"/X Do\n".repeat(100),
        "/XObject << /X 20 0 R >>",
        &[(20, "/Resources 30 0 R".into(), TEXT)],
        &[obj(30, &format!("<< /Font << /F {TT} >> >>"))],
    );
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(fills(&r), 100);
    // Lo mismo con la fuente indirecta (que se carga una vez por su referencia): cargarla cien
    // veces costaria 99 cargas mas.
    let once = fonts_page(
        &b"/X Do\n".repeat(100),
        "/XObject << /X 20 0 R >>",
        &[(20, "/Resources 30 0 R".into(), TEXT)],
        &[obj(30, "<< /Font << /F 40 0 R >> >>"), obj(40, TT)],
    );
    assert!(r.work.0 < once.work.0 + 10 * font, "{:?} {:?}", r.work, once.work);
    // Un formulario sin recursos hereda los de la pagina, y su fuente directa.
    let r = fonts_page(&b"/X Do\n".repeat(100), &format!("/Font << /F {TT} >> /XObject << /X 20 0 R >>"), &[(20, String::new(), TEXT)], &[]);
    assert!(r.error.is_none(), "{:?}", r.error);
    assert_eq!(fills(&r), 100);
    let once = fonts_page(&b"/X Do\n".repeat(100), "/Font << /F 40 0 R >> /XObject << /X 20 0 R >>", &[(20, String::new(), TEXT)], &[obj(40, TT)]);
    assert!(r.work.0 < once.work.0 + 10 * font, "{:?} {:?}", r.work, once.work);
}

/// Imagen DeviceN de `n` tintas de 8 bits, `w` x `h`, con estos pixeles y una funcion que da
/// la primera tinta como gris.
fn devicen_pixels(n: usize, w: usize, h: usize, px: &[u8]) -> Vec<u8> {
    let domain = "0 1 ".repeat(n);
    let f = format!("{{ {}}}", "pop ".repeat(n - 1));
    let names: String = (0..n).map(|i| format!("/t{i} ")).collect();
    let dict = format!(
        "/Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace [/DeviceN [{names}] /DeviceGray 11 0 R] /BitsPerComponent 8 /Filter /FlateDecode"
    );
    doc_with(
        b"100 0 0 100 0 0 cm /I Do",
        "/XObject << /I 10 0 R >>",
        "",
        &[],
        &[stream(10, &dict, &z(px)), stream(11, &format!("/FunctionType 4 /Domain [{domain}] /Range [0 1] /Filter /FlateDecode"), &z(f.as_bytes()))],
    )
}

#[test]
fn devicen_colors_in_the_same_slot_stay_apart() {
    // Con 16 tintas, estos dos colores caen en la misma casilla (sus mitades de 64 bits dan el
    // mismo xor): negro y blanco, alternos.
    let (a, mut b) = ([0u8; 16], [0u8; 16]);
    b[0] = 255;
    b[8] = 255;
    let px: Vec<u8> = (0..4).flat_map(|i| if i % 2 == 0 { a } else { b }).collect();
    let p = common::raster::raster(render(devicen_pixels(16, 4, 1, &px)));
    assert_eq!(p.rendered.error, None);
    let gray = |x: u32| p.rgb(x, 50).0;
    assert!(gray(12) < 16 && gray(62) < 16, "{} {}", gray(12), gray(62));
    assert!(gray(37) > 240 && gray(87) > 240, "{} {}", gray(37), gray(87));
}

#[test]
fn wide_devicen_color_cache_is_capped() {
    // 32 tintas: la cache es un mapa con tope. Dos pasadas por mas colores que el tope: en la
    // segunda, los que no cupieron se calculan (y cobran) otra vez.
    let max = rsm_pdf::image::MAX_COLOR_CACHE;
    let distinct = max + 1000;
    let (w, h) = (4096, (2 * distinct).div_ceil(4096));
    let color = |c: usize| {
        let mut p = [0u8; 32];
        p[..3].copy_from_slice(&[c as u8, (c >> 8) as u8, (c >> 16) as u8]);
        p
    };
    let image = |second: &dyn Fn(usize) -> usize| {
        let px: Vec<u8> = (0..w * h)
            .flat_map(|i| {
                color(if i < distinct {
                    i
                } else if i < 2 * distinct {
                    second(i - distinct)
                } else {
                    0
                })
            })
            .collect();
        let r = render(devicen_pixels(32, w, h, &px));
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0
    };
    // Segunda pasada igual que la primera, o toda de un color ya guardado.
    let again = image(&|c| c);
    let cached = image(&|_| 0);
    assert!(again - cached >= 1000 * rsm_pdf::image::COLOR_STEPS, "{again} {cached}");
}

#[test]
fn mesh_polygons_are_charged() {
    // Malla de 128 x 128 vertices: unos 32 000 triangulos.
    let side = 128usize;
    let dict = format!("/ShadingType 5 /ColorSpace /DeviceGray /BitsPerCoordinate 8 /BitsPerComponent 8 /VerticesPerRow {side} /Decode [0 100 0 100 0 1]");
    let data: Vec<u8> = (0..side * side).flat_map(|i| [(i % side * 2) as u8, (i / side * 2) as u8, (i % 256) as u8]).collect();
    let doc = objects(&[], &[stream(10, &dict, &data)], Limits::default());
    let before = doc.work().1;
    let sh = Shading::parse(&doc, &r(10), None).unwrap();
    let Shade::Polys(polys) = &sh.shade else { panic!("sin poligonos") };
    let n = polys.len();
    assert!(n > 30_000, "{n}");
    assert!(doc.work().1 - before >= rsm_pdf::shading::polys_bytes(polys) as u64, "{}", doc.work().1 - before);
    // Pintarlo graba los poligonos: cada uno, un elemento y sus puntos.
    let bytes = |content: &[u8]| render(doc_with(content, "/Shading << /S 10 0 R >>", "", &[], &[stream(10, &dict, &data)])).work.1;
    let diff = bytes(b"/S sh /S sh") - bytes(b"/S sh");
    let per = (rsm_pdf::render::LIST_ITEM_BYTES + 3 * 8) as u64;
    assert!(diff >= n as u64 * per, "{diff} {}", n as u64 * per);
}

#[test]
fn recomputed_colors_are_charged_at_their_calibration() {
    // 4 096 colores distintos de 16 tintas (clave de 128 bits) frente a uno solo: cada color
    // calculado cuesta 64 pasos mas su funcion (cinco instrucciones), medido con las sondas.
    let n = 16;
    let side = 64;
    let image = |distinct: bool| {
        let px: Vec<u8> = (0..side * side)
            .flat_map(|i| {
                let mut p = [0u8; 16];
                if distinct {
                    p[0] = i as u8;
                    p[1] = (i >> 8) as u8;
                }
                p
            })
            .collect();
        let r = render(devicen_pixels(n, side, side, &px));
        assert!(r.error.is_none(), "{:?}", r.error);
        r.work.0
    };
    let per = (image(true) - image(false)) as f64 / (side * side - 1) as f64;
    assert!((64.0..64.0 + 40.0).contains(&per), "{per}");
    assert_eq!(rsm_pdf::image::COLOR_STEPS, 64);
}

#[test]
fn list_items_are_charged_what_they_take() {
    // Lo medido: el elemento en una lista que crece al doble, su trazado compartido y sus verbos.
    let item = std::mem::size_of::<Item>() as u64;
    let floor = 2 * item + std::mem::size_of::<rsm_gfx::Path>() as u64 + 16;
    assert!(rsm_pdf::render::LIST_ITEM_BYTES as u64 >= floor);
    let bytes = |content: &[u8]| render(doc_with(content, "", "", &[], &[])).work.1;
    let per = (bytes(&b"0 0 1 1 re f\n".repeat(10_000)) - bytes(&b"0 0 1 1 re n\n".repeat(10_000))) / 10_000;
    assert!(per >= floor + 4 * 8, "{per}");
}

#[test]
fn path_points_are_charged_by_what_they_reserve() {
    // Cinco puntos reservan ocho: se cobran ocho.
    let bytes = |content: &[u8]| render(doc_with(content, "", "", &[], &[])).work.1;
    let five = b"0 0 m 1 0 l 1 1 l 0 1 l 0 0.5 l f\n";
    let none = b"0 0 m 1 0 l 1 1 l 0 1 l 0 0.5 l n\n";
    let per = (bytes(&five.repeat(10_000)) - bytes(&none.repeat(10_000))) / 10_000;
    assert!(per >= rsm_pdf::render::LIST_ITEM_BYTES as u64 + 8 * 8, "{per}");
}

#[test]
fn clipped_fills_are_charged_inside_the_clip() {
    // Dos mil sombreados y rellenos de pagina entera a 8 pixeles por punto: sin recorte no caben
    // en la pagina; dentro de un recorte de un punto, si (solo se rasteriza ahi).
    let sh = "/Sh << /ShadingType 2 /ColorSpace /DeviceGray /Coords [0 0 100 0] /Function << /FunctionType 2 /Domain [0 1] /C0 [0] /C1 [1] /N 1 >> >>";
    let res = format!("/Shading << {sh} >>");
    let body = "0 0 100 100 re f /Sh sh\n".repeat(1000);
    let r = render_with(doc_with(body.as_bytes(), &res, "", &[], &[]), Limits::default(), 8.0);
    assert_eq!(r.error, Some(BUDGET));
    let r = render_with(doc_with(format!("0 0 1 1 re W n\n{body}").as_bytes(), &res, "", &[], &[]), Limits::default(), 8.0);
    assert!(r.error.is_none(), "{:?}", r.error);
}
