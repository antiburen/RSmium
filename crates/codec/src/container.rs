//! Decodificador en streaming con envolturas zlib/gzip y deteccion de fin.

use crate::bits::Bits;
use crate::brotli;
use crate::checksum::{Adler32, Crc32};
use crate::inflate::{Inflater, WINDOW};
use crate::window::Window;
use crate::zstd;
use crate::{Error, Format};

/// Entrada retenida maxima entre llamadas (cabeceras, tablas de brotli).
const MAX_PENDING: usize = 4 << 20;

/// Resultado de `feed`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Hace falta mas entrada.
    NeedInput,
    /// El flujo esta completo; lo que sobre se ignora.
    Done,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Auto,
    Raw,
    Zlib,
    Gzip,
    Brotli,
    Zstd,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Header,
    Body,
    Trailer,
    NextMember,
    Done,
}

/// Descompresor en streaming. Se alimenta con `feed` y la salida se anade al `Vec` dado.
pub struct Decoder {
    kind: Kind,
    max: u64,
    phase: Phase,
    pending: Vec<u8>,
    bitoff: u32,
    win: Window,
    inf: Inflater,
    br: Option<Box<brotli::State>>,
    zs: Option<Box<zstd::State>>,
    crc: Crc32,
    adler: Adler32,
    mlen: u32,
    retry_len: usize,
    err: Option<Error>,
}

impl Decoder {
    /// `max_output`: bytes maximos de salida en total (todos los miembros gzip).
    pub fn new(format: Format, max_output: usize) -> Decoder {
        let kind = match format {
            Format::Deflate => Kind::Raw,
            Format::Zlib => Kind::Zlib,
            Format::Gzip => Kind::Gzip,
            Format::Brotli => Kind::Brotli,
            Format::Zstd => Kind::Zstd,
            Format::HttpDeflate => Kind::Auto,
        };
        let phase = if kind == Kind::Raw { Phase::Body } else { Phase::Header };
        let mut d = Decoder {
            kind,
            max: max_output as u64,
            phase,
            pending: Vec::new(),
            bitoff: 0,
            win: Window::new(WINDOW),
            inf: Inflater::new(),
            br: None,
            zs: None,
            crc: Crc32::new(),
            adler: Adler32::new(),
            mlen: 0,
            retry_len: 0,
            err: None,
        };
        if kind == Kind::Brotli {
            d.br = Some(Box::new(brotli::State::new()));
        }
        if kind == Kind::Zstd {
            d.zs = Some(Box::new(zstd::State::new()));
            d.win.set_two_halves();
        }
        d
    }

    /// Bytes de salida producidos hasta ahora.
    pub fn total_out(&self) -> u64 {
        self.win.total()
    }

    /// `true` si el flujo ya termino.
    pub fn is_done(&self) -> bool {
        self.phase == Phase::Done
    }

    /// Alimenta un trozo de entrada; anade la salida producida a `out`.
    /// Tras un error, `out` conserva lo decodificado hasta ese punto y el
    /// decodificador queda inutilizable.
    pub fn feed(&mut self, input: &[u8], out: &mut Vec<u8>) -> Result<Status, Error> {
        if let Some(e) = self.err {
            return Err(e);
        }
        if self.phase == Phase::Done {
            return Ok(Status::Done);
        }
        let r = self.feed_inner(input, out, false);
        self.win.flush(out);
        match r {
            Err(e) => {
                self.err = Some(e);
                Err(e)
            }
            Ok(s) => Ok(s),
        }
    }

    /// Declara que no habra mas entrada. Error `Truncated` si el flujo no estaba completo.
    pub fn finish(&mut self, out: &mut Vec<u8>) -> Result<(), Error> {
        if self.err.is_none() && self.phase != Phase::Done && !self.pending.is_empty() {
            if let Err(e) = self.feed_inner(&[], out, true) {
                self.err = Some(e);
            }
        }
        self.win.flush(out);
        if let Some(e) = self.err {
            return Err(e);
        }
        let zstd_ended = self.zs.as_ref().is_some_and(|z| z.between_frames()) && self.pending.is_empty();
        if self.phase == Phase::Done || (self.kind == Kind::Gzip && self.phase == Phase::NextMember) || zstd_ended { Ok(()) } else { Err(Error::Truncated) }
    }

    fn reset_member(&mut self, out: &mut Vec<u8>) {
        self.inf = Inflater::new();
        self.win.clear_history(out);
        self.crc = Crc32::new();
        self.adler = Adler32::new();
        self.mlen = 0;
    }

    fn feed_inner(&mut self, input: &[u8], out: &mut Vec<u8>, force: bool) -> Result<Status, Error> {
        // Con una unidad atomica a medias se espera a tener bastante mas entrada antes de
        // reintentar, para que un goteo de bytes no provoque trabajo cuadratico.
        if !force && !self.pending.is_empty() && self.pending.len() + input.len() < self.retry_len {
            if self.pending.len() + input.len() > MAX_PENDING {
                return Err(Error::Corrupt("entrada pendiente excesiva"));
            }
            self.pending.extend_from_slice(input);
            return Ok(Status::NeedInput);
        }
        let owned;
        let data: &[u8] = if self.pending.is_empty() {
            input
        } else {
            let mut v = std::mem::take(&mut self.pending);
            v.extend_from_slice(input);
            owned = v;
            &owned
        };
        let mut pos = 0usize;
        let mut mark = out.len();
        loop {
            let rest = &data[pos..];
            match self.phase {
                Phase::Done => return Ok(Status::Done),
                Phase::Header => {
                    let n = match self.parse_header(rest) {
                        Ok(n) => n,
                        Err(Error::Truncated) => return self.save(rest, 0),
                        Err(e) => return Err(e),
                    };
                    pos += n;
                    self.reset_member(out);
                    mark = out.len();
                    self.phase = Phase::Body;
                }
                Phase::NextMember => {
                    if rest.is_empty() {
                        return Ok(Status::NeedInput);
                    }
                    if rest[0] != 0x1f {
                        self.phase = Phase::Done;
                    } else if rest.len() == 1 {
                        return self.save(rest, 0);
                    } else if rest[1] == 0x8b {
                        self.phase = Phase::Header;
                    } else {
                        self.phase = Phase::Done;
                    }
                }
                Phase::Body if self.zs.is_some() => {
                    let Some(z) = self.zs.as_mut() else { return Err(Error::Corrupt("estado")) };
                    let (n, r) = z.run(rest, &mut self.win, out, self.max);
                    self.win.flush(out);
                    match r {
                        Ok(_) if n == rest.len() => return Ok(Status::NeedInput),
                        Ok(need) => return self.save_need(&rest[n..], need),
                        Err(e) => return Err(e),
                    }
                }
                Phase::Body => {
                    let mut bits = Bits::new(rest, self.bitoff)?;
                    let r = if let Some(b) = self.br.as_mut() {
                        b.run(&mut bits, &mut self.win, out, self.max)
                    } else {
                        self.inf.run(&mut bits, &mut self.win, out, self.max)
                    };
                    self.win.flush(out);
                    match self.kind {
                        Kind::Gzip => self.crc.update(&out[mark..]),
                        Kind::Zlib => self.adler.update(&out[mark..]),
                        _ => {}
                    }
                    if matches!(self.kind, Kind::Gzip) {
                        self.mlen = self.mlen.wrapping_add((out.len() - mark) as u32);
                    }
                    mark = out.len();
                    match r {
                        Ok(()) => {
                            bits.align();
                            let (bytes, _) = bits.position();
                            pos += bytes;
                            self.bitoff = 0;
                            self.phase = match self.kind {
                                Kind::Zlib | Kind::Gzip => Phase::Trailer,
                                _ => Phase::Done,
                            };
                        }
                        Err(Error::Truncated) => {
                            let (bytes, off) = bits.position();
                            return self.save(&rest[bytes..], off);
                        }
                        Err(e) => return Err(e),
                    }
                }
                Phase::Trailer => {
                    if self.kind == Kind::Zlib {
                        if rest.len() < 4 {
                            return self.save(rest, 0);
                        }
                        let v = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
                        if v != self.adler.finish() {
                            return Err(Error::ChecksumMismatch);
                        }
                        pos += 4;
                        self.phase = Phase::Done;
                    } else {
                        if rest.len() < 8 {
                            return self.save(rest, 0);
                        }
                        let c = u32::from_le_bytes([rest[0], rest[1], rest[2], rest[3]]);
                        let l = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]);
                        if c != self.crc.finish() || l != self.mlen {
                            return Err(Error::ChecksumMismatch);
                        }
                        pos += 8;
                        self.phase = Phase::NextMember;
                    }
                }
            }
        }
    }

    /// Guarda una unidad atomica de zstd a medias: se reintenta cuando haya `need` bytes.
    fn save_need(&mut self, rest: &[u8], need: usize) -> Result<Status, Error> {
        self.save(rest, 0)?;
        self.retry_len = need.max(rest.len() + 1);
        Ok(Status::NeedInput)
    }

    fn save(&mut self, rest: &[u8], bitoff: u32) -> Result<Status, Error> {
        if rest.len() > MAX_PENDING {
            return Err(Error::Corrupt("entrada pendiente excesiva"));
        }
        self.pending = rest.to_vec();
        self.retry_len = rest.len() + rest.len() / 2 + 512;
        self.bitoff = bitoff;
        Ok(Status::NeedInput)
    }

    /// Cabecera zlib/gzip/deteccion; devuelve bytes consumidos.
    fn parse_header(&mut self, d: &[u8]) -> Result<usize, Error> {
        match self.kind {
            Kind::Auto => {
                if d.len() < 2 {
                    return Err(Error::Truncated);
                }
                if is_zlib_header(d[0], d[1]) {
                    self.kind = Kind::Zlib;
                    self.parse_header(d)
                } else {
                    self.kind = Kind::Raw;
                    Ok(0)
                }
            }
            Kind::Zlib => {
                if d.len() < 2 {
                    return Err(Error::Truncated);
                }
                if !is_zlib_header(d[0], d[1]) {
                    return Err(Error::Corrupt("cabecera zlib"));
                }
                if d[1] & 0x20 != 0 {
                    return Err(Error::Unsupported("diccionario zlib"));
                }
                Ok(2)
            }
            Kind::Gzip => parse_gzip_header(d),
            Kind::Raw | Kind::Brotli | Kind::Zstd => Ok(0),
        }
    }
}

fn is_zlib_header(cmf: u8, flg: u8) -> bool {
    cmf & 15 == 8 && cmf >> 4 <= 7 && ((cmf as u32) << 8 | flg as u32) % 31 == 0
}

fn parse_gzip_header(d: &[u8]) -> Result<usize, Error> {
    if d.len() < 10 {
        return Err(Error::Truncated);
    }
    if d[0] != 0x1f || d[1] != 0x8b || d[2] != 8 {
        return Err(Error::Corrupt("cabecera gzip"));
    }
    let flg = d[3];
    if flg & 0xe0 != 0 {
        return Err(Error::Corrupt("banderas gzip reservadas"));
    }
    let mut p = 10usize;
    if flg & 4 != 0 {
        if d.len() < p + 2 {
            return Err(Error::Truncated);
        }
        let x = u16::from_le_bytes([d[p], d[p + 1]]) as usize;
        p += 2 + x;
        if d.len() < p {
            return Err(Error::Truncated);
        }
    }
    for bit in [8u8, 16u8] {
        if flg & bit != 0 {
            match d[p.min(d.len())..].iter().position(|&c| c == 0) {
                Some(i) => p += i + 1,
                None => return Err(Error::Truncated),
            }
        }
    }
    if flg & 2 != 0 {
        p += 2;
        if d.len() < p {
            return Err(Error::Truncated);
        }
    }
    Ok(p)
}
