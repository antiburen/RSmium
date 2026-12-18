//! Serializacion de una `CryptoKey` para el clonado estructurado (`postMessage`, IndexedDB).
//!
//! Lleva el material (como en una exportacion, aunque la clave no sea `extractable`): quien guarda los
//! bytes debe tratarlos como secretos. Al leer, todo se valida como en una importacion: unos bytes
//! alterados dan `None`, nunca una clave incoherente.

use crate::alg::{Alg, Normalized, Value};
use crate::key::{Key, KeyAlgorithm, KeyType, Material, Usages, curve_name};
use crate::ops::{Format, KeyData, export_op, import_any};
use crate::{Hash, Secret};
use rsm_sys::crypto::keys::Curve;

const VERSION: u8 = 1;
/// Mayor material que se acepta al leer (una clave RSA de 16384 bits en PKCS #8 ronda los 10 KiB).
const MAX_MATERIAL: usize = 32 * 1024;

const HASHES: [Hash; 4] = [Hash::Sha1, Hash::Sha256, Hash::Sha384, Hash::Sha512];
const CURVES: [Curve; 3] = [Curve::P256, Curve::P384, Curve::P521];

fn format_of(key: &Key) -> Format {
    match (&key.material, key.ty) {
        (Material::Secret(_), _) => Format::Raw,
        (Material::RsaPublic(_), _) => Format::Spki,
        (_, KeyType::Public) => Format::Raw,
        _ => Format::Pkcs8,
    }
}

impl Key {
    /// Bytes de la clave para el clonado estructurado. Contienen el material.
    pub fn serialize(&self) -> Option<Vec<u8>> {
        let alg = self.algorithm.alg();
        let (hash, curve, length) = match &self.algorithm {
            KeyAlgorithm::Plain(_) => (None, None, 0),
            KeyAlgorithm::Aes(_, l) => (None, None, *l as u32),
            KeyAlgorithm::Hmac { hash, length } => (Some(*hash), None, *length),
            KeyAlgorithm::Rsa { hash, .. } => (Some(*hash), None, 0),
            KeyAlgorithm::Ec { curve, .. } => (None, Some(*curve), 0),
        };
        let material = match &self.material {
            Material::Secret(b) => Secret(b.clone()),
            _ => match &export_op(format_of(self), self).ok()? {
                KeyData::Bytes(b) => Secret(b.clone()),
                KeyData::Jwk(_) => return None,
            },
        };
        let mut out = vec![
            VERSION,
            Alg::ALL.iter().position(|a| *a == alg)? as u8,
            match self.ty {
                KeyType::Secret => 0,
                KeyType::Public => 1,
                KeyType::Private => 2,
            },
            u8::from(self.extractable),
        ];
        out.extend_from_slice(&self.usages.bits().to_le_bytes());
        out.push(hash.map_or(0, |h| HASHES.iter().position(|x| *x == h).map_or(0, |i| i as u8 + 1)));
        out.push(curve.map_or(0, |c| CURVES.iter().position(|x| *x == c).map_or(0, |i| i as u8 + 1)));
        out.extend_from_slice(&length.to_le_bytes());
        out.extend_from_slice(&(material.0.len() as u32).to_le_bytes());
        out.extend_from_slice(&material.0);
        Some(out)
    }

    /// Lee una clave de [`Key::serialize`], validandola como en una importacion.
    pub fn deserialize(b: &[u8]) -> Option<Key> {
        if b.len() < 16 || b[0] != VERSION {
            return None;
        }
        let alg = *Alg::ALL.get(b[1] as usize)?;
        let ty = match b[2] {
            0 => KeyType::Secret,
            1 => KeyType::Public,
            2 => KeyType::Private,
            _ => return None,
        };
        let extractable = match b[3] {
            0 => false,
            1 => true,
            _ => return None,
        };
        let usages = Usages::from_bits(u16::from_le_bytes([b[4], b[5]]))?;
        let hash = match b[6] {
            0 => None,
            i => Some(*HASHES.get(i as usize - 1)?),
        };
        let curve = match b[7] {
            0 => None,
            i => Some(*CURVES.get(i as usize - 1)?),
        };
        let length = u32::from_le_bytes([b[8], b[9], b[10], b[11]]);
        let n = u32::from_le_bytes([b[12], b[13], b[14], b[15]]) as usize;
        if n > MAX_MATERIAL || b.len() != 16 + n {
            return None;
        }
        let data = KeyData::Bytes(b[16..].to_vec());
        let mut norm = Normalized::new(alg);
        if let Some(h) = hash {
            norm.members.push(("hash", Value::Hash(h)));
        }
        if let Some(c) = curve {
            norm.members.push(("namedCurve", Value::Str(curve_name(c).into())));
        }
        if alg == Alg::Hmac {
            norm.members.push(("length", Value::Num(length)));
        }
        let format = match (alg, ty) {
            (_, KeyType::Secret) => Format::Raw,
            (a, KeyType::Public) if a.is_rsa() => Format::Spki,
            (_, KeyType::Public) => Format::Raw,
            _ => Format::Pkcs8,
        };
        let mut key = import_any(format, &data, &norm, extractable, usages).ok()?;
        if key.ty != ty || key.algorithm.alg() != alg || key.usages != usages {
            return None;
        }
        if let KeyAlgorithm::Aes(_, l) = key.algorithm
            && l as u32 != length
        {
            return None;
        }
        key.extractable = extractable;
        Some(key)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::alg::Op;
    use crate::key::Usage;
    use crate::ops::{Generated, generate_key};

    fn norm(op: Op, name: &str, members: Vec<(&'static str, Value)>) -> Normalized {
        let (alg, _) = crate::alg::dictionary(op, name).unwrap();
        let mut n = Normalized::new(alg);
        n.members = members;
        n
    }

    fn round_trip(k: &Key) {
        let b = k.serialize().unwrap();
        let back = Key::deserialize(&b).unwrap();
        assert_eq!(back.algorithm, k.algorithm);
        assert_eq!((back.ty, back.extractable, back.usages), (k.ty, k.extractable, k.usages));
        assert_eq!(back.serialize().unwrap(), b);
        // Cualquier byte alterado o truncado: o se rechaza o da una clave valida, sin panicos.
        for i in 0..b.len().min(40) {
            let mut x = b.clone();
            x[i] ^= 0x41;
            let _ = Key::deserialize(&x);
        }
        assert!(Key::deserialize(&b[..b.len() - 1]).is_none());
    }

    #[test]
    fn claves_ida_y_vuelta() {
        let sv = Usages::of(&[Usage::Sign, Usage::Verify]);
        type Case = (&'static str, Vec<(&'static str, Value)>, Usages);
        let cases: Vec<Case> = vec![
            ("AES-GCM", vec![("length", Value::Num(256))], Usages::of(&[Usage::Encrypt])),
            ("HMAC", vec![("hash", Value::Hash(Hash::Sha384)), ("length", Value::Num(100))], sv),
            ("ECDSA", vec![("namedCurve", Value::Str("P-384".into()))], sv),
            ("ECDH", vec![("namedCurve", Value::Str("P-256".into()))], Usages::of(&[Usage::DeriveBits])),
            ("Ed25519", vec![], sv),
            ("X25519", vec![], Usages::of(&[Usage::DeriveKey])),
            ("RSA-PSS", vec![("modulusLength", Value::Num(1024)), ("publicExponent", Value::Bytes(vec![1, 0, 1])), ("hash", Value::Hash(Hash::Sha256))], sv),
        ];
        for (name, members, usages) in cases {
            let n = norm(Op::GenerateKey, name, members);
            match generate_key(&n, false, usages).unwrap() {
                Generated::Key(k) => round_trip(&k),
                Generated::Pair { public, private } => {
                    round_trip(&public);
                    round_trip(&private);
                }
            }
        }
        assert!(Key::deserialize(&[]).is_none());
        assert!(Key::deserialize(&[9; 40]).is_none());
    }
}
