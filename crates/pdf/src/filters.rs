//! Filtros de stream (ISO 32000-1, 7.4): FlateDecode, LZWDecode, ASCIIHexDecode, ASCII85Decode,
//! RunLengthDecode y los predictores PNG y TIFF. Los filtros de imagen (DCT, JPX, JBIG2, CCITT) no
//! se decodifican aqui: si son el ultimo de la cadena, los datos salen tal cual con su tipo para la
//! fase de pintura.
//!
//! Toda salida esta acotada por `Limits::max_stream_bytes` y se cobra al presupuesto del documento.
//! Como los lectores reales, un flujo danado entrega lo que se pudo decodificar hasta el error.

use crate::object::{Dict, Object};
use crate::{Budget, Error, Limits};

/// Filtro de imagen que se deja para la fase de pintura.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ImageCodec {
    Dct,
    Jpx,
    Jbig2,
    Ccitt,
}

/// Resultado de decodificar: bytes listos, o datos aun comprimidos con un codec de imagen.
#[derive(Clone, Debug, PartialEq)]
pub struct Decoded {
    pub data: Vec<u8>,
    /// Codec de imagen pendiente y sus parametros.
    pub image: Option<(ImageCodec, Dict)>,
}

/// Lista de filtros y parametros de un diccionario de stream (`/Filter` y `/DecodeParms`, o sus
/// abreviaturas de imagen en linea `/F` y `/DP`). Los objetos ya vienen resueltos.
pub fn filter_chain(dict: &Dict, limits: &Limits) -> Result<Vec<(Vec<u8>, Dict)>, Error> {
    let filters = dict.get("Filter").or_else(|| dict.get("F"));
    let parms = dict.get("DecodeParms").or_else(|| dict.get("DP"));
    let names: Vec<Vec<u8>> = match filters {
        None => Vec::new(),
        Some(Object::Name(n)) => vec![n.clone()],
        Some(Object::Array(a)) => a.iter().filter_map(|o| o.as_name().map(<[u8]>::to_vec)).collect(),
        Some(_) => return Err(Error::Syntax("/Filter", 0)),
    };
    if names.len() > limits.max_filters {
        return Err(Error::Limit("filtros encadenados"));
    }
    let parm = |i: usize| -> Dict {
        match parms {
            Some(Object::Dict(d)) if i == 0 => d.clone(),
            Some(Object::Array(a)) => a.get(i).and_then(Object::as_dict).cloned().unwrap_or_default(),
            _ => Dict::default(),
        }
    };
    Ok(names.into_iter().enumerate().map(|(i, n)| (n, parm(i))).collect())
}

/// Aplica la cadena de filtros a `input`.
pub fn decode(input: &[u8], chain: &[(Vec<u8>, Dict)], limits: &Limits, budget: &mut Budget) -> Result<Decoded, Error> {
    let mut data = input.to_vec();
    for (i, (name, parms)) in chain.iter().enumerate() {
        let image = match name.as_slice() {
            b"DCTDecode" | b"DCT" => Some(ImageCodec::Dct),
            b"JPXDecode" => Some(ImageCodec::Jpx),
            b"JBIG2Decode" => Some(ImageCodec::Jbig2),
            b"CCITTFaxDecode" | b"CCF" => Some(ImageCodec::Ccitt),
            _ => None,
        };
        if let Some(codec) = image {
            if i + 1 != chain.len() {
                return Err(Error::Unsupported("filtro de imagen seguido de otro filtro"));
            }
            return Ok(Decoded { data, image: Some((codec, parms.clone())) });
        }
        let max = limits.max_stream_bytes;
        let out = match name.as_slice() {
            b"FlateDecode" | b"Fl" => predict(flate(&data, max, rsm_codec::Format::HttpDeflate)?, parms, max, budget)?,
            // Brotli: anadido a PDF 2.0 por ISO/TS 32001; mismos parametros que Flate.
            b"BrotliDecode" => predict(flate(&data, max, rsm_codec::Format::Brotli)?, parms, max, budget)?,
            b"LZWDecode" | b"LZW" => {
                let early = parms.int("EarlyChange").unwrap_or(1) != 0;
                predict(lzw(&data, early, max)?, parms, max, budget)?
            }
            b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data),
            b"ASCII85Decode" | b"A85" => ascii85(&data, max)?,
            b"RunLengthDecode" | b"RL" => run_length(&data, max)?,
            // El cifrado se resuelve antes; `Crypt` con `Identity` no cambia nada.
            b"Crypt" => data,
            _ => return Err(Error::Unsupported("filtro desconocido")),
        };
        budget.decoded(out.len())?;
        data = out;
    }
    Ok(Decoded { data, image: None })
}

/// Flate (`HttpDeflate`: zlib, o deflate sin envoltura si la cabecera no es de zlib) o Brotli.
fn flate(data: &[u8], max: usize, format: rsm_codec::Format) -> Result<Vec<u8>, Error> {
    use rsm_codec::{Decoder, Error as CE};
    let mut out = Vec::new();
    let mut d = Decoder::new(format, max);
    let r = d.feed(data, &mut out).and_then(|_| d.finish(&mut out));
    match r {
        Ok(()) => Ok(out),
        Err(CE::OutputLimit) => Err(Error::Limit("tamano de un stream decodificado")),
        // Suma de comprobacion mala, datos danados o cortados: lo decodificado hasta ahi vale.
        Err(_) => Ok(out),
    }
}

/// LZW de 9 a 12 bits (7.4.4). `early`: el ancho cambia un codigo antes (por defecto).
fn lzw(data: &[u8], early: bool, max: usize) -> Result<Vec<u8>, Error> {
    const CLEAR: usize = 256;
    const EOD: usize = 257;
    // Cada entrada: prefijo, ultimo byte y primer byte de su cadena.
    let mut prefix = [u16::MAX; 4096];
    let mut last = [0u8; 4096];
    let mut first = [0u8; 4096];
    for b in 0..256 {
        last[b] = b as u8;
        first[b] = b as u8;
    }
    let mut next = 258usize;
    let mut out = Vec::new();
    let mut tmp = Vec::with_capacity(4096);
    let mut width = 9u32;
    let (mut acc, mut nbits) = (0u32, 0u32);
    let mut prev: Option<usize> = None;
    let mut bytes = data.iter();
    loop {
        while nbits < width {
            let Some(&b) = bytes.next() else { return Ok(out) };
            acc = (acc << 8) | b as u32;
            nbits += 8;
        }
        let code = ((acc >> (nbits - width)) & ((1 << width) - 1)) as usize;
        nbits -= width;
        acc &= (1 << nbits) - 1;
        match code {
            CLEAR => {
                next = 258;
                width = 9;
                prev = None;
                continue;
            }
            EOD => return Ok(out),
            _ => {}
        }
        match prev {
            None if code < 256 => {}
            // Primer codigo tras un borrado que no es un byte: datos danados.
            None => return Ok(out),
            Some(p) if code <= next => {
                if next < 4096 {
                    // Si el codigo es el que se define ahora (KwKwK), su primer byte es el del previo.
                    let f = if code < next { first[code] } else { first[p] };
                    prefix[next] = p as u16;
                    last[next] = f;
                    first[next] = first[p];
                    next += 1;
                }
            }
            Some(_) => return Ok(out),
        }
        if code >= next {
            return Ok(out);
        }
        tmp.clear();
        let mut c = code;
        while tmp.len() <= 4096 {
            tmp.push(last[c]);
            if prefix[c] == u16::MAX {
                break;
            }
            c = prefix[c] as usize;
        }
        if out.len() + tmp.len() > max {
            return Err(Error::Limit("tamano de un stream decodificado"));
        }
        out.extend(tmp.iter().rev());
        prev = Some(code);
        width = match next + usize::from(early) {
            ..=511 => 9,
            512..=1023 => 10,
            1024..=2047 => 11,
            _ => 12,
        };
    }
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// ASCIIHexDecode: la salida nunca es mayor que la entrada.
fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    let mut hi = None;
    for &b in data {
        if b == b'>' {
            break;
        }
        let Some(v) = hex_val(b) else { continue };
        match hi.take() {
            Some(h) => out.push((h << 4) | v),
            None => hi = Some(v),
        }
    }
    if let Some(h) = hi {
        out.push(h << 4);
    }
    out
}

/// ASCII85Decode (`z` vale cuatro ceros; `~>` termina).
fn ascii85(data: &[u8], max: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut group = [0u8; 5];
    let mut n = 0;
    let mut i = 0;
    // Prefijo `<~` opcional.
    if data.starts_with(b"<~") {
        i = 2;
    }
    while i < data.len() {
        let b = data[i];
        i += 1;
        if b == b'~' {
            break;
        }
        if crate::lexer::is_white(b) {
            continue;
        }
        if b == b'z' && n == 0 {
            if out.len() + 4 > max {
                return Err(Error::Limit("tamano de un stream decodificado"));
            }
            out.extend_from_slice(&[0; 4]);
            continue;
        }
        if !(b'!'..=b'u').contains(&b) {
            // Caracter invalido: datos danados.
            break;
        }
        group[n] = b - b'!';
        n += 1;
        if n == 5 {
            let v = group.iter().fold(0u64, |a, &d| a * 85 + d as u64);
            if out.len() + 4 > max {
                return Err(Error::Limit("tamano de un stream decodificado"));
            }
            out.extend_from_slice(&(v as u32).to_be_bytes());
            n = 0;
        }
    }
    // Grupo final parcial: se completa con `u` y se toman n-1 bytes.
    if n > 1 {
        for g in group.iter_mut().skip(n) {
            *g = 84;
        }
        let v = group.iter().fold(0u64, |a, &d| a * 85 + d as u64);
        out.extend_from_slice(&(v as u32).to_be_bytes()[..n - 1]);
    }
    Ok(out)
}

/// RunLengthDecode (7.4.5).
fn run_length(data: &[u8], max: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let l = data[i] as usize;
        i += 1;
        if l == 128 {
            break;
        }
        let (add, lit) = if l < 128 { (l + 1, true) } else { (257 - l, false) };
        if out.len() + add > max {
            return Err(Error::Limit("tamano de un stream decodificado"));
        }
        if lit {
            let end = (i + add).min(data.len());
            out.extend_from_slice(&data[i..end]);
            i = end;
        } else {
            let Some(&b) = data.get(i) else { break };
            out.resize(out.len() + add, b);
            i += 1;
        }
    }
    Ok(out)
}

/// Predictores de Flate y LZW (7.4.4.4): 2 es TIFF; 10 a 15, PNG (el filtro va en cada fila).
/// Cobra al presupuesto un paso por cada 64 bytes de filas reservadas y recorridas.
fn predict(data: Vec<u8>, parms: &Dict, max: usize, budget: &mut Budget) -> Result<Vec<u8>, Error> {
    let predictor = parms.int("Predictor").unwrap_or(1);
    if predictor <= 1 {
        return Ok(data);
    }
    let colors = parms.int("Colors").unwrap_or(1);
    let bpc = parms.int("BitsPerComponent").unwrap_or(8);
    let columns = parms.int("Columns").unwrap_or(1);
    if !(1..=32).contains(&colors) || ![1, 2, 4, 8, 16].contains(&bpc) || !(1..=1 << 24).contains(&columns) {
        return Err(Error::Syntax("parametros del predictor", 0));
    }
    let bits_px = (colors * bpc) as usize;
    let row = (columns as usize * bits_px).div_ceil(8);
    let bpp = bits_px.div_ceil(8).max(1);
    if row > max {
        return Err(Error::Limit("tamano de un stream decodificado"));
    }
    match predictor {
        2 => {
            let mut out = data;
            if bpc == 8 {
                for line in out.chunks_mut(row) {
                    for i in bpp..line.len() {
                        line[i] = line[i].wrapping_add(line[i - bpp]);
                    }
                }
            } else if bpc == 16 {
                for line in out.chunks_mut(row) {
                    let step = 2 * colors as usize;
                    let mut i = step;
                    while i + 1 < line.len() {
                        let v = u16::from_be_bytes([line[i], line[i + 1]]).wrapping_add(u16::from_be_bytes([line[i - step], line[i + 1 - step]]));
                        line[i..i + 2].copy_from_slice(&v.to_be_bytes());
                        i += 2;
                    }
                }
            } else {
                // TIFF con menos de 8 bits: por componente dentro de cada fila.
                let c = colors as usize;
                let b = bpc as u32;
                let mask = (1u32 << b) - 1;
                for line in out.chunks_mut(row) {
                    let total = columns as usize * c;
                    let get = |l: &[u8], k: usize| ((l[k * b as usize / 8] as u32) >> (8 - b - (k as u32 * b) % 8)) & mask;
                    for k in c..total {
                        if (k + 1) * b as usize > line.len() * 8 {
                            break;
                        }
                        let v = (get(line, k) + get(line, k - c)) & mask;
                        let byte = k * b as usize / 8;
                        let shift = 8 - b - (k as u32 * b) % 8;
                        line[byte] = (line[byte] & !((mask << shift) as u8)) | ((v << shift) as u8);
                    }
                }
            }
            Ok(out)
        }
        10..=15 => {
            let mut out = Vec::with_capacity(data.len().min(max));
            // Filas del tamano declarado, pero nunca mas de lo que hay: una fila enorme con pocos
            // datos no reserva ni recorre lo declarado.
            let width = row.min(data.len());
            budget.steps(1 + 2 * width as u64 / 64)?;
            let mut prev = vec![0u8; width];
            let mut cur = vec![0u8; width];
            for line in data.chunks(row + 1) {
                let kind = line[0];
                let src = &line[1..];
                cur[..src.len()].copy_from_slice(src);
                let walk = src.len();
                budget.steps(1 + walk as u64 / 64)?;
                for i in 0..walk {
                    let a = if i >= bpp { cur[i - bpp] } else { 0 };
                    let b = prev[i];
                    let c = if i >= bpp { prev[i - bpp] } else { 0 };
                    cur[i] = match kind {
                        1 => cur[i].wrapping_add(a),
                        2 => cur[i].wrapping_add(b),
                        3 => cur[i].wrapping_add(((a as u16 + b as u16) / 2) as u8),
                        4 => cur[i].wrapping_add(paeth(a, b, c)),
                        // 0 y desconocidos: sin filtro.
                        _ => cur[i],
                    };
                }
                if out.len() + src.len() > max {
                    return Err(Error::Limit("tamano de un stream decodificado"));
                }
                out.extend_from_slice(&cur[..src.len()]);
                std::mem::swap(&mut prev, &mut cur);
            }
            Ok(out)
        }
        _ => Err(Error::Unsupported("predictor desconocido")),
    }
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i16 + b as i16 - c as i16;
    let (pa, pb, pc) = ((p - a as i16).abs(), (p - b as i16).abs(), (p - c as i16).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[u8], filters: &str) -> Result<Vec<u8>, Error> {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let mut p = crate::parser::Parser::new(filters.as_bytes(), &l);
        let d = p.object(&mut b).unwrap();
        let chain = filter_chain(d.as_dict().unwrap(), &l)?;
        decode(input, &chain, &l, &mut b).map(|d| d.data)
    }

    #[test]
    fn ascii_filters_and_run_length() {
        assert_eq!(run(b"48656C 6c6F>", "<< /Filter /ASCIIHexDecode >>").unwrap(), b"Hello");
        assert_eq!(run(b"414", "<< /Filter /AHx >>").unwrap(), b"A@");
        assert_eq!(run(b"<~87cURD]i,\"Ebo80~>", "<< /Filter /ASCII85Decode >>").unwrap(), b"Hello World!");
        assert_eq!(run(b"z!!", "<< /Filter /A85 >>").unwrap(), vec![0, 0, 0, 0, 0]);
        assert_eq!(run(&[2, b'a', b'b', b'c', 254, b'x', 128, 9], "<< /Filter /RunLengthDecode >>").unwrap(), b"abcxxx");
    }

    #[test]
    fn flate_with_png_predictor_and_chains() {
        // Dos filas de 3 bytes con filtros PNG Sub y Up.
        let raw = [1u8, 10, 5, 5, 2, 1, 1, 1];
        let z = rsm_codec::deflate::zlib_compress(&raw);
        let out = run(&z, "<< /Filter /FlateDecode /DecodeParms << /Predictor 12 /Columns 3 >> >>").unwrap();
        assert_eq!(out, vec![10, 15, 20, 11, 16, 21]);
        // Cadena: hexadecimal de un flate.
        let hex: String = rsm_codec::deflate::zlib_compress(b"abc").iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(run(hex.as_bytes(), "<< /Filter [/AHx /Fl] >>").unwrap(), b"abc");
        // Brotli (ISO/TS 32001): cadena de un bloque sin comprimir ("abc").
        assert_eq!(run(b"\x0b\x01\x80\x61\x62\x63\x03", "<< /Filter /BrotliDecode >>").unwrap(), b"abc");
        // Flate cortado: lo que se pudo.
        let z = rsm_codec::deflate::zlib_compress(&[7u8; 5000]);
        assert!(run(&z[..z.len() / 2], "<< /Filter /FlateDecode >>").is_ok());
    }

    #[test]
    fn lzw_matches_the_specification_example() {
        // Ejemplo de 7.4.4.2: 45 45 45 45 45 65 45 45 45 66.
        let enc = [0x80, 0x0B, 0x60, 0x50, 0x22, 0x0C, 0x0C, 0x85, 0x01];
        assert_eq!(run(&enc, "<< /Filter /LZWDecode >>").unwrap(), vec![45, 45, 45, 45, 45, 65, 45, 45, 45, 66]);
    }

    #[test]
    fn output_is_bounded_and_image_codecs_pass_through() {
        let bomb = rsm_codec::deflate::zlib_compress(&vec![0u8; 1 << 20]);
        let l = Limits { max_stream_bytes: 1000, ..Limits::default() };
        let mut b = Budget::for_document(&l);
        let chain = vec![(b"FlateDecode".to_vec(), Dict::default())];
        assert_eq!(decode(&bomb, &chain, &l, &mut b), Err(Error::Limit("tamano de un stream decodificado")));
        let rl = [129u8, 0].repeat(100);
        let chain = vec![(b"RunLengthDecode".to_vec(), Dict::default())];
        assert!(decode(&rl, &chain, &l, &mut b).is_err());
        // El presupuesto del documento tambien corta.
        let l = Limits { max_decoded_total: 10, ..Limits::default() };
        let mut b = Budget::for_document(&l);
        let chain = vec![(b"AHx".to_vec(), Dict::default())];
        assert!(decode(b"414243444546474849505152", &chain, &l, &mut b).is_err());
        let out = run(b"\xff\xd8", "<< /Filter [/AHx /DCTDecode] >>");
        assert!(out.is_ok());
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let chain = vec![(b"DCTDecode".to_vec(), Dict::default()), (b"AHx".to_vec(), Dict::default())];
        assert!(matches!(decode(b"x", &chain, &l, &mut b), Err(Error::Unsupported(_))));
        assert!(run(b"x", "<< /Filter /Raro >>").is_err());
        assert!(run(b"x", "<< /Filter /Fl /DecodeParms << /Predictor 12 /Columns 99999999 >> >>").is_err());
    }
}
