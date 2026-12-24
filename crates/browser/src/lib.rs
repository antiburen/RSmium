//! Aplicacion: interfaz, perfil y orquestacion de procesos.
//!
//! - [`renderer`]: proceso renderer en sandbox y punto de conexion del motor ([`renderer::engine::PageEngine`]).
//! - [`media`]: proceso de medios aislado, donde se ejecutan los decodificadores del sistema.
//! - [`gpu`]: proceso de GPU aislado: compone las ventanas y decodifica video con DXVA.
//! - [`host`]: orquestacion de renderers e intermediario de red.
//! - [`storage`]: `localStorage` particionado.
//! - [`strings`]: textos de la interfaz.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod app;
mod capture;
mod clipboard;
pub mod cmdline;
pub mod commands;
pub(crate) mod dates;
mod devices;
pub(crate) mod dialogs;
pub use rsm_gpuproc::gpu;
pub use rsm_host::host;
pub use rsm_profile::downloads;
pub mod autofill_ui;
mod download_flow;
pub(crate) mod download_queue;
mod form_privacy;
pub mod history;
mod history_menu;
pub mod identity;
mod instance;
mod leave;
mod media_panel;
mod notice;
pub mod omnibox;
pub mod page_fullscreen;
pub mod page_pip;
pub mod page_pointer;
pub(crate) mod permission_policy;
pub(crate) mod question_guard;
mod question_keys;
mod recording;
mod repost;
pub use rsm_host::idb;
pub use rsm_host::inbox;
/// El proceso de medios, y por su misma puerta el de captura: los dos son hijos sin ventana.
pub mod media {
    pub use rsm_mediaproc::media::*;

    /// Si este proceso aislado se lanzo para capturar o para medios, lo ejecuta y no vuelve.
    pub fn child_entry() {
        rsm_captureproc::child_entry();
        rsm_mediaproc::media::child_entry();
    }
}
pub use rsm_profile::locale;
pub use rsm_profile::passwords;
pub use rsm_profile::profile;
pub use rsm_profile::storage;
mod session_store;
pub use rsm_renderer::renderer;
mod site_data;
mod site_ui;
pub mod strings;
pub mod testmode;
pub mod ui;
mod unread;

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
    if let Some(why) = cmdline::refusal(&args) {
        eprintln!("{why}");
        std::process::exit(cmdline::REFUSED);
    }
    let opts = app::parse_args(&args);
    std::process::exit(app::run(opts, started));
}

#[cfg(test)]
mod pruebas {
    use rsm_media::shared::SharedBytes;

    /// Aplica las mismas operaciones a un `SharedBytes` y anota lo que devuelve cada una, tambien
    /// fuera de rango y en posiciones sin alinear.
    fn recorrido(m: &dyn SharedBytes) -> Vec<String> {
        let mut out = vec![format!("len {} vacio {}", m.len(), m.is_empty())];
        for off in [0usize, 3, 4, 8, 56, 60, 61, 63, 64, 65, usize::MAX - 3] {
            m.store_u32(off, 0xA1B2_C3D4);
            m.store_u64(off, 0x0102_0304_0506_0708);
            out.push(format!("{off}: u32 {:#x} u64 {:#x}", m.load_u32(off), m.load_u64(off)));
            let mut b = [0u8; 5];
            out.push(format!("{off}: escribe {} lee {} {:?}", m.write(off, &[9, 8, 7, 6, 5]), m.read(off, &mut b), b));
        }
        let mut todo = vec![0u8; m.len()];
        out.push(format!("final {} {:?}", m.read(0, &mut todo), todo));
        out
    }

    /// La copia de `Shm` del renderer (`rsm_renderer::media::Shm`) y la del proceso de medios
    /// (`rsm_mediaproc::media::Shm`) se comportan igual.
    #[test]
    fn shm_del_renderer_igual_que_el_de_medios() {
        let a = rsm_mediaproc::media::Shm(rsm_sys::ipc::SharedMemory::create(64).unwrap());
        let b = rsm_renderer::media::Shm(rsm_sys::ipc::SharedMemory::create(64).unwrap());
        let (ra, rb) = (recorrido(&a), recorrido(&b));
        assert_eq!(ra, rb);
        assert!(ra.iter().any(|l| l.contains("escribe false")), "tambien cubre lo que falla: {ra:?}");
        assert!(ra.iter().any(|l| l.contains("escribe true")), "y lo que funciona: {ra:?}");
    }
}
