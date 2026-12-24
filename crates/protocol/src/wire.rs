//! Codificacion binaria primitiva: little-endian, longitudes `u32`, sin reservas dictadas
//! por la entrada (toda longitud se compara con los bytes que quedan antes de reservar).

use std::fmt;

/// Longitud maxima de una cadena (bytes UTF-8). Los mensajes concretos aplican limites menores.
pub const MAX_STRING: usize = 4 << 20;
/// Longitud maxima de un bloque de bytes.
pub const MAX_BYTES: usize = 64 << 20;
/// Elementos maximos de una lista.
pub const MAX_LIST: usize = 4096;

/// Error de decodificacion. Cualquier error invalida el mensaje entero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Faltan bytes.
    Truncated,
    /// Sobran bytes al final del mensaje.
    TrailingBytes,
    /// Version de protocolo distinta.
    Version(u16),
    /// Etiqueta de mensaje o de variante desconocida.
    BadTag(&'static str, u32),
    /// Cadena con UTF-8 invalido.
    InvalidUtf8,
    /// Longitud por encima de un limite.
    TooLong(&'static str),
    /// Valor fuera de rango o incoherente.
    BadValue(&'static str),
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DecodeError::Truncated => write!(f, "mensaje truncado"),
            DecodeError::TrailingBytes => write!(f, "bytes sobrantes"),
            DecodeError::Version(v) => write!(f, "version de protocolo {v} no admitida"),
            DecodeError::BadTag(w, t) => write!(f, "etiqueta {t} desconocida en {w}"),
            DecodeError::InvalidUtf8 => write!(f, "UTF-8 invalido"),
            DecodeError::TooLong(w) => write!(f, "{w} demasiado largo"),
            DecodeError::BadValue(w) => write!(f, "valor invalido: {w}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Escritor de mensajes.
#[derive(Default)]
pub struct Writer {
    pub buf: Vec<u8>,
}

impl Writer {
    pub fn new() -> Writer {
        Writer { buf: Vec::with_capacity(64) }
    }
    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }
    /// Longitud: se satura (el receptor la rechazara por sus limites).
    pub fn len(&mut self, n: usize) {
        self.u32(u32::try_from(n).unwrap_or(u32::MAX));
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.len(b.len());
        self.buf.extend_from_slice(b);
    }
}

/// Lector que valida cada acceso.
pub struct Reader<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    pub fn new(data: &'a [u8]) -> Reader<'a> {
        Reader { data, pos: 0 }
    }
    pub fn remaining(&self) -> usize {
        self.data.len() - self.pos
    }
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], DecodeError> {
        if n > self.remaining() {
            return Err(DecodeError::Truncated);
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Result<u8, DecodeError> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Result<u16, DecodeError> {
        let b = self.take(2)?;
        Ok(u16::from_le_bytes([b[0], b[1]]))
    }
    pub fn u32(&mut self) -> Result<u32, DecodeError> {
        let b = self.take(4)?;
        Ok(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    pub fn u64(&mut self) -> Result<u64, DecodeError> {
        let b = self.take(8)?;
        let mut a = [0u8; 8];
        a.copy_from_slice(b);
        Ok(u64::from_le_bytes(a))
    }
    /// Longitud declarada, comprobada contra `max` y contra los bytes restantes
    /// (`min_item` bytes por elemento como minimo).
    pub fn len(&mut self, max: usize, min_item: usize, what: &'static str) -> Result<usize, DecodeError> {
        let n = self.u32()? as usize;
        if n > max {
            return Err(DecodeError::TooLong(what));
        }
        if n.saturating_mul(min_item.max(1)) > self.remaining() {
            return Err(DecodeError::Truncated);
        }
        Ok(n)
    }
    pub fn finish(&self) -> Result<(), DecodeError> {
        if self.remaining() != 0 { Err(DecodeError::TrailingBytes) } else { Ok(()) }
    }
}

/// Tipo serializable.
pub trait Wire: Sized {
    fn put(&self, w: &mut Writer);
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError>;
    /// Bytes minimos que ocupa en el cable (para acotar listas).
    const MIN_SIZE: usize = 1;
}

impl Wire for u8 {
    fn put(&self, w: &mut Writer) {
        w.u8(*self)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u8()
    }
}

impl Wire for u16 {
    const MIN_SIZE: usize = 2;
    fn put(&self, w: &mut Writer) {
        w.u16(*self)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u16()
    }
}

impl Wire for u32 {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.u32(*self)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u32()
    }
}

impl Wire for u64 {
    const MIN_SIZE: usize = 8;
    fn put(&self, w: &mut Writer) {
        w.u64(*self)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        r.u64()
    }
}

impl Wire for i32 {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.u32(*self as u32)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(r.u32()? as i32)
    }
}

impl Wire for i64 {
    const MIN_SIZE: usize = 8;
    fn put(&self, w: &mut Writer) {
        w.u64(*self as u64)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok(r.u64()? as i64)
    }
}

/// Solo valores finitos.
impl Wire for f32 {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.u32(self.to_bits())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let v = f32::from_bits(r.u32()?);
        if !v.is_finite() {
            return Err(DecodeError::BadValue("numero no finito"));
        }
        Ok(v)
    }
}

/// Solo valores finitos.
impl Wire for f64 {
    const MIN_SIZE: usize = 8;
    fn put(&self, w: &mut Writer) {
        w.u64(self.to_bits())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let v = f64::from_bits(r.u64()?);
        if !v.is_finite() {
            return Err(DecodeError::BadValue("numero no finito"));
        }
        Ok(v)
    }
}

/// Solo 0 o 1.
impl Wire for bool {
    fn put(&self, w: &mut Writer) {
        w.u8(u8::from(*self))
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(DecodeError::BadValue("booleano")),
        }
    }
}

impl Wire for String {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.bytes(self.as_bytes())
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = r.len(MAX_STRING, 1, "cadena")?;
        let b = r.take(n)?;
        std::str::from_utf8(b).map(str::to_owned).map_err(|_| DecodeError::InvalidUtf8)
    }
}

/// Bloque de bytes opaco.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct Bytes(pub Vec<u8>);

impl fmt::Debug for Bytes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Bytes({})", self.0.len())
    }
}

impl Wire for Bytes {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.bytes(&self.0)
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = r.len(MAX_BYTES, 1, "bytes")?;
        Ok(Bytes(r.take(n)?.to_vec()))
    }
}

impl<T: Wire> Wire for Option<T> {
    fn put(&self, w: &mut Writer) {
        match self {
            None => w.u8(0),
            Some(v) => {
                w.u8(1);
                v.put(w);
            }
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        match r.u8()? {
            0 => Ok(None),
            1 => Ok(Some(T::get(r)?)),
            _ => Err(DecodeError::BadValue("opcion")),
        }
    }
}

/// Para que un mensaje grande no agrande a todos los demas.
impl<T: Wire> Wire for Box<T> {
    const MIN_SIZE: usize = T::MIN_SIZE;
    fn put(&self, w: &mut Writer) {
        (**self).put(w);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        T::get(r).map(Box::new)
    }
}

impl<T: Wire> Wire for Vec<T> {
    const MIN_SIZE: usize = 4;
    fn put(&self, w: &mut Writer) {
        w.len(self.len());
        for v in self {
            v.put(w);
        }
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        let n = r.len(MAX_LIST, T::MIN_SIZE, "lista")?;
        let mut v = Vec::with_capacity(n.min(256));
        for _ in 0..n {
            v.push(T::get(r)?);
        }
        Ok(v)
    }
}

impl<A: Wire, B: Wire> Wire for (A, B) {
    const MIN_SIZE: usize = A::MIN_SIZE + B::MIN_SIZE;
    fn put(&self, w: &mut Writer) {
        self.0.put(w);
        self.1.put(w);
    }
    fn get(r: &mut Reader<'_>) -> Result<Self, DecodeError> {
        Ok((A::get(r)?, B::get(r)?))
    }
}

/// Estructura con campos serializados en orden.
#[macro_export]
#[doc(hidden)]
macro_rules! wire_struct {
    ($(#[$m:meta])* pub struct $name:ident { $($(#[$fm:meta])* pub $f:ident : $t:ty),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq)]
        pub struct $name { $($(#[$fm])* pub $f: $t),* }
        impl $crate::wire::Wire for $name {
            fn put(&self, w: &mut $crate::wire::Writer) { $(self.$f.put(w);)* let _ = w; }
            fn get(r: &mut $crate::wire::Reader<'_>) -> Result<Self, $crate::wire::DecodeError> {
                let _ = &r;
                Ok($name { $($f: <$t as $crate::wire::Wire>::get(r)?),* })
            }
        }
    };
}

/// Enumeracion sin datos con etiqueta `u8`.
#[macro_export]
#[doc(hidden)]
macro_rules! wire_unit_enum {
    ($(#[$m:meta])* pub enum $name:ident { $($(#[$vm:meta])* $var:ident = $tag:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vm])* $var),* }
        impl $crate::wire::Wire for $name {
            fn put(&self, w: &mut $crate::wire::Writer) {
                w.u8(match self { $($name::$var => $tag),* });
            }
            fn get(r: &mut $crate::wire::Reader<'_>) -> Result<Self, $crate::wire::DecodeError> {
                match r.u8()? {
                    $($tag => Ok($name::$var),)*
                    t => Err($crate::wire::DecodeError::BadTag(stringify!($name), t as u32)),
                }
            }
        }
    };
}

/// Enumeracion con variantes de campos con nombre y etiqueta `u16`.
#[macro_export]
#[doc(hidden)]
macro_rules! wire_enum {
    ($(#[$m:meta])* pub enum $name:ident { $($(#[$vm:meta])* $var:ident = $tag:literal { $($(#[$fm:meta])* $f:ident : $t:ty),* $(,)? }),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq)]
        pub enum $name { $($(#[$vm])* $var { $($(#[$fm])* $f: $t),* }),* }
        impl $crate::wire::Wire for $name {
            const MIN_SIZE: usize = 2;
            fn put(&self, w: &mut $crate::wire::Writer) {
                match self {
                    $($name::$var { $($f),* } => { w.u16($tag); $($f.put(w);)* })*
                }
            }
            fn get(r: &mut $crate::wire::Reader<'_>) -> Result<Self, $crate::wire::DecodeError> {
                match r.u16()? {
                    $($tag => Ok($name::$var { $($f: <$t as $crate::wire::Wire>::get(r)?),* }),)*
                    t => Err($crate::wire::DecodeError::BadTag(stringify!($name), t as u32)),
                }
            }
        }
        impl $name {
            /// Nombre de la variante (diagnostico).
            pub fn name(&self) -> &'static str {
                match self { $($name::$var { .. } => stringify!($var)),* }
            }

            /// Nombre de la variante con esa etiqueta.
            pub fn name_of(tag: u16) -> Option<&'static str> {
                match tag {
                    $($tag => Some(stringify!($var)),)*
                    _ => None,
                }
            }
        }
    };
}
