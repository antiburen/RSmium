//! Claves, rangos y rutas de claves de IndexedDB, con la comparacion del estandar.

use crate::tlv::Item;
use std::cmp::Ordering;

/// Bytes maximos de una clave (como en Chrome, algo mas de 1 MiB lanza `DataError`).
pub const MAX_KEY_BYTES: usize = 1 << 20;
/// Bytes maximos de un nombre (base de datos, almacen, indice) o de una ruta de claves.
pub const MAX_NAME: usize = 1 << 16;
/// Partes de una ruta de claves de tipo array.
pub const MAX_PATH_PARTS: usize = 1024;

/// Clave de IndexedDB. El orden es el del estandar: numero < fecha < cadena < binario < array.
#[derive(Clone, Debug)]
pub enum Key {
    Number(f64),
    Date(f64),
    String(Vec<u16>),
    Binary(Vec<u8>),
    Array(Vec<Key>),
}

impl Key {
    fn rank(&self) -> u8 {
        match self {
            Key::Number(_) => 0,
            Key::Date(_) => 1,
            Key::String(_) => 2,
            Key::Binary(_) => 3,
            Key::Array(_) => 4,
        }
    }

    pub fn str(s: &str) -> Key {
        Key::String(s.encode_utf16().collect())
    }

    /// Bytes que cuenta la cuota.
    pub fn size(&self) -> usize {
        match self {
            Key::Number(_) | Key::Date(_) => 8,
            Key::String(s) => s.len() * 2,
            Key::Binary(b) => b.len(),
            Key::Array(a) => 8 + a.iter().map(Key::size).sum::<usize>(),
        }
    }

    pub fn to_item(&self) -> Item {
        match self {
            Key::Number(n) => Item::Num(*n),
            Key::Date(n) => Item::Date(*n),
            Key::String(s) => Item::Str(s.clone()),
            Key::Binary(b) => Item::Bytes(b.clone()),
            Key::Array(a) => Item::List(a.iter().map(Key::to_item).collect()),
        }
    }

    /// Clave de un elemento del mensaje; `None` si no es una clave valida.
    pub fn from_item(it: &Item) -> Option<Key> {
        let k = Key::from_item_inner(it)?;
        (k.size() <= MAX_KEY_BYTES).then_some(k)
    }

    fn from_item_inner(it: &Item) -> Option<Key> {
        Some(match it {
            Item::Num(n) if !n.is_nan() => Key::Number(if *n == 0.0 { 0.0 } else { *n }),
            Item::Date(n) if n.is_finite() => Key::Date(if *n == 0.0 { 0.0 } else { *n }),
            Item::Str(s) => Key::String(s.clone()),
            Item::Bytes(b) => Key::Binary(b.clone()),
            Item::List(l) => Key::Array(l.iter().map(Key::from_item_inner).collect::<Option<Vec<_>>>()?),
            _ => return None,
        })
    }
}

impl PartialEq for Key {
    fn eq(&self, other: &Key) -> bool {
        self.cmp(other) == Ordering::Equal
    }
}
impl Eq for Key {}
impl PartialOrd for Key {
    fn partial_cmp(&self, other: &Key) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}
impl Ord for Key {
    fn cmp(&self, other: &Key) -> Ordering {
        match (self, other) {
            (Key::Number(a), Key::Number(b)) | (Key::Date(a), Key::Date(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
            (Key::String(a), Key::String(b)) => a.cmp(b),
            (Key::Binary(a), Key::Binary(b)) => a.cmp(b),
            (Key::Array(a), Key::Array(b)) => {
                for (x, y) in a.iter().zip(b) {
                    let c = x.cmp(y);
                    if c != Ordering::Equal {
                        return c;
                    }
                }
                a.len().cmp(&b.len())
            }
            _ => self.rank().cmp(&other.rank()),
        }
    }
}

/// Rango de claves. Sin limites, abarca todo.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Range {
    pub lower: Option<Key>,
    pub upper: Option<Key>,
    pub lower_open: bool,
    pub upper_open: bool,
}

impl Range {
    pub fn only(k: Key) -> Range {
        Range { lower: Some(k.clone()), upper: Some(k), lower_open: false, upper_open: false }
    }

    pub fn contains(&self, k: &Key) -> bool {
        if let Some(l) = &self.lower {
            match k.cmp(l) {
                Ordering::Less => return false,
                Ordering::Equal if self.lower_open => return false,
                _ => {}
            }
        }
        if let Some(u) = &self.upper {
            match k.cmp(u) {
                Ordering::Greater => return false,
                Ordering::Equal if self.upper_open => return false,
                _ => {}
            }
        }
        true
    }

    /// Limites para `BTreeMap::range`.
    pub fn bounds(&self) -> (std::ops::Bound<&Key>, std::ops::Bound<&Key>) {
        use std::ops::Bound::*;
        let lo = match &self.lower {
            None => Unbounded,
            Some(k) if self.lower_open => Excluded(k),
            Some(k) => Included(k),
        };
        let hi = match &self.upper {
            None => Unbounded,
            Some(k) if self.upper_open => Excluded(k),
            Some(k) => Included(k),
        };
        (lo, hi)
    }

    /// Un rango con limites cruzados no contiene nada (`BTreeMap::range` entraria en panico).
    pub fn is_empty(&self) -> bool {
        match (&self.lower, &self.upper) {
            (Some(l), Some(u)) => match l.cmp(u) {
                Ordering::Greater => true,
                Ordering::Equal => self.lower_open || self.upper_open,
                Ordering::Less => false,
            },
            _ => false,
        }
    }

    /// `[inferior, superior, inferior abierto, superior abierto]`.
    pub fn to_item(&self) -> Item {
        let k = |x: &Option<Key>| x.as_ref().map_or(Item::Null, Key::to_item);
        Item::List(vec![k(&self.lower), k(&self.upper), Item::Bool(self.lower_open), Item::Bool(self.upper_open)])
    }

    pub fn from_item(it: &Item) -> Option<Range> {
        let l = it.list()?;
        if l.len() != 4 {
            return None;
        }
        let k = |x: &Item| if x.is_nullish() { Some(None) } else { Key::from_item(x).map(Some) };
        Some(Range { lower: k(&l[0])?, upper: k(&l[1])?, lower_open: l[2].bool()?, upper_open: l[3].bool()? })
    }
}

/// Ruta de claves: una cadena (identificadores separados por puntos, o vacia) o varias.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeyPath {
    String(Vec<u16>),
    Array(Vec<Vec<u16>>),
}

impl KeyPath {
    pub fn to_item(&self) -> Item {
        match self {
            KeyPath::String(s) => Item::Str(s.clone()),
            KeyPath::Array(a) => Item::List(a.iter().map(|s| Item::Str(s.clone())).collect()),
        }
    }

    /// `Null` es "sin ruta"; lo demas debe ser una ruta valida.
    pub fn from_item(it: &Item) -> Option<Option<KeyPath>> {
        Some(match it {
            Item::Null | Item::Undef => None,
            Item::Str(s) if valid_path(s) => Some(KeyPath::String(s.clone())),
            Item::List(l) if !l.is_empty() && l.len() <= MAX_PATH_PARTS => {
                let mut v = Vec::with_capacity(l.len());
                for x in l {
                    let s = x.as_str()?;
                    if !valid_path(s) {
                        return None;
                    }
                    v.push(s.to_vec());
                }
                Some(KeyPath::Array(v))
            }
            _ => return None,
        })
    }

    /// Identificadores de una ruta de cadena (vacio para la ruta vacia).
    pub fn parts(s: &[u16]) -> Vec<&[u16]> {
        if s.is_empty() { Vec::new() } else { s.split(|&c| c == u16::from(b'.')).collect() }
    }
}

/// Ruta de cadena valida: vacia o identificadores de JavaScript separados por puntos. La
/// comprobacion exacta de los identificadores la hace el renderer con las tablas Unicode del
/// motor de JavaScript; aqui basta con rechazar lo que no puede serlo.
pub fn valid_path(s: &[u16]) -> bool {
    if s.len() * 2 > MAX_NAME {
        return false;
    }
    if s.is_empty() {
        return true;
    }
    KeyPath::parts(s).iter().all(|p| {
        !p.is_empty()
            && !p[0].is_ascii_digit_u16()
            && p.iter().all(|&c| c > 0x7f || (c as u8).is_ascii_alphanumeric() || c == u16::from(b'$') || c == u16::from(b'_'))
    })
}

trait Digit {
    fn is_ascii_digit_u16(&self) -> bool;
}
impl Digit for u16 {
    fn is_ascii_digit_u16(&self) -> bool {
        (u16::from(b'0')..=u16::from(b'9')).contains(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn standard_order() {
        let mut v = vec![
            Key::Array(vec![]),
            Key::Binary(vec![1]),
            Key::str("b"),
            Key::Date(5.0),
            Key::Number(f64::INFINITY),
            Key::Number(-1.0),
            Key::Array(vec![Key::Number(1.0)]),
            Key::Binary(vec![]),
            Key::str(""),
            Key::Number(f64::NEG_INFINITY),
        ];
        v.sort();
        let ranks: Vec<u8> = v.iter().map(Key::rank).collect();
        assert_eq!(ranks, vec![0, 0, 0, 1, 2, 2, 3, 3, 4, 4]);
        assert_eq!(v[0], Key::Number(f64::NEG_INFINITY));
        assert!(Key::Number(-0.0) == Key::Number(0.0));
        assert!(Key::Array(vec![Key::Number(1.0)]) < Key::Array(vec![Key::Number(1.0), Key::Number(0.0)]));
    }

    #[test]
    fn ranges_and_items() {
        let r = Range { lower: Some(Key::Number(1.0)), upper: Some(Key::Number(3.0)), lower_open: true, upper_open: false };
        assert!(!r.contains(&Key::Number(1.0)) && r.contains(&Key::Number(3.0)) && !r.contains(&Key::str("a")));
        assert_eq!(Range::from_item(&r.to_item()), Some(r));
        assert!(Range { lower: Some(Key::Number(2.0)), upper: Some(Key::Number(1.0)), ..Range::default() }.is_empty());
        assert_eq!(Key::from_item(&Item::Num(f64::NAN)), None);
        assert_eq!(Key::from_item(&Item::List(vec![Item::Null])), None);
        let k = Key::Array(vec![Key::Date(1.0), Key::Binary(vec![9])]);
        assert_eq!(Key::from_item(&k.to_item()), Some(k));
        assert_eq!(KeyPath::from_item(&Item::str("a.b")), Some(Some(KeyPath::String("a.b".encode_utf16().collect()))));
        assert_eq!(KeyPath::from_item(&Item::str("a..b")), None);
        assert_eq!(KeyPath::from_item(&Item::str("1a")), None);
        assert_eq!(KeyPath::from_item(&Item::List(vec![])), None);
    }
}
