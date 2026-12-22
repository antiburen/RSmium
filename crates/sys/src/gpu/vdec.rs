//! Decodificador de video de Direct3D 11 (DXVA) sin Media Foundation: el anfitrion analiza el
//! flujo y entrega, por imagen, las estructuras de DXVA ya escritas (ver `rsm-media::hevc`); aqui
//! solo se crean el decodificador y sus superficies y se le pasan esos bytes.
//!
//! Los bytes llegan de un analizador propio que ya los valido, pero describen datos hostiles: el
//! controlador debe tolerar cualquier contenido (como con cualquier otro video por hardware).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::MAX_TEXTURE_SIDE;
use super::compose::{DXGI_FORMAT_P010, VideoTexture};
use super::d3d::{DXGI_FORMAT_NV12, Device, TEXTURE2D_DESC, invalid};
use crate::media::com::{ComPtr, GUID, com_call, guid, hr_check, hr_error};
use crate::w32::HRESULT;
use std::ffi::c_void;
use std::io;
use std::time::{Duration, Instant};

const IID_ID3D11VIDEODEVICE: GUID = guid(0x10ec4d5b, 0x975a, 0x4689, [0xb9, 0xe4, 0xd0, 0xaa, 0xc3, 0x0f, 0xe3, 0x33]);
const IID_ID3D11VIDEOCONTEXT: GUID = guid(0x61f21c45, 0x3c0e, 0x4a74, [0x9c, 0xea, 0x67, 0x10, 0x0d, 0x9a, 0xd5, 0xe4]);
const HEVC_MAIN: GUID = guid(0x5b11d51b, 0x2f4c, 0x4452, [0xbc, 0xc3, 0x09, 0xf2, 0xa1, 0x16, 0x0c, 0xc0]);
const HEVC_MAIN10: GUID = guid(0x107af0e0, 0xef1a, 0x4d19, [0xab, 0xa8, 0x67, 0xa1, 0x63, 0x07, 0x3d, 0x13]);
/// `D3D11_DECODER_PROFILE_VP9_VLD_PROFILE0` y `D3D11_DECODER_PROFILE_VP9_VLD_10BIT_PROFILE2`.
const VP9_PROFILE0: GUID = guid(0x463707f8, 0xa1d0, 0x4585, [0x87, 0x6d, 0x83, 0xaa, 0x6d, 0x60, 0xb8, 0x9e]);
const VP9_PROFILE2: GUID = guid(0xa4c749ef, 0x6ecf, 0x48aa, [0x84, 0x48, 0x50, 0xa7, 0xa1, 0x16, 0x5f, 0xf7]);
const D3D11_BIND_DECODER: u32 = 0x200;
const E_PENDING: HRESULT = 0x8000_000Au32 as i32;
/// Superficies como mucho.
pub const MAX_SURFACES: u32 = 32;
/// Bytes de un bufer de datos como mucho (lo limita tambien el protocolo).
const MAX_BUFFER: usize = 32 << 20;

/// Tipos de bufer de DXVA (`D3D11_VIDEO_DECODER_BUFFER_TYPE`).
pub mod buffer {
    pub const PICTURE_PARAMETERS: u32 = 0;
    pub const INVERSE_QUANTIZATION_MATRIX: u32 = 4;
    pub const SLICE_CONTROL: u32 = 5;
    pub const BITSTREAM: u32 = 6;
}

/// Codecs por esta via.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HwCodec {
    HevcMain,
    HevcMain10,
    /// VP9 perfil 0 (8 bits, 4:2:0).
    Vp9Profile0,
    /// VP9 perfil 2 (10 bits, 4:2:0).
    Vp9Profile2,
}

impl HwCodec {
    fn profile(self) -> (GUID, u32) {
        match self {
            HwCodec::HevcMain => (HEVC_MAIN, DXGI_FORMAT_NV12),
            HwCodec::HevcMain10 => (HEVC_MAIN10, DXGI_FORMAT_P010),
            HwCodec::Vp9Profile0 => (VP9_PROFILE0, DXGI_FORMAT_NV12),
            HwCodec::Vp9Profile2 => (VP9_PROFILE2, DXGI_FORMAT_P010),
        }
    }
}

#[repr(C)]
struct DECODER_DESC {
    Guid: GUID,
    SampleWidth: u32,
    SampleHeight: u32,
    OutputFormat: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct DECODER_CONFIG {
    guid1: GUID,
    guid2: GUID,
    guid3: GUID,
    ConfigBitstreamRaw: u32,
    rest: [u32; 10],
    ConfigMinRenderTargetBuffCount: u16,
    ConfigDecoderSpecific: u16,
}

#[repr(C)]
struct OUTPUT_VIEW_DESC {
    DecodeProfile: GUID,
    ViewDimension: u32,
    ArraySlice: u32,
}

#[repr(C)]
#[derive(Default)]
struct BUFFER_DESC {
    BufferType: u32,
    BufferIndex: u32,
    DataOffset: u32,
    DataSize: u32,
    FirstMBaddress: u32,
    NumMBsInBuffer: u32,
    Width: u32,
    Height: u32,
    Stride: u32,
    ReservedBits: u32,
    pIV: usize,
    IVSize: u32,
    PartialEncryption: i32,
    Encrypted: [u32; 3],
}

fn video_device(dev: &Device) -> io::Result<ComPtr> {
    dev.raw().query(&IID_ID3D11VIDEODEVICE)
}

/// Lo que dice el controlador de las configuraciones de un tamano.
#[derive(Debug, PartialEq)]
enum Offer<C> {
    /// La primera con cortes cortos (`ConfigBitstreamRaw` 1).
    Raw(C),
    /// Ninguna para este tamano: fuera de lo que hace el hardware.
    None,
    /// Las hay, todas leidas, y ninguna con cortes cortos.
    NoRaw,
    /// Alguna no se pudo leer (`GetVideoDecoderConfig` fallo): puede ser pasajero.
    Unread,
}

/// Elige entre las configuraciones leidas (`None` las que fallaron al leerse) segun su
/// `ConfigBitstreamRaw`.
fn choose<C>(read: impl IntoIterator<Item = Option<(C, u32)>>) -> Offer<C> {
    let (mut any, mut unread) = (false, false);
    for c in read {
        any = true;
        match c {
            Some((c, 1)) => return Offer::Raw(c),
            Some(_) => {}
            None => unread = true,
        }
    }
    if unread {
        Offer::Unread
    } else if any {
        Offer::NoRaw
    } else {
        Offer::None
    }
}

/// Veces que se vuelven a leer las configuraciones si alguna no se pudo leer.
const CONFIG_ATTEMPTS: usize = 3;

/// Cuantas configuraciones ofrece el controlador para `desc` y la primera con cortes cortos, si
/// la hay. Si alguna no se pudo leer se vuelve a intentar (se ha visto con VP9 4K en una RTX
/// 2060, sin poder repetirlo): sin eso el video no se decodifica.
fn raw_config(vd: &ComPtr, desc: &DECODER_DESC) -> io::Result<(u32, Offer<DECODER_CONFIG>)> {
    let mut last = (0, Offer::None);
    for _ in 0..CONFIG_ATTEMPTS {
        let mut count = 0u32;
        // SAFETY: GetVideoDecoderConfigCount (14).
        hr_check(unsafe { com_call!(vd.as_ptr(), 14, fn(*const DECODER_DESC, *mut u32) -> HRESULT, desc, &mut count) })?;
        let offer = choose((0..count.min(64)).map(|i| {
            let mut c = DECODER_CONFIG::default();
            // SAFETY: GetVideoDecoderConfig (15) escribe una configuracion.
            let hr = unsafe { com_call!(vd.as_ptr(), 15, fn(*const DECODER_DESC, u32, *mut DECODER_CONFIG) -> HRESULT, desc, i, &mut c) };
            (hr >= 0).then_some((c, c.ConfigBitstreamRaw))
        }));
        let retry = matches!(offer, Offer::Unread);
        last = (count, offer);
        if !retry {
            break;
        }
    }
    Ok(last)
}

/// Tamanos que se prueban para saber hasta donde decodifica un perfil, de mayor a menor.
const PROBE_SIZES: [(u32, u32); 5] = [(8192, 8192), (8192, 4352), (4096, 2304), (3840, 2160), (1920, 1088)];

impl Device {
    /// Si el adaptador decodifica `codec` por hardware.
    pub fn supports_hw_codec(&self, codec: HwCodec) -> bool {
        let Ok(vd) = video_device(self) else { return false };
        let (want, format) = codec.profile();
        // SAFETY: ID3D11VideoDevice::GetVideoDecoderProfileCount es la posicion 11.
        let n = unsafe { com_call!(vd.as_ptr(), 11, fn() -> u32,) }.min(256);
        let mut found = false;
        for i in 0..n {
            let mut g = GUID::default();
            // SAFETY: GetVideoDecoderProfile (12) escribe un GUID.
            if unsafe { com_call!(vd.as_ptr(), 12, fn(u32, *mut GUID) -> HRESULT, i, &mut g) } >= 0 && g == want {
                found = true;
                break;
            }
        }
        if !found {
            return false;
        }
        let mut ok = 0i32;
        // SAFETY: CheckVideoDecoderFormat (13) con el perfil y el formato de salida.
        let hr = unsafe { com_call!(vd.as_ptr(), 13, fn(*const GUID, u32, *mut i32) -> HRESULT, &want, format, &mut ok) };
        hr >= 0 && ok != 0
    }

    /// El mayor de [`PROBE_SIZES`] para el que el controlador decodifica `codec` con cortes cortos,
    /// o `None` si ninguno (ni el codec).
    pub fn hw_codec_max(&self, codec: HwCodec) -> Option<(u32, u32)> {
        if !self.supports_hw_codec(codec) {
            return None;
        }
        let vd = video_device(self).ok()?;
        let (profile, format) = codec.profile();
        PROBE_SIZES.into_iter().find(|&(w, h)| {
            let desc = DECODER_DESC { Guid: profile, SampleWidth: w, SampleHeight: h, OutputFormat: format };
            matches!(raw_config(&vd, &desc), Ok((_, Offer::Raw(_))))
        })
    }
}

/// Decodificador con sus superficies (una matriz de texturas).
pub struct HwDecoder {
    video_context: ComPtr,
    decoder: ComPtr,
    surfaces: ComPtr,
    views: Vec<ComPtr>,
    ten_bit: bool,
}

impl HwDecoder {
    pub fn new(dev: &Device, codec: HwCodec, width: u32, height: u32, surfaces: u32) -> io::Result<HwDecoder> {
        if width == 0 || height == 0 || width > MAX_TEXTURE_SIDE || height > MAX_TEXTURE_SIDE || !(1..=MAX_SURFACES).contains(&surfaces) {
            return Err(invalid("decodificador de tamano invalido"));
        }
        let vd = video_device(dev)?;
        let video_context = dev.context.query(&IID_ID3D11VIDEOCONTEXT)?;
        let (profile, format) = codec.profile();
        let desc = DECODER_DESC { Guid: profile, SampleWidth: width, SampleHeight: height, OutputFormat: format };
        let (count, chosen) = raw_config(&vd, &desc)?;
        // Sin configuraciones: el tamano esta fuera de lo que hace el hardware (el de VP9 de una
        // RTX 2060 no tiene para 66 px y si para 130). Es `Unsupported`, como un codec sin
        // hardware: se decodifica por CPU si se puede.
        let Offer::Raw(config) = chosen else {
            if matches!(chosen, Offer::None) {
                return Err(io::Error::new(io::ErrorKind::Unsupported, "el controlador no decodifica este tamano"));
            }
            // Diagnostico: se ha visto alguna vez sin poder repetirlo (VP9 4K en una RTX 2060).
            let mut seen = String::new();
            for i in 0..count.min(4) {
                let mut c = DECODER_CONFIG::default();
                // SAFETY: GetVideoDecoderConfig (15) escribe una configuracion.
                let hr = unsafe { com_call!(vd.as_ptr(), 15, fn(*const DECODER_DESC, u32, *mut DECODER_CONFIG) -> HRESULT, &desc, i, &mut c) };
                seen += &format!(" {hr:#x}/{}", c.ConfigBitstreamRaw);
            }
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("el controlador no acepta cortes cortos ({count}:{seen}, {width}x{height})")));
        };
        let mut d = std::ptr::null_mut();
        // SAFETY: CreateVideoDecoder (3); `d` recibe una referencia.
        let decoder = unsafe {
            ComPtr::from_out(com_call!(vd.as_ptr(), 3, fn(*const DECODER_DESC, *const DECODER_CONFIG, *mut *mut c_void) -> HRESULT, &desc, &config, &mut d), d)?
        };
        let (aw, ah) = (width.next_multiple_of(16), height.next_multiple_of(16));
        let td = TEXTURE2D_DESC {
            Width: aw,
            Height: ah,
            MipLevels: 1,
            ArraySize: surfaces,
            Format: format,
            SampleCount: 1,
            SampleQuality: 0,
            Usage: 0,
            BindFlags: D3D11_BIND_DECODER,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let tex = dev.new_texture(&td)?.tex;
        let mut views = Vec::with_capacity(surfaces as usize);
        for i in 0..surfaces {
            let vdesc = OUTPUT_VIEW_DESC { DecodeProfile: profile, ViewDimension: 1, ArraySlice: i };
            let mut v = std::ptr::null_mut();
            // SAFETY: CreateVideoDecoderOutputView (7) sobre la porcion `i` de la matriz.
            views.push(unsafe {
                ComPtr::from_out(
                    com_call!(vd.as_ptr(), 7, fn(*mut c_void, *const OUTPUT_VIEW_DESC, *mut *mut c_void) -> HRESULT, tex.as_ptr(), &vdesc, &mut v),
                    v,
                )?
            });
        }
        Ok(HwDecoder { video_context, decoder, surfaces: tex, views, ten_bit: format == DXGI_FORMAT_P010 })
    }

    pub fn ten_bit(&self) -> bool {
        self.ten_bit
    }

    /// Decodifica una imagen en la superficie `slot` con estos bufers (tipo, bytes).
    pub fn decode(&self, slot: u32, buffers: &[(u32, &[u8])]) -> io::Result<()> {
        let view = self.views.get(slot as usize).ok_or_else(|| invalid("superficie inexistente"))?;
        let (c, dec) = (self.video_context.as_ptr(), self.decoder.as_ptr());
        // DecoderBeginFrame (9) devuelve E_PENDING mientras la superficie sigue ocupada.
        let until = Instant::now() + Duration::from_millis(500);
        loop {
            // SAFETY: decodificador y vista validos; sin clave de contenido.
            let hr = unsafe { com_call!(c, 9, fn(*mut c_void, *mut c_void, u32, *const c_void) -> HRESULT, dec, view.as_ptr(), 0, std::ptr::null()) };
            if hr == E_PENDING && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            hr_check(hr)?;
            break;
        }
        let mut descs = Vec::with_capacity(buffers.len());
        let mut result = Ok(());
        for (kind, data) in buffers {
            let (mut size, mut ptr) = (0u32, std::ptr::null_mut::<c_void>());
            // SAFETY: GetDecoderBuffer (7) da un bufer del controlador de `size` bytes.
            let hr = unsafe { com_call!(c, 7, fn(*mut c_void, u32, *mut u32, *mut *mut c_void) -> HRESULT, dec, *kind, &mut size, &mut ptr) };
            if hr < 0 || ptr.is_null() || data.len() > size as usize || data.len() > MAX_BUFFER {
                if hr >= 0 {
                    // SAFETY: ReleaseDecoderBuffer (8) del que se acaba de obtener.
                    unsafe { com_call!(c, 8, fn(*mut c_void, u32) -> HRESULT, dec, *kind) };
                }
                result = Err(if hr < 0 { hr_error(hr) } else { invalid("bufer de decodificacion corto") });
                break;
            }
            // SAFETY: el bufer tiene `size` >= data.len() bytes escribibles hasta liberarlo.
            unsafe {
                std::ptr::copy_nonoverlapping(data.as_ptr(), ptr.cast::<u8>(), data.len());
                com_call!(c, 8, fn(*mut c_void, u32) -> HRESULT, dec, *kind);
            }
            descs.push(BUFFER_DESC { BufferType: *kind, DataSize: data.len() as u32, ..BUFFER_DESC::default() });
        }
        if result.is_ok() {
            // SAFETY: SubmitDecoderBuffers (11) con descripciones de los bufers rellenados.
            result = hr_check(unsafe { com_call!(c, 11, fn(*mut c_void, u32, *const BUFFER_DESC) -> HRESULT, dec, descs.len() as u32, descs.as_ptr()) });
        }
        // SAFETY: DecoderEndFrame (10) cierra el DecoderBeginFrame de arriba siempre.
        let end = hr_check(unsafe { com_call!(c, 10, fn(*mut c_void) -> HRESULT, dec) });
        result.and(end)
    }

    /// Lee la superficie `slot` (NV12): plano Y y plano UV seguidos, con el ancho y el alto de la
    /// superficie (alineados a 16). Espera a la GPU; para pruebas y diagnostico.
    pub fn read_surface(&self, dev: &Device, slot: u32) -> io::Result<(Vec<u8>, u32, u32)> {
        if slot as usize >= self.views.len() {
            return Err(invalid("superficie inexistente"));
        }
        dev.read_back_nv12(&self.surfaces, slot)
    }

    /// Copia la superficie `slot` a una textura propia (en la GPU).
    pub fn copy_to(&self, dev: &Device, slot: u32, dst: &VideoTexture) -> io::Result<()> {
        if slot as usize >= self.views.len() {
            return Err(invalid("superficie inexistente"));
        }
        dev.copy_nv12(dst, &self.surfaces, slot)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Solo se reintenta si alguna configuracion no se pudo leer; sin configuraciones o sin
    /// cortes cortos es definitivo.
    #[test]
    fn which_offers_are_retried() {
        assert_eq!(choose([Some((7, 2)), Some((8, 1)), None]), Offer::Raw(8));
        assert_eq!(choose([None, Some((8, 1))]), Offer::Raw(8), "una buena aunque otra falle");
        assert_eq!(choose([Some((7, 2)), None]), Offer::Unread);
        assert_eq!(choose([Some((7, 2)), Some((8, 0))]), Offer::NoRaw);
        assert_eq!(choose(std::iter::empty::<Option<(u8, u32)>>()), Offer::None);
    }
}
