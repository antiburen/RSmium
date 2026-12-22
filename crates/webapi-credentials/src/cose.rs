//! Lo justo de CBOR (RFC 8949) y COSE (RFC 9052) para sacar de los datos del autenticador la
//! clave publica de una credencial nueva y darla como SubjectPublicKeyInfo. La entrada viene de
//! un dispositivo externo: todo acotado y sin panicos.

/// Anidamiento maximo que se recorre.
const MAX_DEPTH: u32 = 8;
/// Elementos maximos de una clave.
const MAX_ENTRIES: u64 = 32;
/// Marca de los datos del autenticador: traen la credencial.
const HAS_CREDENTIAL: u8 = 0x40;

pub const ES256: i32 = -7;
pub const EDDSA: i32 = -8;
pub const RS256: i32 = -257;

/// Clave publica de una credencial.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicKey {
    /// Algoritmo COSE.
    pub alg: i32,
    /// SubjectPublicKeyInfo en DER, para los algoritmos que se conocen.
    pub spki: Option<Vec<u8>>,
}

struct Reader<'a> {
    data: &'a [u8],
}

enum Item<'a> {
    Int(i64),
    Bytes(&'a [u8]),
    Other,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if n > self.data.len() {
            return None;
        }
        let (head, rest) = self.data.split_at(n);
        self.data = rest;
        Some(head)
    }

    /// Tipo mayor y argumento (sin longitudes indefinidas, que CTAP2 no permite).
    fn head(&mut self) -> Option<(u8, u64)> {
        let first = self.take(1)?[0];
        let (major, info) = (first >> 5, first & 0x1F);
        let value = match info {
            0..=23 => u64::from(info),
            24..=27 => self.take(1 << (info - 24))?.iter().fold(0u64, |v, &b| (v << 8) | u64::from(b)),
            _ => return None,
        };
        Some((major, value))
    }

    fn item(&mut self, depth: u32) -> Option<Item<'a>> {
        if depth > MAX_DEPTH {
            return None;
        }
        let (major, value) = self.head()?;
        Some(match major {
            0 => Item::Int(i64::try_from(value).ok()?),
            1 => Item::Int(-1 - i64::try_from(value).ok()?),
            2 => Item::Bytes(self.take(usize::try_from(value).ok()?)?),
            3 => {
                self.take(usize::try_from(value).ok()?)?;
                Item::Other
            }
            4 | 5 => {
                // Cada elemento ocupa al menos un byte: no hay listas mas largas que la entrada.
                let count = value.checked_mul(if major == 5 { 2 } else { 1 })?;
                if count > self.data.len() as u64 {
                    return None;
                }
                for _ in 0..count {
                    self.item(depth + 1)?;
                }
                Item::Other
            }
            6 => {
                self.item(depth + 1)?;
                Item::Other
            }
            _ => Item::Other,
        })
    }
}

/// Un entero en DER (sin signo).
fn integer(value: &[u8]) -> Vec<u8> {
    let start = value.iter().position(|&b| b != 0).unwrap_or(value.len().saturating_sub(1));
    let mut body = value.get(start..).unwrap_or(&[]).to_vec();
    if body.first().is_none_or(|&b| b & 0x80 != 0) {
        body.insert(0, 0);
    }
    der(0x02, &body)
}

fn der(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut out = vec![tag];
    let len = body.len();
    if len < 0x80 {
        out.push(len as u8);
    } else {
        let bytes = len.to_be_bytes();
        let skip = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len() - 1);
        out.push(0x80 | (bytes.len() - skip) as u8);
        out.extend_from_slice(&bytes[skip..]);
    }
    out.extend_from_slice(body);
    out
}

fn spki(algorithm: &[u8], key: &[u8]) -> Vec<u8> {
    let mut bits = vec![0];
    bits.extend_from_slice(key);
    let mut body = der(0x30, algorithm);
    body.extend_from_slice(&der(0x03, &bits));
    der(0x30, &body)
}

/// `id-ecPublicKey` sobre P-256.
const EC_P256: &[u8] = &[0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07];
/// `rsaEncryption` con parametros nulos.
const RSA: &[u8] = &[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01, 0x05, 0x00];
const ED25519: &[u8] = &[0x06, 0x03, 0x2B, 0x65, 0x70];

/// Una clave `COSE_Key` al principio de `data` (lo que sigue son extensiones).
fn cose_key(data: &[u8]) -> Option<PublicKey> {
    let mut r = Reader { data };
    let (major, count) = r.head()?;
    if major != 5 || count > MAX_ENTRIES {
        return None;
    }
    let (mut kty, mut alg, mut first, mut second, mut third) = (None, None, None, None, None);
    for _ in 0..count {
        let key = r.item(0)?;
        let value = r.item(0)?;
        let Item::Int(key) = key else { continue };
        match (key, value) {
            (1, Item::Int(v)) => kty = Some(v),
            (3, Item::Int(v)) => alg = Some(i32::try_from(v).ok()?),
            (-1, v) => first = Some(v),
            (-2, v) => second = Some(v),
            (-3, v) => third = Some(v),
            _ => {}
        }
    }
    let alg = alg?;
    let der = match (alg, kty, first, second, third) {
        (ES256, Some(2), Some(Item::Int(1)), Some(Item::Bytes(x)), Some(Item::Bytes(y))) if x.len() == 32 && y.len() == 32 => {
            let mut point = vec![4];
            point.extend_from_slice(x);
            point.extend_from_slice(y);
            Some(spki(EC_P256, &point))
        }
        (RS256, Some(3), Some(Item::Bytes(n)), Some(Item::Bytes(e)), _) if !n.is_empty() && !e.is_empty() => {
            let mut body = integer(n);
            body.extend_from_slice(&integer(e));
            Some(spki(RSA, &der(0x30, &body)))
        }
        (EDDSA, Some(1), Some(Item::Int(6)), Some(Item::Bytes(x)), _) if x.len() == 32 => Some(spki(ED25519, x)),
        _ => None,
    };
    Some(PublicKey { alg, spki: der })
}

/// La clave de la credencial que trae `authenticatorData`.
pub fn public_key(authenticator_data: &[u8]) -> Option<PublicKey> {
    // rpIdHash (32), marcas (1), contador (4), AAGUID (16), longitud del id (2), id y clave.
    let flags = *authenticator_data.get(32)?;
    if flags & HAS_CREDENTIAL == 0 {
        return None;
    }
    let len = authenticator_data.get(53..55)?;
    let start = 55 + usize::from(u16::from_be_bytes([len[0], len[1]]));
    cose_key(authenticator_data.get(start..)?)
}

#[cfg(test)]
mod tests;
