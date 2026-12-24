//! Los archivos que el usuario elige, vistos desde la pagina, y los bytes de un `Blob`.
//!
//! De un archivo elegido la pagina solo tiene un numero (el permiso de lectura que da el
//! navegador) y lo que se cuenta de el. Sus bytes se quedan en el disco hasta que alguien los lee:
//! un `Blob` es una sucesion de trozos en memoria o de rangos de archivo, asi que cortarlo, juntarlo
//! o meterlo en otro no lee nada.

use std::sync::Arc;

/// Un archivo que el usuario eligio.
#[derive(Clone, Debug, PartialEq)]
pub struct ChosenFile {
    pub id: u64,
    pub name: String,
    /// En una carpeta elegida, su ruta desde ella; si no, vacia.
    pub relative: String,
    pub size: u64,
    /// Milisegundos desde 1970.
    pub modified: f64,
    pub mime: String,
}

/// Un rango de un archivo dentro del cuerpo de una peticion, despues de `at` bytes de los que manda
/// la pagina. Lo lee el navegador al enviar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileSpan {
    pub at: u64,
    pub file: u64,
    pub offset: u64,
    pub len: u64,
}

/// Un trozo de un `Blob` que no esta entero en memoria.
#[derive(Clone, Debug)]
pub enum Piece {
    Mem(Arc<[u8]>),
    File { id: u64, offset: u64, len: u64 },
}

impl Piece {
    pub fn len(&self) -> u64 {
        match self {
            Piece::Mem(b) => b.len() as u64,
            Piece::File { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn part(&self, start: u64, end: u64) -> Piece {
        match self {
            Piece::Mem(b) => Piece::Mem(b[start as usize..end as usize].into()),
            Piece::File { id, offset, .. } => Piece::File { id: *id, offset: offset + start, len: end - start },
        }
    }
}

/// Los bytes de un `Blob`.
#[derive(Clone, Debug)]
pub enum BlobBytes {
    Mem(Arc<[u8]>),
    /// Con algun rango de archivo.
    Pieces(Arc<[Piece]>),
}

impl Default for BlobBytes {
    fn default() -> BlobBytes {
        BlobBytes::Mem(Arc::from(&[][..]))
    }
}

impl From<Vec<u8>> for BlobBytes {
    fn from(v: Vec<u8>) -> BlobBytes {
        BlobBytes::Mem(v.into())
    }
}

impl From<Arc<[u8]>> for BlobBytes {
    fn from(v: Arc<[u8]>) -> BlobBytes {
        BlobBytes::Mem(v)
    }
}

impl BlobBytes {
    /// El archivo elegido `id`, de `size` bytes.
    pub fn file(id: u64, size: u64) -> BlobBytes {
        BlobBytes::from_pieces(vec![Piece::File { id, offset: 0, len: size }])
    }

    /// Junta `pieces`; sin ningun rango de archivo queda en un solo bloque de memoria.
    pub fn from_pieces(mut pieces: Vec<Piece>) -> BlobBytes {
        pieces.retain(|p| !p.is_empty());
        if pieces.iter().all(|p| matches!(p, Piece::Mem(_))) {
            return match pieces.as_slice() {
                [] => BlobBytes::default(),
                [Piece::Mem(one)] => BlobBytes::Mem(one.clone()),
                many => {
                    let mut all = Vec::new();
                    for p in many {
                        if let Piece::Mem(b) = p {
                            all.extend_from_slice(b);
                        }
                    }
                    all.into()
                }
            };
        }
        BlobBytes::Pieces(pieces.into())
    }

    pub fn len(&self) -> u64 {
        match self {
            BlobBytes::Mem(b) => b.len() as u64,
            BlobBytes::Pieces(p) => p.iter().fold(0, |n, p| n.saturating_add(p.len())),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Los bytes, si estan todos en memoria.
    pub fn mem(&self) -> Option<&Arc<[u8]>> {
        match self {
            BlobBytes::Mem(b) => Some(b),
            BlobBytes::Pieces(_) => None,
        }
    }

    /// Los que ocupan memoria.
    pub fn resident(&self) -> usize {
        match self {
            BlobBytes::Mem(b) => b.len(),
            BlobBytes::Pieces(p) => p.iter().map(|p| if let Piece::Mem(b) = p { b.len() } else { 0 }).sum(),
        }
    }

    /// Sus trozos.
    pub fn pieces(&self) -> Vec<Piece> {
        match self {
            BlobBytes::Mem(b) => vec![Piece::Mem(b.clone())],
            BlobBytes::Pieces(p) => p.to_vec(),
        }
    }

    /// Los bytes de `start` a `end`, sin leer nada.
    pub fn slice(&self, start: u64, end: u64) -> BlobBytes {
        let end = end.min(self.len());
        let start = start.min(end);
        if let BlobBytes::Mem(b) = self {
            return BlobBytes::Mem(b[start as usize..end as usize].into());
        }
        let mut out = Vec::new();
        let mut at = 0;
        for p in self.pieces() {
            let next = at + p.len();
            if next > start && at < end {
                out.push(p.part(start.saturating_sub(at), (end - at).min(p.len())));
            }
            at = next;
        }
        BlobBytes::from_pieces(out)
    }

    /// Lo que va en el mensaje de una peticion y los rangos que el navegador intercala.
    pub fn body(&self) -> (Arc<[u8]>, Vec<FileSpan>) {
        let pieces = match self {
            BlobBytes::Mem(b) => return (b.clone(), Vec::new()),
            BlobBytes::Pieces(p) => p,
        };
        let (mut bytes, mut files) = (Vec::new(), Vec::new());
        for p in pieces.iter() {
            match p {
                Piece::Mem(b) => bytes.extend_from_slice(b),
                Piece::File { id, offset, len } => files.push(FileSpan { at: bytes.len() as u64, file: *id, offset: *offset, len: *len }),
            }
        }
        (bytes.into(), files)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slicing_and_joining_a_blob_with_files_reads_nothing() {
        let blob =
            BlobBytes::from_pieces(vec![Piece::Mem(Arc::from(&b"abc"[..])), Piece::File { id: 7, offset: 10, len: 5 }, Piece::Mem(Arc::from(&b"xy"[..]))]);
        assert_eq!((blob.len(), blob.resident()), (10, 5));
        let (bytes, files) = blob.body();
        assert_eq!((&bytes[..], files), (&b"abcxy"[..], vec![FileSpan { at: 3, file: 7, offset: 10, len: 5 }]));
        let part = blob.slice(2, 6);
        let (bytes, files) = part.body();
        assert_eq!((&bytes[..], files), (&b"c"[..], vec![FileSpan { at: 1, file: 7, offset: 10, len: 3 }]));
        assert_eq!(blob.slice(8, 99).mem().map(|b| &b[..]), Some(&b"xy"[..]), "sin archivo, en memoria");
        assert!(blob.slice(4, 4).is_empty());
        assert_eq!(BlobBytes::from_pieces(vec![Piece::Mem(Arc::from(&b"a"[..])), Piece::Mem(Arc::from(&b"b"[..]))]).mem().map(|b| &b[..]), Some(&b"ab"[..]));
    }
}
