//! Codigos y forma de los mensajes de los service workers por la corriente de almacenamiento
//! (la de IndexedDB y la Cache API, [`rsm_idb::tlv`]): cada mensaje es una lista cuyo primer
//! elemento es su codigo, del rango 300..=399.
//!
//! Del cliente (ventana o service worker) al navegador:
//! - `[REGISTER, req, script, scope|null, tipo, updateViaCache]`
//! - `[GET_REGISTRATION, req, url]`, `[GET_REGISTRATIONS, req]`, `[READY, req]`
//! - `[UNREGISTER, req, scope]`, `[UPDATE, req, registro]`
//! - `[POST, version, datos]`: `ServiceWorker.postMessage`
//!
//! Solo del service worker: `[SKIP_WAITING, req]`, `[EVENT_DONE, evento, ok]`, `[EVALUATED, ok]`
//! (tras ejecutar su script principal), `[CLAIM, req]`, `[MATCH_ALL, req, noControlados, tipo]`,
//! `[CLIENT_GET, req, id]` y `[CLIENT_POST, id, datos]`. `[EXITED]` lo envia el renderer cuando
//! el hilo termina por su cuenta.
//!
//! Solo de una ventana: `[DELIVERED, cuantos]`, los `MESSAGE` que ya entrego a su pagina; hasta
//! entonces cuentan en el tope de lo que va hacia ella.
//!
//! Del navegador: `[R_OK, req, valor]`, `[R_ERROR, req, nombre, mensaje]`, los avisos `[REG,
//! registro]`, `[STATE, version]`, `[UPDATE_FOUND, id]`, `[CONTROLLER, version, avisar]`,
//! `[CONTROLLER_STATE, version]` (el controlador cambio de estado) y
//! `[MESSAGE, version, datos]` (de un service worker a su cliente); al service worker, `[START,
//! registro, version]` y `[DISPATCH, evento, tipo]`, que en `"message"` lleva ademas el origen
//! (`["client", cliente]` o `["serviceworker", version]`) y los datos.
//!
//! Un registro es `[id, scope, updateViaCache, installing, waiting, active]` y cada uno de los
//! tres ultimos es `null` o una version `[id, script, estado]`. Un cliente es `[id, url, tipo,
//! frameType, conFoco, visible]`. Los datos de un mensaje son el clonado estructurado en bytes.

use rsm_idb::tlv::Item;

pub const REGISTER: u32 = 300;
pub const GET_REGISTRATION: u32 = 301;
pub const GET_REGISTRATIONS: u32 = 302;
pub const UNREGISTER: u32 = 303;
pub const UPDATE: u32 = 304;
pub const READY: u32 = 305;
pub const POST: u32 = 306;
pub const SKIP_WAITING: u32 = 310;
pub const EVENT_DONE: u32 = 311;
pub const EVALUATED: u32 = 312;
pub const EXITED: u32 = 313;
pub const CLAIM: u32 = 314;
pub const MATCH_ALL: u32 = 315;
pub const CLIENT_GET: u32 = 316;
pub const CLIENT_POST: u32 = 317;
pub const DELIVERED: u32 = 318;
pub const R_OK: u32 = 350;
pub const R_ERROR: u32 = 351;
pub const REG: u32 = 360;
pub const STATE: u32 = 361;
pub const UPDATE_FOUND: u32 = 362;
pub const CONTROLLER: u32 = 363;
pub const MESSAGE: u32 = 364;
pub const CONTROLLER_STATE: u32 = 365;
pub const START: u32 = 370;
pub const DISPATCH: u32 = 371;

/// Longitud maxima de una URL de script, de ambito o de cliente (la de Chrome, 2 MiB).
pub const MAX_URL: usize = 2 << 20;
/// Bytes de los datos de un mensaje (los de los workers).
pub const MAX_MESSAGE: usize = 64 << 20;
/// Longitud maxima de un identificador de cliente.
pub const MAX_CLIENT_ID: usize = 64;

/// El codigo es de los service workers.
pub fn is_sw(code: u32) -> bool {
    (300..400).contains(&code)
}

/// Codigo de un mensaje.
pub fn code(it: &Item) -> Option<u32> {
    it.list()?.first()?.u32()
}

/// Cadena de un elemento.
pub fn text(it: &Item) -> Option<String> {
    it.as_str().map(String::from_utf16_lossy)
}

/// Cadena no vacia de como mucho [`MAX_URL`] unidades.
fn url_ok(it: &Item) -> bool {
    it.as_str().is_some_and(|s| !s.is_empty() && s.len() <= MAX_URL)
}

/// Datos de un mensaje: bytes de como mucho [`MAX_MESSAGE`].
fn data_ok(it: &Item) -> bool {
    matches!(it, Item::Bytes(b) if b.len() <= MAX_MESSAGE)
}

/// Identificador de cliente.
fn id_ok(it: &Item) -> bool {
    it.as_str().is_some_and(|s| !s.is_empty() && s.len() <= MAX_CLIENT_ID)
}

/// Forma de un mensaje del renderer al navegador: codigo conocido, numero de elementos, tipos y
/// tamanos. El renderer lo comprueba antes de enviar; para el navegador, fallar es una violacion.
pub fn check(it: &Item) -> Result<(), &'static str> {
    let l = it.list().ok_or("no es una lista")?;
    let c = l.first().and_then(Item::u32).ok_or("sin codigo")?;
    let req = || l.get(1).and_then(Item::u32).is_some();
    let ok = match c {
        REGISTER => {
            l.len() == 6
                && req()
                && url_ok(&l[2])
                && (l[3].is_nullish() || url_ok(&l[3]))
                && matches!(text(&l[4]).as_deref(), Some("classic" | "module"))
                && matches!(text(&l[5]).as_deref(), Some("imports" | "all" | "none"))
        }
        GET_REGISTRATION => l.len() == 3 && req() && url_ok(&l[2]),
        GET_REGISTRATIONS | READY | SKIP_WAITING => l.len() == 2 && req(),
        UNREGISTER => l.len() == 3 && req() && url_ok(&l[2]),
        UPDATE => l.len() == 3 && req() && l[2].uint().is_some(),
        EVENT_DONE => l.len() == 3 && l[1].uint().is_some() && l[2].bool().is_some(),
        EVALUATED => l.len() == 2 && l[1].bool().is_some(),
        EXITED => l.len() == 1,
        CLAIM => l.len() == 2 && req(),
        MATCH_ALL => l.len() == 4 && req() && l[2].bool().is_some() && matches!(text(&l[3]).as_deref(), Some("window" | "worker" | "sharedworker" | "all")),
        CLIENT_GET => l.len() == 3 && req() && id_ok(&l[2]),
        CLIENT_POST => l.len() == 3 && id_ok(&l[1]) && data_ok(&l[2]),
        POST => l.len() == 3 && l[1].uint().is_some() && data_ok(&l[2]),
        DELIVERED => l.len() == 2 && l[1].uint().is_some(),
        _ => return Err("codigo desconocido"),
    };
    if ok { Ok(()) } else { Err("mensaje mal formado") }
}

pub(crate) fn n(x: impl Into<f64>) -> Item {
    Item::Num(x.into())
}

/// Respuesta correcta a la peticion `req`.
pub fn ok(req: u32, value: Item) -> Item {
    Item::List(vec![n(R_OK), n(req), value])
}

/// Respuesta de error: `name` es el de la excepcion (`TypeError` o el de un `DOMException`).
pub fn error(req: u32, name: &str, message: &str) -> Item {
    Item::List(vec![n(R_ERROR), n(req), Item::str(name), Item::str(message)])
}
