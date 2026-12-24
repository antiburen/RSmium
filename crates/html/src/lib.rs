//! Parser y serializador HTML (WHATWG).
//!
//! - [`Parser`]: parser incremental de documento (bytes o texto por trozos), que se detiene
//!   al cerrar cada `<script>` para que el motor lo ejecute y pueda usar `document.write`.
//! - [`parse_document`], [`parse_bytes`], [`parse_fragment`]: atajos sin scripts.
//! - [`serialize`] / [`serialize_outer`]: `innerHTML` / `outerHTML`.
//!
//! El resultado no depende de como lleguen troceados los datos.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod entities;
mod fast;
mod input;
mod parser;
mod serialize;
mod tags;
pub mod tokenizer;
mod tree_builder;
mod work;
mod xml;

/// Contador de trabajo para las pruebas de coste (ver la caracteristica `contador`).
#[cfg(feature = "contador")]
#[doc(hidden)]
pub use work::take as work_taken;

use rsm_dom::{Document, NodeId};

pub use parser::{INSERTION_BATCH, ParseEvent, Parser, ParserOptions};
/// Codificaciones (Encoding Standard): el crate `rsm-encoding`, aqui por compatibilidad.
pub use rsm_encoding as encoding;
pub use rsm_encoding::Encoding;
pub use serialize::{serialize, serialize_outer, serialize_shadows, serialize_with};
pub use tree_builder::{Insertion, MAX_ACTIVE_FORMATTING, MAX_DEPTH, Notification};
pub use xml::{MAX_XML_DEPTH, XmlError, XmlExtra, XmlParser, XmlStep, parse_xml_into};

use input::Input;
use tokenizer::{Run, Tokenizer};
use tree_builder::TreeBuilder;

fn drive(mut p: Parser) -> Document {
    loop {
        match p.run() {
            ParseEvent::Script(_) => p.script_finished(),
            ParseEvent::EncodingChange(_) => {}
            ParseEvent::Done | ParseEvent::NeedInput | ParseEvent::InsertionPoint => break,
            ParseEvent::Insertions => {}
        }
    }
    p.into_document()
}

/// Analiza un documento completo sin ejecutar scripts.
pub fn parse_document(html: &str, opts: ParserOptions) -> Document {
    let mut p = Parser::new(ParserOptions { notifications: false, ..opts });
    p.feed_str(html);
    p.finish();
    drive(p)
}

/// Analiza un documento a partir de bytes, con deteccion de codificacion.
pub fn parse_bytes(bytes: &[u8], transport_charset: Option<&str>, opts: ParserOptions) -> Document {
    let mut p = Parser::for_bytes(transport_charset, ParserOptions { notifications: false, ..opts });
    p.feed(bytes);
    p.finish();
    drive(p)
}

/// Algoritmo de analisis de fragmentos (`innerHTML`): `context` es el elemento de contexto,
/// que debe ser un elemento de `doc`. Devuelve un `DocumentFragment` nuevo de `doc` con el
/// resultado. El modo quirks es el de `doc`. Los scripts no se ejecutan.
pub fn parse_fragment(doc: &mut Document, context: NodeId, html: &str, scripting: bool) -> NodeId {
    fragment(doc, context, html, scripting, false)
}

/// Como [`parse_fragment`] pero con raices de sombra declarativas (`setHTMLUnsafe`), salvo en
/// las plantillas del primer nivel.
pub fn parse_fragment_with_shadows(doc: &mut Document, context: NodeId, html: &str, scripting: bool) -> NodeId {
    fragment(doc, context, html, scripting, true)
}

fn fragment(doc: &mut Document, context: NodeId, html: &str, scripting: bool, shadows: bool) -> NodeId {
    // Lo que no pide ninguna correccion del arbol se construye sin tokenizador.
    match fast::fragment(doc, context, html) {
        Some(fragment) => fragment,
        None => full_fragment(doc, context, html, scripting, shadows),
    }
}

fn full_fragment(doc: &mut Document, context: NodeId, html: &str, scripting: bool, shadows: bool) -> NodeId {
    let mut tb = TreeBuilder::new(scripting);
    let (fragment, state) = tb.init_fragment(doc, context);
    tb.shadows = shadows;
    let mut tok = Tokenizer::new();
    tok.set_state(state);
    let mut input = Input::new();
    input.push_main(html);
    input.finish();
    tok.allow_cdata = tb.adjusted_current_is_foreign();
    loop {
        while let Some(token) = tok.pop_token() {
            tb.process(doc, token);
            if let Some(s) = tb.tokenizer_state.take() {
                tok.set_state(s);
            }
            tb.script = None;
            tb.charset_request = None;
            tok.allow_cdata = tb.adjusted_current_is_foreign();
        }
        let finished = tb.stopped || tok.eof_emitted() || tok.run(&mut input) == Run::Starved;
        if finished && !tok.has_tokens() {
            break;
        }
    }
    tb.finish_fragment(doc);
    fragment
}
