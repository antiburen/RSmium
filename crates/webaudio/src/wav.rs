//! Decodificador RIFF/WAVE: PCM u8/i16/i24/i32, float32/64 y WAVE_FORMAT_EXTENSIBLE.

use crate::{AudioData, MAX_CHANNELS};

/// Muestras decodificadas como maximo (todos los canales): 512 MiB en f32.
pub const MAX_WAV_SAMPLES: usize = 1 << 27;
/// Trozos RIFF como maximo que se recorren buscando `fmt ` y `data`.
pub const MAX_CHUNKS: usize = 4096;
/// Frecuencias admitidas en la cabecera (las de `createBuffer`): una frecuencia minuscula
/// multiplicaria las muestras al remuestrear sin tope por bytes de entrada.
pub const MIN_WAV_RATE: u32 = 3000;
pub const MAX_WAV_RATE: u32 = 768_000;

fn u16le(b: &[u8], i: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?))
}

fn u32le(b: &[u8], i: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?))
}

#[derive(Clone, Copy)]
enum Fmt {
    Int,
    Float,
}

/// Decodifica un WAV. None si no es un WAVE valido o no se admite su formato. De mas de
/// `MAX_WAV_SAMPLES` muestras se queda con las primeras.
pub fn decode(bytes: &[u8]) -> Option<AudioData> {
    decode_max(bytes, MAX_WAV_SAMPLES)
}

fn decode_max(bytes: &[u8], max_samples: usize) -> Option<AudioData> {
    if bytes.get(0..4)? != b"RIFF" || bytes.get(8..12)? != b"WAVE" {
        return None;
    }
    let mut pos = 12;
    let mut fmt: Option<(Fmt, usize, u32, usize, usize)> = None;
    let mut data: Option<&[u8]> = None;
    for _ in 0..MAX_CHUNKS {
        let (Some(id), Some(size)) = (bytes.get(pos..pos + 4), u32le(bytes, pos + 4)) else {
            break;
        };
        let body_start = pos + 8;
        let body_end = body_start.saturating_add(size as usize).min(bytes.len());
        let body = &bytes[body_start..body_end];
        if id == b"fmt " {
            let mut tag = u16le(body, 0)?;
            let channels = u16le(body, 2)? as usize;
            let rate = u32le(body, 4)?;
            let block = u16le(body, 12)? as usize;
            let bits = u16le(body, 14)? as usize;
            if tag == 0xFFFE {
                // Subformato: los dos primeros bytes del GUID son la etiqueta.
                tag = u16le(body, 24)?;
            }
            let kind = match tag {
                1 => Fmt::Int,
                3 => Fmt::Float,
                _ => return None,
            };
            fmt = Some((kind, channels, rate, block, bits));
        } else if id == b"data" {
            data = Some(body);
        }
        if fmt.is_some() && data.is_some() {
            break;
        }
        // Los trozos de tamano impar llevan un byte de relleno.
        pos = body_start.saturating_add(size as usize).saturating_add(size as usize & 1);
        if pos >= bytes.len() {
            break;
        }
    }
    let (kind, nch, rate, block, bits) = fmt?;
    let data = data?;
    if nch == 0 || nch > MAX_CHANNELS as usize || !(MIN_WAV_RATE..=MAX_WAV_RATE).contains(&rate) {
        return None;
    }
    let bps = match (kind, bits) {
        (Fmt::Int, 8) => 1,
        (Fmt::Int, 16) => 2,
        (Fmt::Int, 24) => 3,
        (Fmt::Int, 32) | (Fmt::Float, 32) => 4,
        (Fmt::Float, 64) => 8,
        _ => return None,
    };
    let frame_bytes = bps * nch;
    // El bloque declarado puede traer relleno, pero no menos de lo necesario.
    let stride = if block >= frame_bytes { block } else { frame_bytes };
    let frames = (data.len() / stride).min(max_samples / nch);
    let mut channels = vec![Vec::with_capacity(frames); nch];
    for f in 0..frames {
        for (c, ch) in channels.iter_mut().enumerate() {
            let i = f * stride + c * bps;
            let s = &data[i..i + bps];
            let v = match (kind, bps) {
                (Fmt::Int, 1) => int(i64::from(s[0]) - 128, 128.0, 127.0),
                (Fmt::Int, 2) => int(i64::from(i16::from_le_bytes([s[0], s[1]])), 32_768.0, 32_767.0),
                // 24 bits como Chrome: llevados a 32 (los 8 de abajo a cero).
                (Fmt::Int, 3) => int(i64::from(i32::from_le_bytes([0, s[0], s[1], s[2]])), 2_147_483_648.0, 2_147_483_647.0),
                (Fmt::Int, _) => int(i64::from(i32::from_le_bytes([s[0], s[1], s[2], s[3]])), 2_147_483_648.0, 2_147_483_647.0),
                (Fmt::Float, 4) => f32::from_le_bytes([s[0], s[1], s[2], s[3]]),
                (Fmt::Float, _) => f64::from_le_bytes([s[0], s[1], s[2], s[3], s[4], s[5], s[6], s[7]]) as f32,
            };
            ch.push(if v.is_finite() { v } else { 0.0 });
        }
    }
    Some(AudioData { sample_rate: rate as f32, channels })
}

/// Entero con signo a `[-1, 1]` como Chrome: los negativos entre el minimo y los positivos entre el
/// maximo (el mayor da 1 exacto).
fn int(v: i64, neg: f64, pos: f64) -> f32 {
    (v as f64 / if v < 0 { neg } else { pos }) as f32
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn wav(tag: u16, nch: u16, rate: u32, bits: u16, data: &[u8], extensible: bool) -> Vec<u8> {
        let mut fmt = Vec::new();
        fmt.extend_from_slice(&(if extensible { 0xFFFEu16 } else { tag }).to_le_bytes());
        fmt.extend_from_slice(&nch.to_le_bytes());
        fmt.extend_from_slice(&rate.to_le_bytes());
        let block = nch * bits / 8;
        fmt.extend_from_slice(&(rate * block as u32).to_le_bytes());
        fmt.extend_from_slice(&block.to_le_bytes());
        fmt.extend_from_slice(&bits.to_le_bytes());
        if extensible {
            fmt.extend_from_slice(&22u16.to_le_bytes());
            fmt.extend_from_slice(&bits.to_le_bytes());
            fmt.extend_from_slice(&0u32.to_le_bytes());
            fmt.extend_from_slice(&tag.to_le_bytes());
            fmt.extend_from_slice(&[0, 0, 0, 0, 0x10, 0, 0x80, 0, 0, 0xAA, 0, 0x38, 0x9B, 0x71]);
        }
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend_from_slice(b"LIST");
        out.extend_from_slice(&3u32.to_le_bytes());
        out.extend_from_slice(&[1, 2, 3, 0]);
        out.extend_from_slice(b"fmt ");
        out.extend_from_slice(&(fmt.len() as u32).to_le_bytes());
        out.extend_from_slice(&fmt);
        out.extend_from_slice(b"data");
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        let n = (out.len() - 8) as u32;
        out[4..8].copy_from_slice(&n.to_le_bytes());
        out
    }

    #[test]
    fn pcm16_stereo() {
        let d: Vec<u8> = [0i16, 16384, -32768, 32767].iter().flat_map(|v| v.to_le_bytes()).collect();
        let a = decode(&wav(1, 2, 8000, 16, &d, false)).unwrap();
        assert_eq!(a.sample_rate, 8000.0);
        assert_eq!(a.channels, vec![vec![0.0, -1.0], vec![(16384.0 / 32767.0) as f32, 1.0]]);
    }

    #[test]
    fn formats() {
        let a = decode(&wav(1, 1, 8000, 8, &[0, 128, 255], false)).unwrap();
        assert_eq!(a.channels[0], vec![-1.0, 0.0, 1.0]);
        let a = decode(&wav(1, 1, 8000, 24, &[0, 0, 0x80, 0xFF, 0xFF, 0x7F], true)).unwrap();
        assert_eq!(a.channels[0], vec![-1.0, (2_147_483_392.0f64 / 2_147_483_647.0) as f32]);
        let d: Vec<u8> = [0.25f32, f32::NAN].iter().flat_map(|v| v.to_le_bytes()).collect();
        assert_eq!(decode(&wav(3, 1, 8000, 32, &d, false)).unwrap().channels[0], vec![0.25, 0.0]);
        let d: Vec<u8> = (-0.5f64).to_le_bytes().to_vec();
        assert_eq!(decode(&wav(3, 1, 8000, 64, &d, true)).unwrap().channels[0], vec![-0.5]);
        let d: Vec<u8> = i32::MIN.to_le_bytes().to_vec();
        assert_eq!(decode(&wav(1, 1, 8000, 32, &d, false)).unwrap().channels[0], vec![-1.0]);
    }

    #[test]
    fn hostile() {
        assert!(decode(b"").is_none());
        assert!(decode(b"RIFF\xff\xff\xff\xffWAVE").is_none());
        assert!(decode(&wav(1, 0, 8000, 16, &[0, 0], false)).is_none());
        assert!(decode(&wav(1, 33, 8000, 16, &[0, 0], false)).is_none());
        assert!(decode(&wav(1, 1, 0, 16, &[0, 0], false)).is_none());
        // Frecuencias fuera de las de `createBuffer`, en los dos bordes.
        assert!(decode(&wav(1, 1, MIN_WAV_RATE - 1, 16, &[0, 0], false)).is_none());
        assert!(decode(&wav(1, 1, MIN_WAV_RATE, 16, &[0, 0], false)).is_some());
        assert!(decode(&wav(1, 1, MAX_WAV_RATE, 16, &[0, 0], false)).is_some());
        assert!(decode(&wav(1, 1, MAX_WAV_RATE + 1, 16, &[0, 0], false)).is_none());
        assert!(decode(&wav(2, 1, 8000, 16, &[0, 0], false)).is_none());
        assert!(decode(&wav(1, 1, 8000, 12, &[0, 0], false)).is_none());
        // data declara mas de lo que hay: se lee lo disponible.
        let mut w = wav(1, 1, 8000, 16, &[0, 64, 0], false);
        let n = w.len();
        w[n - 7..n - 3].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(decode(&w).unwrap().channels[0], vec![(16384.0f64 / 32767.0) as f32]);
        // Tope de muestras (con uno pequeno: el de verdad pide cientos de MB): se queda con las
        // primeras tramas enteras.
        let big = wav(1, 2, 8000, 16, &[1, 0, 2, 0, 3, 0, 4, 0, 5, 0, 6, 0], false);
        assert_eq!(decode_max(&big, 5).unwrap().frames(), 2);
        assert_eq!(decode_max(&big, 6).unwrap().frames(), 3);
        // Trozos que se recorren buscando `fmt ` y `data`: los que pasen de `MAX_CHUNKS` no.
        let pad = |n: usize| {
            let mut w = b"RIFF\0\0\0\0WAVE".to_vec();
            for _ in 0..n {
                w.extend_from_slice(b"junk\0\0\0\0");
            }
            w.extend_from_slice(&wav(1, 1, 8000, 16, &[0, 64], false)[12..]);
            w
        };
        // Con `LIST`, `fmt ` y `data` detras.
        assert!(decode(&pad(MAX_CHUNKS - 3)).is_some());
        assert!(decode(&pad(MAX_CHUNKS - 2)).is_none());
        // Todos los cortes posibles de un archivo valido.
        let full = wav(1, 2, 8000, 16, &[1, 2, 3, 4, 5, 6, 7, 8], true);
        for i in 0..full.len() {
            let _ = decode(&full[..i]);
        }
    }
}
