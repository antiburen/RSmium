//! Direct3D 11 para ejecutar WebGL: compilador de HLSL del sistema (`d3dcompiler_47.dll`) y un
//! dispositivo con lo que necesita GL (buffers, texturas, vistas, estados, sombreadores y
//! dibujo). Lo usa el ejecutor de ordenes de WebGL, que ya ha validado todo lo que pide: aqui se
//! vuelven a comprobar tamanos y rangos antes de cada llamada, para que un error del ejecutor no
//! llegue nunca al controlador como acceso fuera de limites.

mod device;

pub use device::*;

use crate::media::com::{ComPtr, com_call};
use crate::w32::{HRESULT, dll_api};
use std::ffi::c_void;

dll_api! { pub(crate) struct Compiler from "d3dcompiler_47.dll" {
    fn D3DCompile(src: *const c_void, len: usize, name: *const u8, defines: *const c_void, include: *mut c_void, entry: *const u8, target: *const u8, flags1: u32, flags2: u32, code: *mut *mut c_void, errors: *mut *mut c_void) -> HRESULT;
}}

/// Tamano maximo de una fuente HLSL.
pub const MAX_HLSL: usize = 4 << 20;

const D3DCOMPILE_ENABLE_STRICTNESS: u32 = 1 << 11;
const D3DCOMPILE_OPTIMIZATION_LEVEL1: u32 = 0;
const D3DCOMPILE_IEEE_STRICTNESS: u32 = 1 << 13;

/// Etapa del sombreador.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    Vertex,
    Pixel,
}

/// Compila HLSL de modelo 5 con el compilador del sistema. El error lleva el registro del
/// compilador. Sin macros ni `#include`: el compilador no abre archivos.
pub fn compile(source: &str, entry: &str, stage: Stage) -> Result<Vec<u8>, String> {
    if source.len() > MAX_HLSL {
        return Err("HLSL demasiado grande".into());
    }
    if entry.is_empty() || entry.len() > 64 || !entry.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err("punto de entrada invalido".into());
    }
    let api = Compiler::get().map_err(|e| e.to_string())?;
    let entry_z = format!("{entry}\0");
    let target: &[u8] = match stage {
        Stage::Vertex => b"vs_5_0\0",
        Stage::Pixel => b"ps_5_0\0",
    };
    let (mut code, mut errors) = (std::ptr::null_mut(), std::ptr::null_mut());
    // SAFETY: fuente de `len` bytes; nombre, entrada y perfil terminados en NUL; sin macros ni
    // includes; las salidas reciben blobs con una referencia propia.
    let hr = unsafe {
        (api.D3DCompile)(
            source.as_ptr().cast(),
            source.len(),
            c"webgl".as_ptr().cast(),
            std::ptr::null(),
            std::ptr::null_mut(),
            entry_z.as_ptr(),
            target.as_ptr(),
            D3DCOMPILE_ENABLE_STRICTNESS | D3DCOMPILE_OPTIMIZATION_LEVEL1 | D3DCOMPILE_IEEE_STRICTNESS,
            0,
            &mut code,
            &mut errors,
        )
    };
    // SAFETY: referencias cedidas por D3DCompile (o nulas).
    let (code, errors) = unsafe { (ComPtr::from_raw(code), ComPtr::from_raw(errors)) };
    let msg = errors.map(|e| clean_log(&String::from_utf8_lossy(blob(&e)))).unwrap_or_default();
    match code {
        Some(c) if hr >= 0 => Ok(blob(&c).to_vec()),
        _ => Err(format!("0x{:08X} {msg}", hr as u32)),
    }
}

/// Registro del compilador sin la ruta del directorio actual (que antepone al nombre).
fn clean_log(s: &str) -> String {
    s.trim_end_matches('\0')
        .lines()
        .map(|l| match l.find("webgl(") {
            Some(i) => &l[i..],
            None => l,
        })
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn blob(b: &ComPtr) -> &[u8] {
    // SAFETY: ID3DBlob::GetBufferPointer y GetBufferSize son las posiciones 3 y 4; el blob vive
    // mientras `b` y no cambia de tamano.
    unsafe {
        let p = com_call!(b.as_ptr(), 3, fn() -> *const u8,);
        let n = com_call!(b.as_ptr(), 4, fn() -> usize,);
        if p.is_null() { &[] } else { std::slice::from_raw_parts(p, n) }
    }
}
