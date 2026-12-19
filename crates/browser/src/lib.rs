//! Aplicacion: interfaz, perfil y orquestacion de procesos.
//!
//! - [`renderer`]: proceso renderer en sandbox y punto de conexion del motor ([`renderer::engine::PageEngine`]).
//! - [`media`]: proceso de medios aislado, donde se ejecutan los decodificadores del sistema.
//! - [`gpu`]: proceso de GPU aislado: compone las ventanas y decodifica video con DXVA.
//! - [`host`]: orquestacion de renderers e intermediario de red.
//! - [`storage`]: `localStorage` particionado.
//! - [`strings`]: textos de la interfaz.

pub mod app;
pub mod downloads;
pub use rsm_gpuproc::gpu;
pub mod host;
pub mod identity;
pub mod idb;
pub mod inbox;
pub mod locale;
pub mod passwords;
pub use rsm_mediaproc::media;
pub mod profile;
pub mod renderer;
pub mod storage;
pub mod strings;
pub mod testmode;
pub mod ui;

/// Punto de entrada del ejecutable: si es un renderer lanzado por el navegador, ejecuta el
/// renderer (que verifica su aislamiento antes de nada); si no, la aplicacion.
pub fn main_entry() {
    let started = std::time::Instant::now();
    if rsm_sys::sandbox::is_sandboxed_child() {
        // Nunca un dialogo de error de Windows desde un proceso aislado (ya lo hereda al crearse).
        rsm_sys::sandbox::quiet_errors();
        media::child_entry();
        gpu::child_entry();
        renderer::child_main(renderer::ENGINE);
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    let opts = app::parse_args(&args);
    std::process::exit(app::run(opts, started));
}
