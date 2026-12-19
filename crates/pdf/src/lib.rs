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

pub mod error;
pub mod lexer;
pub mod limits;

pub use error::Error;
pub use limits::{Budget, Limits};
