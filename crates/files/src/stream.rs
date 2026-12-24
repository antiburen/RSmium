//! Un cuerpo que junta bytes y rangos de archivos y se lee del disco a medida que se pide, sin
//! tenerlo nunca entero en memoria.

use crate::read::{Part, ReadError, open, unchanged};
use std::fs::File;
use std::io::{self, ErrorKind, Read};
use std::sync::Arc;

#[derive(Debug)]
pub struct Pieces {
    parts: Vec<Part>,
    len: u64,
}

impl Pieces {
    /// Comprueba que cada archivo se puede abrir, sigue como al elegirlo y tiene su rango.
    pub fn new(parts: Vec<Part>) -> Result<Pieces, ReadError> {
        let mut len = 0u64;
        for part in &parts {
            let n = match part {
                Part::Bytes(b) => b.len() as u64,
                Part::File { source, offset, len } => open(source, *offset, *len).map(|_| *len)?,
            };
            len = len.checked_add(n).ok_or(ReadError::NotReadable)?;
        }
        Ok(Pieces { parts, len })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Lee desde el principio. Los archivos se abren al llegar a ellos y se sueltan al pasarlos.
    pub fn reader(self: &Arc<Self>) -> PieceReader {
        PieceReader { pieces: self.clone(), next: 0, done: 0, file: None }
    }
}

/// Da exactamente lo que mide [`Pieces`], o un error: un archivo que cambia, encoge o desaparece
/// no se sustituye por nada.
pub struct PieceReader {
    pieces: Arc<Pieces>,
    next: usize,
    /// Leido del trozo `next`.
    done: u64,
    file: Option<File>,
}

impl Read for PieceReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let changed = || io::Error::from(ErrorKind::InvalidData);
        while let Some(part) = self.pieces.parts.get(self.next) {
            let (n, whole) = match part {
                Part::Bytes(b) => {
                    let rest = b.get(self.done as usize..).unwrap_or_default();
                    let n = rest.len().min(out.len());
                    out[..n].copy_from_slice(&rest[..n]);
                    (n, b.len() as u64)
                }
                Part::File { source, offset, len } => {
                    let file = match &mut self.file {
                        Some(file) => file,
                        none => {
                            let at = offset.saturating_add(self.done);
                            none.insert(open(source, at, len.saturating_sub(self.done)).map_err(|_| changed())?)
                        }
                    };
                    let want = usize::try_from(len.saturating_sub(self.done)).map_or(out.len(), |left| left.min(out.len()));
                    let n = file.read(&mut out[..want])?;
                    // Cambiado mientras se leia: lo leido no vale.
                    if (n == 0 && want > 0) || !unchanged(file, source) {
                        return Err(changed());
                    }
                    (n, *len)
                }
            };
            self.done += n as u64;
            if self.done >= whole {
                (self.next, self.done, self.file) = (self.next + 1, 0, None);
            }
            if n > 0 || out.is_empty() {
                return Ok(n);
            }
        }
        Ok(0)
    }
}
