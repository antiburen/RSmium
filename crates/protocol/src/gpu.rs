//! Mensajes entre el navegador y el proceso de GPU (ver `docs/GPU.md`).
//!
//! El proceso de GPU tiene cargado el controlador del fabricante y procesa datos que vienen,
//! en ultimo termino, de paginas web: lo que dice se valida como hostil. A su vez desconfia de
//! lo que recibe: tamanos acotados, identificadores que reparte quien crea y nada de punteros.
//!
//! Punto de conexion de WebGL: [`ToGpu::GlCommands`] lleva un bloque de ordenes de dibujo ya
//! validadas por el renderer para un contexto, en el formato que defina el modulo de WebGL
//! (`rsm_protocol::gpu::gl`, por hacer); el proceso de GPU las vuelve a validar antes de
//! ejecutarlas y contesta con [`FromGpu::GlReply`]. Los contextos los crea y destruye el
//! navegador en nombre de cada renderer, que nunca nombra superficies ni videos ajenos.

use crate::types::{MAX_VIDEO_SIDE, Rect};
use crate::wire::{Bytes, DecodeError, Reader, Wire, Writer};
use crate::{wire_enum, wire_struct};

/// Version de este protocolo.
pub const GPU_PROTOCOL_VERSION: u16 = 5;
/// Paquete de video comprimido mas grande que se admite (un fotograma clave de 4K de sobra).
pub const MAX_GPU_PACKET: usize = 4 << 20;
/// Bloque de ordenes de WebGL por mensaje.
pub const MAX_GL_COMMANDS: usize = 4 << 20;
/// Mensaje maximo en cualquiera de los dos sentidos.
pub const MAX_GPU_MESSAGE: usize = MAX_GPU_PACKET + 4096;
/// Zonas danadas por presentacion; con mas se presenta todo.
pub const MAX_GPU_DAMAGE: usize = 64;
/// Videos que se componen en una ventana a la vez.
pub const MAX_GPU_VIDEOS: usize = 16;
/// Lienzos WebGL que se componen en una ventana a la vez (los de una pagina, como mucho).
pub const MAX_GPU_GL_LAYERS: usize = 16;
/// Configuracion de un decodificador (SPS y PPS de H.264).
pub const MAX_VIDEO_CONFIG: usize = 64 << 10;
/// Muestras de video que un reproductor manda sin haber recogido su fotograma, como mucho: H.264 y
/// HEVC reordenan, y el decodificador puede retener hasta un bufer de imagenes entero (16) antes de
/// entregar la primera.
pub const MAX_VIDEO_IN_FLIGHT: usize = 24;
/// Fotogramas que un reproductor tiene recogidos por delante del reloj, como mucho.
pub const VIDEO_AHEAD: usize = 4;
/// Lado maximo de una superficie de ventana.
pub const MAX_SURFACE_SIDE: u32 = 16_384;
/// Codecs que se pueden pedir al proceso de GPU ([`ToGpu::VideoOpen`]).
pub const VIDEO_CODEC_H264: u8 = 1;
/// Reservado para VP9 por DXVA (lo conecta el modulo de WebM).
pub const VIDEO_CODEC_VP9: u8 = 2;
/// HEVC (H.265), solo por hardware: `config` lleva VPS, SPS y PPS con codigos de inicio.
pub const VIDEO_CODEC_HEVC: u8 = 3;
/// Mayor codigo de codec admitido.
pub const VIDEO_CODEC_MAX: u8 = VIDEO_CODEC_HEVC;

/// Texto libre (descripcion del adaptador, errores).
pub const MAX_GPU_TEXT: usize = 256;

wire_struct! {
    /// Un fotograma de video que se compone debajo de la ventana. En pixeles de la superficie.
    #[derive(Copy, Eq)]
    pub struct VideoLayer {
        pub stream: u32,
        pub frame: u32,
        /// Donde va el fotograma entero.
        pub dest: Rect,
        /// Parte de la superficie en la que puede verse.
        pub area: Rect,
    }
}

wire_struct! {
    /// La ultima imagen presentada de un contexto WebGL (`context`, el numero de
    /// `ToGpu::GlCommands`) que se compone debajo de la ventana. En pixeles de la superficie.
    #[derive(Copy, Eq)]
    pub struct GlLayer {
        pub context: u32,
        /// Donde va la imagen entera.
        pub dest: Rect,
        /// Parte de la superficie en la que puede verse.
        pub area: Rect,
        /// Lo que la pagina tiene debajo del lienzo en `area`, un color liso RGBA opaco
        /// (`0xRRGGBBFF`), o 0 si no se sabe: un lienzo con alfa sin el no se compone.
        pub backdrop: u32,
        /// Cuantos de los primeros `videos` de la presentacion van debajo del lienzo (el resto,
        /// encima).
        pub after: u8,
    }
}

wire_enum! {
    // Etiquetas por area, como en `msg.rs`: un mensaje nuevo toma la siguiente libre de su area y un
    // area nueva reserva aqui un bloque de 100 a partir de 100 (lo comprueba `cargo x comprobar`).
    // rango 1..=5: nucleo (latido y superficies de las ventanas)
    // rango 6..=11: video por DXVA
    // rango 12..=99: WebGL
    // rango 100..=199: pruebas
    /// Del navegador al proceso de GPU.
    pub enum ToGpu {
        /// Latido: debe contestar con `Pong` con el mismo numero.
        Ping = 1 { seq: u32 },
        /// Superficie de composicion para una ventana; responde siempre: `SurfaceReady` o, si no se
        /// pudo crear, `SurfaceFailed`.
        CreateSurface = 2 { surface: u32, width: u32, height: u32 },
        /// Memoria compartida (valida en el proceso de GPU, de solo lectura) con los pixeles BGRA
        /// premultiplicados de la ventana, `width * 4` bytes por fila.
        Pixels = 3 { surface: u32, handle: u64, len: u64, width: u32, height: u32 },
        /// Sube las zonas danadas (todo si `full`), compone debajo los videos y luego los lienzos
        /// WebGL (`gl`) y presenta. Sin zonas y sin `full` solo cambia lo de debajo.
        Present = 4 { surface: u32, seq: u32, width: u32, height: u32, full: bool, damage: Vec<Rect>, videos: Vec<VideoLayer>, gl: Vec<GlLayer> },
        DestroySurface = 5 { surface: u32 },
        /// Decodificador por hardware. `codec`: `VIDEO_CODEC_*`. `config`: para H.264, SPS y PPS
        /// con codigos de inicio; para otros codecs, lo que defina su decodificador.
        /// `owner`: el renderer del que es, para repartir la memoria de video entre sitios.
        VideoOpen = 6 { stream: u32, owner: u32, codec: u8, width: u32, height: u32, config: Bytes },
        /// Muestra comprimida (Annex B). `generation` cambia con cada salto.
        VideoPacket = 7 { stream: u32, generation: u32, time: i64, duration: i64, key: bool, data: Bytes },
        /// Descarta lo pendiente (salto); lo siguiente es de `generation`.
        VideoFlush = 8 { stream: u32, generation: u32 },
        /// No habra mas entrada: que salgan los fotogramas retenidos.
        VideoDrain = 9 { stream: u32, generation: u32 },
        /// El reproductor ya no necesita este fotograma ni los anteriores no mostrados.
        VideoRelease = 10 { stream: u32, frame: u32 },
        VideoClose = 11 { stream: u32 },
        /// Ordenes de WebGL de un contexto (formato del modulo de WebGL).
        GlCommands = 12 { context: u32, data: Bytes },
        /// Solo en pruebas: lo ultimo presentado en la superficie, leido de su cadena de
        /// intercambio. Responde con `SurfacePixels`; un proceso que no se lanzo para leer no
        /// contesta.
        ReadSurface = 100 { surface: u32 },
    }
}

wire_enum! {
    // Mismo criterio que `ToGpu`.
    // rango 1..=5: nucleo (saludo, latido y superficies de las ventanas)
    // rango 6..=9: video por DXVA
    // rango 10..=10: nucleo (perdida del dispositivo)
    // rango 11..=99: WebGL
    // rango 100..=199: nucleo (superficies que no se pudieron crear)
    // rango 200..=299: pruebas
    /// Del proceso de GPU al navegador. Todo se valida como hostil.
    pub enum FromGpu {
        Hello = 1 { version: u16 },
        /// Adaptador en uso. `error` no vacio: no hay dispositivo y el proceso va a terminar.
        /// `dxva_vp9` y `dxva_vp9_10`: tamano mayor que se decodifica de VP9 perfil 0 y perfil 2 por
        /// hardware, `(0, 0)` si no se decodifica.
        Info = 2 {
            description: String,
            vendor: u32,
            device: u32,
            driver: u64,
            software: bool,
            dxva_h264: bool,
            dxva_hevc: bool,
            dxva_vp9: (u32, u32),
            dxva_vp9_10: (u32, u32),
            error: String,
        },
        Pong = 3 { seq: u32 },
        /// `handle`: handle de superficie de composicion valido en el proceso de GPU.
        SurfaceReady = 4 { surface: u32, handle: u64 },
        Presented = 5 { surface: u32, seq: u32 },
        VideoOpened = 6 { stream: u32, ok: bool, message: String },
        /// Fotograma decodificado que se queda en la GPU con el numero `frame`.
        VideoFrame = 7 { stream: u32, generation: u32, frame: u32, time: i64, duration: i64, width: u32, height: u32, matrix: u8, full_range: bool },
        VideoError = 8 { stream: u32, message: String },
        VideoDrained = 9 { stream: u32, generation: u32 },
        /// Se perdio el dispositivo (reinicio del controlador): el proceso termina.
        DeviceLost = 10 { reason: String },
        GlReply = 11 { context: u32, data: Bytes },
        /// No se pudo crear la superficie pedida (sin memoria, demasiadas): la ventana sigue por
        /// software. Callar no vale: el navegador cuenta las que se quedan sin respuesta.
        SurfaceFailed = 100 { surface: u32 },
        /// Filas BGRA seguidas, desde la `y`, de lo presentado en una superficie de `width` por
        /// `height` (respuesta a `ReadSurface`, en los trozos que hagan falta). `data` vacio: no
        /// hay nada presentado o no se pudo leer.
        SurfacePixels = 200 { surface: u32, y: u32, width: u32, height: u32, data: Bytes },
    }
}

fn check(ok: bool, what: &'static str) -> Result<(), DecodeError> {
    if ok { Ok(()) } else { Err(DecodeError::BadValue(what)) }
}

fn side(v: u32) -> bool {
    (1..=MAX_SURFACE_SIDE).contains(&v)
}

fn text(s: &str) -> bool {
    s.len() <= MAX_GPU_TEXT
}

fn rect(r: &Rect) -> bool {
    r.is_sane()
}

fn decode<T: Wire>(data: &[u8], validate: impl FnOnce(&T) -> Result<(), DecodeError>) -> Result<T, DecodeError> {
    if data.len() > MAX_GPU_MESSAGE {
        return Err(DecodeError::TooLong("mensaje"));
    }
    let mut r = Reader::new(data);
    let v = r.u16()?;
    if v != GPU_PROTOCOL_VERSION {
        return Err(DecodeError::Version(v));
    }
    let m = T::get(&mut r)?;
    r.finish()?;
    validate(&m)?;
    Ok(m)
}

fn encode<T: Wire>(m: &T) -> Vec<u8> {
    let mut w = Writer::new();
    w.u16(GPU_PROTOCOL_VERSION);
    m.put(&mut w);
    w.buf
}

impl ToGpu {
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Decodifica y valida (el proceso de GPU tampoco se fia del navegador).
    pub fn decode(data: &[u8]) -> Result<ToGpu, DecodeError> {
        decode(data, ToGpu::validate)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        match self {
            ToGpu::CreateSurface { width, height, .. } => check(side(*width) && side(*height), "superficie"),
            ToGpu::Pixels { len, width, height, .. } => {
                check(side(*width) && side(*height) && *len >= u64::from(*width) * u64::from(*height) * 4 && *len <= 1 << 30, "pixeles")
            }
            ToGpu::Present { width, height, damage, videos, gl, .. } => check(
                side(*width)
                    && side(*height)
                    && damage.len() <= MAX_GPU_DAMAGE
                    && damage.iter().all(rect)
                    && videos.len() <= MAX_GPU_VIDEOS
                    && videos.iter().all(|v| rect(&v.dest) && rect(&v.area))
                    && gl.len() <= MAX_GPU_GL_LAYERS
                    && gl.iter().all(|l| {
                        rect(&l.dest)
                            && rect(&l.area)
                            && l.dest.width > 0
                            && l.dest.height > 0
                            && (l.backdrop == 0 || l.backdrop & 0xFF == 0xFF)
                            && usize::from(l.after) <= videos.len()
                    }),
                "presentacion",
            ),
            ToGpu::VideoOpen { codec, width, height, config, .. } => check(
                (VIDEO_CODEC_H264..=VIDEO_CODEC_MAX).contains(codec)
                    && (1..=MAX_VIDEO_SIDE).contains(width)
                    && (1..=MAX_VIDEO_SIDE).contains(height)
                    && config.0.len() <= MAX_VIDEO_CONFIG,
                "video",
            ),
            ToGpu::VideoPacket { time, duration, data, .. } => {
                check(*time >= 0 && *duration >= 0 && data.0.len() <= MAX_GPU_PACKET && !data.0.is_empty(), "paquete")
            }
            ToGpu::GlCommands { data, .. } => check(data.0.len() <= MAX_GL_COMMANDS, "ordenes de WebGL"),
            _ => Ok(()),
        }
    }
}

impl FromGpu {
    pub fn encode(&self) -> Vec<u8> {
        encode(self)
    }

    /// Decodifica y valida un mensaje del proceso de GPU (hostil).
    pub fn decode(data: &[u8]) -> Result<FromGpu, DecodeError> {
        decode(data, FromGpu::validate)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        match self {
            FromGpu::Info { description, error, dxva_vp9, dxva_vp9_10, .. } => {
                let size = |s: &(u32, u32)| *s == (0, 0) || (side(s.0) && side(s.1));
                check(text(description) && text(error) && size(dxva_vp9) && size(dxva_vp9_10), "informacion")
            }
            FromGpu::VideoOpened { message, .. } | FromGpu::VideoError { message, .. } => check(text(message), "mensaje"),
            FromGpu::DeviceLost { reason } => check(text(reason), "motivo"),
            FromGpu::VideoFrame { time, duration, width, height, matrix, .. } => check(
                *time >= 0 && *duration >= 0 && (1..=MAX_VIDEO_SIDE).contains(width) && (1..=MAX_VIDEO_SIDE).contains(height) && *matrix <= 2,
                "fotograma",
            ),
            FromGpu::GlReply { data, .. } => check(data.0.len() <= MAX_GL_COMMANDS, "respuesta de WebGL"),
            FromGpu::SurfacePixels { y, width, height, data, .. } => {
                let row = *width as usize * 4;
                check(
                    side(*width)
                        && side(*height)
                        && *y < *height
                        && data.0.len() <= MAX_GPU_PACKET
                        && data.0.len().is_multiple_of(row)
                        && data.0.len() / row <= (*height - *y) as usize,
                    "lectura de una superficie",
                )
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_hostile_values() {
        let layer = VideoLayer { stream: 1, frame: 2, dest: Rect::new(0, 0, 10, 10), area: Rect::new(0, 0, 5, 5) };
        let gl = GlLayer { context: 3, dest: Rect::new(4, 4, 20, 10), area: Rect::new(4, 4, 20, 10), backdrop: 0xFFFF_FFFF, after: 0 };
        let to = [
            ToGpu::Ping { seq: 1 },
            ToGpu::CreateSurface { surface: 1, width: 800, height: 600 },
            ToGpu::Pixels { surface: 1, handle: 9, len: 800 * 600 * 4, width: 800, height: 600 },
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![Rect::new(1, 2, 3, 4)],
                videos: vec![layer],
                gl: vec![gl, GlLayer { backdrop: 0, after: 1, ..gl }],
            },
            ToGpu::VideoOpen { stream: 4, owner: 1, codec: VIDEO_CODEC_H264, width: 1920, height: 1080, config: Bytes(vec![0, 0, 0, 1, 0x67]) },
            ToGpu::VideoPacket { stream: 4, generation: 0, time: 0, duration: 333_333, key: true, data: Bytes(vec![1]) },
            ToGpu::VideoFlush { stream: 4, generation: 1 },
            ToGpu::VideoDrain { stream: 4, generation: 1 },
            ToGpu::VideoRelease { stream: 4, frame: 7 },
            ToGpu::VideoClose { stream: 4 },
            ToGpu::GlCommands { context: 1, data: Bytes(vec![]) },
            ToGpu::ReadSurface { surface: 1 },
        ];
        for m in to {
            assert_eq!(ToGpu::decode(&m.encode()).unwrap(), m);
        }
        for bad in [
            ToGpu::CreateSurface { surface: 1, width: 0, height: 10 },
            ToGpu::Pixels { surface: 1, handle: 9, len: 10, width: 800, height: 600 },
            ToGpu::Present { surface: 1, seq: 3, width: 800, height: 600, full: false, damage: vec![Rect::new(0, 0, -1, 4)], videos: vec![], gl: vec![] },
            ToGpu::Present { surface: 1, seq: 3, width: 800, height: 600, full: false, damage: vec![], videos: vec![layer; MAX_GPU_VIDEOS + 1], gl: vec![] },
            ToGpu::Present { surface: 1, seq: 3, width: 800, height: 600, full: false, damage: vec![], videos: vec![], gl: vec![gl; MAX_GPU_GL_LAYERS + 1] },
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![],
                videos: vec![],
                gl: vec![GlLayer { dest: Rect::new(0, 0, 0, 10), ..gl }],
            },
            // Una zona visible imposible, en un lienzo o en un video.
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![],
                videos: vec![],
                gl: vec![GlLayer { area: Rect::new(0, 0, -1, 10), ..gl }],
            },
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![],
                videos: vec![VideoLayer { area: Rect::new(0, 99_999, 5, 5), ..layer }],
                gl: vec![],
            },
            // Debajo de mas videos de los que hay, o con un fondo que no es opaco.
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![],
                videos: vec![layer],
                gl: vec![GlLayer { after: 2, ..gl }],
            },
            ToGpu::Present {
                surface: 1,
                seq: 3,
                width: 800,
                height: 600,
                full: false,
                damage: vec![],
                videos: vec![],
                gl: vec![GlLayer { backdrop: 0xFF00_0080, ..gl }],
            },
            ToGpu::VideoPacket { stream: 4, generation: 0, time: -1, duration: 0, key: true, data: Bytes(vec![1]) },
            ToGpu::VideoOpen { stream: 4, owner: 1, codec: VIDEO_CODEC_H264, width: 100_000, height: 1080, config: Bytes(vec![]) },
        ] {
            assert!(ToGpu::decode(&bad.encode()).is_err(), "{bad:?}");
        }
        let from = [
            FromGpu::Hello { version: GPU_PROTOCOL_VERSION },
            FromGpu::Info {
                description: "GPU".into(),
                vendor: 0x10DE,
                device: 1,
                driver: 2,
                software: false,
                dxva_h264: true,
                dxva_hevc: true,
                dxva_vp9: (8192, 4352),
                dxva_vp9_10: (0, 0),
                error: String::new(),
            },
            FromGpu::SurfaceReady { surface: 1, handle: 0x40 },
            FromGpu::SurfaceFailed { surface: 2 },
            FromGpu::DeviceLost { reason: "reinicio del controlador".into() },
            FromGpu::GlReply { context: 1, data: Bytes(vec![1, 2, 3]) },
            FromGpu::SurfacePixels { surface: 1, y: 1, width: 2, height: 3, data: Bytes(vec![0; 16]) },
            FromGpu::SurfacePixels { surface: 1, y: 0, width: 2, height: 3, data: Bytes(vec![]) },
            FromGpu::VideoFrame { stream: 1, generation: 0, frame: 1, time: 0, duration: 1, width: 1920, height: 1080, matrix: 1, full_range: false },
        ];
        for m in from {
            assert_eq!(FromGpu::decode(&m.encode()).unwrap(), m);
        }
        // Trozos que no caben en la superficie que dicen, o a medias de una fila.
        for (y, width, len) in [(3, 2, 0), (0, 0, 0), (0, 2, 7), (1, 2, 24), (0, 100_000, 0)] {
            let bad = FromGpu::SurfacePixels { surface: 1, y, width, height: 3, data: Bytes(vec![0; len]) };
            assert!(FromGpu::decode(&bad.encode()).is_err(), "{bad:?}");
        }
        for bad in [
            FromGpu::Info {
                description: "x".repeat(MAX_GPU_TEXT + 1),
                vendor: 0,
                device: 0,
                driver: 0,
                software: false,
                dxva_h264: false,
                dxva_hevc: false,
                dxva_vp9: (0, 0),
                dxva_vp9_10: (0, 0),
                error: String::new(),
            },
            FromGpu::Info {
                description: String::new(),
                vendor: 0,
                device: 0,
                driver: 0,
                software: false,
                dxva_h264: false,
                dxva_hevc: false,
                dxva_vp9: (8192, 0),
                dxva_vp9_10: (0, 0),
                error: String::new(),
            },
            FromGpu::VideoFrame { stream: 1, generation: 0, frame: 1, time: 0, duration: 1, width: 0, height: 1080, matrix: 1, full_range: false },
            FromGpu::VideoFrame { stream: 1, generation: 0, frame: 1, time: 0, duration: 1, width: 10, height: 10, matrix: 9, full_range: false },
        ] {
            assert!(FromGpu::decode(&bad.encode()).is_err(), "{bad:?}");
        }
        assert!(FromGpu::decode(&[0xFF, 0xFF, 1, 0]).is_err());
        assert!(FromGpu::decode(&FromGpu::Pong { seq: 1 }.encode()[..4]).is_err());
    }
}
