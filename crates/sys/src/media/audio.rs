//! Salida de audio por WASAPI en modo compartido.
//!
//! El flujo se abre con el formato de quien reproduce (coma flotante, hasta dos canales) y
//! el sistema lo convierte al de la mezcla. El volumen y el silencio son los de la sesion de
//! audio propia: nunca se toca el volumen del sistema ni el dispositivo predeterminado.

use super::com::{self, ComPtr, GUID, com_call, guid, hr_check, hr_error};
use crate::w32::HRESULT;
use std::ffi::c_void;
use std::io;

const CLSID_MMDEVICE_ENUMERATOR: GUID = guid(0xBCDE0395, 0xE52F, 0x467C, [0x8E, 0x3D, 0xC4, 0x57, 0x92, 0x91, 0x69, 0x2E]);
const IID_IMMDEVICE_ENUMERATOR: GUID = guid(0xA95664D2, 0x9614, 0x4F35, [0xA7, 0x46, 0xDE, 0x8D, 0xB6, 0x36, 0x17, 0xE6]);
const IID_IAUDIO_CLIENT: GUID = guid(0x1CB9AD4C, 0xDBFA, 0x4c32, [0xB1, 0x78, 0xC2, 0xF5, 0x68, 0xA7, 0x03, 0xB2]);
const IID_IAUDIO_RENDER_CLIENT: GUID = guid(0xF294ACFC, 0x3146, 0x4483, [0xA7, 0xBF, 0xAD, 0xDC, 0xA7, 0xC2, 0x60, 0xE2]);
const IID_IAUDIO_CLOCK: GUID = guid(0xCD63314F, 0x3FBA, 0x4a1b, [0x81, 0x2C, 0xEF, 0x96, 0x35, 0x87, 0x28, 0xE7]);
const IID_ISIMPLE_AUDIO_VOLUME: GUID = guid(0x87CE5498, 0x68D6, 0x44E5, [0x92, 0x15, 0x6D, 0xA4, 0x7E, 0xF8, 0x83, 0xD8]);

const CLSCTX_ALL: u32 = 23;
const AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM: u32 = 0x8000_0000;
const AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const AUDCLNT_E_DEVICE_INVALIDATED: HRESULT = 0x8889_0004u32 as i32;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

#[repr(C, packed(1))]
struct WaveFormat {
    tag: u16,
    channels: u16,
    samples_per_sec: u32,
    avg_bytes_per_sec: u32,
    block_align: u16,
    bits_per_sample: u16,
    cb_size: u16,
}

/// Flujo de salida hacia el dispositivo predeterminado.
pub struct AudioOutput {
    client: ComPtr,
    render: ComPtr,
    clock: ComPtr,
    volume: ComPtr,
    buffer_frames: u32,
    clock_frequency: u64,
    rate: u32,
    channels: u32,
}

/// `true` si el error indica que el dispositivo desaparecio y hay que volver a abrir.
pub fn device_lost(e: &io::Error) -> bool {
    e.raw_os_error() == Some(AUDCLNT_E_DEVICE_INVALIDATED)
}

impl AudioOutput {
    /// Abre un flujo de `rate` Hz y `channels` canales (1 o 2) en coma flotante, con un buffer
    /// de `buffer_ms`. `session` identifica la sesion de audio (su volumen es independiente).
    pub fn open(rate: u32, channels: u32, buffer_ms: u32, session: Option<[u8; 16]>) -> io::Result<AudioOutput> {
        if !(8000..=192_000).contains(&rate) || !(1..=2).contains(&channels) || !(10..=2000).contains(&buffer_ms) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "formato de salida no admitido"));
        }
        com::init_thread()?;
        let api = com::Combase::get()?;
        let mut p = std::ptr::null_mut();
        // SAFETY: creacion documentada del enumerador de dispositivos; `p` recibe una referencia.
        let enumerator = unsafe {
            let hr = (api.CoCreateInstance)(&CLSID_MMDEVICE_ENUMERATOR, std::ptr::null_mut(), CLSCTX_ALL, &IID_IMMDEVICE_ENUMERATOR, &mut p);
            ComPtr::from_out(hr, p)?
        };
        let mut d = std::ptr::null_mut();
        // SAFETY: GetDefaultAudioEndpoint es la posicion 4; eRender = 0, eConsole = 0.
        let device = unsafe {
            let hr = com_call!(enumerator.as_ptr(), 4, fn(i32, i32, *mut *mut c_void) -> HRESULT, 0, 0, &mut d);
            ComPtr::from_out(hr, d)?
        };
        let mut c = std::ptr::null_mut();
        // SAFETY: IMMDevice::Activate es la posicion 3.
        let client = unsafe {
            let hr = com_call!(
                device.as_ptr(),
                3,
                fn(*const GUID, u32, *mut c_void, *mut *mut c_void) -> HRESULT,
                &IID_IAUDIO_CLIENT,
                CLSCTX_ALL,
                std::ptr::null_mut(),
                &mut c
            );
            ComPtr::from_out(hr, c)?
        };
        let block = (channels * 4) as u16;
        let fmt = WaveFormat {
            tag: WAVE_FORMAT_IEEE_FLOAT,
            channels: channels as u16,
            samples_per_sec: rate,
            avg_bytes_per_sec: rate * u32::from(block),
            block_align: block,
            bits_per_sample: 32,
            cb_size: 0,
        };
        let session_guid = session.map(|s| {
            guid(
                u32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                u16::from_le_bytes([s[4], s[5]]),
                u16::from_le_bytes([s[6], s[7]]),
                [s[8], s[9], s[10], s[11], s[12], s[13], s[14], s[15]],
            )
        });
        let session_ptr = session_guid.as_ref().map_or(std::ptr::null(), |g| g as *const GUID);
        // SAFETY: Initialize es la posicion 3; modo compartido (0), duracion en unidades de 100 ns,
        // formato valido durante la llamada.
        hr_check(unsafe {
            com_call!(
                client.as_ptr(),
                3,
                fn(i32, u32, i64, i64, *const WaveFormat, *const GUID) -> HRESULT,
                0,
                AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
                i64::from(buffer_ms) * 10_000,
                0,
                &fmt,
                session_ptr
            )
        })?;
        let mut buffer_frames = 0u32;
        // SAFETY: GetBufferSize es la posicion 4.
        hr_check(unsafe { com_call!(client.as_ptr(), 4, fn(*mut u32) -> HRESULT, &mut buffer_frames) })?;
        let service = |iid: &GUID| -> io::Result<ComPtr> {
            let mut s = std::ptr::null_mut();
            // SAFETY: GetService es la posicion 14; `s` recibe una referencia.
            unsafe {
                let hr = com_call!(client.as_ptr(), 14, fn(*const GUID, *mut *mut c_void) -> HRESULT, iid, &mut s);
                ComPtr::from_out(hr, s)
            }
        };
        let render = service(&IID_IAUDIO_RENDER_CLIENT)?;
        let clock = service(&IID_IAUDIO_CLOCK)?;
        let volume = service(&IID_ISIMPLE_AUDIO_VOLUME)?;
        let mut clock_frequency = 0u64;
        // SAFETY: IAudioClock::GetFrequency es la posicion 3.
        hr_check(unsafe { com_call!(clock.as_ptr(), 3, fn(*mut u64) -> HRESULT, &mut clock_frequency) })?;
        if buffer_frames == 0 || clock_frequency == 0 {
            return Err(hr_error(com::E_FAIL));
        }
        Ok(AudioOutput { client, render, clock, volume, buffer_frames, clock_frequency, rate, channels })
    }

    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    pub fn channels(&self) -> u32 {
        self.channels
    }

    /// Capacidad del buffer del dispositivo, en tramas.
    pub fn buffer_frames(&self) -> u32 {
        self.buffer_frames
    }

    /// Tramas escritas que aun no han sonado.
    pub fn queued_frames(&self) -> io::Result<u32> {
        let mut n = 0u32;
        // SAFETY: GetCurrentPadding es la posicion 6.
        hr_check(unsafe { com_call!(self.client.as_ptr(), 6, fn(*mut u32) -> HRESULT, &mut n) })?;
        Ok(n)
    }

    /// Escribe muestras entrelazadas; devuelve las tramas aceptadas (las que caben).
    pub fn write(&self, samples: &[f32]) -> io::Result<usize> {
        let ch = self.channels as usize;
        let free = self.buffer_frames.saturating_sub(self.queued_frames()?) as usize;
        let frames = (samples.len() / ch).min(free);
        if frames == 0 {
            return Ok(0);
        }
        let mut p: *mut u8 = std::ptr::null_mut();
        // SAFETY: GetBuffer (3) entrega `frames` tramas escribibles del formato pedido (f32 por
        // canal) hasta ReleaseBuffer (4); se copian exactamente `frames * ch` muestras.
        unsafe {
            hr_check(com_call!(self.render.as_ptr(), 3, fn(u32, *mut *mut u8) -> HRESULT, frames as u32, &mut p))?;
            std::ptr::copy_nonoverlapping(samples.as_ptr().cast::<u8>(), p, frames * ch * 4);
            hr_check(com_call!(self.render.as_ptr(), 4, fn(u32, u32) -> HRESULT, frames as u32, 0))?;
        }
        Ok(frames)
    }

    pub fn start(&self) -> io::Result<()> {
        // SAFETY: Start es la posicion 10.
        hr_check(unsafe { com_call!(self.client.as_ptr(), 10, fn() -> HRESULT,) })
    }

    pub fn stop(&self) -> io::Result<()> {
        // SAFETY: Stop es la posicion 11.
        hr_check(unsafe { com_call!(self.client.as_ptr(), 11, fn() -> HRESULT,) })
    }

    /// Vacia el buffer y pone el reloj a cero. El flujo debe estar parado.
    pub fn reset(&self) -> io::Result<()> {
        // SAFETY: Reset es la posicion 12.
        hr_check(unsafe { com_call!(self.client.as_ptr(), 12, fn() -> HRESULT,) })
    }

    /// Tramas que el dispositivo ha reproducido desde el ultimo `reset`.
    pub fn played_frames(&self) -> io::Result<u64> {
        let mut pos = 0u64;
        // SAFETY: IAudioClock::GetPosition es la posicion 4; el segundo puntero es opcional.
        hr_check(unsafe { com_call!(self.clock.as_ptr(), 4, fn(*mut u64, *mut u64) -> HRESULT, &mut pos, std::ptr::null_mut()) })?;
        Ok((u128::from(pos) * u128::from(self.rate) / u128::from(self.clock_frequency)) as u64)
    }

    /// Volumen de la sesion (0.0 a 1.0). No cambia el volumen del sistema.
    pub fn set_session_volume(&self, v: f32) -> io::Result<()> {
        let v = if v.is_finite() { v.clamp(0.0, 1.0) } else { 0.0 };
        // SAFETY: ISimpleAudioVolume::SetMasterVolume es la posicion 3.
        hr_check(unsafe { com_call!(self.volume.as_ptr(), 3, fn(f32, *const GUID) -> HRESULT, v, std::ptr::null()) })
    }

    pub fn session_volume(&self) -> io::Result<f32> {
        let mut v = 0f32;
        // SAFETY: GetMasterVolume es la posicion 4.
        hr_check(unsafe { com_call!(self.volume.as_ptr(), 4, fn(*mut f32) -> HRESULT, &mut v) })?;
        Ok(v)
    }

    pub fn set_session_mute(&self, mute: bool) -> io::Result<()> {
        // SAFETY: SetMute es la posicion 5.
        hr_check(unsafe { com_call!(self.volume.as_ptr(), 5, fn(i32, *const GUID) -> HRESULT, i32::from(mute), std::ptr::null()) })
    }

    pub fn session_muted(&self) -> io::Result<bool> {
        let mut m = 0i32;
        // SAFETY: GetMute es la posicion 6.
        hr_check(unsafe { com_call!(self.volume.as_ptr(), 6, fn(*mut i32) -> HRESULT, &mut m) })?;
        Ok(m != 0)
    }
}
