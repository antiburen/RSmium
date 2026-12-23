//! Demultiplexado y decodificacion con Media Foundation, sin pasar por el registro.
//!
//! El contenedor lo abre su manejador de flujo de bytes (creado directamente desde su DLL de
//! System32) y un Source Reader entrega las muestras comprimidas, con busqueda. Los
//! decodificadores son transformadas (MFT) del sistema creadas igual y manejadas a mano:
//! siempre por software (no se les da ningun dispositivo Direct3D).

use super::com::{self, Attrs, ComPtr, GUID, PROPVARIANT, com_call, fourcc, guid, hr_check, hr_error};
use super::stream::{self, ByteSource, Waiter};
use crate::w32::HRESULT;
use std::ffi::c_void;
use std::io;
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Unidades de tiempo de Media Foundation por segundo (100 ns).
pub const TICKS_PER_SECOND: i64 = 10_000_000;

/// Lado maximo de un fotograma que se acepta decodificar.
pub const MAX_VIDEO_SIDE: u32 = 8192;
/// Pixeles maximos de un fotograma (8K).
pub const MAX_VIDEO_PIXELS: u64 = 7680 * 4320;
/// Canales de audio maximos de un flujo.
pub const MAX_AUDIO_CHANNELS: u32 = 8;
/// Bytes maximos de una muestra decodificada o comprimida.
const MAX_SAMPLE_BYTES: u32 = 256 << 20;
/// Flujos maximos que se examinan en un archivo.
const MAX_STREAMS: u32 = 64;
/// Muestras de salida que se conservan para reutilizar.
const POOL_SAMPLES: usize = 8;

const IID_IMFBYTESTREAMHANDLER: GUID = guid(0xBB420AA4, 0x765B, 0x4a1f, [0x91, 0xFE, 0xD6, 0xA8, 0xA1, 0x43, 0x92, 0x4C]);
const IID_IMFMEDIASOURCE: GUID = guid(0x279a808d, 0xaec7, 0x40c8, [0x9c, 0x6b, 0xa6, 0xb4, 0x92, 0xc7, 0x8a, 0x66]);
/// MF_SA_D3D11_AWARE: la transformada acepta un dispositivo Direct3D 11.
const MF_SA_D3D11_AWARE: GUID = guid(0x206b4fc8, 0xfcf9, 0x4c51, [0xaf, 0xe3, 0x97, 0x64, 0x36, 0x9e, 0x33, 0xa0]);
const IID_IMFDXGIBUFFER: GUID = guid(0xe7174cfa, 0x1c9e, 0x48b1, [0x88, 0x66, 0x62, 0x62, 0x26, 0xbf, 0xc2, 0x58]);
const MFT_MESSAGE_SET_D3D_MANAGER: u32 = 2;
const IID_IMFTRANSFORM: GUID = guid(0xbf94c121, 0x5b05, 0x4e6f, [0x80, 0x00, 0xba, 0x59, 0x89, 0x61, 0x41, 0x4d]);

pub(crate) const MF_MT_MAJOR_TYPE: GUID = guid(0x48eba18e, 0xf8c9, 0x4687, [0xbf, 0x11, 0x0a, 0x74, 0xc9, 0xf9, 0x6a, 0x8f]);
pub(crate) const MF_MT_SUBTYPE: GUID = guid(0xf7e34c9a, 0x42e8, 0x4714, [0xb7, 0x4b, 0xcb, 0x29, 0xd7, 0x2c, 0x35, 0xe5]);
pub(crate) const MF_MT_FRAME_SIZE: GUID = guid(0x1652c33d, 0xd6b2, 0x4012, [0xb8, 0x34, 0x72, 0x03, 0x08, 0x49, 0xa3, 0x7d]);
pub(crate) const MF_MT_FRAME_RATE: GUID = guid(0xc459a2e8, 0x3d2c, 0x4e44, [0xb1, 0x32, 0xfe, 0xe5, 0x15, 0x6c, 0x7b, 0xb0]);
pub(crate) const MF_MT_PIXEL_ASPECT_RATIO: GUID = guid(0xc6376a1e, 0x8d0a, 0x4027, [0xbe, 0x45, 0x6d, 0x9a, 0x0a, 0xd3, 0x9b, 0xb6]);
pub(crate) const MF_MT_INTERLACE_MODE: GUID = guid(0xe2724bb8, 0xe676, 0x4806, [0xb4, 0xb2, 0xa8, 0xd6, 0xef, 0xb4, 0x4c, 0xcd]);
const MF_MT_DEFAULT_STRIDE: GUID = guid(0x644b4e48, 0x1e02, 0x4516, [0xb0, 0xeb, 0xc0, 0x1c, 0xa9, 0xd4, 0x9a, 0xc6]);
const MF_MT_MINIMUM_DISPLAY_APERTURE: GUID = guid(0xd7388766, 0x18fe, 0x48c6, [0xa1, 0x77, 0xee, 0x89, 0x48, 0x67, 0xc8, 0xc4]);
const MF_MT_YUV_MATRIX: GUID = guid(0x3e23d450, 0x2c75, 0x4d25, [0xa0, 0x0e, 0xb9, 0x16, 0x70, 0xd1, 0x23, 0x27]);
const MF_MT_VIDEO_NOMINAL_RANGE: GUID = guid(0xc21b8ee5, 0xb956, 0x4071, [0x8d, 0xaf, 0x32, 0x5e, 0xdf, 0x5c, 0xab, 0x11]);
pub(crate) const MF_MT_AVG_BITRATE: GUID = guid(0x20332624, 0xfb0d, 0x4d9e, [0xbd, 0x0d, 0xcb, 0xf6, 0x78, 0x6c, 0x10, 0x2e]);
pub(crate) const MF_MT_AUDIO_NUM_CHANNELS: GUID = guid(0x37e48bf5, 0x645e, 0x4c5b, [0x89, 0xde, 0xad, 0xa9, 0xe2, 0x9b, 0x69, 0x6a]);
pub(crate) const MF_MT_AUDIO_SAMPLES_PER_SECOND: GUID = guid(0x5faeeae7, 0x0290, 0x4c31, [0x9e, 0x8a, 0xc5, 0x34, 0xf6, 0x8d, 0x9d, 0xba]);
pub(crate) const MF_MT_AUDIO_BITS_PER_SAMPLE: GUID = guid(0xf2deb57f, 0x40fa, 0x4764, [0xaa, 0x33, 0xed, 0x4f, 0x2d, 0x1f, 0xf6, 0x69]);
pub(crate) const MF_MT_AUDIO_BLOCK_ALIGNMENT: GUID = guid(0x322de230, 0x9eeb, 0x43bd, [0xab, 0x7a, 0xff, 0x41, 0x22, 0x51, 0x54, 0x1d]);
pub(crate) const MF_MT_AUDIO_AVG_BYTES_PER_SECOND: GUID = guid(0x1aab75c8, 0xcfef, 0x451c, [0xab, 0x95, 0xac, 0x03, 0x4b, 0x8e, 0x17, 0x31]);
const MF_PD_DURATION: GUID = guid(0x6c990d33, 0xbb8e, 0x477a, [0x85, 0x98, 0x0d, 0x5d, 0x96, 0xfc, 0xd8, 0x8a]);
/// Hilos del decodificador de video (`CODECAPI_AVDecNumWorkerThreads`).
const CODECAPI_AV_DEC_NUM_WORKER_THREADS: GUID = guid(0x9561c3e8, 0xea9e, 0x4435, [0x9b, 0x1e, 0xa9, 0x3e, 0x69, 0x18, 0x94, 0xd8]);
/// Baja latencia (`CODECAPI_AVLowLatencyMode`, el mismo GUID que `MF_LOW_LATENCY`): el decodificador
/// entrega cada fotograma en cuanto puede, en vez de llenar antes su memoria de fotogramas.
const CODECAPI_AV_LOW_LATENCY_MODE: GUID = guid(0x9c27891a, 0xed7a, 0x40e1, [0x88, 0xe8, 0xb2, 0x27, 0x27, 0xa0, 0x24, 0xee]);
const MF_MT_MPEG_SEQUENCE_HEADER: GUID = guid(0x3c036de7, 0x3ad0, 0x4c9e, [0x92, 0x16, 0xee, 0x6d, 0x6a, 0xc2, 0x1c, 0xb3]);
const MF_MT_USER_DATA: GUID = guid(0xb6bc765f, 0x4c3b, 0x40a4, [0xbd, 0x51, 0x25, 0x35, 0xb6, 0x6f, 0xe0, 0x9d]);
const MF_MT_AAC_PAYLOAD_TYPE: GUID = guid(0xbfbabe79, 0x7434, 0x4d1c, [0x94, 0xf0, 0x72, 0xa3, 0xb9, 0xe1, 0x71, 0x88]);
const MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION: GUID = guid(0x7632f0e6, 0x9538, 0x4d61, [0xac, 0xda, 0xea, 0x29, 0xc8, 0xc1, 0x44, 0x56]);
const MF_SAMPLE_CLEAN_POINT: GUID = guid(0x9cdf01d8, 0xa0f0, 0x43ba, [0xb0, 0x77, 0xea, 0xa0, 0x6c, 0xbd, 0x72, 0x8a]);

pub(crate) const MAJOR_VIDEO: GUID = fourcc(0x7364_6976);
pub(crate) const MAJOR_AUDIO: GUID = fourcc(0x7364_7561);
pub(crate) const SUB_NV12: GUID = fourcc(0x3231_564E);
const SUB_I420: GUID = fourcc(0x3032_3449);
const SUB_IYUV: GUID = fourcc(0x5655_5949);
const SUB_YV12: GUID = fourcc(0x3231_5659);
pub(crate) const SUB_H264: GUID = fourcc(0x3436_3248);
pub(crate) const SUB_PCM: GUID = fourcc(1);
const SUB_FLOAT: GUID = fourcc(3);
pub(crate) const SUB_AAC: GUID = fourcc(0x1610);
pub(crate) const SUB_MP3: GUID = fourcc(0x55);

const MF_E_INVALIDSTREAMNUMBER: HRESULT = 0xC00D_36B3u32 as i32;
const MF_E_NOTACCEPTING: HRESULT = 0xC00D_36B5u32 as i32;
const MF_E_NO_MORE_TYPES: HRESULT = 0xC00D_36B9u32 as i32;
const MF_E_TRANSFORM_STREAM_CHANGE: HRESULT = 0xC00D_6D61u32 as i32;
const MF_E_TRANSFORM_NEED_MORE_INPUT: HRESULT = 0xC00D_6D72u32 as i32;

const READER_ANY_STREAM: u32 = 0xFFFF_FFFE;
const READER_ALL_STREAMS: u32 = 0xFFFF_FFFE;
const READER_MEDIASOURCE: u32 = 0xFFFF_FFFF;
const READERF_ERROR: u32 = 1;
const READERF_ENDOFSTREAM: u32 = 2;
const READERF_NATIVE_TYPE_CHANGED: u32 = 0x10;

const MFT_MESSAGE_COMMAND_FLUSH: u32 = 0;
const MFT_MESSAGE_COMMAND_DRAIN: u32 = 1;
const MFT_MESSAGE_NOTIFY_BEGIN_STREAMING: u32 = 0x1000_0000;
const MFT_MESSAGE_NOTIFY_START_OF_STREAM: u32 = 0x1000_0003;
const MFT_OUTPUT_STREAM_PROVIDES_SAMPLES: u32 = 0x100;
const MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES: u32 = 0x200;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn invalid(what: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what)
}

/// Contenedores que el sistema sabe abrir.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Container {
    Mp4,
    Mp3,
    Adts,
    Wav,
    WebM,
    Flac,
}

impl Container {
    pub const ALL: [Container; 6] = [Container::Mp4, Container::Mp3, Container::Adts, Container::Wav, Container::WebM, Container::Flac];

    /// DLL de System32 y clase de su manejador de flujo de bytes.
    fn handler(self) -> (&'static str, GUID) {
        match self {
            Container::Mp4 => ("mfmp4srcsnk.dll", guid(0x271C3902, 0x6095, 0x4c45, [0xA2, 0x2F, 0x20, 0x09, 0x18, 0x16, 0xEE, 0x9E])),
            Container::Mp3 => ("mfsrcsnk.dll", guid(0xA82E50BA, 0x8E92, 0x41eb, [0x9D, 0xF2, 0x43, 0x3F, 0x50, 0xEC, 0x29, 0x93])),
            Container::Adts => ("mfsrcsnk.dll", guid(0x926f41f7, 0x003e, 0x4382, [0x9e, 0x84, 0x9e, 0x95, 0x3b, 0xe1, 0x05, 0x62])),
            Container::Wav => ("mfsrcsnk.dll", guid(0x42C9B9F5, 0x16FC, 0x47ef, [0xAF, 0x22, 0xDA, 0x05, 0xF7, 0xC8, 0x42, 0xE3])),
            Container::WebM => ("mfmkvsrcsnk.dll", guid(0x1f9a2c18, 0xd89e, 0x463e, [0xb4, 0xf4, 0xbb, 0x90, 0x15, 0x2a, 0xcc, 0x64])),
            Container::Flac => ("MSFlacDecoder.dll", guid(0x0E41CFB8, 0x0506, 0x40F4, [0xA5, 0x16, 0x77, 0xCC, 0x23, 0x64, 0x2D, 0x91])),
        }
    }

    /// Si el manejador de este contenedor existe y se puede crear en este proceso.
    pub fn available(self) -> bool {
        let (dll, clsid) = self.handler();
        com::mf_startup().is_ok() && com::create_from_dll(dll, &clsid, &IID_IMFBYTESTREAMHANDLER).is_ok()
    }
}

/// Codecs que se reconocen en un flujo.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Codec {
    H264,
    Hevc,
    Vp8,
    Vp9,
    Av1,
    Aac,
    Mp3,
    Opus,
    Vorbis,
    Flac,
    /// PCM entero sin comprimir.
    Pcm,
    /// PCM en coma flotante.
    PcmFloat,
    Unknown,
}

impl Codec {
    pub const DECODED: [Codec; 10] =
        [Codec::H264, Codec::Hevc, Codec::Vp8, Codec::Vp9, Codec::Av1, Codec::Aac, Codec::Mp3, Codec::Opus, Codec::Vorbis, Codec::Flac];

    fn from_subtype(g: &GUID) -> Codec {
        // Lo que el demultiplexador de MP4 no conoce lo da como el identificador de su caja sobre
        // `MFMPEG4Format_Base`.
        if *g == guid(u32::from_be_bytes(*b"fLaC"), 0x767A, 0x494D, [0xB4, 0x78, 0xF2, 0x9D, 0x25, 0xDC, 0x90, 0x37]) {
            return Codec::Flac;
        }
        if g.d2 != 0 || g.d3 != 0x10 || g.d4 != [0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71] {
            return if *g == guid(0x8D2FD10B, 0x5841, 0x4a6b, [0x89, 0x05, 0x58, 0x8F, 0xEC, 0x1A, 0xDE, 0xD9]) { Codec::Vorbis } else { Codec::Unknown };
        }
        match &g.d1.to_le_bytes() {
            b"H264" | b"avc1" | b"h264" | b"AVC1" => Codec::H264,
            b"HEVC" | b"hvc1" | b"hev1" | b"H265" => Codec::Hevc,
            b"VP80" => Codec::Vp8,
            b"VP90" => Codec::Vp9,
            b"AV01" => Codec::Av1,
            _ => match g.d1 {
                1 => Codec::Pcm,
                3 => Codec::PcmFloat,
                0x1610 | 0xFF | 0x1600 => Codec::Aac,
                0x55 => Codec::Mp3,
                0x704F => Codec::Opus,
                0xF1AC => Codec::Flac,
                _ => Codec::Unknown,
            },
        }
    }

    /// DLL de System32 y clase de la transformada que lo decodifica. Solo decodificadores
    /// que vienen con Windows: los de la Tienda viven fuera de System32 y no se cargan.
    fn decoder(self) -> Option<(&'static str, GUID)> {
        Some(match self {
            Codec::H264 => ("msmpeg2vdec.dll", guid(0x62ce7e72, 0x4c71, 0x4d20, [0xb1, 0x5d, 0x45, 0x28, 0x31, 0xa8, 0x7d, 0x9d])),
            Codec::Vp8 | Codec::Vp9 => ("MSVP9DEC.dll", guid(0xE3AAF548, 0xC9A4, 0x4C6E, [0x23, 0x4D, 0x5A, 0xDA, 0x37, 0x4B, 0x00, 0x00])),
            Codec::Aac => ("MSAudDecMFT.dll", guid(0x32d186a7, 0x218f, 0x4c75, [0x88, 0x76, 0xdd, 0x77, 0x27, 0x3a, 0x89, 0x99])),
            Codec::Mp3 => ("mp3dmod.dll", guid(0xbbeea841, 0x0a63, 0x4f52, [0xa7, 0xab, 0xa9, 0xb3, 0xa8, 0x4e, 0xd3, 0x8a])),
            Codec::Opus => ("MSOpusDecoder.dll", guid(0x63e17c10, 0x2d43, 0x4c42, [0x8f, 0xe3, 0x8d, 0x8b, 0x63, 0xe4, 0x6a, 0x6a])),
            Codec::Flac => ("MSFlacDecoder.dll", guid(0x6B0B3E6B, 0xA2C5, 0x4514, [0x80, 0x55, 0xAF, 0xE8, 0xA9, 0x52, 0x42, 0xD9])),
            _ => return None,
        })
    }

    /// Comprueba que hay decodificador del sistema y que se puede crear en este proceso.
    pub fn probe(self) -> io::Result<()> {
        match self {
            Codec::Pcm | Codec::PcmFloat => Ok(()),
            c => {
                let (dll, clsid) = c.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "sin decodificador del sistema"))?;
                com::mf_startup()?;
                com::create_from_dll(dll, &clsid, &IID_IMFTRANSFORM).map(|_| ())
            }
        }
    }

    pub fn available(self) -> bool {
        self.probe().is_ok()
    }

    pub fn is_video(self) -> bool {
        matches!(self, Codec::H264 | Codec::Hevc | Codec::Vp8 | Codec::Vp9 | Codec::Av1)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StreamKind {
    Video,
    Audio,
    Other,
}

/// Lo que el contenedor declara de un flujo.
#[derive(Clone, Debug)]
pub struct StreamInfo {
    pub index: u32,
    pub kind: StreamKind,
    pub codec: Codec,
    pub width: u32,
    pub height: u32,
    pub sample_rate: u32,
    pub channels: u32,
}

/// Lo que devuelve una lectura del demultiplexador.
pub enum Demuxed {
    Packet(Packet),
    /// Ese flujo no tiene mas muestras.
    StreamEnd(u32),
    /// Hueco o aviso sin datos: se sigue leyendo.
    Gap,
    /// El formato del flujo cambio: hay que recrear su decodificador.
    FormatChanged(u32),
}

/// Muestra comprimida de un flujo.
pub struct Packet {
    pub stream: u32,
    /// Tiempo de presentacion en unidades de 100 ns.
    pub time: i64,
    pub keyframe: bool,
    /// Lo que sobra al final de la muestra decodificada, en unidades de 100 ns (`DiscardPadding`
    /// de WebM; lo aplica el decodificador propio de Opus).
    pub discard: i64,
    sample: ComPtr,
}

/// Muestra con estos bytes, tiempo y duracion (unidades de 100 ns).
pub(crate) fn data_sample(data: &[u8], time: i64, duration: i64) -> io::Result<ComPtr> {
    let api = com::mf_startup()?;
    let len = u32::try_from(data.len()).ok().filter(|l| *l <= MAX_SAMPLE_BYTES).ok_or_else(|| invalid("muestra demasiado grande"))?;
    let (mut s, mut b) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: creacion documentada; Lock/Unlock (3 y 4) delimitan la copia a un buffer de `len`
    // bytes; SetCurrentLength es la 6; AddBuffer, SetSampleTime y SetSampleDuration son 42, 36 y 38.
    unsafe {
        let sample = ComPtr::from_out((api.MFCreateSample)(&mut s), s)?;
        let buffer = ComPtr::from_out((api.MFCreateMemoryBuffer)(len.max(1), &mut b), b)?;
        let mut p: *mut u8 = std::ptr::null_mut();
        hr_check(com_call!(buffer.as_ptr(), 3, fn(*mut *mut u8, *mut u32, *mut u32) -> HRESULT, &mut p, std::ptr::null_mut(), std::ptr::null_mut()))?;
        if p.is_null() {
            return Err(invalid("buffer de medios invalido"));
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        com_call!(buffer.as_ptr(), 4, fn() -> HRESULT,);
        hr_check(com_call!(buffer.as_ptr(), 6, fn(u32) -> HRESULT, len))?;
        hr_check(com_call!(sample.as_ptr(), 42, fn(*mut c_void) -> HRESULT, buffer.as_ptr()))?;
        hr_check(com_call!(sample.as_ptr(), 36, fn(i64) -> HRESULT, time))?;
        hr_check(com_call!(sample.as_ptr(), 38, fn(i64) -> HRESULT, duration))?;
        Ok(sample)
    }
}

impl Packet {
    /// Muestra comprimida propia (Media Source Extensions): `data` en el formato que espera el
    /// decodificador (H.264 con codigos de inicio, AAC sin cabecera ADTS).
    pub fn new(stream: u32, data: &[u8], time: i64, duration: i64, keyframe: bool) -> io::Result<Packet> {
        let sample = data_sample(data, time, duration.max(0))?;
        if keyframe {
            Attrs(&sample).set_u32(&MF_SAMPLE_CLEAN_POINT, 1)?;
        }
        Ok(Packet { stream, time, keyframe, discard: 0, sample })
    }

    /// Copia de los bytes comprimidos (para decodificarlos en otro proceso).
    pub fn to_vec(&self) -> io::Result<Vec<u8>> {
        let b = sample_buffer(&self.sample)?;
        with_buffer(&b, <[u8]>::to_vec)
    }

    /// Duracion en unidades de 100 ns (0 si no la tiene).
    pub fn duration(&self) -> i64 {
        sample_time(&self.sample).1.max(0)
    }

    /// Bytes comprimidos de la muestra.
    pub fn size(&self) -> usize {
        let mut n = 0u32;
        // SAFETY: GetTotalLength es la posicion 45 de IMFSample.
        let hr = unsafe { com_call!(self.sample.as_ptr(), 45, fn(*mut u32) -> HRESULT, &mut n) };
        if hr < 0 { 0 } else { n as usize }
    }
}

/// Demultiplexador con busqueda sobre una fuente de bytes.
pub struct Demuxer {
    reader: ComPtr,
    source: ComPtr,
    streams: Vec<StreamInfo>,
    duration: Option<i64>,
}

fn sample_buffer(sample: &ComPtr) -> io::Result<ComPtr> {
    let mut buf = std::ptr::null_mut();
    // SAFETY: ConvertToContiguousBuffer es la posicion 41 de IMFSample.
    unsafe {
        let hr = com_call!(sample.as_ptr(), 41, fn(*mut *mut c_void) -> HRESULT, &mut buf);
        ComPtr::from_out(hr, buf)
    }
}

/// Bloquea un buffer de medios y entrega sus bytes validos.
fn with_buffer<R>(buffer: &ComPtr, f: impl FnOnce(&[u8]) -> R) -> io::Result<R> {
    let mut p: *mut u8 = std::ptr::null_mut();
    let (mut max, mut cur) = (0u32, 0u32);
    // SAFETY: Lock es la posicion 3 de IMFMediaBuffer; devuelve `cur` bytes validos en `p`
    // hasta Unlock (posicion 4), que se llama siempre despues de usar la porcion.
    unsafe {
        hr_check(com_call!(buffer.as_ptr(), 3, fn(*mut *mut u8, *mut u32, *mut u32) -> HRESULT, &mut p, &mut max, &mut cur))?;
        let r = if p.is_null() || cur > max { Err(invalid("buffer de medios invalido")) } else { Ok(f(std::slice::from_raw_parts(p, cur as usize))) };
        com_call!(buffer.as_ptr(), 4, fn() -> HRESULT,);
        r
    }
}

fn sample_time(sample: &ComPtr) -> (i64, i64) {
    let (mut t, mut d) = (0i64, 0i64);
    // SAFETY: GetSampleTime y GetSampleDuration son las posiciones 35 y 37 de IMFSample.
    unsafe {
        com_call!(sample.as_ptr(), 35, fn(*mut i64) -> HRESULT, &mut t);
        com_call!(sample.as_ptr(), 37, fn(*mut i64) -> HRESULT, &mut d);
    }
    (t, d.max(0))
}

impl Demuxer {
    /// Abre `source` como `container`. `timeout` acota el analisis de la cabecera.
    pub fn open(source: Arc<dyn ByteSource>, container: Container, timeout: Duration) -> io::Result<Demuxer> {
        com::mf_startup()?;
        let (dll, clsid) = container.handler();
        let handler = com::create_from_dll(dll, &clsid, &IID_IMFBYTESTREAMHANDLER)?;
        let stream = stream::byte_stream(source)?;
        let waiter = Waiter::new();
        // SAFETY: BeginCreateObject es la posicion 3 de IMFByteStreamHandler; MF_RESOLUTION_MEDIASOURCE = 1.
        // Sin URL, propiedades ni cancelacion.
        hr_check(unsafe {
            com_call!(
                handler.as_ptr(),
                3,
                fn(*mut c_void, *const u16, u32, *mut c_void, *mut *mut c_void, *mut c_void, *mut c_void) -> HRESULT,
                stream.as_ptr(),
                std::ptr::null(),
                1,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                waiter.callback.as_ptr(),
                std::ptr::null_mut()
            )
        })?;
        let result = waiter.wait(timeout).ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "la cabecera del medio no llego a tiempo"))?;
        let mut kind = 0u32;
        let mut unk = std::ptr::null_mut();
        // SAFETY: EndCreateObject es la posicion 4; `unk` recibe una referencia.
        let object = unsafe {
            let hr = com_call!(handler.as_ptr(), 4, fn(*mut c_void, *mut u32, *mut *mut c_void) -> HRESULT, result.as_ptr(), &mut kind, &mut unk);
            ComPtr::from_out(hr, unk)?
        };
        let source = object.query(&IID_IMFMEDIASOURCE)?;
        let api = com::Mfreadwrite::get()?;
        let mut reader = std::ptr::null_mut();
        // SAFETY: fuente valida, sin atributos; `reader` recibe una referencia.
        let reader = unsafe {
            let hr = (api.MFCreateSourceReaderFromMediaSource)(source.as_ptr(), std::ptr::null_mut(), &mut reader);
            ComPtr::from_out(hr, reader)?
        };
        let mut d = Demuxer { reader, source, streams: Vec::new(), duration: None };
        d.scan()?;
        Ok(d)
    }

    fn native_type(&self, index: u32) -> io::Result<ComPtr> {
        let mut t = std::ptr::null_mut();
        // SAFETY: GetNativeMediaType es la posicion 5 de IMFSourceReader.
        unsafe {
            let hr = com_call!(self.reader.as_ptr(), 5, fn(u32, u32, *mut *mut c_void) -> HRESULT, index, 0, &mut t);
            ComPtr::from_out(hr, t)
        }
    }

    fn scan(&mut self) -> io::Result<()> {
        for index in 0..MAX_STREAMS {
            let t = match self.native_type(index) {
                Ok(t) => t,
                Err(e) if e.raw_os_error() == Some(MF_E_INVALIDSTREAMNUMBER) => break,
                Err(_) => continue,
            };
            let a = Attrs(&t);
            let major = a.guid(&MF_MT_MAJOR_TYPE).unwrap_or_default();
            let codec = a.guid(&MF_MT_SUBTYPE).map_or(Codec::Unknown, |g| Codec::from_subtype(&g));
            let (width, height) = a.pair(&MF_MT_FRAME_SIZE).unwrap_or((0, 0));
            let kind = if major == MAJOR_VIDEO {
                StreamKind::Video
            } else if major == MAJOR_AUDIO {
                StreamKind::Audio
            } else {
                StreamKind::Other
            };
            self.streams.push(StreamInfo {
                index,
                kind,
                codec,
                width,
                height,
                sample_rate: a.u32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0),
                channels: a.u32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0),
            });
        }
        // Nada seleccionado hasta que lo pida el llamante.
        // SAFETY: SetStreamSelection es la posicion 4.
        unsafe { com_call!(self.reader.as_ptr(), 4, fn(u32, i32) -> HRESULT, READER_ALL_STREAMS, 0) };
        let mut pv = PROPVARIANT::default();
        // SAFETY: GetPresentationAttribute es la posicion 12; un VT_UI8 no necesita liberarse.
        let hr =
            unsafe { com_call!(self.reader.as_ptr(), 12, fn(u32, *const GUID, *mut PROPVARIANT) -> HRESULT, READER_MEDIASOURCE, &MF_PD_DURATION, &mut pv) };
        if hr >= 0 && pv.vt == com::VT_UI8 {
            self.duration = i64::try_from(pv.value).ok().filter(|d| *d > 0);
        }
        Ok(())
    }

    pub fn streams(&self) -> &[StreamInfo] {
        &self.streams
    }

    /// Duracion en unidades de 100 ns, si el contenedor la declara.
    pub fn duration(&self) -> Option<i64> {
        self.duration
    }

    /// Activa o desactiva la entrega de un flujo.
    pub fn select(&self, index: u32, on: bool) -> io::Result<()> {
        // SAFETY: SetStreamSelection es la posicion 4.
        hr_check(unsafe { com_call!(self.reader.as_ptr(), 4, fn(u32, i32) -> HRESULT, index, i32::from(on)) })
    }

    /// Lee la siguiente muestra de cualquiera de los flujos activos. Bloquea mientras la fuente bloquee.
    pub fn read(&self) -> io::Result<Demuxed> {
        let (mut actual, mut flags, mut time) = (0u32, 0u32, 0i64);
        let mut sample = std::ptr::null_mut();
        // SAFETY: ReadSample es la posicion 9; en modo sincrono rellena las cuatro salidas.
        let sample = unsafe {
            let hr = com_call!(
                self.reader.as_ptr(),
                9,
                fn(u32, u32, *mut u32, *mut u32, *mut i64, *mut *mut c_void) -> HRESULT,
                READER_ANY_STREAM,
                0,
                &mut actual,
                &mut flags,
                &mut time,
                &mut sample
            );
            let s = ComPtr::from_raw(sample);
            hr_check(hr)?;
            s
        };
        if flags & READERF_ERROR != 0 {
            return Err(invalid("error del demultiplexador"));
        }
        if flags & READERF_ENDOFSTREAM != 0 {
            return Ok(Demuxed::StreamEnd(actual));
        }
        if flags & READERF_NATIVE_TYPE_CHANGED != 0 {
            return Ok(Demuxed::FormatChanged(actual));
        }
        match sample {
            Some(sample) => {
                let keyframe = Attrs(&sample).u32(&MF_SAMPLE_CLEAN_POINT).is_some_and(|v| v != 0);
                Ok(Demuxed::Packet(Packet { stream: actual, time, keyframe, discard: 0, sample }))
            }
            None => Ok(Demuxed::Gap),
        }
    }

    /// Salta al punto de sincronizacion anterior o igual a `ticks`.
    pub fn seek(&self, ticks: i64) -> io::Result<()> {
        let pv = PROPVARIANT { vt: com::VT_I8, value: ticks.max(0) as u64, ..PROPVARIANT::default() };
        // SAFETY: SetCurrentPosition es la posicion 8; GUID_NULL = unidades de 100 ns.
        hr_check(unsafe { com_call!(self.reader.as_ptr(), 8, fn(*const GUID, *const PROPVARIANT) -> HRESULT, &com::GUID_NULL, &pv) })
    }

    /// Lo que hace falta para abrir el flujo de video `index` en otro proceso con
    /// [`VideoDecoder::h264`]: codec, tamano y SPS/PPS con codigos de inicio (las muestras que
    /// entrega el demultiplexador del sistema ya los llevan).
    pub fn video_config(&self, index: u32) -> io::Result<(Codec, u32, u32, Vec<u8>)> {
        let info = self.streams.iter().find(|s| s.index == index && s.kind == StreamKind::Video).ok_or_else(|| invalid("flujo de video inexistente"))?;
        let t = self.native_type(index)?;
        let seq = Attrs(&t).blob(&MF_MT_MPEG_SEQUENCE_HEADER, 64 << 10).unwrap_or_default();
        Ok((info.codec, info.width, info.height, seq))
    }

    /// Proporcion de los pixeles que declara el contenedor para el flujo de video `index`
    /// (ancho, alto); 1:1 si no dice nada.
    pub fn video_par(&self, index: u32) -> (u32, u32) {
        let par = self.native_type(index).ok().and_then(|t| Attrs(&t).pair(&MF_MT_PIXEL_ASPECT_RATIO));
        par.filter(|p| p.0 > 0 && p.1 > 0 && p.0 < 10_000 && p.1 < 10_000).unwrap_or((1, 1))
    }

    /// Decodificador de video para el flujo `index`.
    pub fn video_decoder(&self, index: u32) -> io::Result<VideoDecoder> {
        let info = self.streams.iter().find(|s| s.index == index && s.kind == StreamKind::Video).ok_or_else(|| invalid("flujo de video inexistente"))?;
        self.video_decoder_with(index, video_threads(info.width, info.height), false)
    }

    /// Como [`Self::video_decoder`], con `threads` hilos de decodificacion (0: los de siempre) y,
    /// con `low_latency`, sin retener fotogramas (ver [`VideoDecoder::h264`]).
    pub fn video_decoder_with(&self, index: u32, threads: u32, low_latency: bool) -> io::Result<VideoDecoder> {
        let info = self.streams.iter().find(|s| s.index == index && s.kind == StreamKind::Video).ok_or_else(|| invalid("flujo de video inexistente"))?;
        if info.width == 0
            || info.height == 0
            || info.width > MAX_VIDEO_SIDE
            || info.height > MAX_VIDEO_SIDE
            || u64::from(info.width) * u64::from(info.height) > MAX_VIDEO_PIXELS
        {
            return Err(invalid("tamano de video no admitido"));
        }
        let (dll, clsid) = info.codec.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "codec de video sin decodificador"))?;
        let mft = Transform::create_with(dll, &clsid, &self.native_type(index)?, |a| {
            let threads = if threads == 0 { video_threads(info.width, info.height) } else { threads.min(64) };
            let _ = a.set_u32(&CODECAPI_AV_DEC_NUM_WORKER_THREADS, threads);
            if low_latency {
                let _ = a.set_u32(&CODECAPI_AV_LOW_LATENCY_MODE, 1);
            }
        })?;
        let mut d = VideoDecoder { mft, gpu: None, format: None, pool: Arc::new(Mutex::new(Vec::new())), generation: 0 };
        d.negotiate()?;
        Ok(d)
    }

    /// Decodificador de video en la GPU de `device` (DXVA). Los fotogramas quedan en texturas
    /// NV12 de ese dispositivo; `with_data` los copia a memoria (lento: solo para comprobar).
    pub fn video_decoder_gpu(&self, index: u32, device: &crate::gpu::Device) -> io::Result<VideoDecoder> {
        let info = self.streams.iter().find(|s| s.index == index && s.kind == StreamKind::Video).ok_or_else(|| invalid("flujo de video inexistente"))?;
        if info.width == 0
            || info.height == 0
            || info.width > MAX_VIDEO_SIDE
            || info.height > MAX_VIDEO_SIDE
            || u64::from(info.width) * u64::from(info.height) > MAX_VIDEO_PIXELS
        {
            return Err(invalid("tamano de video no admitido"));
        }
        let (dll, clsid) = info.codec.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "codec de video sin decodificador"))?;
        let manager = dxgi_manager(device)?;
        let mft = Transform::create_full(dll, &clsid, &self.native_type(index)?, |_| {}, Some(&manager))?;
        let mut d = VideoDecoder { mft, gpu: Some(manager), format: None, pool: Arc::new(Mutex::new(Vec::new())), generation: 0 };
        d.negotiate()?;
        Ok(d)
    }

    /// Decodificador de audio para el flujo `index`.
    pub fn audio_decoder(&self, index: u32) -> io::Result<AudioDecoder> {
        let info = self.streams.iter().find(|s| s.index == index && s.kind == StreamKind::Audio).ok_or_else(|| invalid("flujo de audio inexistente"))?;
        let t = self.native_type(index)?;
        if matches!(info.codec, Codec::Pcm | Codec::PcmFloat) {
            let fmt = PcmFormat::from_type(&t)?;
            return Ok(AudioDecoder { mft: None, fmt, sample: None, pending: None });
        }
        let (dll, clsid) = info.codec.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "codec de audio sin decodificador"))?;
        let mft = Transform::create(dll, &clsid, &t)?;
        let fmt = negotiate_audio(&mft)?;
        Ok(AudioDecoder { mft: Some(mft), fmt, sample: None, pending: None })
    }
}

impl Drop for Demuxer {
    fn drop(&mut self) {
        // SAFETY: IMFMediaSource::Shutdown es la posicion 12; libera los hilos de la fuente.
        unsafe { com_call!(self.source.as_ptr(), 12, fn() -> HRESULT,) };
    }
}

// ---------------------------------------------------------------------------------------
// Transformadas
// ---------------------------------------------------------------------------------------

#[repr(C)]
#[derive(Default)]
struct OutputStreamInfo {
    flags: u32,
    size: u32,
    alignment: u32,
}

#[repr(C)]
struct OutputDataBuffer {
    stream: u32,
    sample: *mut c_void,
    status: u32,
    events: *mut c_void,
}

struct Transform {
    mft: ComPtr,
}

enum Output {
    Sample(ComPtr),
    NeedInput,
    StreamChange,
}

impl Transform {
    fn create(dll: &str, clsid: &GUID, input: &ComPtr) -> io::Result<Transform> {
        Self::create_with(dll, clsid, input, |_| {})
    }

    /// Como [`Self::create`], ajustando antes los atributos de la transformada.
    fn create_with(dll: &str, clsid: &GUID, input: &ComPtr, setup: impl FnOnce(&Attrs)) -> io::Result<Transform> {
        Self::create_full(dll, clsid, input, setup, None)
    }

    /// Como [`Self::create_with`]; con `manager`, la transformada decodifica en la GPU de ese
    /// gestor de dispositivos DXGI (falla si no lo admite).
    fn create_full(dll: &str, clsid: &GUID, input: &ComPtr, setup: impl FnOnce(&Attrs), manager: Option<&ComPtr>) -> io::Result<Transform> {
        let mft = com::create_from_dll(dll, clsid, &IID_IMFTRANSFORM)?;
        let mut attrs = std::ptr::null_mut();
        // SAFETY: GetAttributes es la posicion 8 de IMFTransform; la referencia pasa a ser nuestra.
        if let Ok(a) = unsafe { ComPtr::from_out(com_call!(mft.as_ptr(), 8, fn(*mut *mut c_void) -> HRESULT, &mut attrs), attrs) } {
            if manager.is_some() && Attrs(&a).u32(&MF_SA_D3D11_AWARE).unwrap_or(0) == 0 {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "el decodificador no admite Direct3D 11"));
            }
            setup(&Attrs(&a));
        } else if manager.is_some() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "decodificador sin atributos"));
        }
        if let Some(m) = manager {
            // SAFETY: ProcessMessage es la posicion 23; el parametro es el puntero al gestor,
            // que la transformada retiene con su propia referencia.
            hr_check(unsafe { com_call!(mft.as_ptr(), 23, fn(u32, usize) -> HRESULT, MFT_MESSAGE_SET_D3D_MANAGER, m.as_ptr() as usize) })?;
        }
        // SAFETY: SetInputType es la posicion 15 de IMFTransform.
        hr_check(unsafe { com_call!(mft.as_ptr(), 15, fn(u32, *mut c_void, u32) -> HRESULT, 0, input.as_ptr(), 0) })?;
        Ok(Transform { mft })
    }

    fn output_type(&self, i: u32) -> io::Result<Option<ComPtr>> {
        let mut t = std::ptr::null_mut();
        // SAFETY: GetOutputAvailableType es la posicion 14.
        let hr = unsafe { com_call!(self.mft.as_ptr(), 14, fn(u32, u32, *mut *mut c_void) -> HRESULT, 0, i, &mut t) };
        if hr == MF_E_NO_MORE_TYPES {
            return Ok(None);
        }
        // SAFETY: `t` recibe una referencia si la llamada tuvo exito.
        unsafe { ComPtr::from_out(hr, t) }.map(Some)
    }

    fn set_output(&self, t: &ComPtr) -> io::Result<()> {
        // SAFETY: SetOutputType es la posicion 16.
        hr_check(unsafe { com_call!(self.mft.as_ptr(), 16, fn(u32, *mut c_void, u32) -> HRESULT, 0, t.as_ptr(), 0) })
    }

    fn stream_info(&self) -> io::Result<OutputStreamInfo> {
        let mut info = OutputStreamInfo::default();
        // SAFETY: GetOutputStreamInfo es la posicion 7.
        hr_check(unsafe { com_call!(self.mft.as_ptr(), 7, fn(u32, *mut OutputStreamInfo) -> HRESULT, 0, &mut info) })?;
        Ok(info)
    }

    fn message(&self, msg: u32) {
        // SAFETY: ProcessMessage es la posicion 23.
        unsafe { com_call!(self.mft.as_ptr(), 23, fn(u32, usize) -> HRESULT, msg, 0) };
    }

    fn start(&self) {
        self.message(MFT_MESSAGE_NOTIFY_BEGIN_STREAMING);
        self.message(MFT_MESSAGE_NOTIFY_START_OF_STREAM);
    }

    /// `false` si la transformada no acepta entrada hasta que se le saque salida.
    fn input(&self, sample: &ComPtr) -> io::Result<bool> {
        // SAFETY: ProcessInput es la posicion 24.
        let hr = unsafe { com_call!(self.mft.as_ptr(), 24, fn(u32, *mut c_void, u32) -> HRESULT, 0, sample.as_ptr(), 0) };
        if hr == MF_E_NOTACCEPTING {
            return Ok(false);
        }
        hr_check(hr).map(|_| true)
    }

    /// Pide una muestra de salida; `provided` es la muestra propia cuando la transformada no las crea.
    fn output(&self, provided: Option<&ComPtr>) -> io::Result<Output> {
        let mut buf = OutputDataBuffer { stream: 0, sample: provided.map_or(std::ptr::null_mut(), ComPtr::as_ptr), status: 0, events: std::ptr::null_mut() };
        let mut status = 0u32;
        // SAFETY: ProcessOutput es la posicion 25; un solo buffer de salida.
        let hr = unsafe { com_call!(self.mft.as_ptr(), 25, fn(u32, u32, *mut OutputDataBuffer, *mut u32) -> HRESULT, 0, 1, &mut buf, &mut status) };
        // SAFETY: si la transformada devolvio eventos, la referencia es nuestra y se suelta.
        drop(unsafe { ComPtr::from_raw(buf.events) });
        // Una muestra creada por la transformada llega con una referencia que pasa a ser nuestra.
        let own = if provided.is_none() {
            // SAFETY: referencia cedida por ProcessOutput.
            unsafe { ComPtr::from_raw(buf.sample) }
        } else {
            None
        };
        match hr {
            MF_E_TRANSFORM_NEED_MORE_INPUT => Ok(Output::NeedInput),
            MF_E_TRANSFORM_STREAM_CHANGE => Ok(Output::StreamChange),
            hr if hr < 0 => Err(hr_error(hr)),
            _ => match (own, provided) {
                (Some(s), _) => Ok(Output::Sample(s)),
                (None, Some(p)) => Ok(Output::Sample(p.clone())),
                (None, None) => Ok(Output::NeedInput),
            },
        }
    }
}

fn new_sample(size: u32) -> io::Result<ComPtr> {
    if size == 0 || size > MAX_SAMPLE_BYTES {
        return Err(invalid("tamano de muestra no admitido"));
    }
    let api = com::mf_startup()?;
    let (mut s, mut b) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: creacion documentada de muestra y buffer; AddBuffer es la posicion 42 de IMFSample.
    unsafe {
        let sample = ComPtr::from_out((api.MFCreateSample)(&mut s), s)?;
        let buffer = ComPtr::from_out((api.MFCreateMemoryBuffer)(size, &mut b), b)?;
        hr_check(com_call!(sample.as_ptr(), 42, fn(*mut c_void) -> HRESULT, buffer.as_ptr()))?;
        Ok(sample)
    }
}

/// Deja una muestra reutilizable como recien creada: buffer vacio y sin atributos de la anterior.
fn reset_sample(sample: &ComPtr) {
    if let Ok(b) = sample_buffer(sample) {
        // SAFETY: SetCurrentLength es la posicion 6 de IMFMediaBuffer.
        unsafe { com_call!(b.as_ptr(), 6, fn(u32) -> HRESULT, 0) };
    }
}

// ---------------------------------------------------------------------------------------
// Video
// ---------------------------------------------------------------------------------------

/// Orden de los planos de un fotograma 4:2:0.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PixelLayout {
    /// Y seguido de UV entrelazado.
    Nv12,
    /// Y, U, V.
    I420,
    /// Y, V, U.
    Yv12,
}

/// Matriz de conversion de color.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ColorMatrix {
    Bt601,
    Bt709,
    Bt2020,
}

/// Geometria y color de los fotogramas que entrega el decodificador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VideoFormat {
    /// Tamano codificado (el del buffer).
    pub coded_width: u32,
    pub coded_height: u32,
    /// Bytes por fila del plano de luminancia.
    pub stride: u32,
    /// Zona visible dentro del buffer.
    pub crop_x: u32,
    pub crop_y: u32,
    pub width: u32,
    pub height: u32,
    /// Relacion de aspecto del pixel.
    pub par: (u32, u32),
    pub layout: PixelLayout,
    pub matrix: ColorMatrix,
    pub full_range: bool,
}

impl VideoFormat {
    /// Bytes minimos del buffer para este formato.
    pub fn min_len(&self) -> usize {
        self.stride as usize * self.coded_height as usize * 3 / 2
    }
}

/// Fotograma decodificado; al soltarlo su memoria vuelve al decodificador.
pub struct VideoFrame {
    pub time: i64,
    pub duration: i64,
    pub format: VideoFormat,
    sample: Option<ComPtr>,
    pool: Arc<Mutex<Vec<(u64, ComPtr)>>>,
    generation: u64,
    /// La muestra es nuestra y vuelve al almacen; las que crea el decodificador (las de la GPU
    /// salen de un conjunto fijo de superficies) se le devuelven soltandolas.
    reusable: bool,
}

impl VideoFrame {
    fn dxgi_buffer(&self) -> Option<ComPtr> {
        let sample = self.sample.as_ref()?;
        let mut b = std::ptr::null_mut();
        // SAFETY: IMFSample::GetBufferByIndex es la posicion 40; `b` recibe una referencia.
        let buffer = unsafe { ComPtr::from_out(com_call!(sample.as_ptr(), 40, fn(u32, *mut *mut c_void) -> HRESULT, 0, &mut b), b) }.ok()?;
        buffer.query(&IID_IMFDXGIBUFFER).ok()
    }

    /// Si el fotograma esta en una textura de la GPU.
    pub fn on_gpu(&self) -> bool {
        self.dxgi_buffer().is_some()
    }

    /// Copia un fotograma que esta en la GPU a una textura propia del mismo dispositivo, sin
    /// pasar por la CPU, y deja libre la superficie del decodificador al soltar el fotograma.
    pub fn copy_to_gpu(&self, device: &crate::gpu::Device, dst: &crate::gpu::VideoTexture) -> io::Result<()> {
        let buffer = self.dxgi_buffer().ok_or_else(|| invalid("el fotograma no esta en la GPU"))?;
        let (mut t, mut sub) = (std::ptr::null_mut(), 0u32);
        // SAFETY: IMFDXGIBuffer::GetResource (3) e IMFDXGIBuffer::GetSubresourceIndex (4).
        let tex = unsafe {
            let tex = ComPtr::from_out(com_call!(buffer.as_ptr(), 3, fn(*const GUID, *mut *mut c_void) -> HRESULT, &crate::gpu::IID_TEXTURE2D, &mut t), t)?;
            hr_check(com_call!(buffer.as_ptr(), 4, fn(*mut u32) -> HRESULT, &mut sub))?;
            tex
        };
        device.copy_nv12(dst, &tex, sub)
    }

    /// Copia a memoria un fotograma que esta en la GPU (NV12, `width` bytes por fila, con el
    /// tamano de la textura). `device` es el del decodificador. Lento: para comprobar.
    pub fn read_back_gpu(&self, device: &crate::gpu::Device) -> io::Result<(Vec<u8>, u32, u32)> {
        let buffer = self.dxgi_buffer().ok_or_else(|| invalid("el fotograma no esta en la GPU"))?;
        let (mut t, mut sub) = (std::ptr::null_mut(), 0u32);
        // SAFETY: IMFDXGIBuffer::GetResource (3) da una referencia a la textura e
        // IMFDXGIBuffer::GetSubresourceIndex (4) el indice dentro de su matriz.
        let tex = unsafe {
            let tex = ComPtr::from_out(com_call!(buffer.as_ptr(), 3, fn(*const GUID, *mut *mut c_void) -> HRESULT, &crate::gpu::IID_TEXTURE2D, &mut t), t)?;
            hr_check(com_call!(buffer.as_ptr(), 4, fn(*mut u32) -> HRESULT, &mut sub))?;
            tex
        };
        device.read_back_nv12(&tex, sub)
    }

    /// Entrega los planos (segun `format`) sin copiarlos. No sirve para fotogramas en la GPU
    /// (ver [`Self::read_back_gpu`]): bloquear su buffer se queda esperando al decodificador.
    pub fn with_data<R>(&self, f: impl FnOnce(&[u8]) -> R) -> io::Result<R> {
        if self.on_gpu() {
            return Err(invalid("fotograma en la GPU"));
        }
        let sample = self.sample.as_ref().ok_or_else(|| invalid("fotograma vacio"))?;
        let buffer = sample_buffer(sample)?;
        let need = self.format.min_len();
        with_buffer(&buffer, |d| if d.len() >= need { Ok(f(d)) } else { Err(invalid("fotograma mas corto que su formato")) })?
    }
}

impl Drop for VideoFrame {
    fn drop(&mut self) {
        if let Some(s) = self.sample.take().filter(|_| self.reusable) {
            let mut p = lock(&self.pool);
            if p.len() < POOL_SAMPLES {
                p.push((self.generation, s));
            }
        }
    }
}

/// Hilos para decodificar un video de este tamano. Por defecto el decodificador usa uno por
/// procesador logico, y con 16 gasta casi el doble de CPU en coordinarlos que con 4 (medido con
/// 1080p30). Los mismos escalones que usa Chrome con FFmpeg. En videos pequenos (640x360, con
/// el ejemplo `medir_h264`) la CPU por fotograma es la misma de 1 a 4 hilos, y con uno solo el
/// decodificador a veces tarda mas en devolverlos: 2.
fn video_threads(width: u32, height: u32) -> u32 {
    let cpus = std::thread::available_parallelism().map_or(2, |n| n.get() as u32);
    let want = match u64::from(width) * u64::from(height) {
        p if p <= 1280 * 720 => 2,
        p if p <= 2048 * 1152 => 4,
        _ => 8,
    };
    want.min(cpus).max(1)
}

/// Decodificador de video: por software, o en la GPU si se creo con
/// [`Demuxer::video_decoder_gpu`].
pub struct VideoDecoder {
    mft: Transform,
    /// Gestor de dispositivos DXGI cuando decodifica en la GPU (se suelta despues del MFT).
    gpu: Option<ComPtr>,
    format: Option<(VideoFormat, OutputStreamInfo)>,
    pool: Arc<Mutex<Vec<(u64, ComPtr)>>>,
    generation: u64,
}

fn video_format(t: &ComPtr, layout: PixelLayout) -> io::Result<VideoFormat> {
    let a = Attrs(t);
    let (cw, ch) = a.pair(&MF_MT_FRAME_SIZE).ok_or_else(|| invalid("tipo de video sin tamano"))?;
    if cw == 0 || ch == 0 || cw > MAX_VIDEO_SIDE || ch > MAX_VIDEO_SIDE || u64::from(cw) * u64::from(ch) > MAX_VIDEO_PIXELS {
        return Err(invalid("tamano de video no admitido"));
    }
    let stride = a.u32(&MF_MT_DEFAULT_STRIDE).map(|s| s as i32).filter(|s| *s >= cw as i32 && *s <= (MAX_VIDEO_SIDE * 2) as i32).map_or(cw, |s| s as u32);
    let (mut x, mut y, mut w, mut h) = (0, 0, cw, ch);
    if let Some(b) = a.blob(&MF_MT_MINIMUM_DISPLAY_APERTURE, 64).filter(|b| b.len() >= 16) {
        let ax = i16::from_le_bytes([b[2], b[3]]).max(0) as u32;
        let ay = i16::from_le_bytes([b[6], b[7]]).max(0) as u32;
        let aw = i32::from_le_bytes([b[8], b[9], b[10], b[11]]).max(0) as u32;
        let ah = i32::from_le_bytes([b[12], b[13], b[14], b[15]]).max(0) as u32;
        if aw > 0 && ah > 0 && ax.saturating_add(aw) <= cw && ay.saturating_add(ah) <= ch {
            (x, y, w, h) = (ax, ay, aw, ah);
        }
    }
    let par = a.pair(&MF_MT_PIXEL_ASPECT_RATIO).filter(|p| p.0 > 0 && p.1 > 0 && p.0 < 10_000 && p.1 < 10_000).unwrap_or((1, 1));
    // MFVideoTransferMatrix (el decodificador lo toma de la VUI del flujo): SMPTE 240M es casi
    // BT.709.
    let matrix = match a.u32(&MF_MT_YUV_MATRIX) {
        Some(1) | Some(3) => ColorMatrix::Bt709,
        Some(2) => ColorMatrix::Bt601,
        Some(4) | Some(5) => ColorMatrix::Bt2020,
        _ if h >= 720 => ColorMatrix::Bt709,
        _ => ColorMatrix::Bt601,
    };
    let full_range = a.u32(&MF_MT_VIDEO_NOMINAL_RANGE) == Some(1);
    Ok(VideoFormat { coded_width: cw, coded_height: ch, stride, crop_x: x, crop_y: y, width: w, height: h, par, layout, matrix, full_range })
}

/// Gestor de dispositivos DXGI de Media Foundation sobre `device`.
fn dxgi_manager(device: &crate::gpu::Device) -> io::Result<ComPtr> {
    let api = com::MfplatDxgi::get()?;
    com::mf_startup()?;
    let (mut token, mut m) = (0u32, std::ptr::null_mut());
    // SAFETY: salidas escribibles; `m` recibe una referencia.
    let manager = unsafe { ComPtr::from_out((api.MFCreateDXGIDeviceManager)(&mut token, &mut m), m)? };
    // SAFETY: IMFDXGIDeviceManager::ResetDevice es la posicion 7; el dispositivo se creo con
    // soporte de video y proteccion multihilo.
    hr_check(unsafe { com_call!(manager.as_ptr(), 7, fn(*mut c_void, u32) -> HRESULT, device.raw().as_ptr(), token) })?;
    Ok(manager)
}

fn new_type(major: &GUID, sub: &GUID) -> io::Result<ComPtr> {
    let api = com::mf_startup()?;
    let mut t = std::ptr::null_mut();
    // SAFETY: `t` recibe una referencia.
    let t = unsafe { ComPtr::from_out((api.MFCreateMediaType)(&mut t), t)? };
    let a = Attrs(&t);
    a.set_guid(&MF_MT_MAJOR_TYPE, major)?;
    a.set_guid(&MF_MT_SUBTYPE, sub)?;
    Ok(t)
}

impl VideoDecoder {
    /// Decodificador H.264 sin demultiplexador del sistema. `sequence_header`: SPS y PPS con
    /// codigos de inicio. Las muestras deben llevar codigos de inicio, no longitudes.
    ///
    /// Con `low_latency` entrega cada fotograma en cuanto lo puede mostrar en orden; si no, retiene
    /// hasta llenar su memoria de fotogramas (unos 15 con el de software), que solo salen con mas
    /// entrada o al vaciarlo.
    pub fn h264(width: u32, height: u32, sequence_header: &[u8], low_latency: bool) -> io::Result<VideoDecoder> {
        Self::h264_on(width, height, sequence_header, None, low_latency)
    }

    /// Como [`Self::h264`], decodificando en la GPU de `device` (DXVA).
    pub fn h264_gpu(width: u32, height: u32, sequence_header: &[u8], device: &crate::gpu::Device, low_latency: bool) -> io::Result<VideoDecoder> {
        Self::h264_on(width, height, sequence_header, Some(device), low_latency)
    }

    fn h264_on(width: u32, height: u32, sequence_header: &[u8], device: Option<&crate::gpu::Device>, low_latency: bool) -> io::Result<VideoDecoder> {
        if width == 0 || height == 0 || width > MAX_VIDEO_SIDE || height > MAX_VIDEO_SIDE || u64::from(width) * u64::from(height) > MAX_VIDEO_PIXELS {
            return Err(invalid("tamano de video no admitido"));
        }
        let t = new_type(&MAJOR_VIDEO, &SUB_H264)?;
        let a = Attrs(&t);
        a.set_pair(&MF_MT_FRAME_SIZE, width, height)?;
        a.set_u32(&MF_MT_INTERLACE_MODE, 2)?;
        if !sequence_header.is_empty() {
            a.set_blob(&MF_MT_MPEG_SEQUENCE_HEADER, sequence_header)?;
        }
        let (dll, clsid) = Codec::H264.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "sin decodificador H.264"))?;
        let threads = video_threads(width, height);
        let manager = device.map(dxgi_manager).transpose()?;
        let mft = Transform::create_full(
            dll,
            &clsid,
            &t,
            |a| {
                if manager.is_none() {
                    let _ = a.set_u32(&CODECAPI_AV_DEC_NUM_WORKER_THREADS, threads);
                }
                if low_latency {
                    let _ = a.set_u32(&CODECAPI_AV_LOW_LATENCY_MODE, 1);
                }
            },
            manager.as_ref(),
        )?;
        let mut d = VideoDecoder { mft, gpu: manager, format: None, pool: Arc::new(Mutex::new(Vec::new())), generation: 0 };
        d.negotiate()?;
        Ok(d)
    }

    /// Elige el tipo de salida (NV12 de preferencia) y lee su geometria.
    fn negotiate(&mut self) -> io::Result<()> {
        let mut chosen: Option<(ComPtr, PixelLayout, u32)> = None;
        for i in 0..64 {
            let Some(t) = self.mft.output_type(i)? else { break };
            let (layout, rank) = match Attrs(&t).guid(&MF_MT_SUBTYPE) {
                Some(g) if g == SUB_NV12 => (PixelLayout::Nv12, 0),
                Some(g) if g == SUB_I420 || g == SUB_IYUV => (PixelLayout::I420, 1),
                Some(g) if g == SUB_YV12 => (PixelLayout::Yv12, 2),
                _ => continue,
            };
            if chosen.as_ref().is_none_or(|c| rank < c.2) {
                chosen = Some((t, layout, rank));
            }
        }
        let (t, layout, _) = chosen.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "el decodificador no ofrece 4:2:0 de 8 bits"))?;
        self.mft.set_output(&t)?;
        let format = video_format(&t, layout)?;
        let info = self.mft.stream_info()?;
        self.format = Some((format, info));
        self.generation += 1;
        lock(&self.pool).clear();
        self.mft.start();
        Ok(())
    }

    /// Entrega una muestra comprimida. `false`: hay que sacar fotogramas antes de repetirla.
    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        self.mft.input(&p.sample)
    }

    /// Avisa de que no habra mas entrada: los fotogramas retenidos salen por `pull`.
    pub fn drain(&mut self) {
        self.mft.message(MFT_MESSAGE_COMMAND_DRAIN);
    }

    /// Descarta el estado interno (tras una busqueda).
    pub fn flush(&mut self) {
        self.mft.message(MFT_MESSAGE_COMMAND_FLUSH);
    }

    pub fn format(&self) -> Option<VideoFormat> {
        self.format.as_ref().map(|f| f.0)
    }

    /// Si decodifica en la GPU.
    pub fn is_hardware(&self) -> bool {
        self.gpu.is_some()
    }

    /// Siguiente fotograma listo, o `None` si hace falta mas entrada.
    pub fn pull(&mut self) -> io::Result<Option<VideoFrame>> {
        for _ in 0..4 {
            let (format, info) = match &self.format {
                Some((f, i)) => (*f, (i.flags, i.size)),
                None => return Err(invalid("decodificador sin formato")),
            };
            let provides = info.0 & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES) == MFT_OUTPUT_STREAM_PROVIDES_SAMPLES;
            let own = if provides {
                None
            } else {
                let pooled = {
                    let mut p = lock(&self.pool);
                    p.retain(|(g, _)| *g == self.generation);
                    p.pop().map(|(_, s)| s)
                };
                Some(match pooled {
                    Some(s) => {
                        reset_sample(&s);
                        s
                    }
                    None => new_sample(info.1.max(format.min_len() as u32))?,
                })
            };
            match self.mft.output(own.as_ref())? {
                Output::Sample(sample) => {
                    let (time, duration) = sample_time(&sample);
                    return Ok(Some(VideoFrame {
                        time,
                        duration,
                        format,
                        sample: Some(sample),
                        pool: self.pool.clone(),
                        generation: self.generation,
                        reusable: !provides,
                    }));
                }
                Output::NeedInput => {
                    if let Some(s) = own {
                        lock(&self.pool).push((self.generation, s));
                    }
                    return Ok(None);
                }
                Output::StreamChange => self.negotiate()?,
            }
        }
        Err(invalid("el decodificador cambia de formato sin parar"))
    }
}

// ---------------------------------------------------------------------------------------
// Audio
// ---------------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PcmFormat {
    rate: u32,
    channels: u32,
    bits: u32,
    float: bool,
}

impl PcmFormat {
    fn from_type(t: &ComPtr) -> io::Result<PcmFormat> {
        let a = Attrs(t);
        let sub = a.guid(&MF_MT_SUBTYPE).unwrap_or_default();
        let float = sub == SUB_FLOAT;
        if !float && sub != SUB_PCM {
            return Err(invalid("salida de audio que no es PCM"));
        }
        let f = PcmFormat {
            rate: a.u32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(0),
            channels: a.u32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(0),
            bits: a.u32(&MF_MT_AUDIO_BITS_PER_SAMPLE).unwrap_or(if float { 32 } else { 16 }),
            float,
        };
        let bits_ok = if float { f.bits == 32 } else { matches!(f.bits, 8 | 16 | 24 | 32) };
        if !(4000..=384_000).contains(&f.rate) || f.channels == 0 || f.channels > MAX_AUDIO_CHANNELS || !bits_ok {
            return Err(invalid("formato de audio no admitido"));
        }
        Ok(f)
    }

    /// Convierte bytes PCM entrelazados a `f32` y los anade a `out`. Devuelve las tramas.
    fn convert(&self, data: &[u8], out: &mut Vec<f32>) -> usize {
        let bytes = (self.bits / 8) as usize;
        let frame = bytes * self.channels as usize;
        let frames = data.len() / frame;
        let data = &data[..frames * frame];
        out.reserve(frames * self.channels as usize);
        match (self.float, self.bits) {
            (true, _) => out.extend(data.as_chunks::<4>().0.iter().map(|c| {
                let v = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                if v.is_finite() { v.clamp(-1.0, 1.0) } else { 0.0 }
            })),
            (false, 8) => out.extend(data.iter().map(|&b| (f32::from(b) - 128.0) / 128.0)),
            (false, 16) => out.extend(data.as_chunks::<2>().0.iter().map(|c| f32::from(i16::from_le_bytes([c[0], c[1]])) / 32768.0)),
            (false, 24) => out.extend(data.as_chunks::<3>().0.iter().map(|c| (i32::from_le_bytes([0, c[0], c[1], c[2]]) >> 8) as f32 / 8_388_608.0)),
            _ => out.extend(data.as_chunks::<4>().0.iter().map(|c| i32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f32 / 2_147_483_648.0)),
        }
        frames
    }
}

fn negotiate_audio(mft: &Transform) -> io::Result<PcmFormat> {
    let mut chosen: Option<(ComPtr, PcmFormat, u32)> = None;
    for i in 0..64 {
        let Some(t) = mft.output_type(i)? else { break };
        let Ok(f) = PcmFormat::from_type(&t) else { continue };
        let rank = match (f.float, f.bits) {
            (true, _) => 0,
            (false, 16) => 1,
            _ => 2,
        };
        if chosen.as_ref().is_none_or(|c| rank < c.2) {
            chosen = Some((t, f, rank));
        }
    }
    let (t, f, _) = chosen.ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "el decodificador no ofrece PCM"))?;
    mft.set_output(&t)?;
    mft.start();
    Ok(f)
}

/// Trozo de audio decodificado que se anadio al vector de salida.
#[derive(Clone, Copy, Debug)]
pub struct AudioChunk {
    pub time: i64,
    pub frames: usize,
}

/// Decodificador de audio: entrega `f32` entrelazado con los canales del flujo.
pub struct AudioDecoder {
    mft: Option<Transform>,
    fmt: PcmFormat,
    sample: Option<ComPtr>,
    /// PCM sin comprimir pendiente de entregar (flujos sin decodificador).
    pending: Option<ComPtr>,
}

impl AudioDecoder {
    /// Decodificador AAC sin demultiplexador del sistema: `config` es el AudioSpecificConfig y
    /// las muestras van sin cabecera ADTS.
    pub fn aac(rate: u32, channels: u32, config: &[u8]) -> io::Result<AudioDecoder> {
        if !(4000..=96_000).contains(&rate) || channels == 0 || channels > MAX_AUDIO_CHANNELS || config.is_empty() || config.len() > 64 {
            return Err(invalid("formato AAC no admitido"));
        }
        let t = new_type(&MAJOR_AUDIO, &SUB_AAC)?;
        let a = Attrs(&t);
        a.set_u32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        a.set_u32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        a.set_u32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        a.set_u32(&MF_MT_AAC_PAYLOAD_TYPE, 0)?;
        a.set_u32(&MF_MT_AAC_AUDIO_PROFILE_LEVEL_INDICATION, 0xFE)?;
        // HEAACWAVEINFO sin WAVEFORMATEX: carga util 0 (crudo), perfil sin especificar, y detras
        // la configuracion del flujo.
        let mut user = vec![0u8, 0, 0xFE, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        user.extend_from_slice(config);
        a.set_blob(&MF_MT_USER_DATA, &user)?;
        let (dll, clsid) = Codec::Aac.decoder().ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "sin decodificador AAC"))?;
        let mft = Transform::create(dll, &clsid, &t)?;
        let fmt = negotiate_audio(&mft)?;
        Ok(AudioDecoder { mft: Some(mft), fmt, sample: None, pending: None })
    }

    pub fn sample_rate(&self) -> u32 {
        self.fmt.rate
    }

    pub fn channels(&self) -> u32 {
        self.fmt.channels
    }

    pub fn push(&mut self, p: &Packet) -> io::Result<bool> {
        match &self.mft {
            Some(m) => m.input(&p.sample),
            None if self.pending.is_some() => Ok(false),
            None => {
                self.pending = Some(p.sample.clone());
                Ok(true)
            }
        }
    }

    pub fn drain(&mut self) {
        if let Some(m) = &self.mft {
            m.message(MFT_MESSAGE_COMMAND_DRAIN);
        }
    }

    pub fn flush(&mut self) {
        self.pending = None;
        if let Some(m) = &self.mft {
            m.message(MFT_MESSAGE_COMMAND_FLUSH);
        }
    }

    /// Anade a `out` el siguiente trozo decodificado; `None` si hace falta mas entrada.
    pub fn pull(&mut self, out: &mut Vec<f32>) -> io::Result<Option<AudioChunk>> {
        let Some(mft) = &self.mft else {
            let Some(s) = self.pending.take() else { return Ok(None) };
            let (time, _) = sample_time(&s);
            let fmt = self.fmt;
            let frames = with_buffer(&sample_buffer(&s)?, |d| fmt.convert(d, out))?;
            return Ok(Some(AudioChunk { time, frames }));
        };
        for _ in 0..4 {
            let info = mft.stream_info()?;
            let provides = info.flags & (MFT_OUTPUT_STREAM_PROVIDES_SAMPLES | MFT_OUTPUT_STREAM_CAN_PROVIDE_SAMPLES) == MFT_OUTPUT_STREAM_PROVIDES_SAMPLES;
            let own = if provides {
                None
            } else {
                Some(match self.sample.take() {
                    Some(s) => {
                        reset_sample(&s);
                        s
                    }
                    None => new_sample(info.size.max(64 << 10))?,
                })
            };
            match mft.output(own.as_ref())? {
                Output::Sample(sample) => {
                    let (time, _) = sample_time(&sample);
                    let fmt = self.fmt;
                    let frames = with_buffer(&sample_buffer(&sample)?, |d| fmt.convert(d, out))?;
                    if own.is_some() {
                        self.sample = Some(sample);
                    }
                    return Ok(Some(AudioChunk { time, frames }));
                }
                Output::NeedInput => {
                    self.sample = own;
                    return Ok(None);
                }
                Output::StreamChange => {
                    self.sample = None;
                    self.fmt = negotiate_audio(mft)?;
                }
            }
        }
        Err(invalid("el decodificador cambia de formato sin parar"))
    }
}
