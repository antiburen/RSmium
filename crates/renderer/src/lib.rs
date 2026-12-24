//! Proceso renderer del navegador, en sandbox: motores de las paginas, compositor y fuentes. Ver
//! [`renderer`]. Tambien la identidad que lee del entorno ([`identity`]).
//!
//! No depende, ni indirectamente, de la red, el broker, el perfil ni los procesos de medios o de GPU
//! (`prohibido rsm-renderer` en `pruebas/capas.txt`). `rsmium` lo reexporta como `rsmium::renderer`
//! y lo arranca desde `main_entry`.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

// Textos de la interfaz con su ruta de siempre (`crate::strings`).
use rsm_strings as strings;

mod area;
mod capture;
mod clipboard;
pub mod compositor;
mod devices;
mod files;
pub mod fonts;
mod formats;
mod history;
pub mod identity;
mod idle_gc;
mod jar;
pub mod media;
mod outbox;
mod passkeys;
pub mod pdf_view;
pub mod provisional;
pub mod renderer;
mod translate;
