//! Mensajes de WebGL entre el renderer y el proceso de GPU (el contenido de
//! `ToGpu::GlCommands` y `FromGpu::GlReply`). Cada mensaje cabe en [`MAX_MESSAGE`] bytes: el
//! flujo de ordenes se trocea por cualquier byte y el proceso de GPU lo reensambla
//! ([`Assembler`]); las lecturas de pixeles se piden por franjas que caben en una respuesta.
//!
//! Peticion: un byte de tipo y su contenido. Respuesta: un byte de estado y su contenido. Todo
//! se decodifica comprobando longitudes y limites: ninguno de los dos lados se fia del otro.

use super::cmd::{Cmd, MAX_PAYLOAD, Malformed, Reader};

/// Bytes maximos de un mensaje en cualquier sentido (el limite del canal es 4 MiB).
pub const MAX_MESSAGE: usize = 4 << 20;
/// Bytes de ordenes por mensaje.
pub const MAX_CHUNK: usize = MAX_MESSAGE - 64;
/// Bytes de pixeles por respuesta.
pub const MAX_PIXELS: usize = MAX_MESSAGE - 64;
/// Bytes que puede acumular el reensamblado (una orden completa como mucho).
pub const MAX_PENDING: usize = MAX_PAYLOAD + 4096;

/// Formato de pixeles de una respuesta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelFormat {
    Rgba8,
    Rgba16F,
    Rgba32F,
    /// El almacenamiento de la textura tal cual (formatos de WebGL 2), con sus bytes por pixel.
    Raw(u8),
}

impl PixelFormat {
    pub fn bytes(self) -> u32 {
        match self {
            PixelFormat::Rgba8 => 4,
            PixelFormat::Rgba16F => 8,
            PixelFormat::Rgba32F => 16,
            PixelFormat::Raw(b) => b as u32,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Trozo del flujo de ordenes.
    Commands(Vec<u8>),
    /// Rectangulo del destino de lectura (tras ejecutar todo lo recibido).
    ReadPixels { x: i32, y: i32, w: u32, h: u32 },
    /// Franja `[y, y + h)` del lienzo por defecto; con `last`, despues se borra si no se preserva.
    Frame { y: u32, h: u32, last: bool },
    /// Contexto nuevo tras una perdida.
    Reset,
    /// Fin de la presentacion sin leer el lienzo: el proceso de GPU guarda una copia del lienzo
    /// por defecto, que compone el mismo bajo la pagina (capa de WebGL de `ToGpu::Present`), y
    /// lo borra si no se preserva.
    Snapshot,
    /// Franja `[y, y + h)` de la ultima copia de [`Request::Snapshot`] (abajo primero), para usar
    /// el lienzo como imagen o volver a pintarlo sin la capa.
    Shown { y: u32, h: u32 },
    /// Bytes de un buffer (`getBufferSubData`), por su serie (la misma en los dos extremos).
    ReadBuffer { serial: u64, offset: u32, len: u32 },
    /// Del renderer: copiar el fotograma actual del video `player` de la pagina al nivel `level`
    /// de la textura enlazada a `target` (ya definido con su tamano), volteado con `flip`. El
    /// navegador lo resuelve a [`Request::VideoTextureAt`] si el video se decodifica en la GPU.
    VideoTexture { player: u32, target: u32, level: u32, flip: bool },
    /// Del renderer: el fotograma actual del video `player` de la pagina en BGRA (para el
    /// lienzo 2D y demas lectores). El navegador lo resuelve a [`Request::VideoPixelsAt`].
    VideoPixels { player: u32 },
    /// Del navegador al proceso de GPU (nunca del renderer): copia de GPU a GPU del fotograma.
    VideoTextureAt { stream: u32, frame: u32, target: u32, level: u32, flip: bool },
    /// Del navegador al proceso de GPU (nunca del renderer): lectura acotada del fotograma.
    VideoPixelsAt { stream: u32, frame: u32 },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reply {
    Ok,
    /// El contexto se perdio (ordenes hostiles o dispositivo perdido).
    Lost,
    Pixels {
        width: u32,
        height: u32,
        format: PixelFormat,
        data: Vec<u8>,
    },
    /// Sin pixeles (franja fuera del lienzo o lectura imposible).
    NoPixels,
    /// El renderer envio algo mal formado o que no pasa la validacion: miente. El contexto se
    /// pierde y el navegador expulsa al renderer.
    Rejected,
    /// Bytes de un buffer.
    Bytes(Vec<u8>),
}

fn flag(v: u32) -> Result<bool, Malformed> {
    match v {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(Malformed),
    }
}

/// Lado maximo de la lectura de un fotograma de video (`Request::VideoPixelsAt`): cabe en una
/// respuesta (1280x720 en BGRA son 3,5 MiB); uno mayor se reduce manteniendo la proporcion.
pub const MAX_VIDEO_PIXELS: u32 = 1280 * 720;
/// Contexto por el que van las lecturas de fotogramas de video (`VideoPixels`), y solo ellas:
/// asi el navegador sabe que cada respuesta de ese contexto es la de una lectura.
pub const VIDEO_PIXELS_CTX: u32 = u32::MAX;

impl Request {
    /// Lo que puede pedir un renderer (las variantes `*At` solo las crea el navegador).
    pub fn from_renderer(&self) -> bool {
        !matches!(self, Request::VideoTextureAt { .. } | Request::VideoPixelsAt { .. })
    }
}

fn u32le(b: &[u8], i: usize) -> Result<u32, Malformed> {
    b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]])).ok_or(Malformed)
}

impl Request {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        match self {
            Request::Commands(d) => {
                v.push(0);
                v.extend_from_slice(d);
            }
            Request::ReadPixels { x, y, w, h } => {
                v.push(1);
                for n in [*x as u32, *y as u32, *w, *h] {
                    v.extend_from_slice(&n.to_le_bytes());
                }
            }
            Request::Frame { y, h, last } => {
                v.push(2);
                v.extend_from_slice(&y.to_le_bytes());
                v.extend_from_slice(&h.to_le_bytes());
                v.push(*last as u8);
            }
            Request::Reset => v.push(3),
            Request::Snapshot => v.push(9),
            Request::Shown { y, h } => {
                v.push(10);
                v.extend_from_slice(&y.to_le_bytes());
                v.extend_from_slice(&h.to_le_bytes());
            }
            Request::VideoTexture { player, target, level, flip } => {
                v.push(5);
                for n in [*player, *target, *level, *flip as u32] {
                    v.extend_from_slice(&n.to_le_bytes());
                }
            }
            Request::VideoPixels { player } => {
                v.push(6);
                v.extend_from_slice(&player.to_le_bytes());
            }
            Request::VideoTextureAt { stream, frame, target, level, flip } => {
                v.push(7);
                for n in [*stream, *frame, *target, *level, *flip as u32] {
                    v.extend_from_slice(&n.to_le_bytes());
                }
            }
            Request::VideoPixelsAt { stream, frame } => {
                v.push(8);
                v.extend_from_slice(&stream.to_le_bytes());
                v.extend_from_slice(&frame.to_le_bytes());
            }
            Request::ReadBuffer { serial, offset, len } => {
                v.push(4);
                v.extend_from_slice(&serial.to_le_bytes());
                v.extend_from_slice(&offset.to_le_bytes());
                v.extend_from_slice(&len.to_le_bytes());
            }
        }
        v
    }
    pub fn decode(b: &[u8]) -> Result<Request, Malformed> {
        if b.len() > MAX_MESSAGE {
            return Err(Malformed);
        }
        let (&t, rest) = b.split_first().ok_or(Malformed)?;
        Ok(match (t, rest.len()) {
            (0, _) => Request::Commands(rest.to_vec()),
            (1, 16) => Request::ReadPixels { x: u32le(rest, 0)? as i32, y: u32le(rest, 4)? as i32, w: u32le(rest, 8)?, h: u32le(rest, 12)? },
            (2, 9) => Request::Frame {
                y: u32le(rest, 0)?,
                h: u32le(rest, 4)?,
                last: match rest[8] {
                    0 => false,
                    1 => true,
                    _ => return Err(Malformed),
                },
            },
            (3, 0) => Request::Reset,
            (9, 0) => Request::Snapshot,
            (10, 8) => Request::Shown { y: u32le(rest, 0)?, h: u32le(rest, 4)? },
            (5, 16) => Request::VideoTexture { player: u32le(rest, 0)?, target: u32le(rest, 4)?, level: u32le(rest, 8)?, flip: flag(u32le(rest, 12)?)? },
            (6, 4) => Request::VideoPixels { player: u32le(rest, 0)? },
            (7, 20) => Request::VideoTextureAt {
                stream: u32le(rest, 0)?,
                frame: u32le(rest, 4)?,
                target: u32le(rest, 8)?,
                level: u32le(rest, 12)?,
                flip: flag(u32le(rest, 16)?)?,
            },
            (8, 8) => Request::VideoPixelsAt { stream: u32le(rest, 0)?, frame: u32le(rest, 4)? },
            (4, 16) => {
                let serial = u64::from_le_bytes(rest[0..8].try_into().map_err(|_| Malformed)?);
                Request::ReadBuffer { serial, offset: u32le(rest, 8)?, len: u32le(rest, 12)? }
            }
            _ => return Err(Malformed),
        })
    }
}

impl Reply {
    pub fn encode(&self) -> Vec<u8> {
        let mut v = Vec::new();
        match self {
            Reply::Ok => v.push(0),
            Reply::Lost => v.push(1),
            Reply::Pixels { width, height, format, data } => {
                v.push(2);
                v.extend_from_slice(&width.to_le_bytes());
                v.extend_from_slice(&height.to_le_bytes());
                v.push(match format {
                    PixelFormat::Rgba8 => 0,
                    PixelFormat::Rgba16F => 1,
                    PixelFormat::Rgba32F => 2,
                    PixelFormat::Raw(b) => 16 + *b,
                });
                v.extend_from_slice(data);
            }
            Reply::NoPixels => v.push(3),
            Reply::Rejected => v.push(4),
            Reply::Bytes(d) => {
                v.push(5);
                v.extend_from_slice(d);
            }
        }
        v
    }
    /// Decodifica comprobando que el tamano de los pixeles casa con sus dimensiones.
    pub fn decode(b: &[u8]) -> Result<Reply, Malformed> {
        if b.len() > MAX_MESSAGE {
            return Err(Malformed);
        }
        let (&t, rest) = b.split_first().ok_or(Malformed)?;
        Ok(match t {
            0 if rest.is_empty() => Reply::Ok,
            1 if rest.is_empty() => Reply::Lost,
            3 if rest.is_empty() => Reply::NoPixels,
            4 if rest.is_empty() => Reply::Rejected,
            5 => Reply::Bytes(rest.to_vec()),
            2 => {
                let width = u32le(rest, 0)?;
                let height = u32le(rest, 4)?;
                let format = match rest.get(8) {
                    Some(0) => PixelFormat::Rgba8,
                    Some(1) => PixelFormat::Rgba16F,
                    Some(2) => PixelFormat::Rgba32F,
                    Some(b @ 17..=32) => PixelFormat::Raw(b - 16),
                    _ => return Err(Malformed),
                };
                let data = &rest[9..];
                let need = (width as u64) * (height as u64) * format.bytes() as u64;
                if need != data.len() as u64 {
                    return Err(Malformed);
                }
                Reply::Pixels { width, height, format, data: data.to_vec() }
            }
            _ => return Err(Malformed),
        })
    }
}

/// Trocea un flujo de ordenes en mensajes que caben en el canal.
pub fn command_messages(stream: &[u8]) -> Vec<Vec<u8>> {
    stream.chunks(MAX_CHUNK).map(|c| Request::Commands(c.to_vec()).encode()).collect()
}

/// Filas por franja para leer `w` pixeles de ancho en un formato.
pub fn rows_per_message(w: u32, format: PixelFormat) -> u32 {
    let row = (w.max(1) as usize) * format.bytes() as usize;
    ((MAX_PIXELS / row).max(1)).min(u32::MAX as usize) as u32
}

/// Reensambla el flujo de ordenes troceado en el proceso de GPU.
#[derive(Default)]
pub struct Assembler {
    buf: Vec<u8>,
}

impl Assembler {
    /// Anade un trozo y devuelve las ordenes completas. Error si el flujo no es valido o si lo
    /// pendiente pasa del limite.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<Cmd>, Malformed> {
        if self.buf.len() + chunk.len() > MAX_PENDING {
            return Err(Malformed);
        }
        self.buf.extend_from_slice(chunk);
        let mut out = Vec::new();
        let mut used = 0;
        loop {
            let mut r = Reader::new(&self.buf[used..]);
            if r.done() {
                break;
            }
            match r.next_cmd() {
                Ok(c) => {
                    used += r.position();
                    out.push(c);
                }
                Err(_) if r.short() => break,
                Err(e) => return Err(e),
            }
        }
        self.buf.drain(..used);
        Ok(out)
    }
    /// Bytes de una orden a medias.
    pub fn pending(&self) -> usize {
        self.buf.len()
    }
}
