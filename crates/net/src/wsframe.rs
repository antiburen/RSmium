//! WebSocket (RFC 6455): tramas, ensamblado de mensajes y `permessage-deflate` (RFC 7692).
//!
//! Todo lo que llega del servidor es hostil: la longitud declarada de una trama se compara con
//! el limite antes de reservar nada, los mensajes fragmentados se acotan en conjunto y lo
//! descomprimido tiene un tope contra bombas de descompresion.

use rsm_codec::{Decoder, Error as CodecError, Format, Status};

pub const OP_CONT: u8 = 0x0;
pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
pub const OP_PING: u8 = 0x9;
pub const OP_PONG: u8 = 0xA;

/// Bytes maximos de la carga de un mensaje (ya descomprimido).
pub const MAX_MESSAGE: usize = 128 << 20;
/// Bytes maximos de la carga de una trama recibida.
pub const MAX_FRAME: usize = MAX_MESSAGE;
/// Carga maxima de una trama de control.
pub const MAX_CONTROL: usize = 125;
/// Bytes de una trama de datos que se escriben de una vez.
pub const SEND_CHUNK: usize = 256 * 1024;

/// Trama recibida, sin enmascarar.
#[derive(Debug, PartialEq, Eq)]
pub struct Frame {
    pub fin: bool,
    pub rsv1: bool,
    pub opcode: u8,
    pub payload: Vec<u8>,
}

/// Por que se rechaza lo recibido.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Violation {
    /// Incumple el protocolo (codigo de cierre 1002).
    Protocol(&'static str),
    /// Texto que no es UTF-8 (1007).
    Utf8,
    /// Demasiado grande (1009).
    TooBig,
}

impl Violation {
    pub fn close_code(self) -> u16 {
        match self {
            Violation::Protocol(_) => 1002,
            Violation::Utf8 => 1007,
            Violation::TooBig => 1009,
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Violation::Protocol(m) => m,
            Violation::Utf8 => "texto que no es UTF-8",
            Violation::TooBig => "mensaje demasiado grande",
        }
    }
}

/// Lector de tramas: acumula bytes y entrega tramas completas.
#[derive(Default)]
pub struct FrameReader {
    buf: Vec<u8>,
    pos: usize,
    max_frame: usize,
}

impl FrameReader {
    pub fn new(max_frame: usize) -> FrameReader {
        FrameReader { buf: Vec::new(), pos: 0, max_frame }
    }

    pub fn push(&mut self, data: &[u8]) {
        if self.pos > 0 && self.pos == self.buf.len() {
            self.buf.clear();
            self.pos = 0;
        } else if self.pos > (1 << 20) {
            self.buf.drain(..self.pos);
            self.pos = 0;
        }
        self.buf.extend_from_slice(data);
    }

    /// Bytes guardados de tramas aun sin entregar.
    pub fn buffered(&self) -> usize {
        self.buf.len() - self.pos
    }

    /// Hay una trama a medias.
    pub fn has_partial(&self) -> bool {
        self.pos < self.buf.len()
    }

    /// Siguiente trama completa. `deflate`: se negocio `permessage-deflate` (permite RSV1).
    pub fn next(&mut self, deflate: bool) -> Result<Option<Frame>, Violation> {
        let b = &self.buf[self.pos..];
        if b.len() < 2 {
            return Ok(None);
        }
        let fin = b[0] & 0x80 != 0;
        let rsv1 = b[0] & 0x40 != 0;
        if b[0] & 0x30 != 0 {
            return Err(Violation::Protocol("bits reservados"));
        }
        if rsv1 && !deflate {
            return Err(Violation::Protocol("RSV1 sin extension"));
        }
        let opcode = b[0] & 0x0F;
        if !matches!(opcode, OP_CONT | OP_TEXT | OP_BINARY | OP_CLOSE | OP_PING | OP_PONG) {
            return Err(Violation::Protocol("opcode desconocido"));
        }
        if b[1] & 0x80 != 0 {
            return Err(Violation::Protocol("trama del servidor enmascarada"));
        }
        let control = opcode >= 8;
        let (len, head) = match b[1] & 0x7F {
            n @ 0..=125 => (n as u64, 2usize),
            126 => {
                if b.len() < 4 {
                    return Ok(None);
                }
                let n = u16::from_be_bytes([b[2], b[3]]) as u64;
                if n < 126 {
                    return Err(Violation::Protocol("longitud no minima"));
                }
                (n, 4)
            }
            _ => {
                if b.len() < 10 {
                    return Ok(None);
                }
                let mut a = [0u8; 8];
                a.copy_from_slice(&b[2..10]);
                let n = u64::from_be_bytes(a);
                if n >> 63 != 0 || n < 65536 {
                    return Err(Violation::Protocol("longitud no valida"));
                }
                (n, 10)
            }
        };
        if control {
            if !fin {
                return Err(Violation::Protocol("trama de control fragmentada"));
            }
            if len > MAX_CONTROL as u64 {
                return Err(Violation::Protocol("trama de control grande"));
            }
            if rsv1 {
                return Err(Violation::Protocol("RSV1 en trama de control"));
            }
        }
        // El limite se comprueba antes de esperar (o reservar) la carga.
        if len > self.max_frame as u64 {
            return Err(Violation::TooBig);
        }
        let len = len as usize;
        if b.len() < head + len {
            return Ok(None);
        }
        let payload = b[head..head + len].to_vec();
        self.pos += head + len;
        Ok(Some(Frame { fin, rsv1, opcode, payload }))
    }
}

/// Mensaje completo.
#[derive(Debug, PartialEq, Eq)]
pub enum Message {
    Text(String),
    Binary(Vec<u8>),
}

/// Junta las tramas de datos en mensajes.
pub struct Assembler {
    kind: Option<(u8, bool)>,
    data: Vec<u8>,
    max: usize,
    deflate: bool,
    /// Con contexto compartido del servidor: los mensajes comprimidos son un solo flujo DEFLATE.
    stream: Option<Box<Decoder>>,
}

impl Assembler {
    pub fn new(max_message: usize, deflate: bool) -> Assembler {
        Assembler { kind: None, data: Vec::new(), max: max_message, deflate, stream: None }
    }

    /// El servidor comprime con contexto compartido entre mensajes (no acepto
    /// `server_no_context_takeover`).
    pub fn set_context_takeover(&mut self) {
        if self.deflate {
            self.stream = Some(Box::new(Decoder::new(Format::Deflate, 0)));
        }
    }

    /// Bytes guardados del mensaje a medias.
    pub fn buffered(&self) -> usize {
        self.data.len()
    }

    /// Trama de datos (no de control). Devuelve el mensaje si esta era la ultima.
    pub fn push(&mut self, f: Frame) -> Result<Option<Message>, Violation> {
        match f.opcode {
            OP_TEXT | OP_BINARY => {
                if self.kind.is_some() {
                    return Err(Violation::Protocol("mensaje nuevo sin acabar el anterior"));
                }
                self.kind = Some((f.opcode, f.rsv1));
            }
            OP_CONT => {
                if self.kind.is_none() {
                    return Err(Violation::Protocol("continuacion sin mensaje"));
                }
                if f.rsv1 {
                    return Err(Violation::Protocol("RSV1 en una continuacion"));
                }
            }
            _ => return Err(Violation::Protocol("opcode")),
        }
        // Lo acumulado (comprimido o no) tiene tope; lo descomprimido se acota al descomprimir.
        if self.data.len() + f.payload.len() > self.max {
            self.reset();
            return Err(Violation::TooBig);
        }
        self.data.extend_from_slice(&f.payload);
        if !f.fin {
            return Ok(None);
        }
        let (op, compressed) = self.kind.take().unwrap_or((OP_BINARY, false));
        let mut data = std::mem::take(&mut self.data);
        if compressed {
            if !self.deflate {
                return Err(Violation::Protocol("RSV1 sin extension"));
            }
            data = match &mut self.stream {
                Some(d) => inflate_in_stream(d, &data, self.max)?,
                None => inflate_message(&data, self.max)?,
            };
        }
        if data.len() > self.max {
            return Err(Violation::TooBig);
        }
        if op == OP_TEXT {
            match String::from_utf8(data) {
                Ok(s) => Ok(Some(Message::Text(s))),
                Err(_) => Err(Violation::Utf8),
            }
        } else {
            Ok(Some(Message::Binary(data)))
        }
    }

    fn reset(&mut self) {
        self.kind = None;
        self.data = Vec::new();
    }
}

/// Descomprime un mensaje de `permessage-deflate` sin contexto compartido: el remitente quita
/// los cuatro octetos finales del vaciado (`00 00 ff ff`) y aqui se restituyen.
pub fn inflate_message(payload: &[u8], max: usize) -> Result<Vec<u8>, Violation> {
    let mut input = Vec::with_capacity(payload.len() + 4);
    input.extend_from_slice(payload);
    input.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    let (out, r) = rsm_codec::decompress_partial(Format::Deflate, &input, max);
    match r {
        // Sin bloque final: el flujo acaba tras el vaciado, lo normal.
        Ok(()) | Err(CodecError::Truncated) => Ok(out),
        Err(CodecError::OutputLimit) => Err(Violation::TooBig),
        Err(_) => Err(Violation::Protocol("datos comprimidos no validos")),
    }
}

/// Descomprime un mensaje de un flujo con contexto compartido: lo anterior sirve de diccionario.
/// Cada mensaje acaba en un vaciado (sin sus cuatro octetos finales) y se acota por separado.
/// Si el servidor cerro el flujo (BFINAL), el siguiente mensaje empieza uno nuevo.
fn inflate_in_stream(d: &mut Box<Decoder>, payload: &[u8], max: usize) -> Result<Vec<u8>, Violation> {
    d.allow_more(max);
    // De una vez: el vaciado deja el flujo alineado y sin entrada pendiente para el siguiente.
    let mut input = Vec::with_capacity(payload.len() + 4);
    input.extend_from_slice(payload);
    input.extend_from_slice(&[0, 0, 0xFF, 0xFF]);
    let mut out = Vec::new();
    let r = d.feed(&input, &mut out);
    match r {
        Ok(Status::NeedInput) => Ok(out),
        Ok(Status::Done) => {
            **d = Decoder::new(Format::Deflate, 0);
            Ok(out)
        }
        Err(CodecError::OutputLimit) => Err(Violation::TooBig),
        Err(_) => Err(Violation::Protocol("datos comprimidos no validos")),
    }
}

/// Serializa una trama del cliente: siempre enmascarada.
pub fn encode_frame(opcode: u8, fin: bool, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(if fin { 0x80 } else { 0 } | (opcode & 0x0F));
    let len = payload.len();
    if len <= 125 {
        out.push(0x80 | len as u8);
    } else if len <= 0xFFFF {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    out.extend(payload.iter().enumerate().map(|(i, b)| b ^ mask[i & 3]));
    out
}

/// Codigo de cierre que puede viajar en una trama `Close`.
pub fn valid_close_code(code: u16) -> bool {
    matches!(code, 1000..=1003 | 1007..=1011 | 3000..=4999)
}

/// Carga de una trama `Close`: codigo y motivo.
pub fn parse_close(payload: &[u8]) -> Result<Option<(u16, String)>, Violation> {
    match payload.len() {
        0 => Ok(None),
        1 => Err(Violation::Protocol("cierre con un solo octeto")),
        _ => {
            let code = u16::from_be_bytes([payload[0], payload[1]]);
            if !valid_close_code(code) {
                return Err(Violation::Protocol("codigo de cierre no valido"));
            }
            let reason = std::str::from_utf8(&payload[2..]).map_err(|_| Violation::Utf8)?;
            Ok(Some((code, reason.to_string())))
        }
    }
}

/// Carga de una trama `Close` a enviar. El motivo se recorta a lo que cabe en una trama de
/// control sin partir un caracter.
pub fn close_payload(code: Option<u16>, reason: &str) -> Vec<u8> {
    let Some(code) = code else { return Vec::new() };
    let mut end = reason.len().min(MAX_CONTROL - 2);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    let mut p = code.to_be_bytes().to_vec();
    p.extend_from_slice(&reason.as_bytes()[..end]);
    p
}

/// Resultado de negociar las extensiones.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Negotiated {
    pub deflate: bool,
    /// El servidor comprime con contexto compartido entre mensajes.
    pub server_takeover: bool,
    /// Valor de `Sec-WebSocket-Extensions` aceptado, tal como se muestra a la pagina.
    pub header: String,
}

/// Oferta de extensiones del cliente, la misma que Chrome. El servidor elige si comprime con
/// contexto compartido; el cliente nunca comprime lo que envia (RSV1 a cero es siempre valido),
/// asi que `client_max_window_bits` y `client_no_context_takeover` no le afectan.
pub const DEFLATE_OFFER: &str = "permessage-deflate; client_max_window_bits";

/// Valida la respuesta del servidor a la oferta. Cualquier cosa que no se ofrecio es un fallo.
pub fn negotiate(header: Option<&str>, offered: bool) -> Result<Negotiated, &'static str> {
    let Some(h) = header else { return Ok(Negotiated::default()) };
    if h.trim().is_empty() {
        return Ok(Negotiated::default());
    }
    if !offered {
        return Err("extension no pedida");
    }
    let mut parts = h.split(',');
    let one = parts.next().unwrap_or("");
    if parts.next().is_some() {
        return Err("extensiones repetidas");
    }
    let mut it = one.split(';').map(str::trim);
    if !it.next().is_some_and(|n| n.eq_ignore_ascii_case("permessage-deflate")) {
        return Err("extension desconocida");
    }
    let mut server_nct = false;
    let mut seen: Vec<String> = Vec::new();
    for p in it {
        let (name, val) = match p.split_once('=') {
            Some((n, v)) => (n.trim().to_ascii_lowercase(), Some(unquote(v.trim())?)),
            None => (p.to_ascii_lowercase(), None),
        };
        if seen.contains(&name) {
            return Err("parametro repetido");
        }
        match name.as_str() {
            "server_no_context_takeover" if val.is_none() => server_nct = true,
            "client_no_context_takeover" if val.is_none() => {}
            // Se ofrecio sin valor; en la respuesta lleva uno (RFC 7692, 7.1.2.2).
            "server_max_window_bits" | "client_max_window_bits" => {
                let v = val.filter(|v| !v.is_empty() && v.len() <= 2 && v.bytes().all(|b| b.is_ascii_digit()));
                let n: u8 = v.and_then(|v| v.parse().ok()).ok_or("parametro no valido")?;
                if !(8..=15).contains(&n) {
                    return Err("parametro no valido");
                }
            }
            _ => return Err("parametro no ofrecido"),
        }
        seen.push(name);
    }
    Ok(Negotiated { deflate: true, server_takeover: !server_nct, header: one.trim().to_string() })
}

/// Valor de un parametro: un token o una cadena entre comillas cerradas (como Chrome).
fn unquote(v: &str) -> Result<&str, &'static str> {
    let inner = match v.strip_prefix('"') {
        Some(r) => r.strip_suffix('"').ok_or("comillas sin cerrar")?,
        None => v,
    };
    if inner.contains('"') { Err("comillas sin cerrar") } else { Ok(inner) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server_frame(op: u8, fin: bool, rsv1: bool, payload: &[u8]) -> Vec<u8> {
        let mut v = vec![if fin { 0x80 } else { 0 } | if rsv1 { 0x40 } else { 0 } | op];
        if payload.len() <= 125 {
            v.push(payload.len() as u8);
        } else if payload.len() <= 0xFFFF {
            v.push(126);
            v.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        } else {
            v.push(127);
            v.extend_from_slice(&(payload.len() as u64).to_be_bytes());
        }
        v.extend_from_slice(payload);
        v
    }

    fn read_all(bytes: &[u8], deflate: bool) -> Result<Vec<Frame>, Violation> {
        let mut r = FrameReader::new(1 << 20);
        r.push(bytes);
        let mut out = Vec::new();
        while let Some(f) = r.next(deflate)? {
            out.push(f);
        }
        Ok(out)
    }

    #[test]
    fn reads_frames_split_at_any_byte() {
        let mut wire = server_frame(OP_TEXT, true, false, b"hola");
        wire.extend(server_frame(OP_BINARY, true, false, &vec![7u8; 300]));
        wire.extend(server_frame(OP_BINARY, true, false, &vec![9u8; 70000]));
        for step in [1usize, 3, 17, 4096] {
            let mut r = FrameReader::new(1 << 20);
            let mut got = Vec::new();
            for c in wire.chunks(step) {
                r.push(c);
                while let Some(f) = r.next(false).unwrap() {
                    got.push(f);
                }
            }
            assert_eq!(got.len(), 3, "paso {step}");
            assert_eq!(got[0].payload, b"hola");
            assert_eq!(got[1].payload.len(), 300);
            assert_eq!(got[2].payload.len(), 70000);
            assert!(!r.has_partial());
        }
    }

    #[test]
    fn rejects_hostile_headers() {
        // Reservados, opcode, enmascarada.
        assert!(matches!(read_all(&[0x91, 0], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0xA1, 0], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0xC1, 0], false), Err(Violation::Protocol(_))));
        assert!(read_all(&[0xC1, 0], true).is_ok());
        assert!(matches!(read_all(&[0x83, 0], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0x81, 0x80, 1, 2, 3, 4], false), Err(Violation::Protocol(_))));
        // Control fragmentada, grande, o con RSV1.
        assert!(matches!(read_all(&[0x09, 0], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0x89, 126, 0, 200], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0xC9, 0], true), Err(Violation::Protocol(_))));
        // Longitud no minima y bit alto.
        assert!(matches!(read_all(&[0x82, 126, 0, 100], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0x82, 127, 0, 0, 0, 0, 0, 0, 1, 0], false), Err(Violation::Protocol(_))));
        assert!(matches!(read_all(&[0x82, 127, 0x80, 0, 0, 0, 0, 1, 0, 0], false), Err(Violation::Protocol(_))));
    }

    #[test]
    fn huge_declared_length_is_refused_before_buffering() {
        // 1 TiB declarado: se rechaza con solo la cabecera, sin esperar ni reservar.
        let mut h = vec![0x82, 127];
        h.extend_from_slice(&(1u64 << 40).to_be_bytes());
        assert_eq!(read_all(&h, false), Err(Violation::TooBig));
        // Y justo por encima del limite del lector.
        let mut r = FrameReader::new(1000);
        r.push(&[0x82, 126, 0x04, 0x00]);
        assert_eq!(r.next(false), Err(Violation::TooBig));
    }

    #[test]
    fn assembles_fragments_and_validates_text() {
        let f = |op, fin, p: &[u8]| Frame { fin, rsv1: false, opcode: op, payload: p.to_vec() };
        let mut a = Assembler::new(1 << 20, false);
        assert_eq!(a.push(f(OP_TEXT, false, "ol".as_bytes())), Ok(None));
        assert_eq!(a.push(f(OP_CONT, false, "a ".as_bytes())), Ok(None));
        assert_eq!(a.push(f(OP_CONT, true, "mundo".as_bytes())), Ok(Some(Message::Text("ola mundo".into()))));
        // Un caracter multibyte partido entre fragmentos es valido.
        let e = "é".as_bytes();
        assert_eq!(a.push(f(OP_TEXT, false, &e[..1])), Ok(None));
        assert_eq!(a.push(f(OP_CONT, true, &e[1..])), Ok(Some(Message::Text("é".into()))));
        // Continuacion sin inicio, y mensaje nuevo a medias.
        assert!(matches!(a.push(f(OP_CONT, true, b"x")), Err(Violation::Protocol(_))));
        assert_eq!(a.push(f(OP_BINARY, false, b"x")), Ok(None));
        assert!(matches!(a.push(f(OP_TEXT, true, b"y")), Err(Violation::Protocol(_))));
        // UTF-8 invalido: sustituto, sobrelargo y truncado.
        for bad in [&[0xED, 0xA0, 0x80][..], &[0xC0, 0x80], &[0xE2, 0x82], &[0xFF]] {
            let mut a = Assembler::new(1 << 20, false);
            assert_eq!(a.push(f(OP_TEXT, true, bad)), Err(Violation::Utf8));
        }
    }

    #[test]
    fn message_limit_counts_fragments() {
        let f = |op, fin, n: usize| Frame { fin, rsv1: false, opcode: op, payload: vec![b'a'; n] };
        let mut a = Assembler::new(4096, false);
        let mut r = Ok(None);
        for i in 0..100 {
            r = a.push(f(if i == 0 { OP_TEXT } else { OP_CONT }, false, 1024));
            if r.is_err() {
                break;
            }
        }
        assert_eq!(r, Err(Violation::TooBig));
    }

    /// Bloque almacenado de DEFLATE, sin bit final: lo que queda tras quitar `00 00 ff ff`.
    fn stored(data: &[u8]) -> Vec<u8> {
        let mut v = vec![0u8];
        v.extend_from_slice(&(data.len() as u16).to_le_bytes());
        v.extend_from_slice(&(!(data.len() as u16)).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn inflates_permessage_deflate() {
        let f = |p: Vec<u8>| Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: p };
        let mut a = Assembler::new(1 << 20, true);
        assert_eq!(a.push(f(stored(b"hola"))), Ok(Some(Message::Text("hola".into()))));
        // Con bloque final (algunos servidores lo dejan).
        let z = rsm_codec::deflate::compress(b"comprimido comprimido comprimido");
        assert_eq!(a.push(f(z)), Ok(Some(Message::Text("comprimido comprimido comprimido".into()))));
        // Sin la extension, RSV1 ya lo rechaza el lector; el ensamblador tambien.
        let mut a = Assembler::new(1 << 20, false);
        assert!(a.push(f(stored(b"x"))).is_err());
    }

    #[test]
    fn decompression_bomb_is_capped() {
        // 32 MiB de ceros caben en unos 32 KiB comprimidos: no deben salir enteros.
        let z = rsm_codec::deflate::compress(&vec![0u8; 32 << 20]);
        assert!(z.len() < (1 << 20));
        let mut a = Assembler::new(1 << 20, true);
        let r = a.push(Frame { fin: true, rsv1: true, opcode: OP_BINARY, payload: z });
        assert_eq!(r, Err(Violation::TooBig));
        // Corrupto.
        assert!(matches!(inflate_message(&[0xFF, 0xFF, 0xFF], 1000), Err(Violation::Protocol(_))));
    }

    #[test]
    fn client_frames_are_masked() {
        let mask = [1, 2, 3, 4];
        let w = encode_frame(OP_TEXT, true, b"abc", mask);
        assert_eq!(w[0], 0x81);
        assert_eq!(w[1], 0x80 | 3);
        assert_eq!(&w[2..6], &mask);
        let un: Vec<u8> = w[6..].iter().enumerate().map(|(i, b)| b ^ mask[i & 3]).collect();
        assert_eq!(un, b"abc");
        assert_eq!(encode_frame(OP_BINARY, true, &vec![0; 300], mask)[1], 0x80 | 126);
        assert_eq!(encode_frame(OP_BINARY, false, &vec![0; 70000], mask)[1], 0x80 | 127);
    }

    #[test]
    fn close_frames() {
        assert_eq!(parse_close(&[]), Ok(None));
        assert!(parse_close(&[3]).is_err());
        assert_eq!(parse_close(&[3, 0xE8, b'o', b'k']), Ok(Some((1000, "ok".into()))));
        for bad in [1005u16, 1006, 1015, 999, 1004, 2999, 5000] {
            assert!(parse_close(&bad.to_be_bytes()).is_err(), "{bad}");
        }
        assert_eq!(parse_close(&[3, 0xE8, 0xFF]), Err(Violation::Utf8));
        let p = close_payload(Some(1000), &"é".repeat(100));
        assert!(p.len() <= MAX_CONTROL && std::str::from_utf8(&p[2..]).is_ok());
        assert!(close_payload(None, "x").is_empty());
    }

    /// Mensajes de un flujo con contexto compartido (zlib, nivel 9, vaciado sincrono y sin los
    /// cuatro octetos finales): el segundo y el tercero solo se entienden con lo anterior.
    const TAKEOVER: [&str; 3] = ["cac8cf4954c82dcd4bc9d751c8406787a72605e72767a7960000", "ca204a1500", "42e50100"];

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    #[test]
    fn context_takeover_shares_the_window_between_messages() {
        let mut a = Assembler::new(1 << 20, true);
        a.set_context_takeover();
        let mut got = Vec::new();
        for m in TAKEOVER {
            match a.push(Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: hex(m) }).unwrap() {
                Some(Message::Text(t)) => got.push(t),
                o => panic!("{o:?}"),
            }
        }
        let first = "hola mundo, hola mundo, hola WebSocket";
        assert_eq!(got, [first, first, "hola WebSocket"]);
        // Sin el contexto, el segundo no se puede descomprimir.
        let mut b = Assembler::new(1 << 20, true);
        assert!(b.push(Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: hex(TAKEOVER[1]) }).is_err());
        // Cada mensaje se acota por separado, no el flujo entero.
        let mut c = Assembler::new(first.len(), true);
        c.set_context_takeover();
        for m in &TAKEOVER[..2] {
            assert!(c.push(Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: hex(m) }).unwrap().is_some());
        }
        let mut d = Assembler::new(first.len() - 1, true);
        d.set_context_takeover();
        assert_eq!(d.push(Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: hex(TAKEOVER[0]) }), Err(Violation::TooBig));
    }

    /// Bloque deflate almacenado (sin comprimir).
    fn block(last: bool, data: &[u8]) -> Vec<u8> {
        let n = data.len() as u16;
        let mut v = vec![last as u8];
        v.extend_from_slice(&n.to_le_bytes());
        v.extend_from_slice(&(!n).to_le_bytes());
        v.extend_from_slice(data);
        v
    }

    #[test]
    fn stream_inflate_stops_at_the_limit() {
        // El descompresor se detiene en el limite del mensaje: no produce todo para luego
        // rechazarlo (con una bomba serian gigas).
        let mut payload = Vec::new();
        for _ in 0..8 {
            payload.extend(block(false, &[0u8; 60_000]));
        }
        let mut d = Box::new(Decoder::new(Format::Deflate, 0));
        assert_eq!(inflate_in_stream(&mut d, &payload, 1000), Err(Violation::TooBig));
        assert!(d.total_out() <= 1000 + 64 * 1024, "produjo {}", d.total_out());
    }

    #[test]
    fn stream_restarts_after_a_final_block() {
        // Si el servidor cierra el flujo (BFINAL), el mensaje siguiente empieza uno nuevo.
        let mut a = Assembler::new(1 << 20, true);
        a.set_context_takeover();
        for (m, want) in [(block(true, b"abc"), "abc"), (block(false, b"def"), "def")] {
            match a.push(Frame { fin: true, rsv1: true, opcode: OP_TEXT, payload: m }).unwrap() {
                Some(Message::Text(t)) => assert_eq!(t, want),
                o => panic!("{o:?}"),
            }
        }
    }

    #[test]
    fn extension_negotiation() {
        assert_eq!(negotiate(None, true), Ok(Negotiated::default()));
        assert!(negotiate(Some("permessage-deflate"), false).is_err());
        // Lo que puede responder un servidor a la oferta de Chrome.
        let n = negotiate(Some("permessage-deflate"), true).unwrap();
        assert!(n.deflate && n.server_takeover);
        let n = negotiate(Some("permessage-deflate; server_no_context_takeover; client_no_context_takeover"), true).unwrap();
        assert!(n.deflate && !n.server_takeover);
        assert!(negotiate(Some("permessage-deflate; server_no_context_takeover; server_max_window_bits=10"), true).is_ok());
        assert!(negotiate(Some("permessage-deflate; client_max_window_bits=15"), true).is_ok());
        assert!(negotiate(Some("permessage-deflate; client_max_window_bits=\"9\""), true).is_ok());
        for bad in [
            "server_max_window_bits=99",
            "server_max_window_bits",
            "client_max_window_bits",
            "client_max_window_bits=7",
            "client_max_window_bits=+9",
            "client_max_window_bits=009",
            "client_max_window_bits=\"9",
            "client_max_window_bits=9\"",
            "client_max_window_bits=\"",
            "client_max_window_bits=\"\"9\"\"",
            "server_no_context_takeover; server_no_context_takeover",
            "client_max_window_bits=10; client_max_window_bits=11",
        ] {
            assert!(negotiate(Some(&format!("permessage-deflate; {bad}")), true).is_err(), "{bad}");
        }
        assert!(negotiate(Some("permessage-deflate; server_no_context_takeover; rareza"), true).is_err());
        assert!(negotiate(Some("x-otra"), true).is_err());
        assert!(negotiate(Some("permessage-deflate; server_no_context_takeover, permessage-deflate"), true).is_err());
    }
}
