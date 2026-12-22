//! Decodificacion de los codigos de Huffman de la capa III con tablas de busqueda por trozos de
//! hasta 8 bits, construidas una vez a partir de las listas de codigos de [`super::tables`].
use super::bits::Bits;
use super::tables::{PAIRS, QUAD_A};
use std::sync::OnceLock;

/// Bits que se miran de una vez.
const CHUNK: u32 = 8;
const LEAF: u32 = 1 << 31;

/// Tabla de busqueda: cada entrada es una hoja (`LEAF | bits << 16 | valor`) o un salto a otra
/// tabla (`inicio << 5 | bits`).
pub(super) struct Lut {
    t: Vec<u32>,
    root: u32,
}

impl Lut {
    /// A partir de `(codigo, longitud, valor)`; los codigos forman un codigo prefijo completo.
    fn new(codes: &[(u32, u8, u16)]) -> Lut {
        let mut t = Vec::new();
        let root = build(&mut t, codes, 0);
        Lut { t, root: root.1 }
    }

    /// Siguiente valor. Pasado el final del flujo lee ceros: siempre acaba (cada paso consume
    /// bits y la profundidad esta acotada por la longitud de los codigos).
    #[inline]
    pub(super) fn decode(&self, r: &mut Bits) -> u16 {
        let (mut base, mut w) = (0usize, self.root);
        loop {
            let e = self.t[base + r.peek(w) as usize];
            if e & LEAF != 0 {
                r.skip((e >> 16) & 31);
                return e as u16;
            }
            r.skip(w);
            base = (e >> 5) as usize;
            w = e & 31;
        }
    }
}

/// Construye la tabla de los codigos que comparten sus primeros `skip` bits; da su inicio y ancho.
fn build(t: &mut Vec<u32>, codes: &[(u32, u8, u16)], skip: u8) -> (usize, u32) {
    let maxrem = codes.iter().map(|c| c.1 - skip).max().unwrap_or(1);
    let w = u32::from(maxrem).min(CHUNK);
    let start = t.len();
    t.resize(start + (1 << w), 0);
    // Codigos que acaban en este trozo: rellenan todas las entradas que empiezan por ellos.
    for &(code, len, val) in codes {
        let rem = u32::from(len - skip);
        if rem <= w {
            let bits = code & ((1 << rem) - 1);
            let first = (bits << (w - rem)) as usize;
            for e in &mut t[start + first..start + first + (1 << (w - rem))] {
                *e = LEAF | (rem << 16) | u32::from(val);
            }
        }
    }
    // Los demas, agrupados por los `w` bits siguientes.
    for top in 0..1u32 << w {
        let group: Vec<(u32, u8, u16)> = codes
            .iter()
            .copied()
            .filter(|&(code, len, _)| u32::from(len - skip) > w && (code >> (u32::from(len - skip) - w)) & ((1 << w) - 1) == top)
            .collect();
        if !group.is_empty() {
            let (sub, sw) = build(t, &group, skip + w as u8);
            t[start + top as usize] = ((sub as u32) << 5) | sw;
        }
    }
    (start, w)
}

/// Tablas de pares por `table_select` (`None` sin tabla).
pub(super) fn pairs() -> &'static [Option<Lut>; 32] {
    static T: OnceLock<[Option<Lut>; 32]> = OnceLock::new();
    T.get_or_init(|| {
        std::array::from_fn(|i| {
            PAIRS[i].as_ref().map(|p| {
                let codes: Vec<(u32, u8, u16)> = p.codes.iter().enumerate().map(|(k, &(c, l))| (c, l, (((k / p.n) << 4) | (k % p.n)) as u16)).collect();
                Lut::new(&codes)
            })
        })
    })
}

/// Tabla A del cuarteto.
pub(super) fn quad_a() -> &'static Lut {
    static T: OnceLock<Lut> = OnceLock::new();
    T.get_or_init(|| {
        let codes: Vec<(u32, u8, u16)> = QUAD_A.iter().enumerate().map(|(v, &(c, l))| (u32::from(c), l, v as u16)).collect();
        Lut::new(&codes)
    })
}
