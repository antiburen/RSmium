//! Mensajes entre ventanas de procesos distintos: los mismos [`Item`]s con los que hablan los
//! workers, en bytes.
//!
//! El emisor serializa el valor con [`crate::worker::serialize`] y lo pasa por [`encode`]; el
//! receptor lo lee con [`decode`] y lo reconstruye como si viniera de un worker. Los puertos
//! transferidos no viajan en los bytes: van aparte, como pares de identificadores que el
//! navegador sustituye por los que valen en el destino, y en los bytes solo queda su posicion.
//! El navegador comprueba la forma con [`validate`] antes de entregar nada.
//!
//! No cruza procesos: `OffscreenCanvas`.

use crate::canvas_api::Bitmap;
use crate::worker::{HostItem, Item};
use std::sync::Arc;

/// Puertos que puede llevar un mensaje.
pub const MAX_MESSAGE_PORTS: usize = 64;

const UNDEF: u8 = 0;
const NULL: u8 = 1;
const TRUE: u8 = 2;
const FALSE: u8 = 3;
const NUM: u8 = 4;
const STR: u8 = 5;
const BYTES: u8 = 6;
const BLOB: u8 = 7;
const FILE: u8 = 8;
const PORT: u8 = 9;
const IMAGE_DATA: u8 = 10;
const BITMAP: u8 = 11;

/// Bytes del mensaje y los puertos que lleva: (identificador, el de su otro extremo).
pub(crate) type Encoded = (Vec<u8>, Vec<(u64, u64)>);

fn put_len(out: &mut Vec<u8>, n: usize) -> Result<(), &'static str> {
    out.extend_from_slice(&u32::try_from(n).map_err(|_| "The message is too large.")?.to_le_bytes());
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, b: &[u8]) -> Result<(), &'static str> {
    put_len(out, b.len())?;
    out.extend_from_slice(b);
    Ok(())
}

pub(crate) fn encode(items: &[Item], max: usize) -> Result<Encoded, &'static str> {
    let (mut out, mut ports) = (Vec::new(), Vec::new());
    for it in items {
        match it {
            Item::Undef => out.push(UNDEF),
            Item::Null => out.push(NULL),
            Item::Bool(b) => out.push(if *b { TRUE } else { FALSE }),
            Item::Num(n) => {
                out.push(NUM);
                out.extend_from_slice(&n.to_bits().to_le_bytes());
            }
            Item::Str(s) => {
                out.push(STR);
                put_len(&mut out, s.len())?;
                out.extend(s.iter().flat_map(|u| u.to_le_bytes()));
            }
            Item::Bytes(b) => {
                out.push(BYTES);
                put_bytes(&mut out, b)?;
            }
            Item::Host(HostItem::Blob { bytes, ty, file }) => {
                out.push(if file.is_some() { FILE } else { BLOB });
                put_bytes(&mut out, ty.as_bytes())?;
                if let Some((name, modified)) = file {
                    put_bytes(&mut out, name.as_bytes())?;
                    out.extend_from_slice(&modified.to_bits().to_le_bytes());
                }
                put_bytes(&mut out, bytes)?;
            }
            Item::Host(HostItem::Port { id, peer }) => {
                if ports.len() >= MAX_MESSAGE_PORTS {
                    return Err("The message has too many ports.");
                }
                out.push(PORT);
                put_len(&mut out, ports.len())?;
                ports.push((*id, *peer));
            }
            Item::Host(HostItem::ImageData { width, height, rgba }) => {
                out.push(IMAGE_DATA);
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                put_bytes(&mut out, rgba)?;
            }
            Item::Host(HostItem::Bitmap { image: Some(b), clean }) => {
                out.push(BITMAP);
                out.push(u8::from(*clean));
                out.extend_from_slice(&b.width.to_le_bytes());
                out.extend_from_slice(&b.height.to_le_bytes());
                put_bytes(&mut out, &b.data)?;
            }
            Item::Host(HostItem::Bitmap { image: None, .. } | HostItem::Offscreen { .. }) => {
                return Err("An OffscreenCanvas cannot be sent to another window.");
            }
        }
        if out.len() > max {
            return Err("The message is too large.");
        }
    }
    Ok((out, ports))
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }
    fn u8(&mut self) -> Option<u8> {
        self.take(1).map(|b| b[0])
    }
    fn u32(&mut self) -> Option<u32> {
        Some(u32::from_le_bytes(self.take(4)?.try_into().ok()?))
    }
    fn f64(&mut self) -> Option<f64> {
        Some(f64::from_bits(u64::from_le_bytes(self.take(8)?.try_into().ok()?)))
    }
    fn bytes(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()?;
        self.take(n as usize)
    }
    fn text(&mut self) -> Option<&'a str> {
        std::str::from_utf8(self.bytes()?).ok()
    }
}

/// Pieza leida, sin copiar.
enum Raw<'a> {
    Plain(u8),
    Num(f64),
    Str(&'a [u8]),
    Bytes(&'a [u8]),
    Blob { ty: &'a str, file: Option<(&'a str, f64)>, bytes: &'a [u8] },
    Port(usize),
    Pixels { bitmap: Option<bool>, width: u32, height: u32, data: &'a [u8] },
}

fn next<'a>(r: &mut Reader<'a>) -> Option<Raw<'a>> {
    let tag = r.u8()?;
    Some(match tag {
        UNDEF | NULL | TRUE | FALSE => Raw::Plain(tag),
        NUM => Raw::Num(r.f64()?),
        STR => {
            let n = r.u32()? as usize;
            Raw::Str(r.take(n.checked_mul(2)?)?)
        }
        BYTES => Raw::Bytes(r.bytes()?),
        BLOB | FILE => {
            let ty = r.text()?;
            let file = if tag == FILE { Some((r.text()?, r.f64()?)) } else { None };
            Raw::Blob { ty, file, bytes: r.bytes()? }
        }
        PORT => Raw::Port(r.u32()? as usize),
        IMAGE_DATA | BITMAP => {
            let bitmap = match tag {
                IMAGE_DATA => None,
                _ => match r.u8()? {
                    0 => Some(false),
                    1 => Some(true),
                    _ => return None,
                },
            };
            let (width, height, data) = (r.u32()?, r.u32()?, r.bytes()?);
            let need = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
            if width == 0 || height == 0 || need != data.len() {
                return None;
            }
            Raw::Pixels { bitmap, width, height, data }
        }
        _ => return None,
    })
}

/// Recorre un mensaje. `None` si esta mal formado o si sus puertos no son exactamente
/// `ports`, en orden.
fn walk<'a>(data: &'a [u8], ports: usize, mut f: impl FnMut(Raw<'a>)) -> Option<()> {
    let (mut r, mut seen) = (Reader(data), 0);
    while !r.0.is_empty() {
        let it = next(&mut r)?;
        if let Raw::Port(i) = it {
            if i != seen {
                return None;
            }
            seen += 1;
            if seen > ports {
                return None;
            }
        }
        f(it);
    }
    (seen == ports && ports <= MAX_MESSAGE_PORTS).then_some(())
}

/// El mensaje esta bien formado y lleva exactamente `ports` puertos. Es lo que comprueba el
/// navegador: que significa lo decide el receptor, que tampoco se fia.
pub fn validate(data: &[u8], ports: usize) -> bool {
    walk(data, ports, |_| ()).is_some()
}

/// Lee un mensaje. `ports` son los identificadores que valen en este proceso.
pub(crate) fn decode(data: &[u8], ports: &[(u64, u64)]) -> Option<Vec<Item>> {
    // Primero la forma: un mensaje malo no llega a copiar nada.
    if !validate(data, ports.len()) {
        return None;
    }
    let mut out = Vec::new();
    walk(data, ports.len(), |r| {
        out.push(match r {
            Raw::Plain(NULL) => Item::Null,
            Raw::Plain(TRUE) => Item::Bool(true),
            Raw::Plain(FALSE) => Item::Bool(false),
            Raw::Plain(_) => Item::Undef,
            Raw::Num(n) => Item::Num(n),
            Raw::Str(b) => Item::Str(b.as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect()),
            Raw::Bytes(b) => Item::Bytes(b.to_vec()),
            Raw::Blob { ty, file, bytes } => Item::Host(HostItem::Blob { bytes: bytes.to_vec(), ty: ty.to_string(), file: file.map(|f| (f.0.to_string(), f.1)) }),
            Raw::Port(i) => Item::Host(HostItem::Port { id: ports[i].0, peer: ports[i].1 }),
            Raw::Pixels { bitmap: None, width, height, data } => Item::Host(HostItem::ImageData { width, height, rgba: data.to_vec() }),
            Raw::Pixels { bitmap: Some(clean), width, height, data } => Item::Host(HostItem::Bitmap { image: Bitmap::new(width, height, Arc::from(data)), clean }),
        });
    })?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Vec<Item> {
        vec![
            Item::Undef,
            Item::Null,
            Item::Bool(true),
            Item::Bool(false),
            Item::Num(-0.5),
            Item::Str(vec![0xD800, 65, 0]),
            Item::Bytes(vec![1, 2, 3]),
            Item::Host(HostItem::Blob { bytes: vec![9; 5], ty: "text/plain".into(), file: Some(("a.txt".into(), 7.0)) }),
            Item::Host(HostItem::Port { id: 5, peer: 6 }),
            Item::Host(HostItem::ImageData { width: 1, height: 2, rgba: vec![3; 8] }),
            Item::Host(HostItem::Port { id: 7, peer: 8 }),
        ]
    }

    #[test]
    fn roundtrip_replaces_ports() {
        let (data, ports) = encode(&sample(), 1 << 20).unwrap();
        assert_eq!(ports, [(5, 6), (7, 8)]);
        assert!(validate(&data, 2) && !validate(&data, 1) && !validate(&data, 3));
        let back = decode(&data, &[(50, 60), (70, 80)]).unwrap();
        let (again, ports) = encode(&back, 1 << 20).unwrap();
        assert_eq!((again, ports), (data, vec![(50, 60), (70, 80)]));
        assert!(encode(&sample(), 16).is_err());
    }

    #[test]
    fn hostile_bytes_never_panic_or_overallocate() {
        let (data, _) = encode(&sample(), 1 << 20).unwrap();
        for cut in 1..data.len() {
            let _ = decode(&data[..cut], &[(1, 2), (3, 4)]);
        }
        for i in 0..data.len() {
            for v in [0, 1, 0x7f, 0xff] {
                let mut d = data.clone();
                d[i] = v;
                let _ = decode(&d, &[(1, 2), (3, 4)]);
            }
        }
        // Longitudes declaradas enormes, dimensiones que desbordan, puertos repetidos.
        assert!(!validate(&[STR, 0xff, 0xff, 0xff, 0xff], 0));
        assert!(!validate(&[IMAGE_DATA, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0], 0));
        assert!(!validate(&[PORT, 0, 0, 0, 0, PORT, 0, 0, 0, 0], 2));
        assert!(!validate(&[99], 0) && validate(&[], 0));
    }
}
