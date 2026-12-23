//! Cadenas JS: unidades UTF-16 con almacenamiento Latin1 cuando es posible.
//! Invariante: una cadena `U16` contiene al menos una unidad mayor que 0xFF.

use crate::value::StrId;
use std::rc::Rc;

const INLINE: usize = 22;

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-js
pub enum Str {
    Inline(u8, [u8; INLINE]),
    L1(Rc<[u8]>),
    U16(Rc<[u16]>),
    /// Concatenacion pendiente; solo existe dentro del heap.
    Rope(StrId, StrId, u32, bool),
}

#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-js
pub enum View<'a> {
    L1(&'a [u8]),
    U16(&'a [u16]),
}

impl Str {
    pub const EMPTY: Str = Str::Inline(0, [0; INLINE]);

    pub fn from_l1(b: &[u8]) -> Str {
        if b.len() <= INLINE {
            let mut a = [0; INLINE];
            a[..b.len()].copy_from_slice(b);
            Str::Inline(b.len() as u8, a)
        } else {
            Str::L1(b.into())
        }
    }
    /// Concatenacion que cabe en la propia celda.
    pub fn join_inline(a: &Str, b: &Str) -> Option<Str> {
        let (View::L1(x), View::L1(y)) = (a.view(), b.view()) else { return None };
        let n = x.len() + y.len();
        if n > INLINE {
            return None;
        }
        let mut out = [0; INLINE];
        out[..x.len()].copy_from_slice(x);
        out[x.len()..n].copy_from_slice(y);
        Some(Str::Inline(n as u8, out))
    }
    /// Entero en decimal.
    pub fn from_int(n: i64) -> Str {
        let mut out = [0; INLINE];
        let mut i = INLINE;
        let mut x = n.unsigned_abs();
        loop {
            i -= 1;
            out[i] = b'0' + (x % 10) as u8;
            x /= 10;
            if x == 0 {
                break;
            }
        }
        if n < 0 {
            i -= 1;
            out[i] = b'-';
        }
        out.copy_within(i.., 0);
        let len = INLINE - i;
        out[len..].fill(0);
        Str::Inline(len as u8, out)
    }
    pub fn from_u16(u: &[u16]) -> Str {
        if u.iter().all(|&c| c < 256) {
            if u.len() <= INLINE {
                let mut a = [0; INLINE];
                for (d, s) in a.iter_mut().zip(u) {
                    *d = *s as u8;
                }
                return Str::Inline(u.len() as u8, a);
            }
            return Str::L1(u.iter().map(|&c| c as u8).collect());
        }
        Str::U16(u.into())
    }
    pub fn from_utf8(s: &str) -> Str {
        if s.is_ascii() {
            return Str::from_l1(s.as_bytes());
        }
        let mut b = StrBuf::with_capacity(s.len());
        for c in s.chars() {
            b.push_char(c as u32);
        }
        b.finish()
    }
    pub fn len(&self) -> usize {
        match self {
            Str::Inline(n, _) => *n as usize,
            Str::L1(b) => b.len(),
            Str::U16(b) => b.len(),
            Str::Rope(_, _, n, _) => *n as usize,
        }
    }
    #[inline]
    pub fn view(&self) -> View<'_> {
        match self {
            Str::Inline(n, b) => View::L1(&b[..(*n as usize).min(INLINE)]),
            Str::L1(b) => View::L1(b),
            Str::U16(b) => View::U16(b),
            Str::Rope(..) => View::L1(&[]),
        }
    }
    #[inline]
    pub fn at(&self, i: usize) -> Option<u16> {
        self.view().at(i)
    }
    pub fn sub(&self, a: usize, b: usize) -> Str {
        if a == 0 && b == self.len() {
            return self.clone();
        }
        match self.view() {
            View::L1(s) => Str::from_l1(&s[a..b]),
            View::U16(s) => Str::from_u16(&s[a..b]),
        }
    }
    /// Bytes fuera de la celda del heap.
    pub fn ext_bytes(&self) -> usize {
        match self {
            Str::L1(b) => b.len() + 16,
            Str::U16(b) => b.len() * 2 + 16,
            _ => 0,
        }
    }
    pub fn eq_ascii(&self, s: &str) -> bool {
        matches!(self.view(), View::L1(b) if b == s.as_bytes())
    }
    pub fn to_units(&self) -> Vec<u16> {
        self.view().to_units()
    }
}
impl std::fmt::Display for Str {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.view().to_utf8())
    }
}
impl PartialEq for Str {
    fn eq(&self, o: &Str) -> bool {
        self.view() == o.view()
    }
}

impl PartialEq for View<'_> {
    fn eq(&self, o: &Self) -> bool {
        match (self, o) {
            (View::L1(a), View::L1(b)) => a == b,
            (View::U16(a), View::U16(b)) => a == b,
            _ => false,
        }
    }
}

impl<'a> View<'a> {
    #[inline]
    pub fn len(self) -> usize {
        match self {
            View::L1(b) => b.len(),
            View::U16(b) => b.len(),
        }
    }
    #[inline]
    pub fn at(self, i: usize) -> Option<u16> {
        match self {
            View::L1(b) => b.get(i).map(|&c| c as u16),
            View::U16(b) => b.get(i).copied(),
        }
    }
    pub fn slice(self, a: usize, b: usize) -> View<'a> {
        match self {
            View::L1(s) => View::L1(&s[a..b]),
            View::U16(s) => View::U16(&s[a..b]),
        }
    }
    pub fn iter(self) -> impl Iterator<Item = u16> + 'a {
        (0..self.len()).map(move |i| self.at(i).unwrap_or(0))
    }
    /// Punto de codigo en `i` y unidades que ocupa (los surrogates sueltos valen por si mismos).
    pub fn code_point(self, i: usize) -> Option<(u32, usize)> {
        let a = self.at(i)? as u32;
        if (0xD800..0xDC00).contains(&a)
            && let Some(b) = self.at(i + 1)
            && (0xDC00..0xE000).contains(&b)
        {
            return Some((0x10000 + ((a - 0xD800) << 10) + (b as u32 - 0xDC00), 2));
        }
        Some((a, 1))
    }
    pub fn to_units(self) -> Vec<u16> {
        match self {
            View::L1(b) => b.iter().map(|&c| c as u16).collect(),
            View::U16(b) => b.to_vec(),
        }
    }
    pub fn to_utf8(self) -> String {
        match self {
            View::L1(b) => match std::str::from_utf8(b) {
                // En ASCII (lo comun) los bytes valen tal cual: una copia.
                Ok(s) if b.is_ascii() => s.to_owned(),
                _ => b.iter().map(|&c| c as char).collect(),
            },
            View::U16(b) => String::from_utf16_lossy(b),
        }
    }
    pub fn find(self, pat: View<'_>, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), pat.len());
        if m == 0 {
            return (from <= n).then_some(from);
        }
        if m > n || from > n - m {
            return None;
        }
        match (self, pat) {
            (View::L1(h), View::L1(p)) => find_in(h, p, from),
            (View::U16(h), View::U16(p)) => find_in(h, p, from),
            (View::U16(h), View::L1(p)) => {
                let p: Vec<u16> = p.iter().map(|&c| c as u16).collect();
                find_in(h, &p, from)
            }
            (View::L1(_), View::U16(_)) => None,
        }
    }
    pub fn rfind(self, pat: View<'_>, from: usize) -> Option<usize> {
        let (n, m) = (self.len(), pat.len());
        if m > n {
            return None;
        }
        (0..=from.min(n - m)).rev().find(|&i| self.matches_at(pat, i))
    }
    pub fn matches_at(self, pat: View<'_>, i: usize) -> bool {
        if i + pat.len() > self.len() {
            return false;
        }
        match (self, pat) {
            (View::L1(h), View::L1(p)) => &h[i..i + p.len()] == p,
            (View::U16(h), View::U16(p)) => &h[i..i + p.len()] == p,
            _ => (0..pat.len()).all(|k| self.at(i + k) == pat.at(k)),
        }
    }
    pub fn cmp(self, o: View<'_>) -> std::cmp::Ordering {
        match (self, o) {
            (View::L1(a), View::L1(b)) => a.cmp(b),
            (View::U16(a), View::U16(b)) => a.cmp(b),
            _ => self.iter().cmp(o.iter()),
        }
    }
}

/// Busqueda con tabla de saltos (Horspool) para patrones largos: evita el caso
/// cuadratico trivial en entradas normales.
fn find_in<T: Copy + PartialEq + Into<u32>>(h: &[T], p: &[T], from: usize) -> Option<usize> {
    let (n, m) = (h.len(), p.len());
    let first = p[0];
    if m < 8 || n - from < 64 {
        let mut i = from;
        while i + m <= n {
            let k = h[i..=n - m].iter().position(|&c| c == first)?;
            i += k;
            if h[i..i + m] == *p {
                return Some(i);
            }
            i += 1;
        }
        return None;
    }
    let mut skip = [m; 256];
    for (i, &c) in p[..m - 1].iter().enumerate() {
        skip[(c.into() & 255) as usize] = m - 1 - i;
    }
    let mut i = from;
    while i + m <= n {
        if h[i + m - 1] == p[m - 1] && h[i..i + m] == *p {
            return Some(i);
        }
        i += skip[(h[i + m - 1].into() & 255) as usize];
    }
    None
}

/// Constructor incremental de cadenas.
#[doc(hidden)] // interno de rsm-js
pub enum StrBuf {
    L1(Vec<u8>),
    U16(Vec<u16>),
}

impl StrBuf {
    pub fn new() -> StrBuf {
        StrBuf::L1(Vec::new())
    }
    pub fn with_capacity(n: usize) -> StrBuf {
        StrBuf::L1(Vec::with_capacity(n))
    }
    pub fn len(&self) -> usize {
        match self {
            StrBuf::L1(v) => v.len(),
            StrBuf::U16(v) => v.len(),
        }
    }
    fn widen(&mut self) -> &mut Vec<u16> {
        if let StrBuf::L1(v) = self {
            let mut w = Vec::with_capacity(v.capacity());
            w.extend(v.iter().map(|&c| c as u16));
            *self = StrBuf::U16(w);
        }
        match self {
            StrBuf::U16(v) => v,
            StrBuf::L1(_) => unreachable!(),
        }
    }
    #[inline]
    pub fn push(&mut self, u: u16) {
        match self {
            StrBuf::L1(v) if u < 256 => v.push(u as u8),
            StrBuf::U16(v) => v.push(u),
            _ => self.widen().push(u),
        }
    }
    pub fn push_char(&mut self, c: u32) {
        if c >= 0x10000 {
            self.push((0xD800 + ((c - 0x10000) >> 10)) as u16);
            self.push((0xDC00 + ((c - 0x10000) & 0x3FF)) as u16);
        } else {
            self.push(c as u16);
        }
    }
    pub fn push_ascii(&mut self, s: &str) {
        match self {
            StrBuf::L1(v) => v.extend_from_slice(s.as_bytes()),
            StrBuf::U16(v) => v.extend(s.bytes().map(|c| c as u16)),
        }
    }
    pub fn push_view(&mut self, s: View<'_>) {
        match (&mut *self, s) {
            (StrBuf::L1(v), View::L1(b)) => v.extend_from_slice(b),
            (StrBuf::U16(v), View::L1(b)) => v.extend(b.iter().map(|&c| c as u16)),
            (StrBuf::U16(v), View::U16(b)) => v.extend_from_slice(b),
            (StrBuf::L1(_), View::U16(b)) => self.widen().extend_from_slice(b),
        }
    }
    pub fn push_buf(&mut self, b: &StrBuf) {
        match b {
            StrBuf::L1(v) => self.push_view(View::L1(v)),
            StrBuf::U16(v) => self.push_view(View::U16(v)),
        }
    }
    pub fn push_str(&mut self, s: &Str) {
        self.push_view(s.view());
    }
    pub fn finish(self) -> Str {
        match self {
            StrBuf::L1(v) => Str::from_l1(&v),
            StrBuf::U16(v) => Str::from_u16(&v),
        }
    }
}

/// Espacio en blanco o fin de linea segun ECMAScript.
#[doc(hidden)] // interno de rsm-js
pub fn is_space(c: u16) -> bool {
    matches!(c, 9..=13 | 32 | 0xA0 | 0x1680 | 0x2000..=0x200A | 0x2028 | 0x2029 | 0x202F | 0x205F | 0x3000 | 0xFEFF)
}
#[doc(hidden)] // interno de rsm-js
pub fn is_newline(c: u16) -> bool {
    matches!(c, 10 | 13 | 0x2028 | 0x2029)
}
#[doc(hidden)] // interno de rsm-js
pub fn trim(s: &Str, start: bool, end: bool) -> Str {
    let v = s.view();
    let (mut a, mut b) = (0, v.len());
    while start && a < b && v.at(a).is_some_and(is_space) {
        a += 1;
    }
    while end && b > a && v.at(b - 1).is_some_and(is_space) {
        b -= 1;
    }
    s.sub(a, b)
}

impl Default for Str {
    fn default() -> Str {
        Str::EMPTY
    }
}
