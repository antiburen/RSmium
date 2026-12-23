//! Presupuestos y limites frente a contenido hostil. Superarlos degrada la pagina, nunca aborta.

/// Bytes de documento que se analizan; el resto se ignora.
pub const MAX_DOCUMENT: usize = 64 << 20;
/// Tiempo en total de los oyentes de `pagehide`, `visibilitychange` y `unload` de un documento
/// que se va (el mismo plazo que da Chrome a `unload`).
pub const UNLOAD_BUDGET: std::time::Duration = std::time::Duration::from_millis(500);
/// Bytes que se guardan para volver a empezar si cambia la codificacion.
pub const MAX_RESTART_BYTES: usize = 8 << 20;
/// Bytes de texto plano que se muestran.
pub const MAX_PLAIN_TEXT: usize = 8 << 20;
/// Hojas de estilo por documento, contando las importadas.
pub const MAX_SHEETS: usize = 512;
/// `<link rel=stylesheet>` de arboles de sombra por documento.
pub const MAX_SCOPED_SHEETS: usize = 4096;
/// Bytes de una hoja de estilo.
pub const MAX_SHEET: usize = 16 << 20;
/// Profundidad de `@import`.
pub const MAX_IMPORT_DEPTH: usize = 8;
/// Subrecursos en curso a la vez; los demas esperan su turno sin enviarse. Por debajo de lo que el
/// navegador admite por pagina (256), con margen para lo que aun no ha dado por acabado; la red
/// reparte ademas sus hilos entre pestanas.
pub const MAX_FETCHES: usize = 192;
/// Peticiones adelantadas por el analisis especulativo, y bytes que pueden guardar entre todas.
/// Hay paginas con mas de cien scripts seguidos: los que no se adelanten se piden despues de uno
/// en uno. La red los pone en cola (6 conexiones por host, o las corrientes que admita HTTP/2).
pub const MAX_PRELOADS: usize = 256;
pub const MAX_PRELOAD_BYTES: usize = 32 << 20;
/// Imagenes distintas por documento.
pub const MAX_IMAGES: usize = 8192;
/// Bytes codificados de una imagen.
pub const MAX_IMAGE_BYTES: usize = 64 << 20;
/// Bytes codificados de todas las imagenes de la pagina.
pub const IMAGE_DATA_BUDGET: usize = 192 << 20;
/// Bytes de pixeles decodificados de la pagina. Se descartan primero las que no se ven.
pub const IMAGE_PIXEL_BUDGET: usize = 96 << 20;
/// Pixeles que se conservan de imagenes que ya no se ven, para no rehacerlos al volver.
pub const IMAGE_IDLE_BUDGET: usize = 16 << 20;
/// Memoria de la lista grabada para el compositor a partir de la cual abarca menos pantallas.
pub const LIST_BUDGET: usize = 6 << 20;
/// Bytes de un documento SVG.
pub const MAX_SVG_BYTES: usize = 4 << 20;
/// Ordenes de dibujo por SVG.
pub const MAX_SVG_ITEMS: usize = 50_000;
/// Animaciones de imagen que corren a la vez.
pub const MAX_PLAYERS: usize = 8;
/// Fuentes web por documento.
pub const MAX_WEB_FONTS: usize = 128;
/// Caras que pueden crear los scripts con `new FontFace(...)`.
pub const MAX_SCRIPT_FONT_FACES: usize = 128;
/// Bytes descargados de una fuente web.
pub const MAX_FONT_BYTES: usize = 16 << 20;
/// Bytes de todas las fuentes web de la pagina, ya descomprimidas.
pub const FONT_BUDGET: usize = 64 << 20;
/// Campos de texto, formularios, busqueda y copia (en `rsm-editing`).
pub use rsm_editing::limits::{MAX_CARET_UNITS, MAX_COPY, MAX_FIELD, MAX_FORM_BODY, MAX_MATCHES, MAX_UNDO};
/// Bytes de texto mas HTML de una escritura o lectura del portapapeles (el del protocolo).
pub const MAX_CLIPBOARD_TEXT: usize = 4 << 20;
/// Bytes BGRA de una imagen del portapapeles (16 millones de pixeles) y lado maximo.
pub const MAX_CLIPBOARD_PIXELS: usize = 64 << 20;
pub const MAX_CLIPBOARD_SIDE: u32 = 16_384;
/// Escrituras y lecturas del portapapeles sin entregar al anfitrion.
pub const MAX_CLIPBOARD_OPS: usize = 128;
/// Capas de fondo por caja.
pub const MAX_LAYERS: usize = 32;
/// Copias de una imagen de fondo que se dibujan una a una.
pub const MAX_TILES: usize = 4096;
/// Animaciones y transiciones en curso (en `rsm-anim`).
pub use rsm_anim::limits::MAX_ANIMATIONS;
/// Enlaces visitados que se recuerdan.
pub const MAX_VISITED: usize = 10_000;
/// Longitud de una URL que se envia al anfitrion.
pub const MAX_URL: usize = 2 << 20;
/// Bytes de un script o de otra respuesta que se retiene entera para comprobar `integrity`.
pub const MAX_SCRIPT: usize = 64 << 20;
/// Elementos de un subarbol insertado por un script que se revisan en busca de recursos.
pub const MAX_INSERTED: usize = 200_000;
/// Marcos (`<iframe>`) con contenido por documento; los demas se quedan vacios.
pub const MAX_FRAMES: usize = 256;
/// Bytes de un mensaje entre ventanas (`postMessage`), ya serializado.
pub const MAX_MESSAGE: usize = rsm_webapi::limits::MAX_WINDOW_MESSAGE;
/// Bytes del atributo `srcdoc` de un marco.
pub const MAX_SRCDOC: usize = 4 << 20;
/// Nodos que recorre `Range.getClientRects()`.
pub const MAX_RANGE_RECT_NODES: usize = 100_000;
/// Bytes del `name` con que se crea un marco (`limits::MAX_WINDOW_NAME` del protocolo).
pub const MAX_WINDOW_NAME: usize = 64 << 10;
