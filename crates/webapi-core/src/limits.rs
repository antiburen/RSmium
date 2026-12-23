//! Limites explicitos frente a paginas hostiles.

pub use crate::domcore::{MAX_DEPTH, MAX_NODES};
pub use crate::mutation::MAX_PENDING_RECORDS;

/// Bytes maximos de un selector.
pub const MAX_SELECTOR_BYTES: usize = 64 * 1024;
/// Selectores analizados que se guardan para reutilizarlos, y longitud maxima de cada uno.
pub const MAX_CACHED_SELECTORS: usize = 512;
pub const MAX_CACHED_SELECTOR_BYTES: usize = 1024;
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
/// Modulos ES por pagina, contando los que fallan.
pub const MAX_MODULES: usize = 10_000;
/// Distancia maxima entre un modulo y el script o `import()` que lo trajo.
pub const MAX_MODULE_DEPTH: u32 = 1000;
/// Bytes de un modulo y de todos los de la pagina.
pub const MAX_MODULE_BYTES: usize = 32 << 20;
pub const MAX_MODULE_TOTAL_BYTES: usize = 128 << 20;
/// Bytes y reglas (por tabla) de un mapa de importacion.
pub const MAX_IMPORT_MAP_BYTES: usize = 4 << 20;
pub const MAX_IMPORT_MAP_ENTRIES: usize = 20_000;
/// Bytes maximos de una cadena de cookie escrita por el script.
pub const MAX_COOKIE_BYTES: usize = 4096;
/// Resolucion de `performance.now()` y demas instantes en milisegundos (como Chrome: 100 us), y la
/// de un documento con `crossOriginIsolated` (5 us).
pub const TIMER_RESOLUTION_MS: f64 = 0.1;
pub const ISOLATED_TIMER_RESOLUTION_MS: f64 = 0.005;
/// Marcos de un documento que cuenta `window.length`.
pub const MAX_FRAMES: usize = 256;
/// Bytes de un mensaje entre ventanas de procesos distintos, ya serializado: el mismo tope que
/// entre workers. `postMessage` de uno mayor lanza `DataCloneError`.
pub const MAX_WINDOW_MESSAGE: usize = crate::worker::MAX_MESSAGE_BYTES;
/// Bytes del script de un `SharedWorker` `blob:`: como los de un script de red.
pub const MAX_WORKER_SOURCE: usize = crate::scripts::MAX_SCRIPT_BYTES;
