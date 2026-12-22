//! Escritura de archivos de medios con el Sink Writer del sistema (H.264, AAC y MP3).
//!
//! Sirve para generar los archivos de prueba: usa los codificadores de Windows a traves del
//! registro, asi que solo funciona fuera del sandbox.

use super::com::{self, Attrs, ComPtr, GUID, com_call, fourcc, hr_check};
use super::mf::*;
use crate::w32::{self, HRESULT};
use std::ffi::c_void;
use std::io;
use std::path::Path;

const MF_TRANSCODE_CONTAINERTYPE: GUID = com::guid(0x150ff23f, 0x4abc, 0x478b, [0xac, 0x4f, 0xe1, 0x91, 0x6f, 0xba, 0x1c, 0xca]);
/// MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS: permite codificadores de hardware (el de HEVC
/// solo existe asi en la mayoria de equipos).
const MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS: GUID = com::guid(0xa634a91c, 0x822b, 0x41b9, [0xa4, 0x94, 0x4d, 0xe4, 0x64, 0x36, 0x12, 0xb0]);
const MF_MT_MPEG2_PROFILE: GUID = com::guid(0xad76a80b, 0x2d5c, 0x4e0b, [0xb3, 0x75, 0x64, 0xe5, 0x20, 0x13, 0x70, 0x36]);
const CONTAINER_FMPEG4: GUID = com::guid(0x9ba876f1, 0x419f, 0x4b77, [0xa1, 0xe0, 0x35, 0x95, 0x9d, 0x9d, 0x40, 0x04]);

/// Escritor de un archivo; el contenedor sale de la extension (`.mp4`, `.m4a`, `.mp3`).
pub struct MediaWriter {
    writer: ComPtr,
    started: bool,
}

fn media_type() -> io::Result<ComPtr> {
    let api = com::mf_startup()?;
    let mut t = std::ptr::null_mut();
    // SAFETY: `t` recibe una referencia.
    unsafe { ComPtr::from_out((api.MFCreateMediaType)(&mut t), t) }
}

impl MediaWriter {
    pub fn create(path: &Path) -> io::Result<MediaWriter> {
        Self::open(path, false, false)
    }

    /// Como [`Self::create`], con codificadores de hardware (para HEVC: Windows no trae
    /// codificador HEVC por software). Falla al anadir el flujo si no hay ninguno.
    pub fn create_with_hardware(path: &Path) -> io::Result<MediaWriter> {
        Self::open(path, false, true)
    }

    /// MP4 fragmentado (`moov` sin muestras y despues `moof` + `mdat`), como los de DASH.
    pub fn create_fragmented(path: &Path) -> io::Result<MediaWriter> {
        Self::open(path, true, false)
    }

    /// MP4 fragmentado con codificadores de hardware (HEVC para Media Source Extensions).
    pub fn create_fragmented_with_hardware(path: &Path) -> io::Result<MediaWriter> {
        Self::open(path, true, true)
    }

    fn open(path: &Path, fragmented: bool, hardware: bool) -> io::Result<MediaWriter> {
        com::mf_startup()?;
        let api = com::Mfreadwrite::get()?;
        let url = w32::wide(path)?;
        let attrs = if fragmented || hardware {
            let t = media_type()?;
            if fragmented {
                Attrs(&t).set_guid(&MF_TRANSCODE_CONTAINERTYPE, &CONTAINER_FMPEG4)?;
            }
            if hardware {
                Attrs(&t).set_u32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1)?;
            }
            Some(t)
        } else {
            None
        };
        let mut w = std::ptr::null_mut();
        // SAFETY: ruta UTF-16 terminada en NUL; sin flujo; atributos validos o nulos; `w` recibe una referencia.
        let writer = unsafe {
            let hr = (api.MFCreateSinkWriterFromURL)(url.as_ptr(), std::ptr::null_mut(), attrs.as_ref().map_or(std::ptr::null_mut(), ComPtr::as_ptr), &mut w);
            ComPtr::from_out(hr, w)?
        };
        Ok(MediaWriter { writer, started: false })
    }

    fn add(&mut self, output: &ComPtr, input: &ComPtr) -> io::Result<u32> {
        let mut index = 0u32;
        // SAFETY: AddStream y SetInputMediaType son las posiciones 3 y 4 de IMFSinkWriter.
        unsafe {
            hr_check(com_call!(self.writer.as_ptr(), 3, fn(*mut c_void, *mut u32) -> HRESULT, output.as_ptr(), &mut index))?;
            hr_check(com_call!(self.writer.as_ptr(), 4, fn(u32, *mut c_void, *mut c_void) -> HRESULT, index, input.as_ptr(), std::ptr::null_mut()))?;
        }
        Ok(index)
    }

    /// Flujo de video H.264 alimentado con fotogramas NV12 de `width`x`height`.
    pub fn add_h264(&mut self, width: u32, height: u32, fps: u32, bitrate: u32) -> io::Result<u32> {
        self.add_video(&SUB_H264, (width, height), fps, bitrate, None, (1, 1))
    }

    /// Como [`Self::add_h264_high`] con pixeles que no son cuadrados: cada uno se ve `par.0` /
    /// `par.1` de ancho (la proporcion va en el flujo, en la VUI del SPS; el MP4 no la lleva).
    pub fn add_h264_anamorphic(&mut self, width: u32, height: u32, fps: u32, bitrate: u32, par: (u32, u32)) -> io::Result<u32> {
        self.add_video(&SUB_H264, (width, height), fps, bitrate, Some(100), par)
    }

    /// Como [`Self::add_h264`] con perfil alto (CABAC y fotogramas B, que se decodifican en otro
    /// orden del que se ven), como las retransmisiones.
    pub fn add_h264_high(&mut self, width: u32, height: u32, fps: u32, bitrate: u32) -> io::Result<u32> {
        self.add_video(&SUB_H264, (width, height), fps, bitrate, Some(100), (1, 1))
    }

    /// Flujo de video HEVC (necesita un codificador de hardware: [`Self::create_with_hardware`]).
    pub fn add_hevc(&mut self, width: u32, height: u32, fps: u32, bitrate: u32) -> io::Result<u32> {
        self.add_video(&fourcc(0x4356_4548), (width, height), fps, bitrate, None, (1, 1))
    }

    fn add_video(&mut self, codec: &GUID, (width, height): (u32, u32), fps: u32, bitrate: u32, profile: Option<u32>, par: (u32, u32)) -> io::Result<u32> {
        let make = |sub: &GUID| -> io::Result<ComPtr> {
            let t = media_type()?;
            let a = Attrs(&t);
            a.set_guid(&MF_MT_MAJOR_TYPE, &MAJOR_VIDEO)?;
            a.set_guid(&MF_MT_SUBTYPE, sub)?;
            a.set_pair(&MF_MT_FRAME_SIZE, width, height)?;
            a.set_pair(&MF_MT_FRAME_RATE, fps, 1)?;
            a.set_pair(&MF_MT_PIXEL_ASPECT_RATIO, par.0, par.1)?;
            a.set_u32(&MF_MT_INTERLACE_MODE, 2)?;
            Ok(t)
        };
        let out = make(codec)?;
        Attrs(&out).set_u32(&MF_MT_AVG_BITRATE, bitrate)?;
        if let Some(profile) = profile {
            Attrs(&out).set_u32(&MF_MT_MPEG2_PROFILE, profile)?;
        }
        let input = make(&SUB_NV12)?;
        self.add(&out, &input)
    }

    fn add_audio(&mut self, sub: &GUID, rate: u32, channels: u32, bytes_per_second: u32) -> io::Result<u32> {
        let out = media_type()?;
        let a = Attrs(&out);
        a.set_guid(&MF_MT_MAJOR_TYPE, &MAJOR_AUDIO)?;
        a.set_guid(&MF_MT_SUBTYPE, sub)?;
        a.set_u32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        a.set_u32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        a.set_u32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, bytes_per_second)?;
        if *sub == SUB_AAC {
            a.set_u32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        }
        let input = media_type()?;
        let a = Attrs(&input);
        a.set_guid(&MF_MT_MAJOR_TYPE, &MAJOR_AUDIO)?;
        a.set_guid(&MF_MT_SUBTYPE, &SUB_PCM)?;
        a.set_u32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, rate)?;
        a.set_u32(&MF_MT_AUDIO_NUM_CHANNELS, channels)?;
        a.set_u32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        a.set_u32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, channels * 2)?;
        a.set_u32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, rate * channels * 2)?;
        self.add(&out, &input)
    }

    /// Flujo AAC-LC alimentado con PCM de 16 bits. `rate` debe ser 44100 o 48000.
    pub fn add_aac(&mut self, rate: u32, channels: u32) -> io::Result<u32> {
        self.add_audio(&SUB_AAC, rate, channels, 16_000)
    }

    /// Flujo MP3 alimentado con PCM de 16 bits.
    pub fn add_mp3(&mut self, rate: u32, channels: u32) -> io::Result<u32> {
        self.add_audio(&SUB_MP3, rate, channels, 16_000)
    }

    fn begin(&mut self) -> io::Result<()> {
        if !self.started {
            // SAFETY: BeginWriting es la posicion 5.
            hr_check(unsafe { com_call!(self.writer.as_ptr(), 5, fn() -> HRESULT,) })?;
            self.started = true;
        }
        Ok(())
    }

    /// Escribe una muestra sin comprimir (NV12 o PCM de 16 bits). Tiempos en unidades de 100 ns.
    pub fn write(&mut self, stream: u32, data: &[u8], time: i64, duration: i64) -> io::Result<()> {
        self.begin()?;
        let sample = data_sample(data, time, duration)?;
        // SAFETY: WriteSample es la posicion 6.
        hr_check(unsafe { com_call!(self.writer.as_ptr(), 6, fn(u32, *mut c_void) -> HRESULT, stream, sample.as_ptr()) })
    }

    /// Cierra el archivo.
    pub fn finish(mut self) -> io::Result<()> {
        self.begin()?;
        // SAFETY: Finalize es la posicion 11.
        hr_check(unsafe { com_call!(self.writer.as_ptr(), 11, fn() -> HRESULT,) })
    }
}
