//! Errores del interprete. Ninguno lleva texto del archivo: solo que fallo y donde.

use std::fmt;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    /// Sintaxis invalida en la posicion dada.
    Syntax(&'static str, usize),
    /// El archivo acaba antes de lo que su estructura exige.
    Truncated(usize),
    /// Se supero un limite de [`crate::Limits`].
    Limit(&'static str),
    /// Funcion de PDF que esta version no implementa (se declara en `docs/estado/pdf.md`).
    Unsupported(&'static str),
    /// Documento cifrado y la contrasena dada (o la vacia) no lo abre.
    Password,
    /// Fallo que depende de desde donde se pidio el objeto (una referencia circular, un object stream
    /// que necesita otro): el objeto puede cargarse bien desde otro camino y no se recuerda.
    Context(&'static str),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Syntax(m, at) => write!(f, "sintaxis PDF ({m}) en el byte {at}"),
            Error::Truncated(at) => write!(f, "PDF truncado en el byte {at}"),
            Error::Limit(m) => write!(f, "limite superado: {m}"),
            Error::Unsupported(m) => write!(f, "no soportado: {m}"),
            Error::Password => write!(f, "hace falta la contrasena del documento"),
            Error::Context(m) => write!(f, "objeto no disponible desde aqui ({m})"),
        }
    }
}

impl std::error::Error for Error {}
