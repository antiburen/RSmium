//! Escritura de archivos de medios con el Sink Writer del sistema (H.264, AAC y MP3).
//!
//! Sirve para generar los archivos de prueba: usa los codificadores de Windows a traves del
//! registro, asi que solo funciona fuera del sandbox.

use super::com::{self, Attrs, ComPtr, GUID, com_call, hr_check};
use super::mf::*;
use crate::w32::{self, HRESULT};
use std::ffi::c_void;
use std::io;
use std::path::Path;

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

fn data_sample(data: &[u8], time: i64, duration: i64) -> io::Result<ComPtr> {
    let api = com::mf_startup()?;
    let len = u32::try_from(data.len()).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let (mut s, mut b) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: creacion documentada; Lock/Unlock (3 y 4) delimitan la copia a un buffer de `len`
    // bytes; SetCurrentLength es la 6; AddBuffer, SetSampleTime y SetSampleDuration son 42, 36 y 38.
    unsafe {
        let sample = ComPtr::from_out((api.MFCreateSample)(&mut s), s)?;
        let buffer = ComPtr::from_out((api.MFCreateMemoryBuffer)(len.max(1), &mut b), b)?;
        let mut p: *mut u8 = std::ptr::null_mut();
        hr_check(com_call!(buffer.as_ptr(), 3, fn(*mut *mut u8, *mut u32, *mut u32) -> HRESULT, &mut p, std::ptr::null_mut(), std::ptr::null_mut()))?;
        std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
        com_call!(buffer.as_ptr(), 4, fn() -> HRESULT,);
        hr_check(com_call!(buffer.as_ptr(), 6, fn(u32) -> HRESULT, len))?;
        hr_check(com_call!(sample.as_ptr(), 42, fn(*mut c_void) -> HRESULT, buffer.as_ptr()))?;
        hr_check(com_call!(sample.as_ptr(), 36, fn(i64) -> HRESULT, time))?;
        hr_check(com_call!(sample.as_ptr(), 38, fn(i64) -> HRESULT, duration))?;
        Ok(sample)
    }
}

impl MediaWriter {
    pub fn create(path: &Path) -> io::Result<MediaWriter> {
        com::mf_startup()?;
        let api = com::Mfreadwrite::get()?;
        let url = w32::wide(path)?;
        let mut w = std::ptr::null_mut();
        // SAFETY: ruta UTF-16 terminada en NUL; sin flujo ni atributos; `w` recibe una referencia.
        let writer = unsafe {
            let hr = (api.MFCreateSinkWriterFromURL)(url.as_ptr(), std::ptr::null_mut(), std::ptr::null_mut(), &mut w);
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
        let make = |sub: &GUID| -> io::Result<ComPtr> {
            let t = media_type()?;
            let a = Attrs(&t);
            a.set_guid(&MF_MT_MAJOR_TYPE, &MAJOR_VIDEO)?;
            a.set_guid(&MF_MT_SUBTYPE, sub)?;
            a.set_pair(&MF_MT_FRAME_SIZE, width, height)?;
            a.set_pair(&MF_MT_FRAME_RATE, fps, 1)?;
            a.set_pair(&MF_MT_PIXEL_ASPECT_RATIO, 1, 1)?;
            a.set_u32(&MF_MT_INTERLACE_MODE, 2)?;
            Ok(t)
        };
        let out = make(&SUB_H264)?;
        Attrs(&out).set_u32(&MF_MT_AVG_BITRATE, bitrate)?;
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
