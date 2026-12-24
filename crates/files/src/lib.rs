//! Los archivos que el usuario elige para una pagina, del lado del navegador.
//!
//! La pagina nunca conoce una ruta: de cada archivo elegido recibe un numero, su nombre, tamano,
//! fecha y tipo. El numero es un permiso de lectura de ese archivo tal como estaba al elegirlo (si
//! cambia o desaparece, la lectura falla), apartado para quien lo pidio ([`Grants`]).
//!
//! Aqui no hay dialogo ni protocolo: el navegador pregunta con su ventana y `rsm-host` encamina.
//! Las lecturas van en hilos propios ([`Readers`]), para que un disco lento no pare a nadie.

#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod grants;
mod mime;
mod read;
mod stream;
mod walk;

pub use grants::Grants;
pub use mime::{extensions, mime};
pub use read::{Part, ReadError, Readers, assemble};
pub use stream::{PieceReader, Pieces};
pub use walk::{Chosen, MAX_DEPTH, MAX_FILES, Source, describe, folder};

#[cfg(test)]
mod tests;
