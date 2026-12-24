//! Mensajes entre el navegador y los renderers.
//!
//! Formato: `u16` de version ([`PROTOCOL_VERSION`]) seguido de una variante de [`ToRenderer`]
//! o [`ToBrowser`] (etiqueta `u16` y campos en orden, little-endian, longitudes `u32`).
//! Decodificar valida todo: longitudes contra los bytes presentes y contra [`limits`],
//! UTF-8, etiquetas, booleanos, numeros finitos, bytes sobrantes y limites semanticos.
//! El renderer es hostil: que un mensaje se decodifique no lo hace legitimo; el navegador
//! comprueba ademas que la pagina, el documento y la peticion le pertenecen.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod autofill;
pub mod capture;
pub mod captureproc;
pub mod credentials;
pub mod devices;
pub mod gpu;
pub mod media;
pub mod msg;
pub mod types;
pub mod wire;

pub use msg::{ToBrowser, ToRenderer};
pub use types::*;
pub use wire::{Bytes, DecodeError};

/// Version del protocolo; ambos extremos deben coincidir.
pub const PROTOCOL_VERSION: u16 = 72;

/// Codigo de salida de un renderer al que llego del navegador un mensaje que no puede leer: esta
/// base mas la etiqueta del mensaje (0 si no se llega a leer). Ver
/// [`ToRenderer::unreadable_exit`].
pub const EXIT_UNREADABLE: u32 = 0x0001_0000;

/// Limites semanticos de los mensajes.
pub mod limits {
    /// `connect-src` que el renderer manda con una peticion: politicas, fuentes por politica y
    /// longitud de cada fuente. Lo que pase de ahi el renderer lo acota antes (menos fuentes es
    /// mas estricto).
    pub const MAX_CSP_LISTS: usize = 8;
    pub const MAX_CSP_SOURCES: usize = 64;
    pub const MAX_CSP_SOURCE: usize = 256;
    /// Escrituras de cookies y almacenamiento que el navegador acepta aun de un documento recien
    /// retirado (las de sus oyentes de `pagehide` y `unload` y las que tenia en cola).
    pub const MAX_RETIRED_WRITES: usize = 256;
    /// Mensaje maximo del renderer al navegador.
    pub const MAX_TO_BROWSER: usize = 8 << 20;
    /// Mensaje maximo del navegador al renderer (las fuentes van en memoria compartida).
    pub const MAX_TO_RENDERER: usize = 8 << 20;
    /// Tamano maximo de un archivo de fuente compartido.
    pub const MAX_FONT_BYTES: u64 = 256 << 20;
    pub const MAX_URL: usize = 2 << 20;
    pub const MAX_TITLE: usize = 4096;
    pub const MAX_HEADERS: usize = 128;
    /// Marcas de [`crate::ResourceTiming`].
    pub const TIMING_MARKS: usize = 11;
    /// Lo de las cabeceras que va con ellas: el tipo abreviado, la codificacion del cuerpo y las
    /// metricas de `Server-Timing`.
    pub const MAX_BODY_TYPE: usize = 128;
    pub const MAX_BODY_CODING: usize = 16;
    pub const MAX_SERVER_TIMING: usize = 8192;
    /// Redirecciones que puede haber seguido la peticion de un documento.
    pub const MAX_REDIRECTS: u32 = 20;
    /// Historial de sesion: un estado serializado, una clave o identificador de entrada y las
    /// entradas que ve un documento.
    pub const MAX_HISTORY_STATE: usize = 1 << 20;
    pub const MAX_HISTORY_KEY: usize = 36;
    pub const MAX_HISTORY_ENTRIES: usize = 200;
    /// Formularios de un documento que se guardan: controles, bytes de un valor y de todos.
    pub const MAX_FORM_CONTROLS: usize = 512;
    pub const MAX_FORM_VALUE: usize = 64 << 10;
    pub const MAX_FORM_STATE: usize = 256 << 10;
    /// Tiempo maximo de una peticion en Resource Timing (decimas de ms): una hora.
    pub const MAX_TIMING: u32 = 36_000_000;
    pub const MAX_HEADER_NAME: usize = 256;
    pub const MAX_HEADER_VALUE: usize = 8192;
    /// Politica `Content-Security-Policy` de un `<meta>`.
    pub const MAX_META_CSP: usize = 64 << 10;
    /// Cuerpo de una peticion que va dentro de su mensaje; uno mayor llega detras, en trozos.
    pub const MAX_INLINE_BODY: usize = 1 << 20;
    /// Cuerpo mas grande que puede enviar una pagina (el de un `Blob`).
    pub const MAX_UPLOAD_BODY: u64 = 256 << 20;
    /// Trozos de una subida que el navegador admite por delante de los recibidos.
    pub const UPLOAD_WINDOW: u64 = 4 << 20;
    /// Archivos de una eleccion (`<input type=file>`), y los que van en cada `FileChosen`.
    pub const MAX_CHOSEN_FILES: usize = 20_000;
    pub const MAX_CHOSEN_BATCH: usize = 1000;
    /// Nombre de un archivo, o su ruta desde la carpeta elegida, en bytes.
    pub const MAX_FILE_NAME: usize = 1024;
    /// El atributo `accept` que llega con `FileChoose`.
    pub const MAX_ACCEPT: usize = 4096;
    pub const MAX_DATA_CHUNK: usize = 1 << 20;
    pub const MAX_DAMAGE_RECTS: usize = 64;
    pub const MAX_FAVICON_SIDE: u32 = 256;
    pub const MAX_DIALOG_TEXT: usize = 64 << 10;
    pub const MAX_CONSOLE_TEXT: usize = 64 << 10;
    /// Texto y HTML de un contenido del portapapeles, sumados.
    pub const MAX_CLIPBOARD_TEXT: usize = 4 << 20;
    /// Pixeles (BGRA) de una imagen del portapapeles; viajan en trozos de `MAX_CLIPBOARD_CHUNK`.
    pub const MAX_CLIPBOARD_PIXELS: usize = 64 << 20;
    pub const MAX_CLIPBOARD_CHUNK: usize = 4 << 20;
    /// Lado maximo de esa imagen.
    pub const MAX_CLIPBOARD_SIDE: u32 = 16_384;
    pub const MAX_COOKIE_LINE: usize = 8192;
    pub const MAX_COOKIE_STRING: usize = 1 << 20;
    pub const MAX_STORAGE_ITEM: usize = 5 << 20;
    pub const MAX_FIND_TEXT: usize = 1024;
    /// Codigo de una orden `js` del modo de prueba.
    pub const MAX_TEST_CODE: usize = 64 << 10;
    /// Texto de una entrada. Una composicion de Windows llega a 8192 unidades UTF-16 (dictado), que
    /// son hasta 24576 bytes.
    pub const MAX_INPUT_TEXT: usize = 32 << 10;
    pub const MAX_FONT_FILES: u32 = 8192;
    /// Cambios de hora de la zona del usuario que se envian al renderer.
    pub const MAX_TIME_CHANGES: usize = 1024;
    /// Longitud de una URL de la lista de enlaces visitados; las mas largas no se envian.
    pub const MAX_VISITED_URL: usize = 2048;

    /// Marcos de un documento y profundidad del arbol de marcos de una pestana.
    pub const MAX_FRAMES_PER_DOCUMENT: usize = 256;
    pub const MAX_FRAME_DEPTH: u32 = 12;
    /// Zonas que tapan un marco; si hay mas, el renderer las une.
    pub const MAX_FRAME_COVERS: usize = 32;
    pub const MAX_FRAME_NAME: usize = 1024;
    /// Nombre de un `SharedWorker`.
    pub const MAX_WORKER_NAME: usize = 64 << 10;
    /// `name` con que se crea un marco (su `window.name`): los reproductores incrustados pasan
    /// en el su configuracion. Por encima de [`MAX_FRAME_NAME`] no sirve de destino.
    pub const MAX_WINDOW_NAME: usize = 64 << 10;
    /// `marginwidth` y `marginheight` de un marco, en px CSS.
    pub const MAX_FRAME_MARGIN: u32 = 10_000;
    /// Bytes del atributo `allow` de un marco.
    pub const MAX_FRAME_ALLOW: usize = 4096;
    /// Origen serializado.
    pub const MAX_ORIGIN: usize = 2048;
    /// Bytes del atributo `srcdoc`.
    pub const MAX_SRCDOC: usize = 4 << 20;
    /// Trozo de un mensaje de ventana, puerto, `BroadcastChannel` o WebSocket que viaja en un
    /// mensaje del protocolo.
    pub const MAX_MESSAGE: usize = 4 << 20;
    /// Bytes de un `postMessage` entre ventanas o puertos, ya serializado: el mismo tope que entre
    /// workers. El que supera [`MAX_MESSAGE`] va en trozos (`MessagePart`).
    pub const MAX_WINDOW_MESSAGE: usize = 128 << 20;
    /// Bytes del script de un `SharedWorker` `blob:`, como los de un script de red. El que supera
    /// [`MAX_MESSAGE`] va en trozos, como un mensaje de ventana.
    pub const MAX_WORKER_SOURCE: usize = 64 << 20;
    /// Control de flujo de esos mensajes: mientras un renderer tenga mandados sin que el navegador
    /// los haya sacado de su cola tantos bytes o tantos mensajes, los siguientes esperan en el.
    pub const MESSAGE_WINDOW_BYTES: usize = 16 << 20;
    pub const MESSAGE_WINDOW_COUNT: usize = 1024;
    /// Lo que cuenta cada mensaje en esa ventana, ademas de sus bytes.
    pub const MESSAGE_COST: usize = 128;
    /// Puertos que puede llevar.
    pub const MAX_MESSAGE_PORTS: usize = 64;
    /// Mensaje de WebGL entre renderer, navegador y proceso de GPU (ver `rsm_webgl::gl::remote`).
    pub const MAX_GL_MESSAGE: usize = 4 << 20;
    /// Trozo de la corriente de IndexedDB (ver `rsm_idb::tlv`) en un mensaje.
    pub const MAX_IDB_CHUNK: usize = 4 << 20;
    /// Trozo maximo de la corriente de Cache Storage.
    pub const MAX_CACHE_CHUNK: usize = 4 << 20;
    /// Trozo de la corriente de los service workers (igual que el de Cache Storage).
    pub const MAX_SW_CHUNK: usize = 4 << 20;
    /// Bytes de un mensaje de WebSocket que recibe la pagina; entre el navegador y el renderer va
    /// en trozos de [`MAX_MESSAGE`] (`WsPart`).
    pub const MAX_WS_MESSAGE: usize = 128 << 20;
    /// Envios anunciados (`BodyLater`) sin sus datos como mucho por proceso. Cada uno son dos
    /// mensajes: con los de la ventana quedan por debajo de los que el navegador deja sin atender
    /// a un renderer antes de darlo por inundacion (4 096).
    pub const MAX_ANNOUNCED: usize = 1 << 10;
    /// Bytes de un mensaje de WebSocket que envia la pagina: lo que puede tener pendiente
    /// (`bufferedAmount`), para que ninguno que se admita se quede sin mandar.
    pub const MAX_WS_SEND: usize = 8 << 20;
    /// Bytes del motivo de un cierre de WebSocket: lo que cabe en una trama de control.
    pub const MAX_WS_REASON: usize = 123;
    /// Subprotocolos que puede pedir una conexion.
    pub const MAX_WS_PROTOCOLS: usize = 32;
    /// Bytes del nombre de un `BroadcastChannel` o de un lock de Web Locks.
    pub const MAX_COORD_NAME: usize = 1024;
    /// `BroadcastChannel` abiertos de un documento o worker (y destinos de un mensaje).
    pub const MAX_CLIENT_CHANNELS: usize = 1000;
    /// Entradas de cada lista de `navigator.locks.query()`.
    pub const MAX_LOCK_SNAPSHOT: usize = 4096;
    /// Bytes del `clientId` de Web Locks.
    pub const MAX_CLIENT_ID: usize = 64;

    pub const MIN_SCALE: f32 = 0.5;
    pub const MAX_SCALE: f32 = 8.0;
    pub const MIN_ZOOM: f32 = 0.25;
    pub const MAX_ZOOM: f32 = 5.0;
}

#[cfg(test)]
mod tests;
