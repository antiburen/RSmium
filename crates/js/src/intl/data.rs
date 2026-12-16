//! Lector de `data/intl.bin` (lo genera `tools/gen_intl.py` a partir de CLDR y la UCD).
//!
//! Los datos van dentro del ejecutable y se leen donde estan, sin copiarlos ni
//! descodificarlos al arrancar: una pagina que no usa `Intl` no toca ni una pagina de ellos.
//! Todos los accesos estan comprobados; un desplazamiento fuera de rango da un nodo vacio.

static BLOB: &[u8] = include_bytes!("../../data/intl.bin");

/// Idiomas con datos propios.
pub(crate) const LOCALES: [&str; 13] = ["ca", "de", "en", "en-GB", "es", "es-419", "es-MX", "eu", "fr", "gl", "it", "pt", "pt-PT"];

fn u32_at(o: usize) -> u32 {
    match BLOB.get(o..o.wrapping_add(4)) {
        Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

/// Desplazamiento de un nodo: cadena, lista, mapa o bytes, segun sepa quien lo lee.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Node(u32);

impl Node {
    pub fn root() -> Node {
        Node(u32_at(4))
    }
    pub fn str(self) -> &'static str {
        let o = self.0 as usize;
        if o == 0 {
            return "";
        }
        let n = match BLOB.get(o..o + 2) {
            Some(b) => u16::from_le_bytes([b[0], b[1]]) as usize,
            None => 0,
        };
        BLOB.get(o + 2..o + 2 + n).and_then(|b| std::str::from_utf8(b).ok()).unwrap_or("")
    }
    /// Numero de elementos de una lista o de un mapa.
    pub fn len(self) -> usize {
        if self.0 == 0 { 0 } else { u32_at(self.0 as usize) as usize }
    }
    /// Elemento de una lista.
    pub fn at(self, i: usize) -> Node {
        if i < self.len() { Node(u32_at(self.0 as usize + 4 + i * 4)) } else { Node(0) }
    }
    /// Cadena de una lista de cadenas.
    pub fn s(self, i: usize) -> &'static str {
        self.at(i).str()
    }
    /// Entrada de un mapa por posicion.
    pub fn entry(self, i: usize) -> (&'static str, Node) {
        if i >= self.len() {
            return ("", Node(0));
        }
        let o = self.0 as usize + 4 + i * 8;
        (Node(u32_at(o)).str(), Node(u32_at(o + 4)))
    }
    /// Valor de una clave de un mapa.
    pub fn get(self, key: &str) -> Option<Node> {
        let (mut lo, mut hi) = (0, self.len());
        while lo < hi {
            let mid = (lo + hi) / 2;
            let (k, v) = self.entry(mid);
            match k.as_bytes().cmp(key.as_bytes()) {
                std::cmp::Ordering::Equal => return Some(v),
                std::cmp::Ordering::Less => lo = mid + 1,
                std::cmp::Ordering::Greater => hi = mid,
            }
        }
        None
    }
    pub fn get_str(self, key: &str) -> Option<&'static str> {
        self.get(key).map(|n| n.str())
    }
    /// Submapa o lista de una clave; vacio si falta.
    pub fn sub(self, key: &str) -> Node {
        self.get(key).unwrap_or(Node(0))
    }
    pub fn bytes(self) -> &'static [u8] {
        let o = self.0 as usize;
        if o == 0 {
            return &[];
        }
        BLOB.get(o + 4..o + 4 + u32_at(o) as usize).unwrap_or(&[])
    }
}

/// Tabla de la raiz.
pub(crate) fn table(name: &str) -> Node {
    Node::root().sub(name)
}

/// Datos de un idioma incluido.
pub(crate) fn locale(tag: &str) -> Node {
    table("locales").sub(tag)
}

/// u32 de una tabla de bytes.
pub(crate) fn word(b: &[u8], i: usize) -> u32 {
    match b.get(i * 4..i * 4 + 4) {
        Some(b) => u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        None => 0,
    }
}

/// Valor de una tabla de tramos (inicio << 8 | valor) para un punto de codigo.
pub(crate) fn run_value(table: &[u8], cp: u32) -> u8 {
    let n = table.len() / 4;
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        if word(table, mid) >> 8 <= cp { lo = mid + 1 } else { hi = mid }
    }
    if lo == 0 { 0 } else { word(table, lo - 1) as u8 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_locale_has_data() {
        assert_eq!(table("locales").len(), LOCALES.len());
        for l in LOCALES {
            assert_eq!(locale(l).sub("n.sym").len(), 11, "{l}");
        }
        assert_eq!(locale("es").sub("n.sym").s(0), ",");
        assert_eq!(locale("xx").len(), 0);
        assert_eq!(Node(u32::MAX - 2).str(), "");
        assert_eq!(Node(u32::MAX - 2).len(), 0);
    }
}
