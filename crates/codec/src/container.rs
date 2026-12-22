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

/// Como acaba una pasada sobre la entrada.
enum Exit {
    Done,
    NeedInput,
    /// Guardar `data[at..]` para la llamada siguiente (`bitoff` bits ya usados del primero);
    /// `need`: bytes que pide zstd para reintentar.
    Save {
        at: usize,
        bitoff: u32,
        need: Option<usize>,
    },
}

impl Exit {
    fn save(at: usize, bitoff: u32) -> Exit {
        Exit::Save { at, bitoff, need: None }
    }
}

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
    /// gzip de HTTP: un miembro, sin CRC ni longitud; el pie y lo que siga se ignoran.
    HttpGzip,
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
    /// Entrada guardada: `pending[poff..]`.
    pending: Vec<u8>,
    poff: usize,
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
    /// Salida maxima por llamada (ver [`Decoder::set_output_piece`]).
    piece: u64,
    /// La ultima llamada se paro con la pieza llena.
    more: bool,
    /// Ver [`Decoder::trailing`].
    trailing: bool,
    /// Trabajo de tablas del hilo al crearlo.
    work0: u64,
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
            Format::HttpGzip => Kind::HttpGzip,
        };
        let phase = if kind == Kind::Raw { Phase::Body } else { Phase::Header };
        let mut d = Decoder {
            kind,
            max: max_output as u64,
            phase,
            pending: Vec::new(),
            poff: 0,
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
            piece: u64::MAX,
            more: false,
            trailing: false,
            work0: crate::huff::table_work(),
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

    /// Llego entrada despues del final del flujo (que se ignora).
    pub fn trailing(&self) -> bool {
        self.trailing
    }

    /// Limita la salida de cada llamada a `feed` o `finish` a unos `bytes` (se pasa como mucho
    /// en un simbolo de inflate, una orden de brotli de hasta 16 KiB o un bloque de zstd de
    /// 128 KiB). Si queda mas, [`Decoder::has_more_output`] lo dice y hay que volver a llamar
    /// (con entrada vacia o con mas) hasta que no quede: asi ninguna llamada reserva de golpe lo
    /// que saca una bomba. Sin llamarla no hay limite.
    pub fn set_output_piece(&mut self, bytes: usize) {
        self.piece = (bytes as u64).max(1);
    }

    /// La ultima llamada dejo salida por sacar sin necesitar mas entrada.
    pub fn has_more_output(&self) -> bool {
        self.more
    }

    /// Trabajo de construir tablas de Huffman desde que se creo (longitudes leidas mas entradas
    /// escritas; del orden de 2 ns cada una). Un flujo de bloques dinamicos vacios no produce
    /// salida pero cuesta esto: quien limite el trabajo debe cobrarlo. Cuenta lo hecho en este
    /// hilo, asi que solo vale si el decodificador no cambia de hilo entre `new` y la consulta.
    pub fn table_work(&self) -> u64 {
        crate::huff::table_work().wrapping_sub(self.work0)
    }

    /// Permite `n` bytes mas de salida a partir de lo ya producido (un flujo largo que se
    /// acota por partes, como los mensajes de WebSocket con contexto compartido).
    pub fn allow_more(&mut self, n: usize) {
        self.max = self.win.total().saturating_add(n as u64);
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
        self.more = false;
        if self.phase == Phase::Done {
            self.trailing |= !input.is_empty();
            return Ok(Status::Done);
        }
        self.win.set_stop(self.win.total().saturating_add(self.piece));
        let r = self.feed_inner(input, out, false);
        self.win.flush(out);
        self.more = self.win.paused && r.is_ok();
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
        // Tras una pausa se sigue aunque no quede entrada: una copia larga no la necesita.
        let resume = std::mem::take(&mut self.more);
        self.win.set_stop(self.win.total().saturating_add(self.piece));
        if self.err.is_none() && self.phase != Phase::Done && (resume || self.pending.len() > self.poff) {
            if let Err(e) = self.feed_inner(&[], out, true) {
                self.err = Some(e);
            }
        }
        self.win.flush(out);
        if let Some(e) = self.err {
            return Err(e);
        }
        if self.win.paused {
            // Queda salida: hay que volver a llamar a `finish`.
            self.more = true;
            return Ok(());
        }
        let zstd_ended = self.zs.as_ref().is_some_and(|z| z.between_frames()) && self.pending.len() == self.poff;
        let gzip_ended = self.kind == Kind::Gzip && self.phase == Phase::NextMember;
        if self.phase == Phase::Done || gzip_ended || zstd_ended { Ok(()) } else { Err(Error::Truncated) }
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
        let pend = self.pending.len() - self.poff;
        if !force && pend > 0 && pend + input.len() < self.retry_len {
            if pend + input.len() > MAX_PENDING {
                return Err(Error::Corrupt("entrada pendiente excesiva"));
            }
            self.pending.extend_from_slice(input);
            return Ok(Status::NeedInput);
        }
        let mut buf = std::mem::take(&mut self.pending);
        let poff = std::mem::take(&mut self.poff);
        let owned = buf.len() > poff;
        if owned {
            buf.extend_from_slice(input);
        }
        let data: &[u8] = if owned { &buf[poff..] } else { input };
        let (at, bitoff, need) = match self.step(data, out)? {
            Exit::Done => return Ok(Status::Done),
            Exit::NeedInput => return Ok(Status::NeedInput),
            Exit::Save { at, bitoff, need } => (at, bitoff, need),
        };
        let rest = data.len() - at;
        // Parado con la pieza llena, lo que queda es entrada sin mirar, no una unidad que espera:
        // no tiene tope y se sigue en la llamada siguiente sin esperar mas.
        let paused = self.win.paused;
        if !paused && rest > MAX_PENDING {
            return Err(Error::Corrupt("entrada pendiente excesiva"));
        }
        if !owned {
            self.pending = input[at..].to_vec();
        } else if rest == 0 {
            buf.clear();
            self.pending = buf;
        } else {
            // Sin copiar lo que queda en cada pausa: se avanza el inicio y se compacta a veces.
            let start = poff + at;
            if start > buf.len() / 2 {
                buf.drain(..start);
            } else {
                self.poff = start;
            }
            self.pending = buf;
        }
        self.retry_len = if paused {
            0
        } else if let Some(n) = need {
            n.max(rest + 1)
        } else {
            rest + rest / 2 + 512
        };
        self.bitoff = bitoff;
        Ok(Status::NeedInput)
    }

    /// Avanza sobre `data` (entrada pendiente mas la nueva) hasta acabar o tener que guardar.
    fn step(&mut self, data: &[u8], out: &mut Vec<u8>) -> Result<Exit, Error> {
        let mut pos = 0usize;
        let mut mark = out.len();
        loop {
            let rest = &data[pos..];
            match self.phase {
                Phase::Done => {
                    self.trailing |= !rest.is_empty();
                    return Ok(Exit::Done);
                }
                Phase::Header => {
                    let n = match self.parse_header(rest) {
                        Ok(n) => n,
                        Err(Error::Truncated) => return Ok(Exit::save(pos, 0)),
                        Err(e) => return Err(e),
                    };
                    pos += n;
                    self.reset_member(out);
                    mark = out.len();
                    self.phase = Phase::Body;
                }
                Phase::NextMember => {
                    if rest.is_empty() {
                        return Ok(Exit::NeedInput);
                    }
                    if rest[0] != 0x1f {
                        self.phase = Phase::Done;
                    } else if rest.len() == 1 {
                        return Ok(Exit::save(pos, 0));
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
                        Ok(_) if n == rest.len() => return Ok(Exit::NeedInput),
                        Ok(need) => return Ok(Exit::Save { at: pos + n, bitoff: 0, need: Some(need) }),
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
                                // gzip de HTTP: Chrome (`STATE_GZIP_FOOTER`) salta el pie sin
                                // mirarlo y luego ignora todo lo demas, tambien un segundo
                                // miembro; es lo mismo que acabar aqui.
                                _ => Phase::Done,
                            };
                        }
                        Err(Error::Truncated) => {
                            let (bytes, off) = bits.position();
                            return Ok(Exit::save(pos + bytes, off));
                        }
                        Err(e) => return Err(e),
                    }
                }
                Phase::Trailer => {
                    if self.kind == Kind::Zlib {
                        if rest.len() < 4 {
                            return Ok(Exit::save(pos, 0));
                        }
                        let v = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]);
                        if v != self.adler.finish() {
                            return Err(Error::ChecksumMismatch);
                        }
                        pos += 4;
                        self.phase = Phase::Done;
                    } else {
                        if rest.len() < 8 {
                            return Ok(Exit::save(pos, 0));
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
            Kind::Gzip => parse_gzip_header(d, false),
            // Chrome (`GZipHeader`) no rechaza las banderas reservadas: las descarta.
            Kind::HttpGzip => parse_gzip_header(d, true),
            Kind::Raw | Kind::Brotli | Kind::Zstd => Ok(0),
        }
    }
}

fn is_zlib_header(cmf: u8, flg: u8) -> bool {
    cmf & 15 == 8 && cmf >> 4 <= 7 && ((cmf as u32) << 8 | flg as u32) % 31 == 0
}

fn parse_gzip_header(d: &[u8], lax_flags: bool) -> Result<usize, Error> {
    if d.len() < 10 {
        return Err(Error::Truncated);
    }
    if d[0] != 0x1f || d[1] != 0x8b || d[2] != 8 {
        return Err(Error::Corrupt("cabecera gzip"));
    }
    let flg = if lax_flags { d[3] & 0x1f } else { d[3] };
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
