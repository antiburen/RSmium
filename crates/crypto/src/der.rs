//! DER minimo para SPKI y PKCS #8 (X.690): lectura estricta de datos hostiles y escritura.
//!
//! Solo etiquetas de un byte y longitudes en forma minima de hasta cuatro bytes. No hay recursion:
//! quien lee recorre la estructura que espera, nivel a nivel.

/// Mayor objeto DER que se acepta (una clave RSA de 16384 bits en PKCS #8 ocupa unos 10 KiB).
pub const MAX_DER: usize = 64 * 1024;

pub const SEQUENCE: u8 = 0x30;
pub const INTEGER: u8 = 0x02;
pub const BIT_STRING: u8 = 0x03;
pub const OCTET_STRING: u8 = 0x04;
pub const NULL: u8 = 0x05;
pub const OID: u8 = 0x06;
/// `[0]` y `[1]` construidos (contexto).
pub const CTX0: u8 = 0xA0;
pub const CTX1: u8 = 0xA1;

/// Lector de una secuencia de elementos TLV.
pub struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data }
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }

    /// Lo que queda por leer.
    pub fn remaining(&self) -> &'a [u8] {
        self.data
    }

    /// Etiqueta del siguiente elemento, sin consumirlo.
    pub fn peek(&self) -> Option<u8> {
        self.data.first().copied()
    }

    /// Lee el siguiente elemento: (etiqueta, contenido).
    pub fn read(&mut self) -> Option<(u8, &'a [u8])> {
        let d = self.data;
        let tag = *d.first()?;
        // Etiquetas de varios bytes: no se usan en estas estructuras.
        if tag & 0x1F == 0x1F {
            return None;
        }
        let l0 = *d.get(1)? as usize;
        let (len, head) = if l0 < 0x80 {
            (l0, 2)
        } else {
            let n = l0 & 0x7F;
            if n == 0 || n > 4 {
                return None;
            }
            let bytes = d.get(2..2 + n)?;
            if bytes[0] == 0 {
                return None;
            }
            let len = bytes.iter().fold(0usize, |a, &b| (a << 8) | b as usize);
            // Forma minima: una longitud larga solo para 128 o mas.
            if len < 0x80 {
                return None;
            }
            (len, 2 + n)
        };
        let end = head.checked_add(len)?;
        let body = d.get(head..end)?;
        self.data = &d[end..];
        Some((tag, body))
    }

    /// Lee un elemento con esa etiqueta.
    pub fn expect(&mut self, tag: u8) -> Option<&'a [u8]> {
        match self.read()? {
            (t, b) if t == tag => Some(b),
            _ => None,
        }
    }

    /// Lee un elemento opcional con esa etiqueta.
    pub fn optional(&mut self, tag: u8) -> Option<Option<&'a [u8]>> {
        if self.peek() == Some(tag) { self.expect(tag).map(Some) } else { Some(None) }
    }

    /// Entero no negativo en forma minima; devuelve su magnitud sin ceros a la izquierda.
    pub fn uint(&mut self) -> Option<&'a [u8]> {
        let b = self.expect(INTEGER)?;
        match b {
            [] => None,
            [x, ..] if x & 0x80 != 0 => None,
            [0] => Some(&b[1..]),
            [0, y, ..] if y & 0x80 == 0 => None,
            [0, ..] => Some(&b[1..]),
            _ => Some(b),
        }
    }

    /// Entero pequeno no negativo (versiones).
    pub fn small(&mut self) -> Option<u32> {
        let b = self.uint()?;
        if b.len() > 3 {
            return None;
        }
        Some(b.iter().fold(0u32, |a, &x| (a << 8) | x as u32))
    }

    /// Cadena de bits sin bits sobrantes (las claves siempre son bytes enteros).
    pub fn bits(&mut self) -> Option<&'a [u8]> {
        match self.expect(BIT_STRING)? {
            [0, rest @ ..] => Some(rest),
            _ => None,
        }
    }
}

/// Lee un unico elemento con esa etiqueta que ocupa todo `data`.
pub fn single(data: &[u8], tag: u8) -> Option<&[u8]> {
    if data.len() > MAX_DER {
        return None;
    }
    let mut r = Reader::new(data);
    let b = r.expect(tag)?;
    r.is_empty().then_some(b)
}

/// Escribe un elemento.
pub fn tlv(tag: u8, body: &[u8], out: &mut Vec<u8>) {
    out.push(tag);
    let n = body.len();
    if n < 0x80 {
        out.push(n as u8);
    } else {
        let bytes = (n as u32).to_be_bytes();
        let skip = bytes.iter().position(|&b| b != 0).unwrap_or(3);
        out.push(0x80 | (4 - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(body);
}

/// Elemento nuevo como vector.
pub fn wrap(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(body.len() + 6);
    tlv(tag, body, &mut v);
    v
}

/// Entero no negativo a partir de su magnitud big-endian.
pub fn uint(mag: &[u8], out: &mut Vec<u8>) {
    let i = mag.iter().position(|&b| b != 0).unwrap_or(mag.len());
    let m = &mag[i..];
    let mut body = Vec::with_capacity(m.len() + 1);
    if m.is_empty() || m[0] & 0x80 != 0 {
        body.push(0);
    }
    body.extend_from_slice(m);
    tlv(INTEGER, &body, out);
    crate::wipe(&mut body);
}

/// Cadena de bits con cero bits sobrantes.
pub fn bits(data: &[u8], out: &mut Vec<u8>) {
    let mut body = Vec::with_capacity(data.len() + 1);
    body.push(0);
    body.extend_from_slice(data);
    tlv(BIT_STRING, &body, out);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lectura_estricta() {
        let mut r = Reader::new(&[0x30, 0x03, 0x02, 0x01, 0x05]);
        let s = r.expect(SEQUENCE).unwrap();
        assert!(r.is_empty());
        assert_eq!(Reader::new(s).small(), Some(5));
        // Longitud mas larga que los datos.
        assert!(Reader::new(&[0x30, 0x05, 0x01]).read().is_none());
        // Longitud larga no minima.
        assert!(Reader::new(&[0x04, 0x81, 0x05, 1, 2, 3, 4, 5]).read().is_none());
        assert!(Reader::new(&[0x04, 0x82, 0x00, 0x90]).read().is_none());
        // Indefinida.
        assert!(Reader::new(&[0x30, 0x80, 0, 0]).read().is_none());
        // Etiqueta de varios bytes.
        assert!(Reader::new(&[0x1F, 0x01, 0x00]).read().is_none());
        // Enteros: negativos y con ceros de sobra.
        assert!(Reader::new(&[0x02, 0x01, 0x80]).uint().is_none());
        assert!(Reader::new(&[0x02, 0x02, 0x00, 0x05]).uint().is_none());
        assert_eq!(Reader::new(&[0x02, 0x02, 0x00, 0x80]).uint(), Some(&[0x80u8][..]));
        assert_eq!(Reader::new(&[0x02, 0x01, 0x00]).uint(), Some(&[][..]));
        assert!(Reader::new(&[0x02, 0x00]).uint().is_none());
        // Cadenas de bits con bits sobrantes.
        assert!(Reader::new(&[0x03, 0x02, 0x01, 0xFF]).bits().is_none());
        // Basura tras el elemento.
        assert!(single(&[0x05, 0x00, 0x00], NULL).is_none());
        assert!(single(&[0x05, 0x00], NULL).is_some());
    }

    #[test]
    fn ida_y_vuelta() {
        for n in [0usize, 1, 127, 128, 255, 256, 70000] {
            let body = vec![7u8; n];
            let w = wrap(OCTET_STRING, &body);
            assert_eq!(Reader::new(&w).expect(OCTET_STRING).unwrap(), &body[..]);
        }
        let mut v = Vec::new();
        uint(&[0, 0, 0x80, 1], &mut v);
        assert_eq!(v, [0x02, 0x03, 0x00, 0x80, 0x01]);
        assert_eq!(Reader::new(&v).uint(), Some(&[0x80u8, 1][..]));
        let mut z = Vec::new();
        uint(&[], &mut z);
        assert_eq!(z, [0x02, 0x01, 0x00]);
    }

    #[test]
    fn datos_al_azar_sin_panico() {
        let mut x: u32 = 12345;
        for _ in 0..20000 {
            let n = (x % 24) as usize;
            let mut b = Vec::with_capacity(n);
            for _ in 0..n {
                x = x.wrapping_mul(1_103_515_245).wrapping_add(12345);
                b.push((x >> 16) as u8);
            }
            let mut r = Reader::new(&b);
            while r.read().is_some() {}
            let _ = Reader::new(&b).uint();
            let _ = Reader::new(&b).bits();
        }
    }
}
