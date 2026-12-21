//! Lectura y escritura de las estructuras de TLS (RFC 8446, 3): enteros big-endian y vectores con
//! prefijo de longitud. El lector nunca lee fuera de lo que tiene y no reserva memoria: devuelve
//! porciones del original. Una longitud que no cabe es un error, no un panico.

/// Lector de un mensaje.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    pub(crate) fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.data.len() {
            return None;
        }
        let (a, b) = self.data.split_at(n);
        self.data = b;
        Some(a)
    }

    pub(crate) fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }

    pub(crate) fn u16(&mut self) -> Option<u16> {
        self.take(2).map(|b| u16::from_be_bytes([b[0], b[1]]))
    }

    pub(crate) fn u24(&mut self) -> Option<usize> {
        self.take(3).map(|b| ((b[0] as usize) << 16) | ((b[1] as usize) << 8) | b[2] as usize)
    }

    pub(crate) fn u32(&mut self) -> Option<u32> {
        self.take(4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    /// Vector con prefijo de longitud de 1 byte.
    pub(crate) fn vec8(&mut self) -> Option<&'a [u8]> {
        let n = self.u8()? as usize;
        self.take(n)
    }

    /// Vector con prefijo de longitud de 2 bytes.
    pub(crate) fn vec16(&mut self) -> Option<&'a [u8]> {
        let n = self.u16()? as usize;
        self.take(n)
    }

    /// Vector con prefijo de longitud de 3 bytes.
    pub(crate) fn vec24(&mut self) -> Option<&'a [u8]> {
        let n = self.u24()?;
        self.take(n)
    }
}

pub(crate) fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_be_bytes());
}

/// Escribe un vector con prefijo de `width` bytes (1, 2 o 3) cuyo contenido produce `f`. La
/// longitud se rellena al final; quien llama garantiza que cabe.
pub(crate) fn put_vec(out: &mut Vec<u8>, width: usize, f: impl FnOnce(&mut Vec<u8>)) {
    let at = out.len();
    out.resize(at + width, 0);
    f(out);
    let n = out.len() - at - width;
    debug_assert!(n < 1 << (8 * width));
    for i in 0..width {
        out[at + i] = (n >> (8 * (width - 1 - i))) as u8;
    }
}

/// Lista de vectores de 2 bytes de un campo (`extension_data` de una lista de extensiones):
/// devuelve (tipo, datos) de cada una, o `None` si esta mal formada.
pub(crate) fn extensions(data: &[u8]) -> Option<Vec<(u16, &[u8])>> {
    let mut r = Reader::new(data);
    let mut out = Vec::new();
    while !r.is_empty() {
        let t = r.u16()?;
        let d = r.vec16()?;
        out.push((t, d));
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lectura_acotada() {
        let mut r = Reader::new(&[0, 3, 1, 2]);
        assert_eq!(r.vec16(), None);
        let mut r = Reader::new(&[0, 2, 1, 2, 9]);
        assert_eq!(r.vec16(), Some(&[1u8, 2][..]));
        assert_eq!(r.u8(), Some(9));
        assert_eq!(r.u8(), None);
        assert_eq!(Reader::new(&[1, 2, 3]).u24(), Some(0x010203));
        assert_eq!(Reader::new(&[0xff, 0xff, 0xff, 1]).vec24(), None);
    }

    #[test]
    fn escritura_con_longitud() {
        let mut v = Vec::new();
        put_vec(&mut v, 2, |o| o.extend_from_slice(b"abc"));
        put_vec(&mut v, 3, |o| o.push(7));
        assert_eq!(v, [0, 3, b'a', b'b', b'c', 0, 0, 1, 7]);
        assert_eq!(extensions(&[0, 1, 0, 1, 5, 0, 2, 0, 0]).unwrap(), vec![(1u16, &[5u8][..]), (2, &[][..])]);
        assert!(extensions(&[0, 1, 0, 2, 5]).is_none());
    }
}
