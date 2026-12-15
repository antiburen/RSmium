//! Tramas HTTP/2 (RFC 9113, seccion 4 y 6): cabecera de 9 bytes y serializacion.

pub const HEADER_LEN: usize = 9;
pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
pub const DEFAULT_MAX_FRAME: u32 = 16_384;
pub const MAX_ALLOWED_FRAME: u32 = (1 << 24) - 1;
pub const DEFAULT_WINDOW: i64 = 65_535;
pub const MAX_WINDOW: i64 = (1 << 31) - 1;

pub const DATA: u8 = 0x0;
pub const HEADERS: u8 = 0x1;
pub const PRIORITY: u8 = 0x2;
pub const RST_STREAM: u8 = 0x3;
pub const SETTINGS: u8 = 0x4;
pub const PUSH_PROMISE: u8 = 0x5;
pub const PING: u8 = 0x6;
pub const GOAWAY: u8 = 0x7;
pub const WINDOW_UPDATE: u8 = 0x8;
pub const CONTINUATION: u8 = 0x9;

pub const FLAG_END_STREAM: u8 = 0x1;
pub const FLAG_ACK: u8 = 0x1;
pub const FLAG_END_HEADERS: u8 = 0x4;
pub const FLAG_PADDED: u8 = 0x8;
pub const FLAG_PRIORITY: u8 = 0x20;

pub const SETTINGS_HEADER_TABLE_SIZE: u16 = 0x1;
pub const SETTINGS_ENABLE_PUSH: u16 = 0x2;
pub const SETTINGS_MAX_CONCURRENT_STREAMS: u16 = 0x3;
pub const SETTINGS_INITIAL_WINDOW_SIZE: u16 = 0x4;
pub const SETTINGS_MAX_FRAME_SIZE: u16 = 0x5;
pub const SETTINGS_MAX_HEADER_LIST_SIZE: u16 = 0x6;

/// Codigos de error (RFC 9113, seccion 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorCode {
    NoError = 0x0,
    Protocol = 0x1,
    Internal = 0x2,
    FlowControl = 0x3,
    SettingsTimeout = 0x4,
    StreamClosed = 0x5,
    FrameSize = 0x6,
    RefusedStream = 0x7,
    Cancel = 0x8,
    Compression = 0x9,
    Connect = 0xa,
    EnhanceYourCalm = 0xb,
    InadequateSecurity = 0xc,
    Http11Required = 0xd,
}

impl ErrorCode {
    pub fn from_u32(v: u32) -> ErrorCode {
        match v {
            0x0 => ErrorCode::NoError,
            0x1 => ErrorCode::Protocol,
            0x3 => ErrorCode::FlowControl,
            0x4 => ErrorCode::SettingsTimeout,
            0x5 => ErrorCode::StreamClosed,
            0x6 => ErrorCode::FrameSize,
            0x7 => ErrorCode::RefusedStream,
            0x8 => ErrorCode::Cancel,
            0x9 => ErrorCode::Compression,
            0xa => ErrorCode::Connect,
            0xb => ErrorCode::EnhanceYourCalm,
            0xc => ErrorCode::InadequateSecurity,
            0xd => ErrorCode::Http11Required,
            // Los codigos desconocidos se tratan como INTERNAL_ERROR (seccion 7).
            _ => ErrorCode::Internal,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FrameHeader {
    pub len: u32,
    pub kind: u8,
    pub flags: u8,
    pub stream: u32,
}

pub fn parse_header(b: &[u8]) -> Option<FrameHeader> {
    if b.len() < HEADER_LEN {
        return None;
    }
    Some(FrameHeader {
        len: u32::from_be_bytes([0, b[0], b[1], b[2]]),
        kind: b[3],
        flags: b[4],
        stream: u32::from_be_bytes([b[5], b[6], b[7], b[8]]) & 0x7fff_ffff,
    })
}

pub fn write_frame(out: &mut Vec<u8>, kind: u8, flags: u8, stream: u32, payload: &[u8]) {
    let len = payload.len() as u32;
    out.extend_from_slice(&len.to_be_bytes()[1..]);
    out.push(kind);
    out.push(flags);
    out.extend_from_slice(&(stream & 0x7fff_ffff).to_be_bytes());
    out.extend_from_slice(payload);
}

pub fn settings_payload(settings: &[(u16, u32)]) -> Vec<u8> {
    let mut p = Vec::with_capacity(settings.len() * 6);
    for &(id, v) in settings {
        p.extend_from_slice(&id.to_be_bytes());
        p.extend_from_slice(&v.to_be_bytes());
    }
    p
}

pub fn write_window_update(out: &mut Vec<u8>, stream: u32, inc: u32) {
    write_frame(out, WINDOW_UPDATE, 0, stream, &(inc & 0x7fff_ffff).to_be_bytes());
}

pub fn write_rst(out: &mut Vec<u8>, stream: u32, code: ErrorCode) {
    write_frame(out, RST_STREAM, 0, stream, &(code as u32).to_be_bytes());
}

pub fn write_goaway(out: &mut Vec<u8>, last: u32, code: ErrorCode) {
    let mut p = Vec::with_capacity(8);
    p.extend_from_slice(&last.to_be_bytes());
    p.extend_from_slice(&(code as u32).to_be_bytes());
    write_frame(out, GOAWAY, 0, 0, &p);
}

/// Quita el relleno de una trama DATA o HEADERS. Devuelve la carga util y los bytes de relleno.
pub fn strip_padding(flags: u8, payload: &[u8]) -> Option<(&[u8], usize)> {
    if flags & FLAG_PADDED == 0 {
        return Some((payload, 0));
    }
    let pad = *payload.first()? as usize;
    let rest = &payload[1..];
    if pad > rest.len() {
        return None;
    }
    Some((&rest[..rest.len() - pad], pad + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip() {
        let mut v = Vec::new();
        write_frame(&mut v, HEADERS, FLAG_END_HEADERS, 3, b"abc");
        let h = parse_header(&v).unwrap();
        assert_eq!(h, FrameHeader { len: 3, kind: HEADERS, flags: FLAG_END_HEADERS, stream: 3 });
        assert_eq!(&v[9..], b"abc");
    }

    #[test]
    fn padding() {
        assert_eq!(strip_padding(FLAG_PADDED, &[2, b'a', 0, 0]), Some((&b"a"[..], 3)));
        assert_eq!(strip_padding(FLAG_PADDED, &[5, b'a']), None);
        assert_eq!(strip_padding(FLAG_PADDED, &[]), None);
    }
}
