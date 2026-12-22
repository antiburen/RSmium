//! GPU por Direct3D 11, DXGI y DirectComposition, con declaraciones FFI propias.
//!
//! Prototipo de la fase 1 de la aceleracion por GPU (ver `docs/GPU.md`): crear un dispositivo,
//! compilar sombreadores con el compilador del sistema (`d3dcompiler_47.dll`), dibujar y leer
//! texturas, compartirlas entre dispositivos y procesos por handles NT y presentarlas en una
//! ventana propia con una cadena de intercambio de composicion. Nada de esto lo usa aun el
//! navegador: la pagina se sigue presentando por GDI.
//!
//! Las bibliotecas se cargan bajo demanda desde System32. `d3d11.dll`, `dxgi.dll` y
//! `d3dcompiler_47.dll` no exigen win32k para lo que se usa aqui (lo comprueba la prueba de
//! sandbox); `dcomp.dll` si, y solo la carga quien presenta.

mod compose;
mod d3d;
pub mod gl;
mod present;
mod refuse;
mod vdec;

pub use compose::{Compositor, GlAlpha, Quad, Source, VideoTexture, gl_layer_usable, yuv_matrix};
pub(crate) use d3d::IID_ID3D11TEXTURE2D as IID_TEXTURE2D;
pub use d3d::{AdapterInfo, BLIT_HLSL, Device, Driver, Program, ShaderStage, SharedTexture, Texture, compile, receive_shared_handle};
pub use present::{Presenter, SurfaceProducer, SurfaceView, composition_device};
pub use refuse::refuse_library_load;
pub use vdec::{HwCodec, HwDecoder, buffer as hw_buffer};

/// Lado maximo de una textura que se crea aqui (el de Direct3D 11 para nivel 11_0).
pub const MAX_TEXTURE_SIDE: u32 = 16_384;
/// Tamano maximo del codigo fuente de un sombreador.
pub const MAX_SHADER_SOURCE: usize = 1 << 20;

/// Diagnostico: carga de cada biblioteca, para saber cual falla en un proceso aislado.
pub fn library_steps() -> Vec<(&'static str, String)> {
    let show = |r: std::io::Result<()>| r.map_or_else(|e| e.to_string(), |_| "ok".into());
    vec![
        ("d3d11.dll", show(d3d::D3d11::get().map(|_| ()))),
        ("dxgi.dll", show(crate::w32::load_system_library("dxgi.dll").map(|_| ()))),
        ("d3dcompiler_47.dll", show(d3d::D3dCompiler::get().map(|_| ()))),
    ]
}
