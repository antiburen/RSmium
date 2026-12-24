//! Codigos y forma de los mensajes de los service workers por la corriente de almacenamiento
//! (la de IndexedDB y la Cache API, [`rsm_idb::tlv`]): cada mensaje es una lista cuyo primer
//! elemento es su codigo, del rango 300..=399.
//!
//! Del cliente (ventana o service worker) al navegador:
//! - `[REGISTER, req, script, scope|null, tipo, updateViaCache]`
//! - `[GET_REGISTRATION, req, url]`, `[GET_REGISTRATIONS, req]`, `[READY, req]`
//! - `[UNREGISTER, req, scope]`, `[UPDATE, req, registro]`
//! - `[POST, version, datos]`: `ServiceWorker.postMessage`
//! - `[PRELOAD, req, registro, activada|null, valor|null]`: `registration.navigationPreload`; con los
//!   dos `null` solo lee. La respuesta, `[activada, valor]`
//!
//! Solo del service worker: `[SKIP_WAITING, req]`, `[EVENT_DONE, evento, ok]`, `[EVALUATED, ok, fetch]`
//! (tras ejecutar su script principal; `fetch`: si lo escucha), `[CLAIM, req]`, `[MATCH_ALL, req, noControlados, tipo]`,
//! `[CLIENT_GET, req, id]` y `[CLIENT_POST, id, datos]`. `[EXITED]` lo envia el renderer cuando
//! el hilo termina por su cuenta.
//!
//! La respuesta a un evento `fetch`, tambien del service worker: `[FALLBACK, evento]` (no hubo
//! `respondWith`: a la red), `[FAIL, evento]` (error de red) o `[RESPOND, evento, tipo, estado,
//! texto, url, redirigida, cabeceras, conCuerpo, marcas]`, con el cuerpo en `[BODY, evento, bytes]`,
//! solo hasta donde llega su credito, y `[BODY_END, evento, ok]`.
//!
//! Solo de una ventana: `[DELIVERED, cuantos]`, los `MESSAGE` que ya entrego a su pagina; hasta
//! entonces cuentan en el tope de lo que va hacia ella.
//!
//! Del navegador: `[R_OK, req, valor]`, `[R_ERROR, req, nombre, mensaje]`, los avisos `[REG,
//! registro]`, `[STATE, version]`, `[UPDATE_FOUND, id]`, `[CONTROLLER, version, avisar]`,
//! `[CONTROLLER_STATE, version]` (el controlador cambio de estado) y
//! `[MESSAGE, version, datos]` (de un service worker a su cliente); al service worker, `[START,
//! registro, version]` y `[DISPATCH, evento, tipo]`, que en `"message"` lleva ademas el origen
//! (`["client", cliente]` o `["serviceworker", version]`) y los datos, y en `"fetch"` la peticion,
//! `clientId`, `resultingClientId` y si hay precarga de navegacion en camino; la peticion es `[url, metodo, cabeceras, cuerpo, destino,
//! modo, credenciales, cache, redirect, referrer, referrerPolicy]`. `[CREDIT, evento, bytes]` deja
//! mandar otros tantos de su cuerpo; `[ABORT, evento]` dice que quien pidio lo dejo (se aborta su
//! senal) y `[ABORT, evento, ok]`, que la respuesta ya esta decidida y de su cuerpo no se quiere nada.
//!
//! Un registro es `[id, scope, updateViaCache, installing, waiting, active]` y cada uno de los
//! tres ultimos es `null` o una version `[id, script, estado]`. Un cliente es `[id, url, tipo,
//! frameType, conFoco, visible]`. Los datos de un mensaje son el clonado estructurado en bytes.
//!
//! Si un mensaje lleva `MessagePort`, `POST`, `CLIENT_POST`, `MESSAGE` y el `DISPATCH` de `"message"`
//! tienen un elemento mas: los pares (puerto, su otro extremo) de [`ports_bytes`]. El navegador lo
//! cambia por un resguardo mientras el mensaje espera, y por los pares del destino al entregarlo.

use rsm_idb::tlv::Item;

pub const REGISTER: u32 = 300;
pub const GET_REGISTRATION: u32 = 301;
pub const GET_REGISTRATIONS: u32 = 302;
pub const UNREGISTER: u32 = 303;
pub const UPDATE: u32 = 304;
pub const READY: u32 = 305;
pub const POST: u32 = 306;
pub const PRELOAD: u32 = 307;
pub const SKIP_WAITING: u32 = 310;
pub const EVENT_DONE: u32 = 311;
pub const EVALUATED: u32 = 312;
pub const EXITED: u32 = 313;
pub const CLAIM: u32 = 314;
pub const MATCH_ALL: u32 = 315;
pub const CLIENT_GET: u32 = 316;
pub const CLIENT_POST: u32 = 317;
pub const DELIVERED: u32 = 318;
pub const FALLBACK: u32 = 319;
pub const RESPOND: u32 = 320;
pub const BODY: u32 = 321;
pub const BODY_END: u32 = 322;
pub const FAIL: u32 = 323;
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
pub const CREDIT: u32 = 372;
pub const ABORT: u32 = 373;

/// La cabecera de una precarga de navegacion, con el valor de su registro.
pub const PRELOAD_HEADER: &str = "service-worker-navigation-preload";
/// Longitud maxima de una URL de script, de ambito o de cliente (la de Chrome, 2 MiB).
pub const MAX_URL: usize = 2 << 20;
/// Bytes de los datos de un mensaje (los de los workers).
pub const MAX_MESSAGE: usize = 64 << 20;
/// Puertos que puede llevar un mensaje (los de los mensajes entre ventanas).
pub const MAX_PORTS: usize = 64;
/// Longitud maxima de un identificador de cliente.
pub const MAX_CLIENT_ID: usize = 64;
/// Bytes de un mensaje con cuerpo de una respuesta.
pub const MAX_BODY_CHUNK: usize = 256 << 10;
/// Cabeceras de una respuesta, y unidades de cada nombre y cada valor.
pub const MAX_HEADERS: usize = 1024;
pub const MAX_HEADER: usize = 64 << 10;

/// El codigo es el de la respuesta a un evento `fetch` o la de su cuerpo.
pub fn is_answer(code: u32) -> bool {
    matches!(code, FALLBACK | RESPOND | BODY | BODY_END | FAIL)
}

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

/// Los pares de puertos de un mensaje, en bytes.
pub fn ports_bytes(ports: &[(u64, u64)]) -> Vec<u8> {
    ports.iter().flat_map(|&(id, peer)| [id.to_le_bytes(), peer.to_le_bytes()]).flatten().collect()
}

/// Los pares de [`ports_bytes`]. `None`: no lo son, o son demasiados.
pub fn ports_of(b: &[u8]) -> Option<Vec<(u64, u64)>> {
    let (words, rest) = b.as_chunks::<8>();
    let (pairs, odd) = words.as_chunks::<2>();
    (rest.is_empty() && odd.is_empty() && pairs.len() <= MAX_PORTS)
        .then(|| pairs.iter().map(|p| (u64::from_le_bytes(p[0]), u64::from_le_bytes(p[1]))).collect())
}

/// Lo que puede seguir a los datos: los puertos.
fn ports_ok(l: &[Item], at: usize) -> bool {
    l.len() == at || l.len() == at + 1 && matches!(&l[at], Item::Bytes(b) if !b.is_empty() && b.len() <= 16 * MAX_PORTS)
}

/// Identificador de cliente.
fn id_ok(it: &Item) -> bool {
    it.as_str().is_some_and(|s| !s.is_empty() && s.len() <= MAX_CLIENT_ID)
}

/// Cadena de como mucho `max` unidades.
fn short(it: &Item, max: usize) -> bool {
    it.as_str().is_some_and(|s| s.len() <= max)
}

/// Lista de cabeceras `[nombre, valor]` dentro de los topes.
fn headers_ok(it: &Item) -> bool {
    let pair = |h: &Item| h.list().is_some_and(|h| h.len() == 2 && h.iter().all(|x| short(x, MAX_HEADER)));
    it.list().is_some_and(|l| l.len() <= MAX_HEADERS && l.iter().all(pair))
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
        PRELOAD => {
            let set = |it: &Item| it.is_nullish() || it.bool().is_some();
            l.len() == 5 && req() && l[2].uint().is_some() && set(&l[3]) && (l[4].is_nullish() || short(&l[4], MAX_HEADER))
        }
        UPDATE => l.len() == 3 && req() && l[2].uint().is_some(),
        EVENT_DONE => l.len() == 3 && l[1].uint().is_some() && l[2].bool().is_some(),
        EVALUATED => l.len() == 3 && l[1].bool().is_some() && l[2].bool().is_some(),
        FALLBACK | FAIL => l.len() == 2 && l[1].uint().is_some(),
        RESPOND => {
            l.len() == 10
                && l[1].uint().is_some()
                && short(&l[2], 16)
                && l[3].uint().is_some()
                && short(&l[4], MAX_HEADER)
                && short(&l[5], MAX_URL)
                && l[6].bool().is_some()
                && headers_ok(&l[7])
                && l[8].bool().is_some()
                && short(&l[9], MAX_HEADER)
        }
        BODY => l.len() == 3 && l[1].uint().is_some() && matches!(&l[2], Item::Bytes(b) if !b.is_empty() && b.len() <= MAX_BODY_CHUNK),
        BODY_END => l.len() == 3 && l[1].uint().is_some() && l[2].bool().is_some(),
        EXITED => l.len() == 1,
        CLAIM => l.len() == 2 && req(),
        MATCH_ALL => l.len() == 4 && req() && l[2].bool().is_some() && matches!(text(&l[3]).as_deref(), Some("window" | "worker" | "sharedworker" | "all")),
        CLIENT_GET => l.len() == 3 && req() && id_ok(&l[2]),
        CLIENT_POST => ports_ok(l, 3) && id_ok(&l[1]) && data_ok(&l[2]),
        POST => ports_ok(l, 3) && l[1].uint().is_some() && data_ok(&l[2]),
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
