#![forbid(unsafe_code)]
use rsm_dom::{Document, NodeData, NodeId, QuirksMode};
use rsm_html::{Encoding, Notification, ParseEvent, Parser, ParserOptions, parse_bytes, parse_document, parse_fragment, serialize, serialize_outer};

fn opts() -> ParserOptions {
    ParserOptions::default()
}

fn html_of(doc: &Document) -> String {
    serialize(doc, doc.root())
}

fn body(doc: &Document) -> NodeId {
    let html = doc.document_element().unwrap();
    doc.children(html).find(|&n| doc.element(n).is_some_and(|e| e.is_html("body"))).unwrap()
}

fn run_to_end(p: &mut Parser) {
    loop {
        match p.run() {
            ParseEvent::Script(_) => p.script_finished(),
            ParseEvent::Done => return,
            ParseEvent::NeedInput => panic!("faltan datos"),
            e => panic!("evento inesperado {e:?}"),
        }
    }
}

/// Procesa lo disponible sin terminar, ejecutando (ignorando) los scripts.
fn pump(p: &mut Parser) {
    loop {
        match p.run() {
            ParseEvent::Script(_) => p.script_finished(),
            ParseEvent::NeedInput => return,
            e => panic!("evento inesperado {e:?}"),
        }
    }
}

const SAMPLES: &[&str] = &[
    "<!DOCTYPE html><html><head><title>T &amp; t</title></head><body><p>Hola\r\nmundo &notin; &notit; &#x41;&#65</p></body></html>",
    "<!doctype HTML PUBLIC \"-//W3C//DTD HTML 4.01//EN\"><table><tr><td>a<b>b</td>c<i>x</table>",
    "<p><b><i>1</b>2</i>3<a href='x&ampy'>q<div>w</a>e</div>",
    "<svg><foreignObject><p>x</p></foreignObject><![CDATA[a]]b]]>c]]></svg><math><mi>z</mi></math>",
    "<script>if (a < b && c) { x = '<!--' + \"<script>\" }</script><style>a>b{}</style><textarea>\n\nq</textarea>",
    "<template><tr><td>t</td></tr></template><select><option>A<option>B</select><!-- c --><?pi data?>",
    "texto con acentos: \u{e1}\u{e9}\u{ed} y emoji \u{1F600} &Aacute; <pre>\nx</pre><plaintext>a<b>",
    NAMES,
];

/// Nombres con tramos que se copian de una vez y con lo que no: mayusculas, NUL, CR y letras de
/// varios bytes en medio.
const NAMES: &str = "<DiV ClAsS=A data-x_1:y=2 a\u{f1}o=b c\0d=e q\r\nr></dIv><x-y\u{f1}1 Z=3 z=4>t</X-Y\u{f1}1>";

#[test]
fn names_are_lowercased_and_kept_whole() {
    let doc = parse_document(NAMES, opts());
    let inner: String = doc.children(body(&doc)).map(|n| serialize_outer(&doc, n)).collect();
    assert_eq!(inner, "<div class=\"A\" data-x_1:y=\"2\" a\u{f1}o=\"b\" c\u{fffd}d=\"e\" q=\"\" r=\"\"></div><x-y\u{f1}1 z=\"3\">t</x-y\u{f1}1>");
}

#[test]
fn result_does_not_depend_on_chunking() {
    for src in SAMPLES {
        let whole = html_of(&parse_document(src, opts()));
        let bytes = src.as_bytes();
        for size in [1usize, 2, 3, 5, 7, 64] {
            // Texto por trozos (respetando limites de caracter).
            let mut p = Parser::new(opts());
            let mut start = 0;
            while start < src.len() {
                let mut end = (start + size).min(src.len());
                while !src.is_char_boundary(end) {
                    end += 1;
                }
                p.feed_str(&src[start..end]);
                pump(&mut p);
                start = end;
            }
            p.finish();
            run_to_end(&mut p);
            assert_eq!(html_of(p.document()), whole, "texto en trozos de {size}: {src}");
            // Bytes por trozos con transporte UTF-8.
            let mut p = Parser::for_bytes(Some("utf-8"), opts());
            for c in bytes.chunks(size) {
                p.feed(c);
                pump(&mut p);
            }
            p.finish();
            run_to_end(&mut p);
            assert_eq!(html_of(p.document()), whole, "bytes en trozos de {size}: {src}");
        }
    }
}

#[test]
fn every_split_point_gives_the_same_tree() {
    let src = "<!DOCTYPE html><p class=\"a&amp;b\">x&lt;y&notin;z\r\n<!--c--></p><script><!--<script></script>--></script>&#128512;";
    let whole = html_of(&parse_document(src, opts()));
    for i in 0..=src.len() {
        if !src.is_char_boundary(i) {
            continue;
        }
        let mut p = Parser::new(opts());
        p.feed_str(&src[..i]);
        pump(&mut p);
        p.feed_str(&src[i..]);
        p.finish();
        run_to_end(&mut p);
        assert_eq!(html_of(p.document()), whole, "corte en {i}");
    }
}

#[test]
fn script_pause_and_document_write() {
    let mut p = Parser::new(opts());
    p.feed_str("<p>a<script>uno</script>b<script>dos</script>c");
    p.finish();
    let ParseEvent::Script(s) = p.run() else { panic!() };
    assert_eq!(p.document().text_content(s), "uno");
    // El documento esta disponible y completo hasta el script.
    assert!(html_of(p.document()).ends_with("<p>a<script>uno</script></p></body></html>"));
    assert!(p.write("<i>w</i>"));
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    assert!(html_of(p.document()).contains("<i>w</i>"), "lo escrito ya esta en el arbol");
    p.script_finished();
    let ParseEvent::Script(s2) = p.run() else { panic!() };
    assert_eq!(p.document().text_content(s2), "dos");
    // Escritura anidada: el texto escrito contiene otro script.
    assert!(p.write("<script>tres</script>Z"));
    let ParseEvent::Script(s3) = p.run() else { panic!() };
    assert_eq!(p.document().text_content(s3), "tres");
    assert!(p.write("Q"));
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    p.script_finished();
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    p.script_finished();
    assert_eq!(p.run(), ParseEvent::Done);
    assert!(!p.write("tarde"));
    let doc = p.document();
    assert_eq!(serialize(doc, body(doc)), "<p>a<script>uno</script><i>w</i>b<script>dos</script><script>tres</script>QZc</p>");
}

#[test]
fn split_markup_across_writes() {
    let mut p = Parser::new(opts());
    p.feed_str("<script>s</script>fin");
    p.finish();
    assert!(matches!(p.run(), ParseEvent::Script(_)));
    p.write("<di");
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    p.write("v id=x>&am");
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    p.write("p;</div>");
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    p.script_finished();
    run_to_end(&mut p);
    let doc = p.document();
    assert_eq!(serialize(doc, body(doc)), "<div id=\"x\">&amp;</div>fin");
}

#[test]
fn notifications_report_inserted_elements() {
    let mut p = Parser::new(opts());
    p.feed_str("<img src=a><template><img src=b></template><link rel=x>");
    p.finish();
    run_to_end(&mut p);
    let notes = p.take_notifications();
    let doc = p.document();
    let inserted: Vec<String> = notes
        .iter()
        .filter_map(|n| match n {
            Notification::ElementInserted(id) => doc.element(*id).map(|e| e.name.to_string()),
            _ => None,
        })
        .collect();
    assert_eq!(inserted, ["html", "head", "body", "img", "template", "link"]);
    assert!(notes.iter().any(|n| matches!(n, Notification::ElementClosed(_))));
}

#[test]
fn encoding_detection() {
    // BOM UTF-8 gana a la cabecera.
    let doc = parse_bytes(b"\xEF\xBB\xBF<p>\xC3\xA1", Some("windows-1252"), opts());
    assert_eq!(serialize(&doc, body(&doc)), "<p>\u{e1}</p>");
    // UTF-16LE con BOM.
    let mut b = vec![0xFF, 0xFE];
    for u in "<p>\u{e9}".encode_utf16() {
        b.extend_from_slice(&u.to_le_bytes());
    }
    let doc = parse_bytes(&b, None, opts());
    assert_eq!(serialize(&doc, body(&doc)), "<p>\u{e9}</p>");
    // Prescan de <meta>.
    let doc = parse_bytes(b"<meta charset=utf-8><p>\xC3\xA1", None, opts());
    assert_eq!(serialize(&doc, body(&doc)), "<p>\u{e1}</p>");
    // Sin informacion: windows-1252.
    let doc = parse_bytes(b"<p>\x80\xE1", None, opts());
    assert_eq!(serialize(&doc, body(&doc)), "<p>\u{20AC}\u{e1}</p>");
    // Cabecera de transporte.
    let doc = parse_bytes(b"<p>\xE1", Some("iso-8859-7"), opts());
    assert_eq!(serialize(&doc, body(&doc)), "<p>\u{3B1}</p>");
}

#[test]
fn legacy_cjk_documents() {
    use rsm_html::encoding::{Detection, encode};
    // Mucho texto: en `file:` se detecta sin pista del dominio (`MIN_CHARS`).
    let text = "日本語のページです。文字コードの判定をためします。ひらがなとカタカナと漢字。".repeat(16);
    let text = text.as_str();
    let sjis = encode(Encoding::ShiftJis, text).into_owned();
    let mut page = b"<!doctype html><title>t</title><p>".to_vec();
    page.extend_from_slice(&sjis);
    // Con <meta> o cabecera.
    let mut with_meta = b"<meta charset=shift_jis>".to_vec();
    with_meta.extend_from_slice(&page);
    let doc = parse_bytes(&with_meta, None, opts());
    assert_eq!(doc.text_content(body(&doc)), text);
    let doc = parse_bytes(&page, Some("x-sjis"), opts());
    assert_eq!(doc.text_content(body(&doc)), text);
    // Sin nada: la deteccion, si esta activa, troceado de cualquier forma (documento de `.jp`).
    let detect = ParserOptions { detection: Some(Detection::for_url("https", "www.example.jp")), ..opts() };
    for size in [1, 7, 100, 100_000] {
        let mut p = Parser::for_bytes(None, detect);
        for c in page.chunks(size) {
            p.feed(c);
        }
        p.finish();
        run_to_end(&mut p);
        assert_eq!(p.encoding(), Some(Encoding::ShiftJis), "trozos de {size}");
        let doc = p.document();
        assert_eq!(doc.text_content(body(doc)), text);
    }
    // Poco texto: no basta ni con la pista del dominio.
    let mut short = b"<!doctype html><title>t</title><p>".to_vec();
    short.extend_from_slice(&encode(Encoding::ShiftJis, "日本語のページです。ひらがな。"));
    let mut p = Parser::for_bytes(None, detect);
    p.feed(&short);
    p.finish();
    run_to_end(&mut p);
    assert_eq!(p.encoding(), Some(Encoding::Windows1252));
    // Un documento de red de otro dominio: sin pista no se detecta CJK, por mucho texto que tenga.
    let mut p = Parser::for_bytes(None, ParserOptions { detection: Some(Detection::for_url("https", "example.com")), ..opts() });
    p.feed(&page);
    p.finish();
    run_to_end(&mut p);
    assert_eq!(p.encoding(), Some(Encoding::Windows1252));
    // Sin deteccion: la codificacion por defecto.
    let mut p = Parser::for_bytes(None, opts());
    p.feed(&page);
    p.finish();
    run_to_end(&mut p);
    assert_eq!(p.encoding(), Some(Encoding::Windows1252));
    // Una pagina ASCII larga sin declarar no espera mas de lo que debe.
    let mut p = Parser::for_bytes(None, detect);
    p.feed(&b"<p>hola</p>".repeat(2000));
    assert!(p.encoding().is_some());
}

#[test]
fn late_meta_switches_on_the_fly_or_asks_for_restart() {
    let pad = format!("<!--{}-->", "x".repeat(2000));
    // Prefijo ASCII: cambio al vuelo, igual con cualquier troceado.
    let src = format!("{pad}<meta charset=utf-8><p>\u{e1}");
    for size in [1, 100, 5000] {
        let mut p = Parser::for_bytes(None, opts());
        for c in src.as_bytes().chunks(size) {
            p.feed(c);
            assert!(!matches!(p.run(), ParseEvent::EncodingChange(_)));
        }
        p.finish();
        run_to_end(&mut p);
        assert_eq!(p.encoding(), Some(Encoding::Utf8));
        let doc = p.document();
        assert_eq!(serialize(doc, body(doc)), "<p>\u{e1}</p>");
    }
    // Con texto no ASCII ya analizado hay que reiniciar.
    let mut bytes = format!("{pad}<p>").into_bytes();
    bytes.extend_from_slice(b"\xC3\xA1<meta charset=utf-8>");
    let mut p = Parser::for_bytes(None, opts());
    p.feed(&bytes);
    p.finish();
    assert_eq!(p.run(), ParseEvent::EncodingChange(Encoding::Utf8));
    let doc = parse_bytes(&bytes, Some("utf-8"), opts());
    assert_eq!(doc.text_content(body(&doc)), "\u{e1}");
}

#[test]
fn quirks_modes() {
    assert_eq!(parse_document("<p>", opts()).quirks_mode, QuirksMode::Quirks);
    assert_eq!(parse_document("<!DOCTYPE html>", opts()).quirks_mode, QuirksMode::NoQuirks);
    let d = parse_document("<!DOCTYPE html PUBLIC \"-//W3C//DTD XHTML 1.0 Transitional//EN\" \"x\">", opts());
    assert_eq!(d.quirks_mode, QuirksMode::LimitedQuirks);
    let srcdoc = ParserOptions { iframe_srcdoc: true, ..opts() };
    assert_eq!(parse_document("<p>", srcdoc).quirks_mode, QuirksMode::NoQuirks);
}

#[test]
fn fragments_and_serialization() {
    let mut doc = parse_document("<!DOCTYPE html><table><tr><td id=c></td></tr></table><form id=f><div id=d></div></form>", opts());
    let td = doc.element_by_id("c").unwrap();
    let f = parse_fragment(&mut doc, td, "<b>x</td>y<tr>z", true);
    // Con contexto `td` en la raiz el modo es "in body": `</td>` y `<tr>` se ignoran.
    assert_eq!(serialize(&doc, f), "<b>xyz</b>");
    let div = doc.element_by_id("d").unwrap();
    let f = parse_fragment(&mut doc, div, "<p>a<p>b<input><form><i>", true);
    assert_eq!(serialize(&doc, f), "<p>a</p><p>b<input><i></i></p>");
    // Contexto RAWTEXT.
    let style = doc.create_element("style");
    let f = parse_fragment(&mut doc, style, "a<b>&amp;</style>", true);
    assert_eq!(doc.text_content(f), "a<b>&amp;</style>");
    // innerHTML de un fragmento en el propio arbol.
    doc.insert_before(div, f, None).unwrap();
    assert_eq!(serialize(&doc, div), "a&lt;b&gt;&amp;amp;&lt;/style&gt;");
    assert_eq!(serialize_outer(&doc, div), "<div id=\"d\">a&lt;b&gt;&amp;amp;&lt;/style&gt;</div>");
}

#[test]
fn serializer_rules() {
    let doc = parse_document(
        "<!DOCTYPE html><div title='a\"b&<>\u{a0}'>x<br>&lt;\u{a0}<script>a<b</script><template><i>t</i></template>\
         <svg xlink:href=u xml:lang=es><path/></svg><!--c--><?t d?></div>",
        opts(),
    );
    let html = serialize(&doc, doc.root());
    assert_eq!(
        html,
        "<!DOCTYPE html><html><head></head><body><div title=\"a&quot;b&amp;&lt;&gt;&nbsp;\">x<br>&lt;&nbsp;\
         <script>a<b</script><template><i>t</i></template><svg xlink:href=\"u\" xml:lang=\"es\"><path></path></svg>\
         <!--c--><?t d?></div></body></html>"
    );
    // Reanalizar lo serializado da el mismo resultado.
    assert_eq!(serialize(&parse_document(&html, opts()), parse_document(&html, opts()).root()), html);
}

#[test]
fn scripts_and_dom_changes_are_tolerated() {
    let mut p = Parser::new(opts());
    p.feed_str("<table><tr><td>a<script>s</script>b</td></tr></table><p>c");
    p.finish();
    let ParseEvent::Script(s) = p.run() else { panic!() };
    // El script elimina la tabla entera del documento.
    let doc = p.document_mut();
    let table = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("table"))).unwrap();
    doc.free_subtree(table);
    assert!(doc.get(s).is_none());
    p.script_finished();
    run_to_end(&mut p);
    let doc = p.document();
    assert_eq!(serialize(doc, body(doc)), "<p>c</p>");
    assert!(doc.descendants(doc.root()).all(|n| !matches!(doc.get(n).unwrap().data, NodeData::Document)));
}

#[test]
fn controls_keep_the_form_the_parser_saw() {
    // El `form` dentro de `table` queda vacio: el control se asocia, pero no es descendiente.
    let d = parse_document("<table><form id=f><tr><td><input id=a><input id=b form=otro></table><input id=c>", ParserOptions::default());
    let id = |s| d.element_by_id(s).unwrap();
    assert!(!d.ancestors(id("a")).any(|n| n == id("f")));
    assert_eq!(d.parser_form_owner(id("a")), Some(id("f")));
    assert_eq!(d.parser_form_owner(id("b")), None);
}

#[test]
fn foreign_attributes_have_namespace() {
    let d = parse_document("<p xmlns=x id=p><svg id=s xmlns='http://www.w3.org/2000/svg' xlink:href='#a'>", ParserOptions::default());
    let ns = |id: &str, name: &str| {
        let e = d.element(d.element_by_id(id).unwrap()).unwrap();
        e.attributes.iter().find(|a| a.name == *name).unwrap().namespace.map(|n| n.as_str().to_string())
    };
    assert_eq!(ns("p", "xmlns"), None);
    assert_eq!(ns("s", "xmlns").as_deref(), Some(rsm_dom::XMLNS_NAMESPACE));
    assert_eq!(ns("s", "href").as_deref(), Some(rsm_dom::XLINK_NAMESPACE));
}

#[test]
fn insertions_are_recorded_only_when_asked() {
    // Apagado (lo normal) no se anota nada.
    let mut p = Parser::new(opts());
    p.feed_str("<p>a</p>");
    pump(&mut p);
    assert!(p.take_insertions().is_empty());

    let mut p = Parser::new(opts());
    p.set_record_insertions(true);
    p.feed_str("<!DOCTYPE html><p>uno</p><!--c--><template><i>t</i></template>");
    pump(&mut p);
    // Lo anotado coincide con el arbol: padre y hermanos de cada nodo al insertarse.
    let got = p.take_insertions();
    let doc = p.document();
    let names: Vec<String> = got
        .iter()
        .map(|i| match &doc.get(i.node.unwrap()).unwrap().data {
            NodeData::Element(e) => e.name.to_string(),
            NodeData::Text(t) => format!("#{t}"),
            NodeData::Comment(c) => format!("!{c}"),
            _ => "?".into(),
        })
        .collect();
    // El contenido de <template> no esta en el documento.
    assert_eq!(names, ["html", "head", "body", "p", "#uno", "!c", "template"]);
    for i in &got {
        let n = doc.get(i.node.unwrap()).unwrap();
        assert_eq!(n.parent(), Some(i.parent));
        assert_eq!(i.next, None, "se insertan al final");
    }
    let c = got.iter().find(|i| matches!(doc.get(i.node.unwrap()).unwrap().data, NodeData::Comment(_))).unwrap();
    assert_eq!(c.prev, got.iter().find(|i| doc.element(i.node.unwrap()).is_some_and(|e| e.is_html("p"))).and_then(|i| i.node));
    // El texto que se anade despues al mismo nodo no genera otra insercion.
    p.feed_str("<b>x");
    pump(&mut p);
    let a = p.take_insertions();
    p.feed_str("y");
    pump(&mut p);
    let b = p.take_insertions();
    assert_eq!(a.len(), 2, "b y su texto");
    assert!(b.is_empty(), "{b:?}");
    p.finish();
    run_to_end(&mut p);
    assert_eq!(html_of(p.document()).matches("xy").count(), 1);
    // Al apagar se descarta lo anotado.
    let mut p = Parser::new(opts());
    p.set_record_insertions(true);
    p.feed_str("<p>a</p>");
    pump(&mut p);
    p.set_record_insertions(false);
    assert!(p.take_insertions().is_empty());
}

#[test]
fn recorded_insertions_come_in_bounded_batches() {
    // Un trozo enorme no deja crecer la lista: `run` se detiene cada INSERTION_BATCH cambios.
    let mut p = Parser::new(opts());
    p.set_record_insertions(true);
    p.feed_str(&"<br>".repeat(3 * rsm_html::INSERTION_BATCH));
    let (mut batches, mut total) = (0, 0);
    loop {
        match p.run() {
            ParseEvent::Insertions => {
                let n = p.take_insertions().len();
                assert!(n <= rsm_html::INSERTION_BATCH + 1, "{n}");
                batches += 1;
                total += n;
            }
            ParseEvent::NeedInput => break,
            e => panic!("evento inesperado {e:?}"),
        }
    }
    total += p.take_insertions().len();
    assert!(batches >= 2, "{batches}");
    assert_eq!(total, 3 + 3 * rsm_html::INSERTION_BATCH, "html, head, body y cada br");
    // Apagado nunca se detiene.
    let mut p = Parser::new(opts());
    p.feed_str(&"<br>".repeat(3 * rsm_html::INSERTION_BATCH));
    pump(&mut p);
}

#[test]
fn selectedcontent_update_records_removal_and_clones() {
    // Como Chrome: un registro con los hijos quitados (separados, no liberados) y uno por copia.
    let mut p = Parser::new(opts());
    p.set_record_insertions(true);
    p.feed_str("<select><button><selectedcontent>VIEJO</selectedcontent></button><option>uno<b>dos</b></option></select>");
    pump(&mut p);
    let got = p.take_insertions();
    let doc = p.document();
    // Al entrar la opcion se vacia (un registro con lo quitado); al cerrarse, uno con las copias.
    let sc = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("selectedcontent"))).unwrap();
    let whole: Vec<&rsm_html::Insertion> = got.iter().filter(|i| i.node.is_none()).collect();
    assert_eq!(whole.len(), 2, "{whole:?}");
    assert!(whole.iter().all(|i| i.parent == sc));
    let (old, added) = (&whole[0].removed, &whole[1].added);
    assert!(whole[0].added.is_empty() && whole[1].removed.is_empty());
    assert!(matches!(&doc.get(old[0]).unwrap().data, NodeData::Text(t) if &**t == "VIEJO"), "el nodo quitado sigue vivo");
    assert_eq!(doc.get(old[0]).unwrap().parent(), None);
    assert_eq!(added, &doc.children(sc).collect::<Vec<_>>(), "las copias, en orden");
    let at = |n: NodeId| got.iter().position(|i| i.node == Some(n)).unwrap();
    let option = doc.descendants(doc.root()).find(|&n| doc.element(n).is_some_and(|e| e.is_html("option"))).unwrap();
    let b = doc.children(option).last().unwrap();
    let pos = |w: &rsm_html::Insertion| got.iter().position(|i| i == w).unwrap();
    assert_eq!(pos(whole[0]), at(option) + 1, "se vacia justo al insertar la opcion");
    assert!(pos(whole[1]) > at(b), "se rellena tras sus hijos");
    // Sin anotar, los hijos viejos se liberan como antes.
    let mut p = Parser::new(opts());
    p.feed_str("<select><button><selectedcontent>VIEJO</selectedcontent></button><option>uno</option></select>");
    pump(&mut p);
    assert!(!html_of(p.document()).contains("VIEJO"));
}

#[test]
fn stopping_the_record_frees_undelivered_removals() {
    // Lo quitado de <selectedcontent> vive mientras su registro este pendiente; si el ultimo
    // observador se va antes de entregarlo, se libera al apagar la anotacion.
    let mut p = Parser::new(opts());
    p.set_record_insertions(true);
    p.feed_str("<select><button><selectedcontent>VIEJO<i>x</i></selectedcontent></button><option>uno</option></select>");
    pump(&mut p);
    let held = p.document().len();
    p.set_record_insertions(false);
    assert!(p.take_insertions().is_empty());
    assert_eq!(p.document().len() + 3, held, "VIEJO, <i> y su texto siguen vivos");
}

#[test]
fn a_script_created_parser_writes_until_closed() {
    let mut p = Parser::script_created(Document::new(), opts());
    assert!(p.write("<p id=a>uno</p><script>x</script><p>"));
    let ParseEvent::Script(_) = p.run() else { panic!("script") };
    // Dentro del script escrito se puede escribir y cerrar: el fin llega despues.
    assert!(p.write("<b>dentro</b>"));
    p.close_written();
    assert_eq!(p.insertion_depth(), 2);
    assert_eq!(p.run(), ParseEvent::InsertionPoint);
    assert!(!p.is_done());
    p.script_finished();
    assert_eq!(p.run(), ParseEvent::Done);
    assert!(p.is_done() && !p.write("tarde"));
    let doc = p.into_document();
    assert_eq!(html_of(&doc), r#"<html><head></head><body><p id="a">uno</p><script>x</script><b>dentro</b><p></p></body></html>"#);
}
