//! Documentos completos generados aqui: tablas clasicas y streams de xref, object streams,
//! actualizaciones incrementales, reparacion, ciclos, limites y los tres tipos de cifrado.
#![forbid(unsafe_code)]

mod common;

use common::enc::{Enc, ID0, Kind, hex};
use common::{PdfWriter, simple_pdf};
use rsm_pdf::{Document, Error, Limits, Object, Ref};

fn contents(doc: &Document, page: &rsm_pdf::Page) -> Vec<u8> {
    let c = doc.resolve(page.dict.get("Contents").unwrap()).unwrap();
    doc.stream_bytes(c.as_stream().unwrap()).unwrap()
}

#[test]
fn simple_document_pages_and_contents() {
    let doc = Document::open(simple_pdf(3), Limits::default()).unwrap();
    assert!(!doc.was_repaired());
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 3);
    assert_eq!(pages[1].media_box, [0.0, 0.0, 612.0, 792.0]);
    assert!(String::from_utf8_lossy(&contents(&doc, &pages[2])).contains("(Pagina 3)"));
}

#[test]
fn xref_streams_object_streams_and_inheritance() {
    let mut w = PdfWriter::new("1.5");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    // Paginas y catalogo de paginas dentro de un object stream; la rotacion y el MediaBox se heredan.
    w.objstm(
        10,
        &[
            (2, "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 /MediaBox [0 0 200 100] /Rotate 450 >>"),
            (3, "<< /Type /Page /Parent 2 0 R /Contents 5 0 R >>"),
            (4, "<< /Type /Page /Parent 2 0 R /Contents 5 0 R /MediaBox [10 10 0 0] /Rotate -90 >>"),
        ],
    );
    w.stream(5, "/Filter /FlateDecode", &rsm_codec::deflate::zlib_compress(b"0 0 m 10 10 l S"));
    let pdf = w.finish_xref_stream(11, &[(2, 10, 0), (3, 10, 1), (4, 10, 2)], "/Root 1 0 R");
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert!(!doc.was_repaired());
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 2);
    assert_eq!(pages[0].media_box, [0.0, 0.0, 200.0, 100.0]);
    assert_eq!(pages[0].rotate, 90);
    assert_eq!(pages[1].media_box, [0.0, 0.0, 10.0, 10.0]);
    assert_eq!(pages[1].rotate, 270);
    assert_eq!(contents(&doc, &pages[1]), b"0 0 m 10 10 l S");
}

#[test]
fn incremental_update_wins_over_the_original() {
    let base = simple_pdf(1);
    let prev = rsm_pdf::xref::startxref(&base).unwrap();
    let mut pdf = base.clone();
    // Actualizacion: el objeto 4 (contenido de la pagina) cambia.
    let off = pdf.len();
    let body = b"(nuevo) Tj";
    pdf.extend_from_slice(format!("4 0 obj << /Length {} >> stream\n", body.len()).as_bytes());
    pdf.extend_from_slice(body);
    pdf.extend_from_slice(b"\nendstream endobj\n");
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n4 1\n{off:010} 00000 n \ntrailer << /Size 5 /Root 1 0 R /Prev {prev} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let pages = doc.pages().unwrap();
    assert_eq!(contents(&doc, &pages[0]), b"(nuevo) Tj");
}

#[test]
fn broken_tables_are_repaired() {
    // Sin startxref ni tabla.
    let mut pdf = simple_pdf(2);
    let cut = pdf.windows(4).rposition(|w| w == b"xref").unwrap();
    pdf.truncate(cut);
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert!(doc.was_repaired());
    assert_eq!(doc.pages().unwrap().len(), 2);
    // Posiciones equivocadas en la tabla: cada objeto se busca en la reconstruida.
    let mut pdf = simple_pdf(2);
    let at = pdf.windows(10).position(|w| w == b"0000000015").unwrap();
    pdf[at..at + 10].copy_from_slice(b"0000000099");
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 2);
    // Basura antes de la cabecera: las posiciones son relativas a `%PDF`.
    let mut pdf = b"basura previa\n".to_vec();
    pdf.extend_from_slice(&simple_pdf(1));
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert!(!doc.was_repaired());
    assert_eq!(doc.pages().unwrap().len(), 1);
    // Sin /Root: se busca el catalogo.
    let mut pdf = simple_pdf(1);
    let at = pdf.windows(11).position(|w| w == b"/Root 1 0 R").unwrap();
    pdf[at..at + 11].fill(b' ');
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert_eq!(doc.pages().unwrap().len(), 1);
    assert!(Document::open(b"%PDF-1.4 nada".to_vec(), Limits::default()).is_err());
}

#[test]
fn cycles_and_self_references_terminate() {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    // El arbol se contiene a si mismo y una pagina aparece dos veces.
    w.obj(2, "<< /Type /Pages /Kids [3 0 R 2 0 R 3 0 R 6 0 R] /Count 9 >>");
    w.obj(3, "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    // /Length que apunta a si mismo, y una referencia que se sigue a si misma.
    w.obj(4, "<< /Length 4 0 R >> stream\nabc\nendstream");
    w.obj(5, "5 0 R");
    w.obj(6, "<< /Type /Pages /Kids 6 0 R >>");
    let pdf = w.finish("/Root 1 0 R");
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let pages = doc.pages().unwrap();
    assert_eq!(pages.len(), 1);
    assert_eq!(contents(&doc, &pages[0]), b"abc");
    assert!(doc.resolve(&Object::Ref(Ref::new(5, 0))).is_err());
    assert!(doc.get(Ref::new(99, 0)).unwrap().is_null());
}

#[test]
fn limits_stop_hostile_documents() {
    let small = Limits { max_file_bytes: 100, ..Limits::default() };
    assert_eq!(Document::open(simple_pdf(1), small).err(), Some(Error::Limit("tamano del archivo")));
    let few = Limits { max_objects: 3, ..Limits::default() };
    assert!(Document::open(simple_pdf(5), few).is_err());
    // Bomba de descompresion: el stream se corta en su limite.
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, "<< /Type /Page /Contents 4 0 R >>");
    w.stream(4, "/Filter /FlateDecode", &rsm_codec::deflate::zlib_compress(&vec![b' '; 4 << 20]));
    let pdf = w.finish("/Root 1 0 R");
    let l = Limits { max_stream_bytes: 1 << 20, ..Limits::default() };
    let doc = Document::open(pdf, l).unwrap();
    let page = &doc.pages().unwrap()[0];
    let c = doc.resolve(page.dict.get("Contents").unwrap()).unwrap();
    assert_eq!(doc.stream_bytes(c.as_stream().unwrap()), Err(Error::Limit("tamano de un stream decodificado")));
}

/// Documento cifrado con una cadena en el catalogo de paginas y un contenido.
fn encrypted(kind: Kind) -> Vec<u8> {
    let e = Enc::new(kind, b"", b"propietario");
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, &format!("<< /Type /Pages /Kids [3 0 R] /Count 1 /Titulo {} >>", e.string(2, b"secreto")));
    w.obj(3, "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    w.stream(4, "", &e.data(4, b"BT (hola) Tj ET"));
    w.obj(5, &e.dict);
    w.finish(&format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0)))
}

#[test]
fn standard_security_handler_all_revisions() {
    for kind in [Kind::Rc4R3, Kind::Aes128R4, Kind::Aes256R6, Kind::Rc4V4Short] {
        let pdf = encrypted(kind);
        for pw in [&b""[..], b"propietario"] {
            let doc = Document::open_with_password(pdf.clone(), Limits::default(), pw).unwrap();
            assert!(doc.is_encrypted());
            let pages = doc.pages().unwrap();
            assert_eq!(contents(&doc, &pages[0]), b"BT (hola) Tj ET");
            let tree = doc.resolve(&Object::Ref(Ref::new(2, 0))).unwrap();
            assert_eq!(tree.as_dict().unwrap().get("Titulo").unwrap().as_str(), Some(&b"secreto"[..]));
        }
    }
    // Con contrasena de usuario no vacia, la vacia no abre.
    let e = Enc::new(Kind::Aes128R4, b"usuario", b"propietario");
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
    w.obj(5, &e.dict);
    let pdf = w.finish(&format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0)));
    assert_eq!(Document::open(pdf.clone(), Limits::default()).err(), Some(Error::Password));
    assert!(Document::open_with_password(pdf, Limits::default(), b"usuario").is_ok());
}

#[test]
fn attachments_only_encryption_opens_without_password() {
    // `/AuthEvent /EFOpen` con cadenas y streams sin cifrar (7.6.6): el documento abre sin la
    // contrasena; solo los adjuntos la pedirian.
    let e = Enc::new(Kind::Aes128R4, b"usuario", b"propietario");
    let dict = e.dict.replace(
        "/CF << /StdCF << /CFM /AESV2 /Length 16 >> >> /StmF /StdCF /StrF /StdCF",
        "/CF << /StdCF << /CFM /AESV2 /AuthEvent /EFOpen /Length 16 >> >> /StmF /Identity /StrF /Identity /EFF /StdCF",
    );
    let mut w = PdfWriter::new("1.7");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, "<< /Type /Page /Parent 2 0 R /Contents 4 0 R >>");
    w.stream(4, "", b"0 0 m");
    w.obj(5, &dict);
    let pdf = w.finish(&format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0)));
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert_eq!(contents(&doc, &doc.pages().unwrap()[0]), b"0 0 m");
}

#[test]
fn root_without_pages_falls_back_to_the_catalog() {
    // El trailer apunta a un diccionario que no es el catalogo (archivos reales mal escritos).
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Producer (x) >>");
    w.obj(2, "<< /Type /Catalog /Pages 3 0 R >>");
    w.obj(3, "<< /Type /Pages /Kids [4 0 R] /Count 1 >>");
    w.obj(4, "<< /Type /Page /Parent 3 0 R >>");
    let doc = Document::open(w.finish("/Root 1 0 R"), Limits::default()).unwrap();
    assert!(doc.was_repaired());
    assert_eq!(doc.pages().unwrap().len(), 1);
}
