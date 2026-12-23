//! Base64 y hexadecimal de `Uint8Array`: `fromBase64`, `fromHex`, `toBase64`, `toHex`,
//! `setFromBase64` y `setFromHex`.

use crate::builtins::*;
use crate::heap::MAX_STR_LEN;
use crate::strings::{Str, View};

const STD: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
const URL: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";

#[derive(Clone, Copy, PartialEq)]
enum LastChunk {
    Loose,
    Strict,
    StopBeforePartial,
}

/// Lo que se ha decodificado: caracteres leidos, los bytes y si despues hubo un error.
struct Decoded {
    read: usize,
    bytes: Vec<u8>,
    error: bool,
}

fn whitespace(c: u16) -> bool {
    matches!(c, 0x09 | 0x0a | 0x0c | 0x0d | 0x20)
}

fn sextet(c: u16, url: bool) -> Option<u8> {
    let c = u8::try_from(c).ok()?;
    Some(match c {
        b'A'..=b'Z' => c - b'A',
        b'a'..=b'z' => c - b'a' + 26,
        b'0'..=b'9' => c - b'0' + 52,
        b'+' if !url => 62,
        b'/' if !url => 63,
        b'-' if url => 62,
        b'_' if url => 63,
        _ => return None,
    })
}

/// DecodeBase64Chunk: de 2 a 4 sextetos a 1-3 bytes. Con `strict`, los bits que sobran deben ser 0.
fn chunk_bytes(chunk: &[u8], strict: bool, out: &mut Vec<u8>) -> bool {
    let mut v = 0u32;
    for i in 0..4 {
        v = v << 6 | u32::from(chunk.get(i).copied().unwrap_or(0));
    }
    let b = v.to_be_bytes();
    let n = chunk.len().saturating_sub(1);
    if strict && b[1 + n..].iter().any(|&x| x != 0) {
        return false;
    }
    out.extend_from_slice(&b[1..1 + n]);
    true
}

/// FromBase64 sobre las unidades `at(0..len)`, sin pasar de `max` bytes.
fn decode(at: impl Fn(usize) -> u16, len: usize, url: bool, last: LastChunk, max: usize) -> Decoded {
    let mut bytes = Vec::with_capacity(max.min(len / 4 * 3 + 3));
    if max == 0 {
        return Decoded { read: 0, bytes, error: false };
    }
    let (mut read, mut i) = (0, 0);
    let mut chunk = [0u8; 4];
    let mut n = 0;
    let skip = |mut i: usize| {
        while i < len && whitespace(at(i)) {
            i += 1;
        }
        i
    };
    macro_rules! stop {
        ($read:expr, $error:expr) => {
            return Decoded { read: $read, bytes, error: $error }
        };
    }
    loop {
        i = skip(i);
        if i == len {
            if n > 0 {
                match last {
                    LastChunk::StopBeforePartial => stop!(read, false),
                    LastChunk::Loose if n > 1 => {
                        chunk_bytes(&chunk[..n], false, &mut bytes);
                    }
                    _ => stop!(read, true),
                }
            }
            stop!(len, false);
        }
        let c = at(i);
        i += 1;
        if c == u16::from(b'=') {
            if n < 2 {
                stop!(read, true);
            }
            i = skip(i);
            if n == 2 {
                if i == len {
                    stop!(read, last != LastChunk::StopBeforePartial);
                }
                if at(i) == u16::from(b'=') {
                    i = skip(i + 1);
                }
                // Con un solo `=` de dos, lo siguiente es un error.
                else {
                    stop!(read, true);
                }
            }
            if i < len {
                stop!(read, true);
            }
            if !chunk_bytes(&chunk[..n], last == LastChunk::Strict, &mut bytes) {
                stop!(read, true);
            }
            stop!(len, false);
        }
        let Some(s) = sextet(c, url) else { stop!(read, true) };
        let room = max - bytes.len();
        if (room == 1 && n == 2) || (room == 2 && n == 3) {
            stop!(read, false);
        }
        chunk[n] = s;
        n += 1;
        if n == 4 {
            chunk_bytes(&chunk, false, &mut bytes);
            n = 0;
            read = i;
            if bytes.len() == max {
                stop!(read, false);
            }
        }
    }
}

/// FromHex, sin pasar de `max` bytes.
fn decode_hex(at: impl Fn(usize) -> u16, len: usize, max: usize) -> Decoded {
    let mut bytes = Vec::with_capacity(max.min(len / 2));
    if !len.is_multiple_of(2) {
        return Decoded { read: 0, bytes, error: true };
    }
    let digit = |c: u16| u8::try_from(c).ok().and_then(|c| char::from(c).to_digit(16));
    let mut read = 0;
    while read < len && bytes.len() < max {
        let (Some(h), Some(l)) = (digit(at(read)), digit(at(read + 1))) else {
            return Decoded { read, bytes, error: true };
        };
        bytes.push((h * 16 + l) as u8);
        read += 2;
    }
    Decoded { read, bytes, error: false }
}

/// Decodifica la cadena `v` (tiene que ser una cadena: no se convierte).
fn decode_value(rt: &mut Runtime, s: Str, url: bool, last: Option<LastChunk>, max: usize) -> Res<Decoded> {
    rt.work(s.len())?;
    let view: View = s.view();
    let at = |i| view.at(i).unwrap_or(0);
    Ok(match last {
        Some(last) => decode(at, s.len(), url, last, max),
        None => decode_hex(at, s.len(), max),
    })
}

fn string_arg(rt: &mut Runtime, v: Value) -> Res<Str> {
    match v.as_str() {
        Some(s) => Ok(rt.s(s)),
        None => Err(rt.type_err("Input must be a string")),
    }
}

/// GetOptionsObject.
fn options(rt: &mut Runtime, v: Value) -> Res<Option<ObjId>> {
    match v.as_obj() {
        Some(o) => Ok(Some(o)),
        None if v.is_undefined() => Ok(None),
        None => Err(rt.type_err("Options must be an object")),
    }
}

/// Opcion de texto `name`: la posicion en `values` (0 si falta).
fn choice(rt: &mut Runtime, opts: Option<ObjId>, name: &str, values: &[&str]) -> Res<usize> {
    let Some(o) = opts else { return Ok(0) };
    let k = rt.key(name);
    let v = rt.get_o(o, k)?;
    if v.is_undefined() {
        return Ok(0);
    }
    if let Some(s) = v.as_str() {
        let s = rt.s(s);
        if let Some(i) = values.iter().position(|x| s.eq_ascii(x)) {
            return Ok(i);
        }
    }
    Err(rt.type_err(&format!("Invalid value for option '{name}'")))
}

fn alphabet(rt: &mut Runtime, opts: Option<ObjId>) -> Res<bool> {
    Ok(choice(rt, opts, "alphabet", &["base64", "base64url"])? == 1)
}

fn last_chunk(rt: &mut Runtime, opts: Option<ObjId>) -> Res<LastChunk> {
    let i = choice(rt, opts, "lastChunkHandling", &["loose", "strict", "stop-before-partial"])?;
    Ok([LastChunk::Loose, LastChunk::Strict, LastChunk::StopBeforePartial][i])
}

/// `this` debe ser un Uint8Array (de cualquier realm).
fn this_bytes(rt: &mut Runtime, v: Value) -> Res<TypedData> {
    match v.as_obj().map(|o| &rt.heap.obj(o).kind) {
        Some(Kind::Typed(t)) if t.kind == TKind::U8 => Ok(**t),
        _ => Err(rt.type_err("this is not a Uint8Array")),
    }
}

/// Bytes que ve ahora; TypeError si esta separado o fuera de su buffer.
fn view_size(rt: &mut Runtime, t: &TypedData) -> Res<usize> {
    match rt.view_len(t) {
        Some(n) => Ok(n),
        None => Err(rt.type_err("Cannot perform operation on a detached or out-of-bounds ArrayBuffer")),
    }
}

fn syntax_error(rt: &mut Runtime) -> Value {
    rt.err(ErrKind::Syntax, "Invalid base64 or hex string")
}

/// Un Uint8Array nuevo con estos bytes.
fn new_bytes(rt: &mut Runtime, bytes: &[u8]) -> Res<Value> {
    let proto = Value::obj(rt.proto(P::Uint8));
    let o = rt.typed_alloc(TKind::U8, bytes.len(), proto)?;
    if let Some(t) = rt.tdata(o) {
        rt.write_span(t.buffer, 0, bytes.len(), |d| d.copy_from_slice(bytes));
    }
    Ok(Value::obj(o))
}

/// fromBase64 (0) y fromHex (1).
fn from_text(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let s = string_arg(rt, rt.arg(&a, 0))?;
    let (url, last) = if which == 0 {
        let opts = options(rt, rt.arg(&a, 1))?;
        let url = alphabet(rt, opts)?;
        (url, Some(last_chunk(rt, opts)?))
    } else {
        (false, None)
    };
    let out = decode_value(rt, s, url, last, usize::MAX)?;
    if out.error {
        return Err(syntax_error(rt));
    }
    new_bytes(rt, &out.bytes)
}

/// setFromBase64 (0) y setFromHex (1): escribe lo decodificado (tambien antes de un error).
fn set_from_text(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_bytes(rt, a.this)?;
    let s = string_arg(rt, rt.arg(&a, 0))?;
    let (url, last) = if which == 0 {
        let opts = options(rt, rt.arg(&a, 1))?;
        let url = alphabet(rt, opts)?;
        (url, Some(last_chunk(rt, opts)?))
    } else {
        (false, None)
    };
    let max = view_size(rt, &t)?;
    let out = decode_value(rt, s, url, last, max)?;
    let written = out.bytes.len();
    rt.write_span(t.buffer, t.offset, written, |d| d.copy_from_slice(&out.bytes));
    if out.error {
        return Err(syntax_error(rt));
    }
    let r = rt.new_object();
    rt.keep(Value::obj(r));
    for (name, v) in [("read", out.read), ("written", written)] {
        let k = rt.key(name);
        rt.def(r, k, Value::number(v as f64), A_WEC);
    }
    Ok(Value::obj(r))
}

fn encode_base64(data: &[u8], url: bool, pad: bool) -> Vec<u8> {
    let table = if url { URL } else { STD };
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let v = c.iter().enumerate().fold(0u32, |v, (i, &b)| v | u32::from(b) << (16 - 8 * i));
        for i in 0..=c.len() {
            out.push(table[(v >> (18 - 6 * i) & 63) as usize]);
        }
    }
    while pad && !out.len().is_multiple_of(4) {
        out.push(b'=');
    }
    out
}

/// toBase64 (0) y toHex (1).
fn to_text(rt: &mut Runtime, a: Args) -> Res<Value> {
    let (which, _) = rt.fn_data(&a);
    let t = this_bytes(rt, a.this)?;
    let (mut url, mut pad) = (false, true);
    if which == 0 {
        let opts = options(rt, rt.arg(&a, 0))?;
        url = alphabet(rt, opts)?;
        if let Some(o) = opts {
            let k = rt.key("omitPadding");
            let v = rt.get_o(o, k)?;
            pad = !rt.truthy(v);
        }
    }
    let n = view_size(rt, &t)?;
    let len = if which == 0 { n.div_ceil(3) * 4 } else { n.saturating_mul(2) };
    if len > MAX_STR_LEN {
        return Err(rt.range_err("Invalid string length"));
    }
    rt.charge(len + n)?;
    rt.work(n)?;
    let mut data = vec![0; n];
    if !rt.buf(t.buffer).is_some_and(|b| b.read(t.offset, &mut data)) {
        data.clear();
    }
    let out = if which == 0 {
        encode_base64(&data, url, pad)
    } else {
        let digits = b"0123456789abcdef";
        data.iter().flat_map(|&b| [digits[usize::from(b >> 4)], digits[usize::from(b & 15)]]).collect()
    };
    Ok(rt.new_string(Str::from_l1(&out)))
}

pub(super) fn init(rt: &mut Runtime) {
    let proto = rt.proto(P::Uint8);
    let ctor = rt.typed_ctor_of(P::Uint8);
    rt.method_magic(ctor, "fromBase64", 1, from_text, 0);
    rt.method_magic(ctor, "fromHex", 1, from_text, 1);
    rt.method_magic(proto, "setFromBase64", 1, set_from_text, 0);
    rt.method_magic(proto, "setFromHex", 1, set_from_text, 1);
    rt.method_magic(proto, "toBase64", 0, to_text, 0);
    rt.method_magic(proto, "toHex", 0, to_text, 1);
}
