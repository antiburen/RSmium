//! Mensajes entre ventanas de procesos distintos: los mismos [`Item`]s con los que hablan los
//! workers, en bytes.
//!
//! El emisor serializa el valor con [`crate::worker::serialize`] y lo pasa por [`encode`]; el
//! receptor lo lee con [`decode`] y lo reconstruye como si viniera de un worker. Los puertos
//! transferidos no viajan en los bytes: van aparte, como pares de identificadores que el
//! navegador sustituye por los que valen en el destino, y en los bytes solo queda su posicion.
//! El navegador comprueba la forma con [`validate`] antes de entregar nada.
//!
//! Un puerto transferido lleva consigo los mensajes que ya le habian llegado y aun no entrego:
//! cada uno va dentro, con el mismo formato, y sus puertos se numeran a continuacion del que los
//! lleva, en el orden en que aparecen.
//!
//! No cruza procesos: `OffscreenCanvas`.

use crate::canvas_api::Bitmap;
use crate::geometry::Kind;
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
const PORT_QUEUE: u8 = 12;
/// `CryptoKey` (formato de `rsm_crypto::Key::serialize`, con su material).
const CRYPTO_KEY: u8 = 13;
/// Cadena sin unidades por encima de U+00FF: un byte por unidad, como las guardan los navegadores.
const STR8: u8 = 14;
/// Geometry Interfaces: interfaz (`geometry::Kind`), cuantos numeros y los numeros.
const GEOMETRY: u8 = 15;
/// `FileList`: cuantos archivos y, de cada uno, tipo, nombre, fecha y bytes.
const FILE_LIST: u8 = 16;

/// Niveles de mensajes pendientes dentro de puertos que viajan en otros mensajes.
const MAX_NESTING: u32 = 8;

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

fn load(cx: &crate::cx::Cx, bytes: &mut rsm_webapi_host::files::BlobBytes) -> Result<(), &'static str> {
    if bytes.mem().is_none() {
        *bytes = rsm_webapi_host::files::BlobBytes::Mem(crate::files::read_now(cx, bytes).ok_or("The file could not be read.")?);
    }
    Ok(())
}

/// Lee lo que en `items` este en un archivo elegido: un mensaje que sale del proceso lleva los
/// bytes. Va antes de [`encode`].
pub fn materialize(cx: &crate::cx::Cx, items: &mut [Item]) -> Result<(), &'static str> {
    for item in items {
        match item {
            Item::Host(HostItem::Blob { bytes, .. }) => load(cx, bytes)?,
            Item::Host(HostItem::FileList(files)) => {
                for (bytes, ..) in files {
                    load(cx, bytes)?;
                }
            }
            Item::Host(HostItem::Port { pending, .. }) => {
                for m in pending {
                    materialize(cx, m)?;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

#[doc(hidden)] // interno de rsm-webapi
pub fn encode(items: &[Item], max: usize) -> Result<Encoded, &'static str> {
    let (mut out, mut ports) = (Vec::new(), Vec::new());
    put_items(items, &mut out, &mut ports, max, 0)?;
    Ok((out, ports))
}

fn put_items(items: &[Item], out: &mut Vec<u8>, ports: &mut Vec<(u64, u64)>, max: usize, depth: u32) -> Result<(), &'static str> {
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
                let narrow = s.iter().all(|&u| u <= 0xff);
                out.push(if narrow { STR8 } else { STR });
                put_len(out, s.len())?;
                if narrow {
                    out.extend(s.iter().map(|&u| u as u8));
                } else {
                    out.extend(s.iter().flat_map(|u| u.to_le_bytes()));
                }
            }
            Item::Bytes(b) => {
                out.push(BYTES);
                put_bytes(out, b)?;
            }
            Item::Host(HostItem::Geometry { kind, values }) => {
                out.push(GEOMETRY);
                out.push(kind.code());
                out.push(u8::try_from(values.len()).map_err(|_| "The message is too large.")?);
                out.extend(values.iter().flat_map(|n| n.to_bits().to_le_bytes()));
            }
            Item::Host(HostItem::Blob { bytes, ty, file }) => {
                out.push(if file.is_some() { FILE } else { BLOB });
                put_bytes(out, ty.as_bytes())?;
                if let Some((name, modified)) = file {
                    put_bytes(out, name.as_bytes())?;
                    out.extend_from_slice(&modified.to_bits().to_le_bytes());
                }
                put_bytes(out, bytes.mem().ok_or("The file could not be read.")?)?;
            }
            Item::Host(HostItem::FileList(files)) => {
                out.push(FILE_LIST);
                put_len(out, files.len())?;
                for (bytes, ty, file) in files {
                    let (name, modified) = file.as_ref().map_or(("", 0.0), |f| (f.0.as_str(), f.1));
                    put_bytes(out, ty.as_bytes())?;
                    put_bytes(out, name.as_bytes())?;
                    out.extend_from_slice(&modified.to_bits().to_le_bytes());
                    put_bytes(out, bytes.mem().ok_or("The file could not be read.")?)?;
                    if out.len() > max {
                        return Err("The message is too large.");
                    }
                }
            }
            Item::Host(HostItem::Port { id, peer, pending }) => {
                if ports.len() >= MAX_MESSAGE_PORTS {
                    return Err("The message has too many ports.");
                }
                out.push(if pending.is_empty() { PORT } else { PORT_QUEUE });
                put_len(out, ports.len())?;
                ports.push((*id, *peer));
                if !pending.is_empty() {
                    if depth >= MAX_NESTING {
                        return Err("The message nests too many ports with pending messages.");
                    }
                    put_len(out, pending.len())?;
                    for m in pending {
                        // Longitud del mensaje interior, que se rellena al acabarlo.
                        let at = out.len();
                        out.extend_from_slice(&[0; 4]);
                        put_items(m, out, ports, max, depth + 1)?;
                        let n = u32::try_from(out.len() - at - 4).map_err(|_| "The message is too large.")?;
                        out[at..at + 4].copy_from_slice(&n.to_le_bytes());
                    }
                }
            }
            Item::Host(HostItem::ImageData { width, height, rgba }) => {
                out.push(IMAGE_DATA);
                out.extend_from_slice(&width.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
                put_bytes(out, rgba)?;
            }
            Item::Host(HostItem::Bitmap { image: Some(b), clean }) => {
                out.push(BITMAP);
                out.push(u8::from(*clean));
                out.extend_from_slice(&b.width.to_le_bytes());
                out.extend_from_slice(&b.height.to_le_bytes());
                put_bytes(out, &b.data)?;
            }
            Item::Host(HostItem::CryptoKey(k)) => {
                let mut b = k.serialize().ok_or("The CryptoKey could not be cloned.")?;
                out.push(CRYPTO_KEY);
                let r = put_bytes(out, &b);
                rsm_crypto::wipe(&mut b);
                r?;
            }
            Item::Host(HostItem::Bitmap { image: None, .. } | HostItem::Offscreen { .. }) => {
                return Err("An OffscreenCanvas cannot be sent to another window.");
            }
            // Solo dentro del grupo de agentes (este proceso): ni a otra ventana ni a disco.
            Item::Host(HostItem::SharedBuffer(_)) => return Err("#<SharedArrayBuffer> could not be cloned."),
            Item::Host(HostItem::Wasm(_)) => return Err("A WebAssembly object could not be cloned outside its agent cluster."),
            Item::Host(HostItem::MediaHandle(_)) => return Err("A MediaSourceHandle could not be transferred to another window."),
        }
        if out.len() > max {
            return Err("The message is too large.");
        }
    }
    Ok(())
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
    Str8(&'a [u8]),
    Bytes(&'a [u8]),
    Blob {
        ty: &'a str,
        file: Option<(&'a str, f64)>,
        bytes: &'a [u8],
    },
    Port(usize),
    /// Puerto con `n` mensajes pendientes, que siguen en `rest`, cada uno con su longitud.
    PortQueue(usize, u32),
    Pixels {
        bitmap: Option<bool>,
        width: u32,
        height: u32,
        data: &'a [u8],
    },
    Key(&'a [u8]),
    Geometry(Kind, &'a [u8]),
    /// Tipo, nombre, fecha y bytes de cada archivo.
    Files(Vec<(&'a str, &'a str, f64, &'a [u8])>),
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
        STR8 => Raw::Str8(r.bytes()?),
        BYTES => Raw::Bytes(r.bytes()?),
        BLOB | FILE => {
            let ty = r.text()?;
            let file = if tag == FILE { Some((r.text()?, r.f64()?)) } else { None };
            Raw::Blob { ty, file, bytes: r.bytes()? }
        }
        FILE_LIST => {
            let n = r.u32()?;
            let mut files = Vec::new();
            for _ in 0..n {
                files.push((r.text()?, r.text()?, r.f64()?, r.bytes()?));
            }
            Raw::Files(files)
        }
        PORT => Raw::Port(r.u32()? as usize),
        CRYPTO_KEY => Raw::Key(r.bytes()?),
        GEOMETRY => {
            let kind = Kind::from_code(r.u8()?)?;
            let n = usize::from(r.u8()?);
            if !kind.takes(n) {
                return None;
            }
            Raw::Geometry(kind, r.take(n * 8)?)
        }
        PORT_QUEUE => {
            let i = r.u32()? as usize;
            let n = r.u32()?;
            if n == 0 {
                return None;
            }
            Raw::PortQueue(i, n)
        }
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

/// Lee un mensaje entero; `map` son los puertos que valen aqui, o `None` para solo comprobar su
/// forma sin copiar nada. `seen` cuenta los puertos ya leidos, que deben ir en orden.
fn read(data: &[u8], depth: u32, seen: &mut usize, total: usize, map: Option<&[(u64, u64)]>) -> Option<Vec<Item>> {
    let (mut r, mut out) = (Reader(data), Vec::new());
    while !r.0.is_empty() {
        let it = next(&mut r)?;
        let port = match it {
            Raw::Port(i) | Raw::PortQueue(i, _) => Some(i),
            _ => None,
        };
        if let Some(i) = port {
            if i != *seen || i >= total || i >= MAX_MESSAGE_PORTS {
                return None;
            }
            *seen += 1;
        }
        let item = match it {
            Raw::PortQueue(i, n) => {
                if depth >= MAX_NESTING {
                    return None;
                }
                let mut pending = Vec::new();
                for _ in 0..n {
                    let body = r.bytes()?;
                    let m = read(body, depth + 1, seen, total, map)?;
                    if map.is_some() {
                        pending.push(m);
                    }
                }
                map.map(|m| Item::Host(HostItem::Port { id: m[i].0, peer: m[i].1, pending }))
            }
            _ => match map {
                Some(m) => Some(build(it, m)?),
                None => None,
            },
        };
        out.extend(item);
    }
    Some(out)
}

fn build(r: Raw<'_>, ports: &[(u64, u64)]) -> Option<Item> {
    Some(match r {
        Raw::Plain(NULL) => Item::Null,
        Raw::Plain(TRUE) => Item::Bool(true),
        Raw::Plain(FALSE) => Item::Bool(false),
        Raw::Plain(_) => Item::Undef,
        Raw::Num(n) => Item::Num(n),
        Raw::Str(b) => Item::Str(b.as_chunks::<2>().0.iter().map(|u| u16::from_le_bytes(*u)).collect()),
        Raw::Str8(b) => Item::Str(b.iter().map(|&u| u16::from(u)).collect()),
        Raw::Bytes(b) => Item::Bytes(b.to_vec()),
        Raw::Geometry(kind, b) => {
            Item::Host(HostItem::Geometry { kind, values: b.as_chunks::<8>().0.iter().map(|n| f64::from_bits(u64::from_le_bytes(*n))).collect() })
        }
        Raw::Blob { ty, file, bytes } => Item::Host(HostItem::Blob {
            bytes: rsm_webapi_host::files::BlobBytes::Mem(bytes.into()),
            ty: ty.to_string(),
            file: file.map(|f| (f.0.to_string(), f.1)),
        }),
        Raw::Port(i) | Raw::PortQueue(i, _) => Item::Host(HostItem::Port { id: ports[i].0, peer: ports[i].1, pending: Vec::new() }),
        Raw::Pixels { bitmap: None, width, height, data } => Item::Host(HostItem::ImageData { width, height, rgba: data.to_vec() }),
        Raw::Pixels { bitmap: Some(clean), width, height, data } => Item::Host(HostItem::Bitmap { image: Bitmap::new(width, height, Arc::from(data)), clean }),
        // La clave se valida entera, como en una importacion.
        Raw::Files(files) => Item::Host(HostItem::FileList(
            files
                .into_iter()
                .map(|(ty, name, modified, bytes)| (rsm_webapi_host::files::BlobBytes::Mem(bytes.into()), ty.to_string(), Some((name.to_string(), modified))))
                .collect(),
        )),
        Raw::Key(b) => Item::Host(HostItem::CryptoKey(Arc::new(rsm_crypto::Key::deserialize(b)?))),
    })
}

/// El mensaje esta bien formado y lleva exactamente `ports` puertos. Es lo que comprueba el
/// navegador: que significa lo decide el receptor, que tampoco se fia.
pub fn validate(data: &[u8], ports: usize) -> bool {
    let mut seen = 0;
    read(data, 0, &mut seen, ports, None).is_some() && seen == ports && ports <= MAX_MESSAGE_PORTS
}

/// Lee un mensaje. `ports` son los identificadores que valen en este proceso.
#[doc(hidden)] // interno de rsm-webapi
pub fn decode(data: &[u8], ports: &[(u64, u64)]) -> Option<Vec<Item>> {
    // Primero la forma: un mensaje malo no llega a copiar nada.
    if !validate(data, ports.len()) {
        return None;
    }
    let mut seen = 0;
    read(data, 0, &mut seen, ports.len(), Some(ports))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::worker::WasmShared;

    fn sample() -> Vec<Item> {
        vec![
            Item::Undef,
            Item::Null,
            Item::Bool(true),
            Item::Bool(false),
            Item::Num(-0.5),
            Item::Str(vec![0xD800, 65, 0]),
            Item::Bytes(vec![1, 2, 3]),
            Item::Host(HostItem::Blob { bytes: vec![9; 5].into(), ty: "text/plain".into(), file: Some(("a.txt".into(), 7.0)) }),
            Item::Host(HostItem::Geometry { kind: Kind::MatrixReadOnly, values: vec![1.5; 6] }),
            Item::Host(HostItem::Geometry { kind: Kind::Point, values: vec![-0.0, f64::INFINITY, 2.0, 1.0] }),
            Item::Host(HostItem::Port { id: 5, peer: 6, pending: Vec::new() }),
            Item::Host(HostItem::ImageData { width: 1, height: 2, rgba: vec![3; 8] }),
            Item::Host(HostItem::Port { id: 7, peer: 8, pending: Vec::new() }),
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

    /// Una cadena Latin-1 ocupa un byte por unidad; cualquier otra, dos. Las dos vuelven iguales.
    #[test]
    fn latin1_strings_take_one_byte_per_unit() {
        let size = |s: Vec<u16>| {
            let (data, _) = encode(&[Item::Str(s.clone())], 1 << 20).unwrap();
            let back = decode(&data, &[]).unwrap();
            assert!(matches!(&back[..], [Item::Str(t)] if *t == s));
            data.len()
        };
        let empty = size(Vec::new());
        assert_eq!(size(vec![0, 65, 0xff, 7]) - empty, 4);
        assert_eq!(size(vec![0, 65, 0x100, 7]) - empty, 8);
    }

    fn port(id: u64, pending: Vec<Vec<Item>>) -> Item {
        Item::Host(HostItem::Port { id, peer: id + 1, pending })
    }

    /// Un SharedArrayBuffer y los objetos de WebAssembly no salen del proceso (ni a otra ventana ni a
    /// disco), tampoco dentro de los mensajes pendientes de un puerto, a cualquier profundidad.
    #[test]
    fn shared_and_wasm_objects_never_leave_the_process() {
        let sab = || Item::Host(HostItem::SharedBuffer(Arc::new(rsm_shmem::SharedMemory::new(8, 8).unwrap())));
        let module = || Item::Host(HostItem::Wasm(WasmShared { isolated_only: false, object: Arc::new(()) }));
        let memory = || Item::Host(HostItem::Wasm(WasmShared { isolated_only: true, object: Arc::new(()) }));
        for item in [&sab as &dyn Fn() -> Item, &module, &memory] {
            for items in [
                vec![item()],
                vec![Item::Null, item(), Item::Num(1.0)],
                vec![port(1, vec![vec![item()]])],
                vec![port(1, vec![vec![Item::Null], vec![port(3, vec![vec![Item::Num(2.0), item()]])]])],
            ] {
                assert!(encode(&items, 1 << 20).is_err());
            }
        }
    }

    #[test]
    fn pending_messages_travel_with_their_port() {
        // Un puerto con dos mensajes pendientes; el segundo lleva otro puerto con su propio pendiente.
        let inner = port(30, vec![vec![Item::Num(3.0)]]);
        let items = vec![Item::Null, port(10, vec![vec![Item::Num(1.0)], vec![Item::Str(vec![104]), inner]]), port(50, vec![])];
        let (data, ports) = encode(&items, 1 << 20).unwrap();
        // Numeracion en orden de aparicion, contando los de dentro.
        assert_eq!(ports, [(10, 11), (30, 31), (50, 51)]);
        assert!(validate(&data, 3) && !validate(&data, 2) && !validate(&data, 4));
        let back = decode(&data, &[(1, 2), (3, 4), (5, 6)]).unwrap();
        let Item::Host(HostItem::Port { id: 1, pending, .. }) = &back[1] else { panic!() };
        assert_eq!(pending.len(), 2);
        let Item::Host(HostItem::Port { id: 3, pending: deep, .. }) = &pending[1][1] else { panic!() };
        assert!(matches!(deep[..], [ref m] if matches!(m[..], [Item::Num(3.0)])));
        let (again, ports) = encode(&back, 1 << 20).unwrap();
        assert_eq!((again, ports), (data, vec![(1, 2), (3, 4), (5, 6)]));
    }

    #[test]
    fn nesting_is_bounded() {
        let mut m = vec![Item::Null];
        for i in 0..=MAX_NESTING {
            m = vec![port(u64::from(i) * 2, vec![m])];
        }
        assert!(encode(&m, 1 << 20).is_err());
        // Uno mas corto pasa; leido como si ya estuviera un nivel mas adentro, no.
        let mut ok = vec![Item::Null];
        for i in 0..MAX_NESTING {
            ok = vec![port(u64::from(i) * 2, vec![ok])];
        }
        let (data, ports) = encode(&ok, 1 << 20).unwrap();
        assert!(validate(&data, ports.len()));
        assert!(read(&data, 1, &mut 0, ports.len(), None).is_none());
    }

    #[test]
    fn hostile_port_queues_are_rejected() {
        // Cola vacia, longitud interior que se sale y cuenta enorme sin bytes detras.
        assert!(!validate(&[PORT_QUEUE, 0, 0, 0, 0, 0, 0, 0, 0], 1));
        assert!(!validate(&[PORT_QUEUE, 0, 0, 0, 0, 1, 0, 0, 0, 9, 0, 0, 0, NULL], 1));
        assert!(!validate(&[PORT_QUEUE, 0, 0, 0, 0, 0xff, 0xff, 0xff, 0xff], 1));
        let (data, ports) = encode(&[port(1, vec![vec![Item::Num(1.0)], vec![port(3, vec![])]])], 1 << 20).unwrap();
        for cut in 1..data.len() {
            assert!(decode(&data[..cut], &ports).is_none());
        }
        for i in 0..data.len() {
            for v in [0, 1, 9, 12, 0xff] {
                let mut d = data.clone();
                d[i] = v;
                let _ = decode(&d, &ports);
            }
        }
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
        // Geometria: interfaz que no existe, numeros que no son los suyos o que faltan.
        assert!(!validate(&[GEOMETRY, 6, 4], 0) && !validate(&[GEOMETRY, 0, 6], 0) && !validate(&[GEOMETRY, 4, 16, 0, 0], 0));
        assert!(!validate(&[GEOMETRY, 2, 0], 0));
    }
}
