//! Formato de los mensajes de IndexedDB: una lista de elementos con etiqueta y longitud.
//!
//! Lo escriben el renderer (desde las listas que arma el JavaScript de la API) y el navegador,
//! y tambien es el formato del registro en disco. Decodificar valida todo: etiquetas,
//! longitudes contra los bytes presentes, numeros, profundidad y bytes sobrantes. Una lista
//! nunca reserva mas elementos de los que caben en los bytes que quedan.

/// Profundidad maxima de listas anidadas (las claves de tipo array cuentan).
pub const MAX_DEPTH: u32 = 96;
/// Memoria de estructura que puede crear una decodificacion (cada elemento ocupa
/// `size_of::<Item>()` aunque en el formato sea un byte): 64 MiB, unos dos millones de elementos.
/// Los bytes y textos no cuentan aqui: se copian uno a uno y los acota el tamano de la entrada.
pub const MAX_DECODED: usize = 64 << 20;
/// Elementos que se reservan de golpe para una lista; el resto crece a medida que llegan.
const PREALLOC: usize = 1024;

const UNDEF: u8 = 0;
const NULL: u8 = 1;
const FALSE: u8 = 2;
const TRUE: u8 = 3;
const NUM: u8 = 4;
const DATE: u8 = 5;
const STR: u8 = 6;
const BYTES: u8 = 7;
const LIST: u8 = 8;

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Undef,
    Null,
    Bool(bool),
    Num(f64),
    /// Milisegundos desde 1970 (las claves de tipo fecha).
    Date(f64),
    /// UTF-16, con surrogates sueltos si los hay.
    Str(Vec<u16>),
    Bytes(Vec<u8>),
    List(Vec<Item>),
}

impl Item {
    pub fn str(s: &str) -> Item {
        Item::Str(s.encode_utf16().collect())
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Item::Num(n) => Some(*n),
            _ => None,
        }
    }
    /// Entero sin signo exacto (como los identificadores).
    pub fn uint(&self) -> Option<u64> {
        match self {
            Item::Num(n) if *n >= 0.0 && n.fract() == 0.0 && *n <= 9_007_199_254_740_992.0 => Some(*n as u64),
            _ => None,
        }
    }
    pub fn u32(&self) -> Option<u32> {
        self.uint().and_then(|n| u32::try_from(n).ok())
    }
    pub fn bool(&self) -> Option<bool> {
        match self {
            Item::Bool(b) => Some(*b),
            _ => None,
        }
    }
    pub fn as_str(&self) -> Option<&[u16]> {
        match self {
            Item::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn list(&self) -> Option<&[Item]> {
        match self {
            Item::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn into_list(self) -> Option<Vec<Item>> {
        match self {
            Item::List(l) => Some(l),
            _ => None,
        }
    }
    pub fn is_nullish(&self) -> bool {
        matches!(self, Item::Null | Item::Undef)
    }

    pub fn encode(&self, out: &mut Vec<u8>) {
        match self {
            Item::Undef => out.push(UNDEF),
            Item::Null => out.push(NULL),
            Item::Bool(b) => out.push(if *b { TRUE } else { FALSE }),
            Item::Num(n) => {
                out.push(NUM);
                out.extend_from_slice(&n.to_bits().to_le_bytes());
            }
            Item::Date(n) => {
                out.push(DATE);
                out.extend_from_slice(&n.to_bits().to_le_bytes());
            }
            Item::Str(s) => {
                out.push(STR);
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                for u in s {
                    out.extend_from_slice(&u.to_le_bytes());
                }
            }
            Item::Bytes(b) => {
                out.push(BYTES);
                out.extend_from_slice(&(b.len() as u32).to_le_bytes());
                out.extend_from_slice(b);
            }
            Item::List(l) => {
                out.push(LIST);
                out.extend_from_slice(&(l.len() as u32).to_le_bytes());
                for i in l {
                    i.encode(out);
                }
            }
        }
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut v = Vec::new();
        self.encode(&mut v);
        v
    }

    /// Lee exactamente un elemento que ocupa todo `data`.
    pub fn decode(data: &[u8]) -> Option<Item> {
        Item::decode_with_budget(data, MAX_DECODED)
    }

    /// Como [`Item::decode`] con otro tope de memoria de estructura: `size_of::<Item>()` por
    /// elemento (para formatos propios que acotan lo que escriben, como un indice en disco).
    pub fn decode_with_budget(data: &[u8], budget: usize) -> Option<Item> {
        let mut r = Reader { data, pos: 0, budget };
        let it = r.item(0)?;
        (r.pos == data.len()).then_some(it)
    }

    /// Bytes aproximados en memoria.
    pub fn size(&self) -> usize {
        16 + match self {
            Item::Str(s) => s.len() * 2,
            Item::Bytes(b) => b.len(),
            Item::List(l) => l.iter().map(Item::size).sum(),
            _ => 0,
        }
    }
}

struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
    /// Memoria de estructura que aun se puede crear.
    budget: usize,
}

impl Reader<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.data.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }
    fn u32(&mut self) -> Option<usize> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
    }
    fn f64(&mut self) -> Option<f64> {
        let b = self.take(8)?;
        let n = f64::from_bits(u64::from_le_bytes(b.try_into().ok()?));
        (!n.is_nan()).then_some(n)
    }
    fn left(&self) -> usize {
        self.data.len() - self.pos
    }
    fn item(&mut self, depth: u32) -> Option<Item> {
        self.budget = self.budget.checked_sub(std::mem::size_of::<Item>())?;
        let tag = *self.take(1)?.first()?;
        Some(match tag {
            UNDEF => Item::Undef,
            NULL => Item::Null,
            FALSE => Item::Bool(false),
            TRUE => Item::Bool(true),
            NUM => Item::Num(self.f64()?),
            DATE => Item::Date(self.f64()?),
            STR => {
                let n = self.u32()?;
                let b = self.take(n.checked_mul(2)?)?;
                Item::Str(b.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c)).collect())
            }
            BYTES => {
                let n = self.u32()?;
                Item::Bytes(self.take(n)?.to_vec())
            }
            LIST => {
                if depth >= MAX_DEPTH {
                    return None;
                }
                let n = self.u32()?;
                // Cada elemento ocupa al menos un byte.
                if n > self.left() {
                    return None;
                }
                // Nunca `n` a ciegas: un byte del formato son `size_of::<Item>()` en memoria.
                let mut l = Vec::with_capacity(n.min(PREALLOC));
                for _ in 0..n {
                    l.push(self.item(depth + 1)?);
                }
                Item::List(l)
            }
            _ => return None,
        })
    }
}

/// Bytes maximos de un elemento de la corriente.
pub const MAX_FRAME: usize = 192 << 20;

/// Pone un elemento en la corriente: longitud `u32` y su codificacion.
pub fn frame(item: &Item, out: &mut Vec<u8>) {
    let start = out.len();
    out.extend_from_slice(&[0; 4]);
    item.encode(out);
    let n = (out.len() - start - 4) as u32;
    out[start..start + 4].copy_from_slice(&n.to_le_bytes());
}

/// La corriente esta mal formada: quien la envia es hostil o esta roto.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadStream;

/// Reensambla elementos que llegan troceados en mensajes.
#[derive(Default)]
pub struct Stream {
    buf: Vec<u8>,
}

impl Stream {
    /// Anade bytes y devuelve los elementos completos. `Err` si la corriente esta mal formada
    /// (elemento demasiado grande o ilegible): quien la envia es hostil o esta roto.
    pub fn push(&mut self, data: &[u8]) -> Result<Vec<Item>, BadStream> {
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = 0;
        while let Some(h) = self.buf.get(pos..pos + 4) {
            let n = u32::from_le_bytes([h[0], h[1], h[2], h[3]]) as usize;
            if n > MAX_FRAME || n == 0 {
                self.buf.clear();
                return Err(BadStream);
            }
            let Some(body) = self.buf.get(pos + 4..pos + 4 + n) else { break };
            match Item::decode(body) {
                Some(it) => out.push(it),
                None => {
                    self.buf.clear();
                    return Err(BadStream);
                }
            }
            pos += 4 + n;
        }
        self.buf.drain(..pos);
        if self.buf.capacity() > (1 << 20) && self.buf.len() < (1 << 16) {
            self.buf.shrink_to_fit();
        }
        Ok(out)
    }

    /// Bytes de un elemento a medias.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}

/// Parte una corriente en trozos de como mucho `max` bytes.
pub fn chunks(data: &[u8], max: usize) -> impl Iterator<Item = &[u8]> {
    data.chunks(max.max(1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn listas_enormes_no_reservan_a_ciegas() {
        // Una lista que dice tener muchos elementos de un byte: se rechaza al pasar del presupuesto
        // de memoria, no despues de crear un elemento de 32 bytes por cada byte.
        let n = MAX_DECODED / std::mem::size_of::<Item>() + 10;
        let mut b = vec![LIST];
        b.extend_from_slice(&(n as u32).to_le_bytes());
        b.resize(5 + n, NULL);
        assert!(Item::decode(&b).is_none());
        // Justo dentro del presupuesto, se lee.
        let n = MAX_DECODED / std::mem::size_of::<Item>() - 2;
        let mut b = vec![LIST];
        b.extend_from_slice(&(n as u32).to_le_bytes());
        b.resize(5 + n, NULL);
        assert_eq!(Item::decode(&b).and_then(|i| i.into_list()).map(|l| l.len()), Some(n));
    }

    #[test]
    fn roundtrip_and_stream() {
        let it = Item::List(vec![
            Item::Undef,
            Item::Null,
            Item::Bool(true),
            Item::Num(-0.5),
            Item::Date(1e12),
            Item::Str(vec![0xD800, 65]),
            Item::Bytes(vec![1, 2]),
            Item::List(vec![]),
        ]);
        let b = it.to_bytes();
        assert_eq!(Item::decode(&b), Some(it.clone()));
        let mut s = Vec::new();
        frame(&it, &mut s);
        frame(&Item::Num(3.0), &mut s);
        let mut st = Stream::default();
        let mut got = Vec::new();
        for c in chunks(&s, 3) {
            got.extend(st.push(c).unwrap());
        }
        assert_eq!(got, vec![it, Item::Num(3.0)]);
        assert_eq!(st.pending(), 0);
    }

    #[test]
    fn hostile_input() {
        // NaN, etiqueta desconocida, longitudes imposibles, bytes sobrantes, profundidad.
        let mut nan = vec![NUM];
        nan.extend_from_slice(&f64::NAN.to_bits().to_le_bytes());
        assert_eq!(Item::decode(&nan), None);
        assert_eq!(Item::decode(&[99]), None);
        assert_eq!(Item::decode(&[LIST, 0xff, 0xff, 0xff, 0xff]), None);
        assert_eq!(Item::decode(&[STR, 0xff, 0xff, 0xff, 0x7f]), None);
        assert_eq!(Item::decode(&[NULL, NULL]), None);
        let mut deep = Vec::new();
        for _ in 0..200 {
            deep.extend_from_slice(&[LIST, 1, 0, 0, 0]);
        }
        deep.push(NULL);
        assert_eq!(Item::decode(&deep), None);
        let mut st = Stream::default();
        assert!(st.push(&u32::MAX.to_le_bytes()).is_err());
        assert!(st.push(&[1, 0, 0, 0, 99]).is_err());
    }
}
