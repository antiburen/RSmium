//! Lo que decodificaba el proceso de GPU la ultima vez, en el perfil. Al arrancar se anuncia a los
//! renderers mientras el proceso de GPU de esta sesion arranca, para que ninguna pagina espere por
//! saber si hay HEVC o VP9; lo que conteste lo sustituye ([`MediaHub::remember_gpu`]).
//!
//! Solo dice lo que ya diria la pagina (`canPlayType`, `isTypeSupported`), sin nada del usuario.
//! Lo escribe el perfil normal; incognito lo aprovecha y no lo cambia. De una sesion en la que el
//! proceso de GPU se dio por perdido no queda nada (la siguiente espera a saberlo), y una con un
//! interruptor de pruebas de la GPU no apunta nada.
//!
//! El archivo se lee como entrada ajena: corto, con lineas `nombre=valor`; los nombres que no se
//! conocen se ignoran y un valor imposible lo descarta entero.
//!
//! [`MediaHub::remember_gpu`]: super::media::MediaHub::remember_gpu

use super::media::{GpuCaps, MediaHub};
use crate::graphics::gpu::{GpuHost, GpuStatus};
use rsm_profile::profile;
use std::path::Path;

const FILE: &str = "gpu-formats";
/// Lo mas que ocupa un archivo que se atiende.
const MAX_LEN: usize = 256;
/// Lado mayor que se acepta de un archivo (el de Direct3D 11).
const MAX_SIDE: u32 = 16384;

/// Que hacer con lo recordado.
enum Change {
    Keep,
    Forget,
    Save(GpuCaps),
}

/// Segun lo que diga el proceso de GPU del perfil normal. Si se arranco con un interruptor de
/// pruebas, lo que conteste no es del equipo.
fn change(gpu: &GpuHost) -> Change {
    match gpu.status() {
        GpuStatus::Unavailable(_) => Change::Forget,
        GpuStatus::Running(_) if !gpu.test_switched() => {
            Change::Save(GpuCaps { decided: true, ready: false, hevc: gpu.dxva_hevc(), vp9: gpu.dxva_vp9(false), vp9_10: gpu.dxva_vp9(true) })
        }
        // Apagado por ajuste, sin lanzar o arrancando: nada nuevo se sabe del equipo.
        _ => Change::Keep,
    }
}

fn encode(c: GpuCaps) -> String {
    let side = |s: Option<(u32, u32)>| s.map_or_else(String::new, |(w, h)| format!("{w}x{h}"));
    format!("hevc={}\nvp9={}\nvp9_10={}\n", u8::from(c.hevc), side(c.vp9), side(c.vp9_10))
}

fn decode(data: &[u8]) -> Option<GpuCaps> {
    if data.len() > MAX_LEN {
        return None;
    }
    let side = |v: &str| -> Option<Option<(u32, u32)>> {
        if v.is_empty() {
            return Some(None);
        }
        let (w, h) = v.split_once('x')?;
        let (w, h): (u32, u32) = (w.parse().ok()?, h.parse().ok()?);
        ((1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h)).then_some(Some((w, h)))
    };
    let mut c = GpuCaps { decided: true, ..GpuCaps::default() };
    let mut hevc = None;
    for line in std::str::from_utf8(data).ok()?.lines() {
        match line.split_once('=') {
            Some(("hevc", "0")) => hevc = Some(false),
            Some(("hevc", "1")) => hevc = Some(true),
            Some(("hevc", _)) => return None,
            Some(("vp9", v)) => c.vp9 = side(v)?,
            Some(("vp9_10", v)) => c.vp9_10 = side(v)?,
            _ => {}
        }
    }
    // Sin lo de HEVC no es un archivo de estos: no se anuncia un "no hay" que nadie dijo.
    c.hevc = hevc?;
    Some(c)
}

pub fn load(dir: &Path) -> Option<GpuCaps> {
    decode(&profile::load_file(&dir.join(FILE), None)?)
}

/// Apunta lo que dice el proceso de GPU del perfil normal: por si se relanza en esta sesion y, en
/// el perfil de `dir`, para la proxima.
pub fn note(media: &MediaHub, gpu: &GpuHost, dir: Option<&Path>) {
    let change = change(gpu);
    match change {
        Change::Keep => {}
        Change::Forget => media.remember_gpu(None),
        Change::Save(caps) => media.remember_gpu(Some(caps)),
    }
    if let Some(dir) = dir {
        store(dir, &change);
    }
}

fn store(dir: &Path, change: &Change) {
    // Si no se puede escribir, la proxima sesion espera al arranque como la primera (o, si no se
    // puede borrar, anuncia lo viejo hasta que el proceso de GPU conteste).
    let _ = match change {
        Change::Keep => Ok(()),
        Change::Forget => rsm_sys::replace::remove(&dir.join(FILE)),
        Change::Save(c) => profile::save_file(&dir.join(FILE), None, encode(*c).as_bytes()),
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_stored_comes_back_and_damaged_files_are_ignored() {
        let c = GpuCaps { decided: true, ready: false, hevc: true, vp9: Some((8192, 4352)), vp9_10: None };
        assert_eq!(decode(encode(c).as_bytes()), Some(c));
        let none = GpuCaps { hevc: false, vp9: None, ..c };
        assert_eq!(decode(encode(none).as_bytes()), Some(none));
        // Lo que no se conoce se ignora.
        assert_eq!(decode(format!("av1=1\nbasura\n{}", encode(c)).as_bytes()), Some(c));
        let long = format!("{}{}", encode(c), "x\n".repeat(200));
        for bad in ["", "vp9=1x1\n", "hevc=2\n", "hevc=1\nvp9=0x1\n", "hevc=1\nvp9=99999x1\n", "hevc=1\nvp9_10=1\n", "hevc=1\nvp9=-1x4\n", &long] {
            assert_eq!(decode(bad.as_bytes()), None, "{bad:?}");
        }
        assert_eq!(decode(&[0xFF, b'\n']), None);
    }
}
