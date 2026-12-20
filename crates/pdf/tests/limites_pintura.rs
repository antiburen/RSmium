//! Una prueba por cada limite de la pintura (F2) y por cada arreglo de la tercera revision de
//! seguridad: con el limite o el cobro, la prueba pasa; sin el, falla. Las paginas miden 100 x 100
//! puntos y se pintan a un pixel por punto salvo que se diga otra cosa.
mod common;

use common::PdfWriter;
use rsm_gfx::Item;
use rsm_pdf::color::ColorSpace;
use rsm_pdf::content::{Content, Op};
use rsm_pdf::function::Function;
use rsm_pdf::shading::{Shade, Shading};
use rsm_pdf::{Document, Error, Limits, NoFonts, Object, Ref, Rendered};

const BUDGET: Error = Error::Limit("trabajo del documento");
const BYTES: Error = Error::Limit("bytes decodificados del documento");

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
    // No se analiza: se cobra solo decodificarlo.
    assert!(r.work.0 < (max / 64) as u64, "{:?}", r.work);
}

#[test]
fn direct_fonts_load_once() {
    let prog = padded_truetype(64 << 10);
    let r = render(truetype_page(&prog, &b"BT /F 10 Tf ET\n".repeat(100), true));
    assert!(r.error.is_none(), "{:?}", r.error);
    assert!(r.work.1 < 3 * (64 << 10), "{:?}", r.work);
    // Ni el diccionario: cien `Tf` cuestan como una carga.
    assert!(r.work.0 < 10 * rsm_pdf::render::FONT_STEPS, "{:?}", r.work);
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
    assert_eq!(parse(1 << 20, 8, small.clone()), Some(BYTES));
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
