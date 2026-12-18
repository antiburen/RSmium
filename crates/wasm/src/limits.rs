//! Limites de los modulos, los mismos que fija la API JS de WebAssembly y aplican los navegadores
//! (`WebAssembly JavaScript Interface`, seccion "Implementation-defined Limits"). Lo que la especificacion
//! deja libre (profundidad de bloques, altura de la pila de operandos) se acota aqui para que ninguna
//! entrada dicte cuanta memoria se reserva.

/// Tamano maximo del modulo en bytes.
pub const MAX_MODULE_BYTES: usize = 1 << 30;
/// Tipos definidos (sumando los de todos los grupos recursivos).
pub const MAX_TYPES: u32 = 1_000_000;
/// Funciones definidas e importadas.
pub const MAX_FUNCTIONS: u32 = 1_000_000;
/// Importaciones.
pub const MAX_IMPORTS: u32 = 100_000;
/// Exportaciones.
pub const MAX_EXPORTS: u32 = 100_000;
/// Globales definidas e importadas.
pub const MAX_GLOBALS: u32 = 1_000_000;
/// Etiquetas de excepciones.
pub const MAX_TAGS: u32 = 1_000_000;
/// Segmentos de datos.
pub const MAX_DATA_SEGMENTS: u32 = 100_000;
/// Segmentos de elementos.
pub const MAX_ELEM_SEGMENTS: u32 = 10_000_000;
/// Elementos de un segmento de elementos.
pub const MAX_ELEMS_PER_SEGMENT: u32 = 10_000_000;
/// Tablas.
pub const MAX_TABLES: u32 = 100_000;
/// Memorias.
pub const MAX_MEMORIES: u32 = 100_000;
/// Tamano de tabla (inicial y maximo).
pub const MAX_TABLE_SIZE: u64 = 10_000_000;
/// Paginas de 64 KiB de una memoria de 32 bits (4 GiB).
pub const MAX_MEMORY32_PAGES: u64 = 65_536;
/// Paginas de una memoria de 64 bits (16 GiB, como V8).
pub const MAX_MEMORY64_PAGES: u64 = 262_144;
/// Bytes del cuerpo de una funcion.
pub const MAX_FUNCTION_BYTES: u32 = 7_654_321;
/// Parametros de una funcion.
pub const MAX_PARAMS: u32 = 1_000;
/// Resultados de una funcion.
pub const MAX_RESULTS: u32 = 1_000;
/// Locales de una funcion (sin contar los parametros).
pub const MAX_LOCALS: u32 = 50_000;
/// Campos de una estructura (GC).
pub const MAX_STRUCT_FIELDS: u32 = 10_000;
/// Profundidad de la cadena de supertipos (GC).
pub const MAX_SUBTYPE_DEPTH: u32 = 63;
/// Destinos de un `br_table`.
pub const MAX_BR_TABLE_TARGETS: u32 = 65_520;
/// Bloques anidados en una funcion (la validacion usa una pila explicita, sin recursion).
pub const MAX_BLOCK_DEPTH: usize = 100_000;
/// Altura de la pila de operandos de una funcion.
pub const MAX_OPERAND_STACK: usize = 1_000_000;
/// Tamano de pagina de la memoria lineal.
pub const PAGE_SIZE: u64 = 65_536;
/// Elementos de un `array.new_fixed` (GC), como V8.
pub const MAX_ARRAY_NEW_FIXED: u32 = 10_000;
