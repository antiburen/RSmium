//! Limites frente a entradas hostiles. Superarlos invalida la construccion afectada, nunca aborta.

/// Bytes maximos de una hoja; el resto se ignora.
pub const MAX_SHEET_BYTES: usize = 32 << 20;
/// Anidamiento maximo de bloques y funciones dentro de un valor, selector o condicion.
pub const MAX_VALUE_DEPTH: u8 = 48;
/// Anidamiento maximo de reglas; las mas profundas se descartan.
pub const MAX_RULE_DEPTH: usize = 48;
/// Partes simples maximas en un selector complejo.
pub const MAX_SELECTOR_PARTS: usize = 4096;
/// Recursion maxima al comparar un selector (`:is`, `:has`, `&`...).
pub const MAX_SELECTOR_DEPTH: u16 = 96;
/// Pasos maximos al comparar un selector con un elemento; agotados, no coincide.
pub const MAX_MATCH_STEPS: u32 = 1 << 20;
/// Pasos maximos que pueden gastar en una pasada las comparaciones largas (retroceso entre
/// ancestros, `:has()`, listas enormes). Agotados, esas comparaciones dejan de coincidir.
pub const MAX_HAS_STEPS: u64 = 1 << 23;
/// Bytes maximos que puede ocupar un valor tras sustituir `var()`.
pub const MAX_VAR_BYTES: usize = 1 << 20;
/// Presupuesto por pasada para expansiones de mas de [`VAR_FREE_BYTES`].
pub const MAX_PASS_VAR_BYTES: usize = 64 << 20;
/// Las expansiones menores que esto no consumen presupuesto.
pub const VAR_FREE_BYTES: usize = 1024;
/// Cadenas de herencia de propiedades personalizadas antes de aplanarlas.
pub const MAX_CUSTOM_CHAIN: u16 = 16;
/// Profundidad maxima de `@import`.
pub const MAX_IMPORT_DEPTH: usize = 16;
/// Lineas y repeticiones maximas de una rejilla.
pub const MAX_GRID_LINE: i32 = 10_000;
/// Elementos maximos en un arbol `calc()` ya simplificado.
pub const MAX_CALC_NODES: usize = 1024;
/// Entradas maximas de las caches de atributos `style` y de estilos compartidos.
pub const MAX_CACHE_ENTRIES: usize = 8192;
/// Bytes maximos de texto retenidos por la cache de atributos `style`.
pub const MAX_INLINE_CACHE_BYTES: usize = 4 << 20;
/// Prefijos de `@namespace` por hoja.
pub const MAX_NAMESPACES: usize = 256;
/// Ancestros que puede recorrer una pasada incremental antes de que compense la completa.
pub const MAX_INCREMENTAL_STEPS: usize = 1 << 22;
/// Nodos que se revisan buscando anclas de `:has()` tras un cambio; con mas, se recalcula todo.
pub const MAX_HAS_INVALIDATION: usize = 1 << 16;
/// Elementos que se apuntan como recalculados en una pasada; con mas, se avisa de que hay que
/// revisar todos.
pub const MAX_RESTYLED_LIST: usize = 1 << 16;
