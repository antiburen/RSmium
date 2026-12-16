//! Limites explicitos frente a paginas hostiles.

pub use crate::domcore::{MAX_DEPTH, MAX_NODES};
pub use crate::mutation::MAX_PENDING_RECORDS;

/// Bytes maximos de un selector.
pub const MAX_SELECTOR_BYTES: usize = 64 * 1024;
/// Bytes maximos de marcado que acepta `innerHTML`, `DOMParser`... de una vez.
pub const MAX_MARKUP_BYTES: usize = 32 << 20;
/// Oyentes maximos por objetivo y tipo de evento.
pub const MAX_LISTENERS: usize = 1 << 16;
/// Profundidad maxima de despachos de eventos anidados.
pub const MAX_DISPATCH_DEPTH: u32 = 32;
/// Temporizadores vivos maximos.
pub const MAX_TIMERS: usize = 1 << 16;
/// Anidamiento a partir del cual los temporizadores esperan al menos 4 ms.
pub const TIMER_NESTING: u32 = 5;
/// Callbacks de `requestAnimationFrame` pendientes como maximo.
pub const MAX_FRAME_CALLBACKS: usize = 1 << 14;
/// Tareas en cola como maximo (las nuevas se descartan).
pub const MAX_TASKS: usize = 1 << 18;
/// Bytes maximos de un `Blob`, cuerpo o almacen de datos creado por el script.
pub const MAX_BLOB_BYTES: usize = 256 << 20;
/// Nodos o valores que recorre como maximo `structuredClone`.
pub const MAX_CLONE_ITEMS: usize = 1 << 20;
/// Bytes maximos de una cadena de cookie escrita por el script.
pub const MAX_COOKIE_BYTES: usize = 4096;
/// Resolucion de `performance.now()` en milisegundos.
pub const TIMER_RESOLUTION_MS: f64 = 0.1;
