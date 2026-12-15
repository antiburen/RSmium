//! HPACK (RFC 7541): decodificador con tabla dinamica acotada y codificador sin estado.
//!
//! El codificador no usa la tabla dinamica (literales sin indexar o indices de la tabla
//! estatica), asi que nunca depende de lo que el servidor anuncie en `HEADER_TABLE_SIZE`.

use super::hpack_tables::{HUFFMAN, STATIC_TABLE};
use std::collections::VecDeque;
use std::sync::OnceLock;

/// Sobrecoste por entrada que fija el RFC 7541 (seccion 4.1).
const ENTRY_OVERHEAD: usize = 32;
/// Maximo de bytes de continuacion en un entero HPACK (suficiente para u32).
const MAX_INT_CONTINUATION: usize = 5;
/// Maximo de actualizaciones de tamano de tabla al inicio de un bloque.
const MAX_SIZE_UPDATES: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HpackError {
    Truncated,
    IntegerOverflow,
    InvalidIndex,
    Huffman,
    SizeUpdate,
    ListTooLarge,
}

impl std::fmt::Display for HpackError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "HPACK: {self:?}")
    }
}

pub type HeaderField = (Vec<u8>, Vec<u8>);

pub struct Decoder {
    table: VecDeque<HeaderField>,
    size: usize,
    /// Tamano maximo vigente (fijado por el codificador remoto con actualizaciones).
    max_size: usize,
    /// Limite que anunciamos en SETTINGS_HEADER_TABLE_SIZE.
    allowed: usize,
}

impl Decoder {
    pub fn new(allowed: usize) -> Decoder {
        Decoder { table: VecDeque::new(), size: 0, max_size: allowed, allowed }
    }

    fn evict_to(&mut self, limit: usize) {
        while self.size > limit {
            match self.table.pop_back() {
                Some((n, v)) => self.size -= n.len() + v.len() + ENTRY_OVERHEAD,
                None => {
                    self.size = 0;
                    break;
                }
            }
        }
    }

    fn insert(&mut self, name: Vec<u8>, value: Vec<u8>) {
        let sz = name.len() + value.len() + ENTRY_OVERHEAD;
        if sz > self.max_size {
            self.table.clear();
            self.size = 0;
            return;
        }
        self.evict_to(self.max_size - sz);
        self.size += sz;
        self.table.push_front((name, value));
    }

    fn get(&self, index: usize) -> Result<(&[u8], &[u8]), HpackError> {
        if index == 0 {
            return Err(HpackError::InvalidIndex);
        }
        if index <= STATIC_TABLE.len() {
            let (n, v) = STATIC_TABLE[index - 1];
            return Ok((n.as_bytes(), v.as_bytes()));
        }
        match self.table.get(index - STATIC_TABLE.len() - 1) {
            Some((n, v)) => Ok((n, v)),
            None => Err(HpackError::InvalidIndex),
        }
    }

    /// Decodifica un bloque completo. `max_list` limita el tamano descomprimido
    /// (nombre + valor + 32 por campo) para frenar amplificaciones por indices.
    pub fn decode(&mut self, block: &[u8], max_list: usize) -> Result<Vec<HeaderField>, HpackError> {
        let mut out = Vec::new();
        let mut list_size = 0usize;
        let mut pos = 0usize;
        let mut updates = 0usize;
        let mut seen_field = false;
        while pos < block.len() {
            let b = block[pos];
            if b & 0x80 != 0 {
                let idx = decode_int(block, &mut pos, 7)?;
                let (n, v) = self.get(idx)?;
                let field = (n.to_vec(), v.to_vec());
                list_size += field.0.len() + field.1.len() + ENTRY_OVERHEAD;
                if list_size > max_list {
                    return Err(HpackError::ListTooLarge);
                }
                out.push(field);
                seen_field = true;
            } else if b & 0xe0 == 0x20 {
                if seen_field || updates >= MAX_SIZE_UPDATES {
                    return Err(HpackError::SizeUpdate);
                }
                updates += 1;
                let size = decode_int(block, &mut pos, 5)?;
                if size > self.allowed {
                    return Err(HpackError::SizeUpdate);
                }
                self.max_size = size;
                self.evict_to(size);
            } else {
                // Literal: 01 (indexar, prefijo 6), 0000 (sin indexar, 4), 0001 (nunca, 4).
                let (prefix, index_it) = if b & 0xc0 == 0x40 { (6, true) } else { (4, false) };
                let idx = decode_int(block, &mut pos, prefix)?;
                let name = if idx == 0 {
                    decode_string(block, &mut pos, max_list)?
                } else {
                    self.get(idx)?.0.to_vec()
                };
                let value = decode_string(block, &mut pos, max_list)?;
                list_size += name.len() + value.len() + ENTRY_OVERHEAD;
                if list_size > max_list {
                    return Err(HpackError::ListTooLarge);
                }
                if index_it {
                    self.insert(name.clone(), value.clone());
                }
                out.push((name, value));
                seen_field = true;
            }
        }
        Ok(out)
    }
}

fn decode_int(buf: &[u8], pos: &mut usize, prefix: u8) -> Result<usize, HpackError> {
    let mask = ((1u16 << prefix) - 1) as u8;
    let first = *buf.get(*pos).ok_or(HpackError::Truncated)? & mask;
    *pos += 1;
    if first < mask {
        return Ok(first as usize);
    }
    let mut value = mask as u64;
    let mut shift = 0u32;
    for _ in 0..MAX_INT_CONTINUATION {
        let b = *buf.get(*pos).ok_or(HpackError::Truncated)?;
        *pos += 1;
        value += ((b & 0x7f) as u64) << shift;
        if value > u32::MAX as u64 {
            return Err(HpackError::IntegerOverflow);
        }
        if b & 0x80 == 0 {
            return Ok(value as usize);
        }
        shift += 7;
    }
    Err(HpackError::IntegerOverflow)
}

fn decode_string(buf: &[u8], pos: &mut usize, max: usize) -> Result<Vec<u8>, HpackError> {
    let huff = *buf.get(*pos).ok_or(HpackError::Truncated)? & 0x80 != 0;
    let len = decode_int(buf, pos, 7)?;
    let end = pos.checked_add(len).ok_or(HpackError::Truncated)?;
    if end > buf.len() {
        return Err(HpackError::Truncated);
    }
    let raw = &buf[*pos..end];
    *pos = end;
    if huff {
        huffman_decode(raw, max)
    } else {
        if raw.len() > max {
            return Err(HpackError::ListTooLarge);
        }
        Ok(raw.to_vec())
    }
}

/// Arbol de decodificacion Huffman: nodos con dos hijos; hoja si `sym >= 0`.
struct HuffTree {
    nodes: Vec<[i32; 2]>,
}

/// Codifica una hoja: los valores negativos son `-(simbolo + 1)`; positivos, nodos internos.
fn huff_tree() -> &'static HuffTree {
    static TREE: OnceLock<HuffTree> = OnceLock::new();
    TREE.get_or_init(|| {
        let mut nodes: Vec<[i32; 2]> = vec![[0, 0]];
        for (sym, &(code, len)) in HUFFMAN.iter().enumerate() {
            let mut cur = 0usize;
            for i in (0..len).rev() {
                let bit = ((code >> i) & 1) as usize;
                if i == 0 {
                    nodes[cur][bit] = -(sym as i32 + 1);
                } else {
                    let next = nodes[cur][bit];
                    if next > 0 {
                        cur = next as usize;
                    } else {
                        nodes.push([0, 0]);
                        let id = nodes.len() - 1;
                        nodes[cur][bit] = id as i32;
                        cur = id;
                    }
                }
            }
        }
        HuffTree { nodes }
    })
}

pub fn huffman_decode(data: &[u8], max: usize) -> Result<Vec<u8>, HpackError> {
    let tree = huff_tree();
    let mut out = Vec::with_capacity(data.len().saturating_mul(8) / 5);
    let mut cur = 0usize;
    // Bits consumidos desde el ultimo simbolo y si todos eran unos (relleno valido).
    let mut pending_bits = 0u32;
    let mut pending_all_ones = true;
    for &byte in data {
        for i in (0..8).rev() {
            let bit = ((byte >> i) & 1) as usize;
            pending_bits += 1;
            pending_all_ones &= bit == 1;
            let next = tree.nodes[cur][bit];
            if next < 0 {
                let sym = (-next - 1) as usize;
                if sym == 256 {
                    return Err(HpackError::Huffman);
                }
                if out.len() >= max {
                    return Err(HpackError::ListTooLarge);
                }
                out.push(sym as u8);
                cur = 0;
                pending_bits = 0;
                pending_all_ones = true;
            } else if next == 0 {
                return Err(HpackError::Huffman);
            } else {
                cur = next as usize;
            }
        }
    }
    if pending_bits > 7 || !pending_all_ones {
        return Err(HpackError::Huffman);
    }
    Ok(out)
}

fn encode_int(out: &mut Vec<u8>, first: u8, prefix: u8, mut value: usize) {
    let mask = ((1u16 << prefix) - 1) as usize;
    if value < mask {
        out.push(first | value as u8);
        return;
    }
    out.push(first | mask as u8);
    value -= mask;
    while value >= 128 {
        out.push((value & 0x7f) as u8 | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn encode_str(out: &mut Vec<u8>, s: &[u8]) {
    encode_int(out, 0, 7, s.len());
    out.extend_from_slice(s);
}

/// Codifica una lista de campos. Los nombres deben ir ya en minusculas.
/// `sensitive` marca valores que nunca deben indexarse (cookie, authorization).
pub fn encode(fields: &[(&[u8], &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    for &(name, value) in fields {
        let mut name_idx = 0usize;
        let mut full_idx = 0usize;
        for (i, &(n, v)) in STATIC_TABLE.iter().enumerate() {
            if n.as_bytes() == name {
                if name_idx == 0 {
                    name_idx = i + 1;
                }
                if v.as_bytes() == value {
                    full_idx = i + 1;
                    break;
                }
            }
        }
        if full_idx != 0 {
            encode_int(&mut out, 0x80, 7, full_idx);
            continue;
        }
        let sensitive = matches!(name, b"cookie" | b"authorization" | b"proxy-authorization");
        let first = if sensitive { 0x10 } else { 0x00 };
        encode_int(&mut out, first, 4, name_idx);
        if name_idx == 0 {
            encode_str(&mut out, name);
        }
        encode_str(&mut out, value);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.chars().filter(|c| !c.is_whitespace()).collect();
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn rfc_c3_requests_without_huffman() {
        let mut d = Decoder::new(4096);
        let r1 = d.decode(&hex("828684410f7777772e6578616d706c652e636f6d"), 1 << 16).unwrap();
        assert_eq!(r1[3], (b":authority".to_vec(), b"www.example.com".to_vec()));
        assert_eq!(d.size, 57);
        let r2 = d.decode(&hex("828684be58086e6f2d6361636865"), 1 << 16).unwrap();
        assert_eq!(r2[4], (b"cache-control".to_vec(), b"no-cache".to_vec()));
        assert_eq!(d.size, 110);
        let r3 = d
            .decode(&hex("828785bf400a637573746f6d2d6b65790c637573746f6d2d76616c7565"), 1 << 16)
            .unwrap();
        assert_eq!(r3[4], (b"custom-key".to_vec(), b"custom-value".to_vec()));
        assert_eq!(d.size, 164);
    }

    #[test]
    fn rfc_c4_requests_with_huffman() {
        let mut d = Decoder::new(4096);
        let r1 = d.decode(&hex("828684418cf1e3c2e5f23a6ba0ab90f4ff"), 1 << 16).unwrap();
        assert_eq!(r1[3].1, b"www.example.com");
        let r3 = d.decode(&hex("828684be5886a8eb10649cbf"), 1 << 16).unwrap();
        assert_eq!(r3[4].1, b"no-cache");
    }

    #[test]
    fn rfc_c6_responses_with_eviction() {
        let mut d = Decoder::new(256);
        let r1 = d
            .decode(
                &hex("488264025885aec3771a4b6196d07abe941054d444a8200595040b8166e082a62d1bff6e919d29ad171863c78f0b97c8e9ae82ae43d3"),
                1 << 16,
            )
            .unwrap();
        assert_eq!(r1[0].1, b"302");
        assert_eq!(r1[3].1, b"https://www.example.com");
        let r2 = d.decode(&hex("4883640effc1c0bf"), 1 << 16).unwrap();
        assert_eq!(r2[0].1, b"307");
        assert_eq!(d.size, 222);
    }

    #[test]
    fn huffman_padding_rules() {
        // "a" = 00011, relleno de unos: 00011111
        assert_eq!(huffman_decode(&[0x1f], 10).unwrap(), b"a");
        // Relleno con ceros: invalido.
        assert!(huffman_decode(&[0x18], 10).is_err());
        // Relleno de 8 o mas bits: invalido.
        assert!(huffman_decode(&[0x1f, 0xff], 10).is_err());
    }

    #[test]
    fn hostile_inputs() {
        let mut d = Decoder::new(4096);
        assert!(d.decode(&[0x80], 1000).is_err());
        assert!(d.decode(&[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff], 1000).is_err());
        assert!(d.decode(&[0x3f, 0xe2, 0x1f], 1000).is_err()); // 4097 > permitido
        // Amplificacion: una entrada grande repetida por indice.
        let mut block = vec![0x40, 0x01, b'x', 0x7f, 0x81, 0x1f];
        block.extend(std::iter::repeat_n(b'v', 0x7f + 0x81 - 0x80 + (0x1f << 7)));
        let mut d = Decoder::new(1 << 20);
        let mut b = block.clone();
        b.extend(std::iter::repeat_n(0xbe, 1000));
        assert_eq!(d.decode(&b, 100_000), Err(HpackError::ListTooLarge));
    }

    #[test]
    fn encode_roundtrip() {
        let fields: Vec<(&[u8], &[u8])> = vec![
            (b":method", b"GET"),
            (b":path", b"/x?y"),
            (b"cookie", b"a=b"),
            (b"x-custom", b"1"),
        ];
        let enc = encode(&fields);
        let dec = Decoder::new(4096).decode(&enc, 1 << 16).unwrap();
        assert_eq!(dec.len(), 4);
        assert_eq!(dec[1].1, b"/x?y");
        assert_eq!(dec[3].0, b"x-custom");
    }
}
