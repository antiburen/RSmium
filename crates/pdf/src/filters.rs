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

/// Bytes de entrada por paso que cuesta recorrer un stream sin filtro (copiarlo) o pasarlo a un
/// filtro binario (Flate, Brotli, LZW), que ademas cobran su salida.
pub const INPUT_BYTES_PER_STEP: u64 = 16;
/// Bytes de salida por paso de los filtros que la generan a partir de poca entrada (Flate, Brotli,
/// LZW): medido, unos 2,2 ns por byte inflado.
pub const OUTPUT_BYTES_PER_STEP: u64 = 4;
/// Bytes de entrada por paso de ASCIIHexDecode (medido: de 2,3 a 3,7 ns por byte, blancos
/// incluidos).
pub const HEX_BYTES_PER_STEP: u64 = 3;
/// Bytes de entrada por paso de ASCII85Decode (medido: de 5 a 8,6 ns por byte).
pub const A85_BYTES_PER_STEP: u64 = 1;
/// Bytes de entrada por paso de RunLengthDecode (medido: de 4 a 5 ns por byte).
pub const TEXT_BYTES_PER_STEP: u64 = 2;

/// Aplica la cadena de filtros a `input`. Cada filtro cobra lo que recorre de su entrada (y los que
/// inflan, lo que producen): un stream grande que decodifica a nada cuesta lo que se lee.
pub fn decode(input: &[u8], chain: &[(Vec<u8>, Dict)], limits: &Limits, budget: &mut Budget) -> Result<Decoded, Error> {
    let mut data: std::borrow::Cow<'_, [u8]> = std::borrow::Cow::Borrowed(input);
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
            budget.steps(1 + data.len() as u64 / INPUT_BYTES_PER_STEP)?;
            return Ok(Decoded { data: data.into_owned(), image: Some((codec, parms.clone())) });
        }
        let max = limits.max_stream_bytes;
        let (per_in, per_out) = match name.as_slice() {
            b"ASCIIHexDecode" | b"AHx" => (HEX_BYTES_PER_STEP, 0),
            b"ASCII85Decode" | b"A85" => (A85_BYTES_PER_STEP, 0),
            // RunLength da hasta 64 bytes por byte de entrada: cobra su salida como los demas.
            b"RunLengthDecode" | b"RL" => (TEXT_BYTES_PER_STEP, OUTPUT_BYTES_PER_STEP),
            // Flate y Brotli cobran su salida (y sus tablas) mientras decodifican.
            b"Crypt" | b"FlateDecode" | b"Fl" | b"BrotliDecode" => (INPUT_BYTES_PER_STEP, 0),
            _ => (INPUT_BYTES_PER_STEP, OUTPUT_BYTES_PER_STEP),
        };
        budget.steps(1 + data.len() as u64 / per_in)?;
        let out = match name.as_slice() {
            b"FlateDecode" | b"Fl" => predict(flate(&data, max, rsm_codec::Format::HttpDeflate, budget)?, parms, max, budget)?,
            // Brotli: anadido a PDF 2.0 por ISO/TS 32001; mismos parametros que Flate.
            b"BrotliDecode" => predict(flate(&data, max, rsm_codec::Format::Brotli, budget)?, parms, max, budget)?,
            b"LZWDecode" | b"LZW" => {
                let early = parms.int("EarlyChange").unwrap_or(1) != 0;
                predict(capped(budget, max, |cap| lzw(&data, early, cap))?, parms, max, budget)?
            }
            b"ASCIIHexDecode" | b"AHx" => ascii_hex(&data),
            b"ASCII85Decode" | b"A85" => ascii85(&data, max)?,
            b"RunLengthDecode" | b"RL" => capped(budget, max, |cap| run_length(&data, cap))?,
            // El cifrado se resuelve antes; `Crypt` con `Identity` no cambia nada.
            b"Crypt" => data.into_owned(),
            _ => return Err(Error::Unsupported("filtro desconocido")),
        };
        if let Some(n) = (out.len() as u64).checked_div(per_out) {
            budget.steps(n)?;
        }
        budget.decoded(out.len())?;
        data = std::borrow::Cow::Owned(out);
    }
    if let std::borrow::Cow::Borrowed(d) = data {
        // Sin filtros: la copia.
        budget.steps(1 + d.len() as u64 / INPUT_BYTES_PER_STEP)?;
    }
    Ok(Decoded { data: data.into_owned(), image: None })
}

/// Unidades de trabajo de tablas de Huffman (longitudes leidas y entradas escritas, ver
/// `rsm_codec::Decoder::table_work`) por paso (medido: de 2 a 5,3 ns cada una; un bloque dinamico
/// vacio de deflate, de 11 bytes, construye unas 1700).
pub const TABLE_WORK_PER_STEP: u64 = 2;
/// Entrada que se da de una vez al descompresor: entre trozo y trozo se cobra lo hecho, y el
/// presupuesto corta un stream caro sin esperar a que acabe.
const FLATE_PIECE: usize = 16 << 10;

/// Flate (`HttpDeflate`: zlib, o deflate sin envoltura si la cabecera no es de zlib) o Brotli.
/// Cobra lo que produce y las tablas que construye segun avanza.
/// Salida maxima que el presupuesto deja cobrar (a [`OUTPUT_BYTES_PER_STEP`]), sin pasar de `max`:
/// lo que se decodifica antes de cobrarlo no puede ser mas de lo que se podra pagar.
fn affordable(budget: &Budget, max: usize) -> usize {
    let a = budget.steps_left().saturating_add(1).saturating_mul(OUTPUT_BYTES_PER_STEP);
    (max as u64).min(a) as usize
}

/// `f` con la salida acotada por [`affordable`]; si se queda en ese tope por el presupuesto, el
/// error es el del presupuesto.
fn capped(budget: &mut Budget, max: usize, f: impl FnOnce(usize) -> Result<Vec<u8>, Error>) -> Result<Vec<u8>, Error> {
    let cap = affordable(budget, max);
    match f(cap) {
        Err(Error::Limit("tamano de un stream decodificado")) if cap < max => budget.steps(budget.steps_left() + 1).and(Err(Error::Limit("trabajo"))),
        r => r,
    }
}

fn flate(data: &[u8], max: usize, format: rsm_codec::Format, budget: &mut Budget) -> Result<Vec<u8>, Error> {
    use rsm_codec::{Decoder, Error as CE};
    let mut out = Vec::new();
    // Un trozo de Brotli de pocos bytes puede pedir megas (copias de hasta 16 MB), que se cobran
    // al volver de `feed`.
    let cap = affordable(budget, max);
    let mut d = Decoder::new(format, cap);
    let (mut charged_out, mut charged_work) = (0u64, 0u64);
    let mut charge = |d: &Decoder, out: &Vec<u8>, budget: &mut Budget| -> Result<(), Error> {
        let (o, w) = (out.len() as u64, d.table_work());
        budget.steps((o - charged_out) / OUTPUT_BYTES_PER_STEP + (w - charged_work) / TABLE_WORK_PER_STEP)?;
        // Lo que no llega a un paso se cobra con el siguiente trozo.
        charged_out += (o - charged_out) / OUTPUT_BYTES_PER_STEP * OUTPUT_BYTES_PER_STEP;
        charged_work += (w - charged_work) / TABLE_WORK_PER_STEP * TABLE_WORK_PER_STEP;
        Ok(())
    };
    let mut r = Ok(());
    for piece in data.chunks(FLATE_PIECE) {
        let f = d.feed(piece, &mut out);
        charge(&d, &out, budget)?;
        match f {
            Err(e) => {
                r = Err(e);
                break;
            }
            Ok(rsm_codec::Status::Done) => break,
            Ok(_) => {}
        }
    }
    if r.is_ok() {
        r = d.finish(&mut out);
        charge(&d, &out, budget)?;
    }
    match r {
        Ok(()) => Ok(out),
        // Por el presupuesto: el error es el suyo.
        Err(CE::OutputLimit) if cap < max => budget.steps(budget.steps_left() + 1).and(Err(Error::Limit("trabajo"))),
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

/// Valor de cada byte en ASCIIHexDecode: 0 a 15 los digitos, `HEX_END` el `>` y `HEX_SKIP` lo
/// demas (blancos y caracteres invalidos, que se saltan).
const HEX_SKIP: u8 = 16;
const HEX_END: u8 = 17;
const HEX: [u8; 256] = {
    let mut t = [HEX_SKIP; 256];
    let mut i = 0;
    while i < 10 {
        t[b'0' as usize + i] = i as u8;
        i += 1;
    }
    let mut i = 0;
    while i < 6 {
        t[b'a' as usize + i] = 10 + i as u8;
        t[b'A' as usize + i] = 10 + i as u8;
        i += 1;
    }
    t[b'>' as usize] = HEX_END;
    t
};

/// ASCIIHexDecode: la salida nunca es mayor que la entrada.
fn ascii_hex(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() / 2);
    // Medio byte pendiente (en los 4 bits altos) o ninguno.
    let mut hi: Option<u8> = None;
    let mut rest = data;
    'outer: loop {
        // Pares de digitos seguidos: el caso comun, sin estado.
        if hi.is_none() {
            while let [a, b, tail @ ..] = rest {
                let (x, y) = (HEX[*a as usize], HEX[*b as usize]);
                if x >= 16 || y >= 16 {
                    break;
                }
                out.push((x << 4) | y);
                rest = tail;
            }
        }
        let Some((&b, tail)) = rest.split_first() else { break };
        rest = tail;
        match HEX[b as usize] {
            HEX_END => break 'outer,
            HEX_SKIP => {}
            v => match hi.take() {
                Some(h) => out.push((h << 4) | v),
                None => hi = Some(v),
            },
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
    fn ascii_hex_skips_blanks_and_junk_and_pads_the_last_nibble() {
        assert_eq!(ascii_hex(b"4a 4B\n\t6 c>7f"), b"JKl");
        assert_eq!(ascii_hex(b"414"), b"A@");
        assert_eq!(ascii_hex(b"4z1g4"), b"A@");
        assert_eq!(ascii_hex(b">41"), b"");
        assert_eq!(ascii_hex(b""), b"");
        let all: Vec<u8> = (0..=255u8).collect();
        let hex: String = all.iter().map(|b| format!("{b:02X} ")).collect();
        assert_eq!(ascii_hex(hex.as_bytes()), all);
    }

    fn charged(input: &[u8], chain: &[&[u8]]) -> u64 {
        let l = Limits::default();
        let mut b = Budget::for_document(&l);
        let chain: Vec<_> = chain.iter().map(|f| (f.to_vec(), Dict::default())).collect();
        let _ = decode(input, &chain, &l, &mut b);
        b.steps_total()
    }

    #[test]
    fn every_filter_charges_the_input_it_reads() {
        // Las tasas medidas (pasos de unos 10 ns), fijadas aqui con su valor.
        let n = 1 << 20;
        let blanks = vec![b' '; n];
        let n = n as u64;
        // Sin filtro (copiarlo) e imagenes que pasan sin decodificar: 16 bytes por paso.
        assert!(charged(&blanks, &[]) >= n / 16);
        assert!(charged(&blanks, &[b"DCTDecode"]) >= n / 16);
        assert!(charged(&blanks, &[b"Crypt"]) >= n / 16);
        // Blancos que decodifican a nada: 3 bytes por paso en hexadecimal, uno en ASCII85.
        assert!(charged(&blanks, &[b"AHx"]) >= n / 3);
        assert!(charged(&blanks, &[b"A85"]) >= n);
        // Basura que no inflan (16) y RunLength (2).
        assert!(charged(&vec![0xff; n as usize], &[b"FlateDecode"]) >= n / 16);
        assert!(charged(&[1, b'a', b'b'].repeat(n as usize / 3), &[b"RunLengthDecode"]) >= n / 2 - 1);
        // RunLength tambien por su salida: 2 bytes que dan 128.
        assert!(charged(&[129, 0].repeat(n as usize / 2), &[b"RunLengthDecode"]) >= n / 2 * 128 / 4);
        // Lo que se infla, por su salida: 4 bytes por paso.
        let z = rsm_codec::deflate::zlib_compress(&vec![0u8; n as usize]);
        assert!(charged(&z, &[b"FlateDecode"]) >= n / 4);
    }

    /// Bits de deflate y brotli (del menos significativo al mas).
    struct Bw {
        out: Vec<u8>,
        acc: u64,
        n: u32,
    }

    impl Bw {
        fn put(&mut self, v: u64, bits: u32) {
            self.acc |= v << self.n;
            self.n += bits;
            while self.n >= 8 {
                self.out.push(self.acc as u8);
                self.acc >>= 8;
                self.n -= 8;
            }
        }

        fn finish(mut self) -> Vec<u8> {
            if self.n > 0 {
                self.out.push(self.acc as u8);
            }
            self.out
        }
    }

    /// Zlib de `k` bloques dinamicos vacios (11 bytes cada uno, sin salida) y un fin fijo.
    fn empty_dynamic_blocks(k: usize) -> Vec<u8> {
        let mut b = Bw { out: Vec::new(), acc: 0, n: 0 };
        for _ in 0..k {
            // No final, dinamico, HLIT 257, HDIST 1, HCLEN 18: codigos de longitud 1 y 18.
            b.put(0, 1);
            b.put(2, 2);
            b.put(0, 10);
            b.put(14, 4);
            for i in 0..18 {
                b.put(if i == 2 || i == 17 { 1 } else { 0 }, 3);
            }
            // Literal 0 de longitud 1, 255 ceros, fin de bloque y distancia 0 de longitud 1; EOB.
            b.put(0, 1);
            b.put(1, 1);
            b.put(127, 7);
            b.put(1, 1);
            b.put(106, 7);
            b.put(0, 1);
            b.put(0, 1);
            b.put(1, 1);
        }
        b.put(1, 1);
        b.put(1, 2);
        b.put(0, 7);
        let mut z = vec![0x78, 0x01];
        z.extend(b.finish());
        z.extend_from_slice(&1u32.to_be_bytes());
        z
    }

    /// Brotli con un meta-bloque de 256 arboles de literales (codigos simples de dos simbolos,
    /// 20 bits cada uno), cortado tras ellos.
    fn brotli_many_trees() -> Vec<u8> {
        let mut b = Bw { out: Vec::new(), acc: 0, n: 0 };
        // WBITS 16; no ultimo, MLEN 1, comprimido.
        b.put(0, 1);
        b.put(0, 1);
        b.put(0, 2);
        b.put(0, 16);
        b.put(0, 1);
        // Un tipo de bloque por categoria, NPOSTFIX 0, NDIRECT 0, modo de contexto.
        b.put(0, 3);
        b.put(0, 2);
        b.put(0, 4);
        b.put(0, 2);
        // 256 arboles de literales con un mapa de contexto todo a 0 (un codigo de un simbolo).
        b.put(1, 1);
        b.put(7, 3);
        b.put(127, 7);
        b.put(0, 1);
        b.put(1, 2);
        b.put(0, 2);
        b.put(0, 8);
        b.put(0, 1);
        // Un arbol de distancias.
        b.put(0, 1);
        for _ in 0..256 {
            b.put(1, 2);
            b.put(1, 2);
            b.put(0, 8);
            b.put(1, 8);
        }
        b.finish()
    }

    /// Brotli de `k` meta-bloques de un byte con 256 tipos de bloque de literales y 256 arboles:
    /// mapa de contexto de 16384 entradas (leidas con 0 bits) y, si `imtf`, move-to-front inverso
    /// de indices 255. Todos los arboles son de un simbolo: ninguna tabla que construir.
    fn brotli_context_maps(k: usize, imtf: bool) -> Vec<u8> {
        let mut b = Bw { out: Vec::new(), acc: 0, n: 0 };
        b.put(0, 1);
        for _ in 0..k {
            // No ultimo, MLEN 1, comprimido; NBLTYPESL 256 con arboles de tipos y cuentas de un
            // simbolo; un tipo de insercion y de distancia; NPOSTFIX y NDIRECT 0; 256 modos.
            b.put(0, 20);
            for (v, n) in [(1, 1), (7, 3), (127, 7), (1, 2), (0, 2), (0, 9), (1, 2), (0, 2), (0, 5), (0, 2), (0, 1), (0, 1), (0, 6)] {
                b.put(v, n);
            }
            b.put(0, 512);
            // NTREESL 256: mapa sin RLE con un arbol de un simbolo (255) e IMTF; NTREESD 1.
            for (v, n) in [(1, 1), (7, 3), (127, 7), (0, 1), (1, 2), (0, 2), (255, 8), (imtf as u64, 1), (0, 1)] {
                b.put(v, n);
            }
            for _ in 0..256 {
                b.put(1, 2);
                b.put(0, 2);
                b.put(65, 8);
            }
            // Insercion 1 y copia 2 con la ultima distancia; distancias.
            for (v, n) in [(1, 2), (0, 2), (8, 10), (1, 2), (0, 2), (0, 6)] {
                b.put(v, n);
            }
        }
        b.put(3, 2);
        b.finish()
    }

    #[test]
    fn brotli_context_maps_are_charged() {
        // Unos 460 bytes por meta-bloque que dan un byte pero leen 256 modos y 16384 entradas de
        // mapa (antes ~9000 ns por paso). Cobrado: 65 por tipo de bloque, uno por entrada y, con
        // IMTF, otra por entrada y 1/64 de lo que mueve (255).
        let mut steps = [0u64; 2];
        for imtf in [false, true] {
            let br = brotli_context_maps(100, imtf);
            assert_eq!(rsm_codec::brotli_decompress(&br, 1 << 20).unwrap(), b"A".repeat(100));
            assert!(br.len() < 100 * 470);
            steps[imtf as usize] = charged(&br, &[b"BrotliDecode"]);
        }
        assert!(steps[0] >= 100 * (256 * 65 + 16384) / TABLE_WORK_PER_STEP, "{steps:?}");
        assert!(steps[1] - steps[0] >= 100 * (16384 + 16384 * 255 / 64) / TABLE_WORK_PER_STEP, "{steps:?}");
    }

    /// LZW que llena el diccionario con cadenas de ceros cada vez mas largas y repite la ultima
    /// (4096 bytes por codigo de 12 bits).
    fn lzw_bomb(reps: usize) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut acc, mut nb) = (0u64, 0u32);
        let mut put = |c: u64, w: u32, out: &mut Vec<u8>| {
            acc = (acc << w) | c;
            nb += w;
            while nb >= 8 {
                out.push((acc >> (nb - 8)) as u8);
                nb -= 8;
            }
        };
        put(256, 9, &mut out);
        put(0, 9, &mut out);
        for next in 258..4096usize {
            let w = match next + 1 {
                ..=511 => 9,
                512..=1023 => 10,
                1024..=2047 => 11,
                _ => 12,
            };
            put(next as u64, w, &mut out);
        }
        for _ in 0..reps {
            put(4095, 12, &mut out);
        }
        put(0, 7, &mut out);
        out
    }

    /// Brotli de `k` meta-bloques de un byte con 256 arboles de literales de un simbolo (sin
    /// tablas que construir) y un mapa de contexto de 64 ceros.
    fn brotli_single_trees(k: usize) -> Vec<u8> {
        let mut b = Bw { out: Vec::new(), acc: 0, n: 0 };
        b.put(0, 1);
        for _ in 0..k {
            // No ultimo, MLEN 1, comprimido; un tipo de bloque en cada categoria; NPOSTFIX, NDIRECT y
            // el modo de contexto a 0.
            b.put(0, 31);
            for (v, n) in [(1, 1), (7, 3), (127, 7), (0, 1), (1, 2), (0, 2), (0, 8), (0, 1), (0, 1)] {
                b.put(v, n);
            }
            for _ in 0..256 {
                b.put(1, 2);
                b.put(0, 2);
                b.put(65, 8);
            }
            for (v, n) in [(1, 2), (0, 2), (8, 10), (1, 2), (0, 2), (0, 6)] {
                b.put(v, n);
            }
        }
        b.put(3, 2);
        b.finish()
    }

    #[test]
    fn single_symbol_trees_are_charged() {
        // Cada codigo de prefijo cuesta su lectura (16 unidades) y, con un solo simbolo, las 256
        // entradas de su raiz.
        let br = brotli_single_trees(100);
        assert_eq!(rsm_codec::brotli_decompress(&br, 1 << 20).unwrap(), b"A".repeat(100));
        assert!(charged(&br, &[b"BrotliDecode"]) >= 100 * 256 * (16 + 256) / TABLE_WORK_PER_STEP);
    }

    #[test]
    fn every_inflating_filter_stops_at_what_the_budget_can_pay() {
        // RunLength (2 bytes, 128 de salida) y LZW (12 bits, 4096) con un presupuesto que paga su
        // entrada y poco mas: no decodifican mas de lo que se puede cobrar (sin el tope, millones
        // de pasos).
        let l = Limits::default();
        for (name, data) in [(b"RunLengthDecode".as_slice(), [129u8, 0].repeat(100_000)), (b"LZWDecode", lzw_bomb(10_000))] {
            let max = data.len() as u64;
            let mut budget = Budget::new(&l, max);
            let chain = vec![(name.to_vec(), Dict::default())];
            assert_eq!(decode(&data, &chain, &l, &mut budget).unwrap_err(), Error::Limit("trabajo del documento"));
            assert!(budget.steps_total() <= max + 1002, "{name:?} {}", budget.steps_total());
        }
    }

    #[test]
    fn the_cap_is_what_is_left_of_the_budget() {
        // Con 9000 de 10000 pasos gastados, el tope es lo que pagan los 1000 restantes.
        let bomb = rsm_codec::deflate::zlib_compress(&vec![0u8; 1 << 20]);
        let l = Limits::default();
        let mut budget = Budget::new(&l, 10_000);
        budget.steps(9000).unwrap();
        let chain = vec![(b"FlateDecode".to_vec(), Dict::default())];
        assert_eq!(decode(&bomb, &chain, &l, &mut budget).unwrap_err(), Error::Limit("trabajo del documento"));
        assert!(budget.steps_total() <= 9000 + 2002, "{}", budget.steps_total());
    }

    #[test]
    fn output_stops_at_what_the_budget_can_pay() {
        // Un trozo de entrada de 1 KB infla 1 MB; con 1000 pasos libres no se llega a inflar mas
        // de lo que se puede cobrar (antes se cobraban los 262.144 pasos del trozo entero).
        let bomb = rsm_codec::deflate::zlib_compress(&vec![0u8; 1 << 20]);
        assert!(bomb.len() < FLATE_PIECE);
        let l = Limits::default();
        let mut budget = Budget::new(&l, 1000);
        let chain = vec![(b"FlateDecode".to_vec(), Dict::default())];
        assert_eq!(decode(&bomb, &chain, &l, &mut budget).unwrap_err(), Error::Limit("trabajo del documento"));
        // Como mucho el doble: lo que se podia pagar y lo que se cobra al cortar.
        assert!(budget.steps_total() <= 2002, "{}", budget.steps_total());
        // Con presupuesto, el limite del stream sigue siendo el suyo.
        let small = Limits { max_stream_bytes: 1000, ..Limits::default() };
        let mut budget = Budget::new(&small, 1 << 30);
        assert_eq!(decode(&bomb, &chain, &small, &mut budget).unwrap_err(), Error::Limit("tamano de un stream decodificado"));
    }

    #[test]
    fn huffman_tables_are_charged_even_without_output() {
        // Cada bloque dinamico vacio lee unas 300 longitudes y escribe unas 700 entradas de tablas
        // (raices de 9, 6 y 7 bits, como zlib): 2 por paso.
        let z = empty_dynamic_blocks(1000);
        assert_eq!(run(&z, "<< /Filter /FlateDecode >>").unwrap(), b"");
        assert!(charged(&z, &[b"FlateDecode"]) >= 1000 * 950 / 2);
        // Bloques guardados vacios (5 bytes, sin tablas ni salida): su cabecera, 16 unidades.
        let mut z = vec![0x78, 0x01];
        for _ in 0..100_000 {
            z.extend([0, 0, 0, 0xff, 0xff]);
        }
        z.extend([1, 0, 0, 0xff, 0xff, 0, 0, 0, 1]);
        assert_eq!(run(&z, "<< /Filter /FlateDecode >>").unwrap(), b"");
        assert!(charged(&z, &[b"FlateDecode"]) >= 100_000 * 16 / TABLE_WORK_PER_STEP);
        // Meta-bloques de metadatos vacios de Brotli (un byte cada uno): lo mismo.
        let mut b = Bw { out: Vec::new(), acc: 0, n: 0 };
        b.put(0, 1);
        for _ in 0..100_000 {
            // No ultimo, MNIBBLES 0 (metadatos), reservado, MSKIPBYTES 0 y relleno.
            b.put(0b0110, 4);
            b.put(0, 2);
            b.put(0, 8 - (b.n % 8));
        }
        b.put(3, 2);
        let br = b.finish();
        assert_eq!(rsm_codec::brotli_decompress(&br, 1 << 20).unwrap(), b"");
        assert!(charged(&br, &[b"BrotliDecode"]) >= 100_000 * 16 / TABLE_WORK_PER_STEP);
        // Brotli: 256 arboles de 256 simbolos (512 entradas cada uno) en 650 bytes.
        let br = brotli_many_trees();
        assert!(br.len() < 700);
        assert!(charged(&br, &[b"BrotliDecode"]) >= 256 * 512 / 2);
        // El presupuesto corta el stream mientras se decodifica, sin esperar a su final.
        let l = Limits::default();
        let mut budget = Budget::new(&l, 100_000);
        let z = empty_dynamic_blocks(100_000);
        assert_eq!(decode(&z, &[(b"Fl".to_vec(), Dict::default())], &l, &mut budget).unwrap_err(), Error::Limit("trabajo del documento"));
        // Como mucho un trozo de entrada de mas (16 KB: unos 1,3 millones de pasos de los 84 del
        // stream entero).
        assert!(budget.steps_total() < 1_500_000, "{}", budget.steps_total());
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
