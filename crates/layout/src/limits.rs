//! Limites frente a entradas hostiles. Superarlos degrada el resultado, nunca aborta.

/// Profundidad maxima del arbol de cajas. Las cajas mas profundas se colocan como hermanas de
/// la ultima admitida. Acota la recursion del layout y con ella la pila que consume: menos de
/// 700 KiB en el peor caso medido, asi que basta un hilo con 1 MiB.
pub const MAX_BOX_DEPTH: u32 = 150;
/// Colocaciones que admite una pasada, ademas de 64 por caja. A partir de ahi cada caja se queda
/// con una medida que ya tenga, aunque fuera con otro alto. Solo lo alcanzan muchas cajas con
/// `overflow: auto` y altos porcentuales anidadas.
pub const LAYOUT_BUDGET: usize = 20_000;
/// Pistas maximas de una rejilla en cada eje.
pub const MAX_GRID_TRACKS: usize = 10_000;
/// Columnas maximas de una tabla.
pub const MAX_TABLE_COLUMNS: usize = 10_000;
/// `colspan` maximo, como en HTML.
pub const MAX_COLSPAN: usize = 1000;
/// `rowspan` maximo, como en HTML.
pub const MAX_ROWSPAN: usize = 65_534;
/// Columnas maximas de un contenedor multicolumna.
pub const MAX_COLUMNS: usize = 1000;
/// Bytes maximos de texto generado por un elemento de `content`.
pub const MAX_GENERATED: usize = 1 << 16;
/// Longitud maxima de los tramos que se envian a dar forma de una vez.
pub(crate) const MAX_RUN_BYTES: usize = 32 << 10;
/// Resultados de medida guardados por caja y tipo de restriccion.
pub(crate) const CACHE_ENTRIES: usize = 3;
