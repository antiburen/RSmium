//! Interprete de PDF (ISO 32000-1/2) para el visor de documentos del navegador.
//!
//! Todo PDF es entrada hostil. Este crate no hace E/S ni conoce la red, el DOM ni JavaScript
//! (`prohibido rsm-pdf` en `pruebas/capas.txt`) y corre dentro de un renderer con sandbox, nunca en el
//! navegador. Cada reserva, profundidad y trabajo esta acotado por [`Limits`] y se cobra a un
//! [`Budget`]; nada se dimensiona por lo que declara el archivo.
//!
//! Fases (ver `docs/estado/pdf.md`): F0 lexico, limites y arneses; F1 objetos, xref y filtros;
//! F2 pintura; F3 visor; F4 texto; F5 impresion. JavaScript de PDF: fuera de v1 (punto de extension
//! apuntado en `docs/estado/pdf.md`, sin codigo).
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod color;
pub mod content;
pub mod crypt;
pub mod document;
pub mod error;
pub mod filters;
pub mod font;
pub mod fontfile;
pub mod function;
pub mod image;
pub mod lexer;
pub mod limits;
mod names;
pub mod object;
pub mod parser;
pub mod render;
pub mod shading;
pub mod xref;

pub use document::{Document, Page};
pub use error::Error;
pub use font::{FontSource, NoFonts};
pub use limits::{Budget, Limits};
pub use object::{Dict, Object, Ref, Stream};
pub use render::Rendered;
