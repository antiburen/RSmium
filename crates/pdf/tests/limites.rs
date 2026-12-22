//! Una prueba dirigida por cada limite contra entradas hostiles: con `Limits` pequenos, el limite
//! salta; sin el, la prueba falla. Incluye las regresiones de la revision de seguridad de la F1.
#![forbid(unsafe_code)]
mod common;

use common::PdfWriter;
use common::enc::{Enc, ID0, Kind, hex};
use rsm_pdf::filters::{decode, filter_chain};
use rsm_pdf::lexer::{Lexer, Token};
use rsm_pdf::object::Dict;
use rsm_pdf::parser::{Parser, find};
use rsm_pdf::{Budget, Document, Error, Limits, Object, Ref, xref};
use std::rc::Rc;

fn chain(dict: &str, l: &Limits) -> Vec<(Vec<u8>, Dict)> {
    let mut p = Parser::new(dict.as_bytes(), l);
    let mut b = Budget::for_document(l);
    let d = p.object(&mut b).unwrap();
    filter_chain(d.as_dict().unwrap(), l).unwrap()
}

fn run(input: &[u8], dict: &str, l: &Limits) -> Result<Vec<u8>, Error> {
    let mut b = Budget::for_document(l);
    decode(input, &chain(dict, l), l, &mut b).map(|d| d.data)
}

const TOO_BIG: Error = Error::Limit("tamano de un stream decodificado");

#[test]
fn lzw_output_is_capped() {
    // Codigos 9 bits: `A`, luego entradas de la tabla que se alargan; 64 bytes de salida bastan.
    let l = Limits { max_stream_bytes: 8, ..Limits::default() };
    // 0x41 repetido: A, A, A... cada codigo nuevo repite mas.
    let mut bits = Vec::new();
    for code in [256u16, 65, 258, 259, 260, 261, 262, 263, 257] {
        for i in (0..9).rev() {
            bits.push((code >> i) & 1);
        }
    }
    let bytes: Vec<u8> = bits.chunks(8).map(|c| c.iter().enumerate().fold(0u8, |a, (i, &b)| a | ((b as u8) << (7 - i)))).collect();
    assert_eq!(run(&bytes, "<< /Filter /LZWDecode >>", &l), Err(TOO_BIG));
    assert!(run(&bytes, "<< /Filter /LZWDecode >>", &Limits::default()).unwrap().len() > 8);
}

#[test]
fn ascii85_output_is_capped() {
    let l = Limits { max_stream_bytes: 8, ..Limits::default() };
    // Cada `z` vale cuatro ceros.
    assert_eq!(run(b"zzzzz~>", "<< /Filter /ASCII85Decode >>", &l), Err(TOO_BIG));
    assert_eq!(run(b"zz~>", "<< /Filter /ASCII85Decode >>", &l).unwrap().len(), 8);
}

#[test]
fn png_predictor_output_and_row_are_capped() {
    let l = Limits { max_stream_bytes: 8, ..Limits::default() };
    // Tres filas de 4 bytes (mas el byte de tipo) dan 12 > 8.
    let rows = rsm_codec::deflate::zlib_compress(&[0u8; 15]);
    let png = "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4 >> >>";
    assert_eq!(run(&rows, png, &l), Err(TOO_BIG));
    // Una fila declarada mayor que el maximo se rechaza aunque haya pocos datos.
    let one = rsm_codec::deflate::zlib_compress(&[0u8, 1]);
    let wide = "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 9 >> >>";
    assert_eq!(run(&one, wide, &l), Err(TOO_BIG));
    assert_eq!(run(&rows, png, &Limits::default()).unwrap().len(), 12);
}

#[test]
fn png_predictor_walks_the_data_not_the_declared_row() {
    // Fila declarada de 256 MB con 2 bytes de datos: no se reserva ni se recorre la fila entera.
    let z = rsm_codec::deflate::zlib_compress(&[2u8, 7]);
    let dict = "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 4194304 /Colors 32 /BitsPerComponent 16 >> >>";
    let l = Limits::default();
    let mut b = Budget::new(&l, 1_000);
    assert_eq!(decode(&z, &chain(dict, &l), &l, &mut b).unwrap().data, [7]);
    // Lo reservado y recorrido se cobra en pasos: sin el arreglo serian millones. Lo que hay es
    // construir las tablas del bloque de codigos fijos (unas 1100 entradas, 2 por paso).
    assert!(b.steps_total() < 600, "{}", b.steps_total());
}

#[test]
fn filter_chains_are_capped() {
    let l = Limits { max_filters: 2, ..Limits::default() };
    let mut p = Parser::new(b"<< /Filter [/AHx /AHx /AHx] >>", &l);
    let d = p.object(&mut Budget::for_document(&l)).unwrap();
    assert_eq!(filter_chain(d.as_dict().unwrap(), &l), Err(Error::Limit("filtros encadenados")));
    assert!(filter_chain(d.as_dict().unwrap(), &Limits::default()).is_ok());
}

#[test]
fn find_charges_steps() {
    let l = Limits::default();
    let data = vec![b'x'; 1 << 20];
    let mut b = Budget::new(&l, 1000);
    assert_eq!(find(&data, 0, b"trailer", &mut b), Err(Error::Limit("trabajo del documento")));
    let mut b = Budget::new(&l, 1 << 20);
    assert_eq!(find(&data, 0, b"trailer", &mut b), Ok(None));
    // Todo `t`: cada posicion empieza como la aguja y cuesta su paso.
    let ts = b"t".repeat(1 << 20);
    assert_eq!(find(&ts, 0, b"trailer", &mut Budget::new(&l, 1000)), Err(Error::Limit("trabajo del documento")));
    let mut b = Budget::new(&l, 2 << 20);
    assert_eq!(find(&ts, 0, b"trailer", &mut b), Ok(None));
    assert!(b.steps_total() >= (1 << 20) - 8);
}

#[test]
fn lexer_charges_the_bytes_it_reads() {
    // Un megabyte de comentario antes del objeto cuesta un paso por cada 16 bytes.
    let l = Limits::default();
    let mut data = b"%".to_vec();
    data.extend(vec![b'c'; 1 << 20]);
    data.extend(b"\n1");
    let mut b = Budget::for_document(&l);
    assert_eq!(Parser::new(&data, &l).object(&mut b), Ok(Object::Int(1)));
    assert!(b.steps_total() >= (1 << 20) / 16, "{}", b.steps_total());
}

#[test]
fn keywords_are_cut_at_the_token_limit() {
    let l = Limits { max_token_bytes: 4, ..Limits::default() };
    let mut lx = Lexer::new(b"trailertrailer", &l);
    let mut words = Vec::new();
    while let Some((_, t)) = lx.next_token().unwrap() {
        let Token::Keyword(k) = t else { panic!("{t:?}") };
        words.push(k.to_vec());
    }
    assert_eq!(words, [&b"trai"[..], b"lert", b"rail", b"er"]);
}

#[test]
fn repair_is_linear_with_many_trailers() {
    // `trailer` repetido: cada busqueda leia de nuevo la palabra entera hasta el final.
    let l = Limits::default();
    let mut data = b"%PDF-1.4\n".to_vec();
    data.extend(b"trailer".repeat(20_000));
    let mut b = Budget::new(&l, 200_000);
    assert!(xref::repair(&data, 0, &l, &mut b).is_ok());
    let mut comment = b"%PDF-1.4\n".to_vec();
    comment.extend(b"trailer%".repeat(20_000));
    let mut b = Budget::new(&l, 200_000);
    assert!(xref::repair(&comment, 0, &l, &mut b).is_ok());
}

#[test]
fn dictionaries_with_many_keys_parse_in_linear_time() {
    // Cada clave se buscaba entre todas las anteriores: con un millon, medio billon de
    // comparaciones. Las repetidas siguen quedandose con el primer valor.
    let n = 1_000_000;
    let mut src = String::from("<< ");
    for i in 0..n {
        src.push_str(&format!("/K{i} {i} "));
    }
    src.push_str("/K0 7 /K999999 7 >>");
    let l = Limits { max_parsed_items: 4 * n, ..Limits::default() };
    let mut b = Budget::new(&l, u64::MAX);
    let d = Parser::new(src.as_bytes(), &l).object(&mut b).unwrap();
    let d = d.as_dict().unwrap();
    assert_eq!(d.0.len(), n);
    assert_eq!(d.0[0].1, Object::Int(0));
    assert_eq!(d.0[n - 1].1, Object::Int(n as i64 - 1));
}

#[test]
fn repair_caps_objects() {
    let l = Limits { max_objects: 2, ..Limits::default() };
    let data = b"%PDF-1.4\n1 0 obj 1 endobj 2 0 obj 2 endobj 3 0 obj 3 endobj";
    assert_eq!(xref::repair(data, 0, &l, &mut Budget::for_document(&l)).err(), Some(Error::Limit("objetos del documento")));
    assert!(xref::repair(data, 0, &Limits::default(), &mut Budget::for_document(&l)).is_ok());
}

#[test]
fn xref_sections_are_capped() {
    // Tres secciones encadenadas por /Prev.
    let s3 = "xref\n0 1\n0000000000 65535 f \ntrailer << /Size 1 >>\n";
    let mut data = Vec::new();
    let a = data.len();
    data.extend(s3.as_bytes());
    let b2 = data.len();
    data.extend(format!("xref\n0 1\n0000000000 65535 f \ntrailer << /Size 1 /Prev {a} >>\n").as_bytes());
    let c = data.len();
    data.extend(format!("xref\n0 1\n0000000000 65535 f \ntrailer << /Size 1 /Prev {b2} >>\n").as_bytes());
    let l = Limits { max_xref_sections: 2, ..Limits::default() };
    assert_eq!(xref::read(&data, 0, c, &l, &mut Budget::for_document(&l)).err(), Some(Error::Limit("secciones de xref")));
    assert!(xref::read(&data, 0, c, &Limits::default(), &mut Budget::for_document(&l)).is_ok());
}

#[test]
fn classic_tables_cap_objects() {
    let l = Limits { max_objects: 3, ..Limits::default() };
    let e = "0000000010 00000 n \n";
    // Una subseccion que declara mas objetos que el maximo se rechaza antes de leerla.
    let big = format!("xref\n1 4\n{}trailer << >>", e.repeat(4));
    assert_eq!(xref::read(big.as_bytes(), 0, 0, &l, &mut Budget::for_document(&l)).err(), Some(Error::Syntax("subseccion de xref", 5)));
    // Varias subsecciones que juntas pasan del maximo.
    let split = format!("xref\n1 2\n{e}{e}5 2\n{e}{e}trailer << >>");
    assert_eq!(xref::read(split.as_bytes(), 0, 0, &l, &mut Budget::for_document(&l)).err(), Some(Error::Limit("objetos del documento")));
    assert!(xref::read(split.as_bytes(), 0, 0, &Limits::default(), &mut Budget::for_document(&l)).is_ok());
}

#[test]
fn xref_streams_charge_steps() {
    let rows = vec![0u8; 3 * 1000];
    let mut doc = format!("1 0 obj << /Type /XRef /W [1 1 1] /Size 1000 /Length {} >> stream\n", rows.len()).into_bytes();
    doc.extend(&rows);
    doc.extend(b"\nendstream endobj");
    let l = Limits::default();
    assert_eq!(xref::read(&doc, 0, 0, &l, &mut Budget::new(&l, 500)).err(), Some(Error::Limit("trabajo del documento")));
    assert!(xref::read(&doc, 0, 0, &l, &mut Budget::new(&l, 5000)).is_ok());
}

/// Arbol de paginas con `n` paginas bajo un nodo que tiene los recursos `res`.
fn pages_pdf(n: usize, res: &str) -> Vec<u8> {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 10 + i)).collect();
    w.obj(2, &format!("<< /Type /Pages /Kids [{}] /Count {n} {res} >>", kids.join(" ")));
    w.obj(3, "<< /Font << /F1 4 0 R >> >>");
    w.obj(4, "<< /Type /Font >>");
    for i in 0..n {
        w.obj(10 + i as u32, "<< /Type /Page >>");
    }
    w.finish("/Root 1 0 R")
}

#[test]
fn page_count_and_tree_depth_are_capped() {
    // Paginas directas en /Kids: mas paginas que objetos.
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, &format!("<< /Type /Pages /Kids [{}] >>", "<< /Type /Page >> ".repeat(40)));
    let direct = w.finish("/Root 1 0 R");
    let few = Limits { max_objects: 30, ..Limits::default() };
    assert_eq!(Document::open(direct.clone(), few).unwrap().pages().err(), Some(Error::Limit("paginas")));
    assert_eq!(Document::open(direct, Limits::default()).unwrap().pages().unwrap().len(), 40);
    // Arbol de 20 niveles con max_nesting 3 (tope 12).
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    for i in 2..22 {
        w.obj(i, &format!("<< /Type /Pages /Kids [{} 0 R] >>", i + 1));
    }
    w.obj(22, "<< /Type /Page >>");
    let deep = w.finish("/Root 1 0 R");
    let shallow = Limits { max_nesting: 3, ..Limits::default() };
    assert_eq!(Document::open(deep.clone(), shallow).unwrap().pages().err(), Some(Error::Limit("profundidad del arbol de paginas")));
    assert_eq!(Document::open(deep, Limits::default()).unwrap().pages().unwrap().len(), 1);
}

#[test]
fn inherited_resources_are_shared_not_copied() {
    // Antes cada pagina copiaba los recursos heredados: memoria cuadratica.
    let doc = Document::open(pages_pdf(50, "/Resources 3 0 R"), Limits::default()).unwrap();
    let pages = doc.pages().unwrap();
    let first = pages[0].resources.as_ref().unwrap();
    assert!(first.as_dict().unwrap().contains("Font"));
    assert!(pages.iter().all(|p| Rc::ptr_eq(p.resources.as_ref().unwrap(), first)));
}

#[test]
fn failed_objects_are_not_read_again() {
    // El objeto 5 (heredado por todas las paginas) apunta a una cadena de 256 KB que no es el.
    let pages = 200;
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 10 + i)).collect();
    w.obj(2, &format!("<< /Type /Pages /Kids [{}] /Count {pages} /MediaBox 5 0 R >>", kids.join(" ")));
    w.obj(5, "[0 0 10 10]");
    for i in 0..pages {
        w.obj(10 + i as u32, "<< /Type /Page >>");
    }
    w.obj(6, &format!("({})", "x".repeat(256 << 10)));
    let mut pdf = w.finish("/Root 1 0 R");
    // `5 0 obj` pasa a `5 0 obX`: ni la tabla ni la reconstruccion lo encuentran, y la tabla lo
    // manda a la cadena del objeto 6.
    let at5 = pdf.windows(8).position(|x| x == b"\n5 0 obj").unwrap() + 1;
    pdf[at5 + 6] = b'X';
    let at6 = pdf.windows(8).position(|x| x == b"\n6 0 obj").unwrap() + 1;
    let entry = format!("{at5:010} 00000 n ");
    let line = pdf.windows(entry.len()).rposition(|x| x == entry.as_bytes()).unwrap();
    pdf[line..line + 10].copy_from_slice(format!("{at6:010}").as_bytes());
    let doc = Document::open(pdf, Limits::default()).unwrap();
    let (before, _) = doc.work();
    let p = doc.pages().unwrap();
    assert_eq!(p.len(), pages);
    assert_eq!(p[0].media_box, [0.0, 0.0, 612.0, 792.0]);
    // Una sola lectura de la cadena (unos 4000 pasos), no una por pagina.
    let used = doc.work().0 - before;
    assert!(used < 50_000, "{used}");
}

#[test]
fn parsed_objects_are_charged() {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
    w.obj(3, &format!("[{}]", "1 ".repeat(20_000)));
    let pdf = w.finish("/Root 1 0 R");
    let l = Limits { max_decoded_total: 100_000, ..Limits::default() };
    let doc = Document::open(pdf.clone(), l).unwrap();
    assert_eq!(doc.get(Ref::new(3, 0)).err(), Some(Error::Limit("bytes decodificados del documento")));
    let doc = Document::open(pdf, Limits::default()).unwrap();
    assert_eq!(doc.get(Ref::new(3, 0)).unwrap().as_array().unwrap().len(), 20_000);
}

/// Pagina con un stream cuyo `/DecodeParms` es `parms`; objetos extra en `extra`.
fn stream_doc(parms: &str, extra: &[(u32, String)]) -> (Document, Object) {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [3 0 R] /Count 1 >>");
    w.obj(3, "<< /Type /Page /Contents 4 0 R >>");
    w.stream(4, &format!("/DecodeParms {parms}"), b"abc");
    for (n, o) in extra {
        w.obj(*n, o);
    }
    let doc = Document::open(w.finish("/Root 1 0 R"), Limits::default()).unwrap();
    let c = doc.resolve(&Object::Ref(Ref::new(4, 0))).unwrap();
    (doc, c)
}

#[test]
fn filter_parameters_resolve_one_level() {
    // Un valor de los parametros es una cadena de 200 arrays: no se sigue (antes, error de anidado).
    let mut extra: Vec<(u32, String)> = (0..200).map(|i| (20 + i, format!("[{} 0 R]", 21 + i))).collect();
    extra.push((220, "1".into()));
    extra.push((10, "<< /Predictor 1 /X 20 0 R >>".into()));
    let (doc, c) = stream_doc("10 0 R", &extra);
    assert_eq!(doc.stream_bytes(c.as_stream().unwrap()).unwrap(), b"abc");
}

/// Documento con `/Encrypt 5 0 R` (`enc`) y objetos extra.
fn encrypt_doc(enc: &str, objs: &[(u32, String)]) -> Vec<u8> {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
    w.obj(5, enc);
    for (n, o) in objs {
        w.obj(*n, o);
    }
    w.finish("/Root 1 0 R /Encrypt 5 0 R")
}

#[test]
fn encrypt_dictionary_is_copied_shallowly() {
    // Un array con 4000 referencias a una cadena de 64 KB (256 MB si se copiara entero) y un grafo
    // de arrays que se reutilizan: los arrays no se copian.
    let l = Limits { max_decoded_total: 16 << 20, ..Limits::default() };
    let mut objs = vec![(10, format!("[{}]", "11 0 R ".repeat(4000))), (11, format!("({})", "x".repeat(64 << 10)))];
    for i in 0..7u32 {
        objs.push((20 + i, format!("[{}]", format!("{} 0 R ", 21 + i).repeat(8))));
    }
    objs.push((27, "1".into()));
    let pdf = encrypt_doc("<< /Filter /Standard /V 2 /R 3 /X 10 0 R /Y 20 0 R /O <00> /U <00> /P -4 >>", &objs);
    assert_eq!(Document::open(pdf, l.clone()).err(), Some(Error::Password));
    // Las cadenas que si se copian se cobran: 64 claves con la misma cadena de 1 MB.
    let keys: String = (0..64).map(|i| format!("/K{i} 11 0 R ")).collect();
    let big = vec![(11, format!("({})", "x".repeat(1 << 20)))];
    let pdf = encrypt_doc(&format!("<< /Filter /Standard /V 4 /R 4 /CF << /StdCF << {keys} >> >> >>"), &big);
    assert_eq!(Document::open(pdf, l).err(), Some(Error::Limit("bytes decodificados del documento")));
}

#[test]
fn filter_parameters_are_not_copied() {
    // 8 parametros que apuntan a un diccionario de 64 claves, todas al mismo array de 20 000
    // numeros: copiado serian 8 x 64 x 20 000 objetos.
    let mut extra: Vec<(u32, String)> = vec![(11, format!("[{}]", "0 ".repeat(20_000)))];
    extra.push((10, format!("<< {} >>", (0..64).map(|i| format!("/K{i} 11 0 R")).collect::<Vec<_>>().join(" "))));
    let (doc, c) = stream_doc(&format!("[{}]", "10 0 R ".repeat(8)), &extra);
    // Analizar el array se cobra una vez; aqui se mide solo lo que se copia.
    doc.get(Ref::new(11, 0)).unwrap();
    let (_, d0) = doc.work();
    assert_eq!(doc.stream_bytes(c.as_stream().unwrap()).unwrap(), b"abc");
    assert!(doc.work().1 - d0 < 64 << 10, "{}", doc.work().1 - d0);
}

#[test]
fn page_boxes_are_not_copied() {
    // Un /MediaBox heredado de 20 000 elementos: no se copia en cada pagina.
    let pages = 200;
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    let kids: Vec<String> = (0..pages).map(|i| format!("{} 0 R", 10 + i)).collect();
    w.obj(2, &format!("<< /Type /Pages /Kids [{}] /Count {pages} /MediaBox 5 0 R /CropBox 5 0 R /Rotate 5 0 R >>", kids.join(" ")));
    w.obj(5, &format!("[{}]", "0 ".repeat(20_000)));
    for i in 0..pages {
        w.obj(10 + i as u32, "<< /Type /Page >>");
    }
    let doc = Document::open(w.finish("/Root 1 0 R"), Limits::default()).unwrap();
    doc.get(Ref::new(5, 0)).unwrap();
    let (_, d0) = doc.work();
    let p = doc.pages().unwrap();
    assert_eq!(p.len(), pages);
    assert_eq!((p[0].media_box, p[0].rotate), ([0.0, 0.0, 612.0, 792.0], 0));
    assert!(doc.work().1 - d0 < 1 << 20, "{}", doc.work().1 - d0);
}

#[test]
fn resolved_copies_are_charged() {
    let mut w = PdfWriter::new("1.4");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
    w.obj(3, &format!("[{}]", "0 ".repeat(10_000)));
    let doc = Document::open(w.finish("/Root 1 0 R"), Limits::default()).unwrap();
    let r = Object::Ref(Ref::new(3, 0));
    doc.get(Ref::new(3, 0)).unwrap();
    let (_, d0) = doc.work();
    assert_eq!(doc.resolve(&r).unwrap().as_array().unwrap().len(), 10_000);
    assert!(doc.work().1 - d0 >= 10_000 * std::mem::size_of::<Object>() as u64);
}

#[test]
fn context_failures_are_not_cached() {
    // X esta en el object stream S1, cuyo /DecodeParms apunta a Y, comprimido en S2. Pedir X antes
    // que Y falla; despues, X se carga bien.
    let build = || {
        let mut w = PdfWriter::new("1.5");
        w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        let h1 = "100 0 ";
        w.stream(50, &format!("/Type /ObjStm /N 1 /First {} /DecodeParms 200 0 R", h1.len()), format!("{h1}<< /A 1 >>\n").as_bytes());
        let h2 = "200 0 ";
        w.stream(60, &format!("/Type /ObjStm /N 1 /First {}", h2.len()), format!("{h2}<< /Predictor 1 >>\n").as_bytes());
        w.finish_xref_stream(9000, &[(100, 50, 0), (200, 60, 0)], "/Root 1 0 R")
    };
    let (x, y) = (Ref::new(100, 0), Ref::new(200, 0));
    let d = Document::open(build(), Limits::default()).unwrap();
    assert!(matches!(d.get(x), Err(Error::Context(_))));
    assert!(d.get(y).is_ok());
    assert!(d.get(x).is_ok());
}

/// Ejecuta `f` en un hilo con 1 MB de pila: un desbordamiento aborta la prueba.
fn small_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new().stack_size(1 << 20).spawn(f).unwrap().join().unwrap()
}

#[test]
fn chained_object_streams_do_not_overflow_the_stack() {
    // Object streams cuyo /DecodeParms lleva a un objeto comprimido del siguiente: antes cada
    // object stream reiniciaba la profundidad y 62 arrays por nivel desbordaban la pila.
    for nested in [62usize, 0] {
        let levels = 40u32;
        let mut w = PdfWriter::new("1.5");
        w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
        let mut compressed = Vec::new();
        for i in 0..levels {
            let inner = if i + 1 < levels { format!("{} 0 R", 1000 + i + 1) } else { "1".into() };
            let parms = format!("{}{inner}{}", "[".repeat(nested), "]".repeat(nested));
            let head = format!("{} 0 ", 1000 + i);
            let data = format!("{head}<< /A 1 >>\n");
            w.stream(500 + i, &format!("/Type /ObjStm /N 1 /First {} /DecodeParms {parms}", head.len()), data.as_bytes());
            compressed.push((1000 + i, 500 + i, 0));
        }
        let pdf = w.finish_xref_stream(9000, &compressed, "/Root 1 0 R");
        let r = small_stack(move || {
            let doc = Document::open(pdf, Limits::default()).unwrap();
            doc.get(Ref::new(1000, 0)).map(|o| o.as_dict().is_some())
        });
        if nested > 0 {
            // Los parametros se resuelven un nivel: lo anidado no se sigue y el objeto se lee.
            assert_eq!(r, Ok(true));
        } else {
            // El diccionario de un object stream no puede depender de un objeto comprimido.
            assert_eq!(r, Err(Error::Context("objeto comprimido en el diccionario de un object stream")));
        }
    }
}

#[test]
fn chained_lengths_stop_at_the_common_depth() {
    // Cada stream tiene su /Length en un object stream cuyo /Length esta en el siguiente, y asi
    // 300 veces. Tambien un /Length que se apunta a si mismo (ciclo).
    let levels = 300u32;
    let mut w = PdfWriter::new("1.5");
    w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
    w.obj(2, "<< /Type /Pages /Kids [] /Count 0 >>");
    let mut compressed = Vec::new();
    for i in 0..levels {
        // Objeto 3000+i (comprimido en el stream 2000+i+1) es la longitud del stream 2000+i.
        let head = format!("{} 0 ", 3000 + i - 1);
        let data = format!("{head}0\n");
        let len_ref = format!("/Length {} 0 R", 3000 + i);
        let body = format!("{} 0 obj\n<< /Type /ObjStm /N 1 /First {} {len_ref} >>\nstream\n{data}\nendstream\nendobj\n", 2000 + i, head.len());
        w.raw(2000 + i, body.as_bytes());
        if i > 0 {
            compressed.push((3000 + i - 1, 2000 + i, 0));
        }
    }
    w.obj(7, "<< /Length 7 0 R >> stream\nabc\nendstream");
    let pdf = w.finish_xref_stream(9000, &compressed, "/Root 1 0 R");
    let (stream, cyclic) = small_stack(move || {
        let doc = Document::open(pdf, Limits::default()).unwrap();
        let s = doc.get(Ref::new(2000, 0)).map(|o| o.as_stream().is_some());
        let c = doc.get(Ref::new(7, 0)).ok().and_then(|o| o.as_stream().map(|s| doc.stream_bytes(s)));
        (s, c)
    });
    // Sin la longitud (profundidad agotada), el stream se lee hasta `endstream`.
    assert_eq!(stream, Ok(true));
    assert_eq!(cyclic, Some(Ok(b"abc".to_vec())));
}

#[test]
fn repaired_encrypted_files_decrypt_their_object_streams() {
    // Tabla rota (startxref falso) y el arbol de paginas en un object stream cifrado: la
    // reconstruccion debe leer el object stream ya con la clave.
    for kind in [Kind::Rc4R3, Kind::Aes128R4] {
        let e = Enc::new(kind, b"", b"propietario");
        let mut w = PdfWriter::new("1.7");
        w.obj(1, "<< /Type /Catalog /Pages 2 0 R >>");
        let objs = "2 0 3 46 ";
        let body = format!("{objs}<< /Type /Pages /Kids [3 0 R] /Count 1 >>    \n<< /Type /Page /Parent 2 0 R >>");
        assert_eq!(&body[objs.len() + 46..objs.len() + 48], "<<");
        w.stream(6, &format!("/Type /ObjStm /N 2 /First {}", objs.len()), &e.data(6, body.as_bytes()));
        w.obj(5, &e.dict);
        let mut pdf = w.finish(&format!("/Root 1 0 R /Encrypt 5 0 R /ID [{} {}]", hex(ID0), hex(ID0)));
        let sx = pdf.windows(10).rposition(|x| x == b"startxref\n").unwrap() + 10;
        pdf[sx] = b'9';
        let doc = Document::open(pdf, Limits::default()).unwrap();
        assert!(doc.was_repaired() && doc.is_encrypted());
        assert_eq!(doc.pages().unwrap().len(), 1);
    }
}

#[test]
fn copied_dictionaries_are_capped() {
    // /Encrypt con mas claves que el tope.
    let keys: String = (0..rsm_pdf::document::MAX_COPIED_KEYS + 1).map(|i| format!("/K{i} 1 ")).collect();
    let pdf = encrypt_doc(&format!("<< /Filter /Standard /V 2 /R 3 {keys}>>"), &[]);
    assert_eq!(Document::open(pdf, Limits::default()).err(), Some(Error::Limit("claves de un diccionario copiado")));
    // Parametros de filtro con mas claves que el tope.
    let (doc, c) = stream_doc(&format!("<< {keys}>>"), &[]);
    assert_eq!(doc.stream_bytes(c.as_stream().unwrap()).err(), Some(Error::Limit("claves de parametros de filtro")));
}

#[test]
fn copies_stop_at_their_levels() {
    // Una cadena de 1 MB a tres niveles de /Encrypt: no se copia.
    let l = Limits { max_decoded_total: 512 << 10, ..Limits::default() };
    let big = [(9, "<< /S 8 0 R >>".to_string()), (8, format!("({})", "x".repeat(1 << 20)))];
    let pdf = encrypt_doc("<< /Filter /Standard /V 2 /R 3 /A << /B << /C 9 0 R >> >> /O <00> /U <00> /P -4 >>", &big);
    assert_eq!(Document::open(pdf, l).err(), Some(Error::Password));
}

#[test]
fn png_predictor_charges_its_rows_and_its_buffers() {
    let charged = |rows: usize, columns: usize| {
        let data: Vec<u8> = (0..rows).flat_map(|_| std::iter::once(2u8).chain(std::iter::repeat_n(1u8, columns))).collect();
        let l = Limits::default();
        let dict = format!("<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns {columns} >> >>");
        let mut b = Budget::for_document(&l);
        decode(&rsm_codec::deflate::zlib_compress(&data), &chain(&dict, &l), &l, &mut b).unwrap();
        b.steps_total()
    };
    // Cada fila cuesta un paso aunque sea corta.
    assert!(charged(100_000, 1) >= 100_000, "{}", charged(100_000, 1));
    // Una fila larga cuesta lo que se recorre y lo que se reserva (dos filas).
    let w = 1 << 20;
    assert!(charged(1, w) >= 3 * w as u64 / 64, "{}", charged(1, w));
}
