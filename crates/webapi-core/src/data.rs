//! Datos: `Blob`, `File`, `FileReader`, `FormData`, `URL`, `URLSearchParams`,
//! `TextEncoder`, `TextDecoder`, los flujos que alimenta el anfitrion, `localStorage` y
//! `sessionStorage`.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::exc::dom_err;
use crate::host::{StorageError, StorageKind};
use crate::limits::MAX_BLOB_BYTES;
use crate::obj::ObjData;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_url::{Url, UrlSearchParams};
use rsm_webapi_host::files::{BlobBytes, Piece};
use std::rc::Rc;
use std::sync::Arc;

// ---- Blob y File ----

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct BlobData {
    pub bytes: BlobBytes,
    pub ty: String,
    /// `Some` para `File`: (nombre, ultima modificacion).
    pub file: Option<(String, f64)>,
    /// `webkitRelativePath`: solo en lo elegido con `webkitdirectory`.
    pub path: Option<Arc<str>>,
}

impl BlobData {
    /// Lo que envia un campo de archivo sin nada elegido.
    pub(crate) fn no_file() -> BlobData {
        BlobData { bytes: BlobBytes::default(), ty: "application/octet-stream".into(), file: Some((String::new(), 0.0)), path: None }
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn blob_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<BlobData> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Blob(b)) => Some((**b).clone()),
        _ => None,
    }
}
#[doc(hidden)] // interno de rsm-webapi
pub fn new_blob(cx: &Cx, rt: &mut Runtime, b: BlobData) -> HostResult {
    hold_blob(cx, rt, &b.bytes)?;
    let class = if b.file.is_some() { "File" } else { "Blob" };
    let c = cx.c().get(class);
    cx.new_obj(rt, c, ObjData::Blob(Box::new(b)))
}

/// En un worker cuentan en su fondo, los tenga quien los tenga (un `blob:` los sujeta sin el objeto).
fn hold_blob(cx: &Cx, rt: &mut Runtime, bytes: &BlobBytes) -> Res<()> {
    // Lo que esta en disco no ocupa memoria.
    let size = bytes.resident();
    match bytes {
        BlobBytes::Mem(m) => {
            let weak = Arc::downgrade(m);
            crate::worker::hold(cx, rt, Arc::as_ptr(m).cast::<u8>() as usize, size, move || weak.strong_count() > 0)
        }
        BlobBytes::Pieces(p) => {
            let weak = Arc::downgrade(p);
            crate::worker::hold(cx, rt, Arc::as_ptr(p).cast::<u8>() as usize, size, move || weak.strong_count() > 0)
        }
    }
}

/// Un `BufferSource` sin `[AllowShared]`: `TypeError` si `v` es un SharedArrayBuffer o una vista sobre
/// uno (en lugar de tratarlo como otra cosa: cadena, objeto o nada).
pub fn reject_shared(cx: &Cx, rt: &mut Runtime, v: Value, what: &str) -> Res<()> {
    if rt.is_shared_source(v) {
        return Err(cx.type_error(rt, &format!("{what}: The provided value must not be shared.")));
    }
    Ok(())
}

/// Bytes de una parte de `Blob` que es un `BufferSource` o un `Blob` (lo demas es texto).
pub(crate) fn bytes_of(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<Option<Vec<Piece>>> {
    reject_shared(cx, rt, v, "Failed to construct 'Blob'")?;
    if let Some(b) = rt.buffer_bytes(v) {
        return Ok(Some(vec![Piece::Mem(b.into())]));
    }
    if let Some(b) = blob_of(cx, rt, v) {
        // Lo que esta en disco sigue en disco: aqui no se lee nada.
        return Ok(Some(b.bytes.pieces()));
    }
    Ok(None)
}

fn normalize_type(t: &str) -> String {
    if t.chars().any(|c| !(' '..='~').contains(&c)) { String::new() } else { t.to_ascii_lowercase() }
}

fn blob_parts(cx: &Cx, rt: &mut Runtime, parts: Value, native_endings: bool) -> Res<BlobBytes> {
    // Lo que va en memoria se junta; los rangos de archivo quedan en su sitio.
    let (mut pieces, mut out, mut held) = (Vec::new(), Vec::new(), 0usize);
    if parts.is_undefined() {
        return Ok(BlobBytes::default());
    }
    let items = list_from(cx, rt, parts, 1 << 20)?;
    for it in items {
        match bytes_of(cx, rt, it)? {
            Some(b) => {
                for p in b {
                    match p {
                        Piece::Mem(m) => out.extend_from_slice(&m),
                        file => {
                            held += out.len();
                            pieces.push(Piece::Mem(std::mem::take(&mut out).into()));
                            pieces.push(file);
                        }
                    }
                }
            }
            None => {
                let s = to_str(cx, rt, it)?;
                let s = if native_endings { s.replace("\r\n", "\n").replace('\r', "\n").replace('\n', "\r\n") } else { s };
                out.extend_from_slice(s.as_bytes());
            }
        }
        if held + out.len() > MAX_BLOB_BYTES || pieces.len() > 1 << 20 {
            return Err(dom_err(cx, rt, "QuotaExceededError", "Blob too large."));
        }
    }
    if pieces.is_empty() {
        return Ok(out.into());
    }
    pieces.push(Piece::Mem(out.into()));
    Ok(BlobBytes::from_pieces(pieces))
}

fn this_blob(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<BlobData> {
    match blob_of(cx, rt, call.this) {
        Some(b) => Ok(b),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

/// Promesa ya resuelta (o rechazada).
#[doc(hidden)] // interno de rsm-webapi
pub fn resolved(cx: &Cx, rt: &mut Runtime, r: Res<Value>) -> HostResult {
    let p = rt.create_promise();
    match r {
        Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e))?,
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e))?,
    }
    Ok(p)
}
/// El error de un archivo elegido que ya no se puede leer.
pub fn not_readable(cx: &Cx, rt: &mut Runtime) -> Value {
    dom_err(
        cx,
        rt,
        "NotReadableError",
        "The requested file could not be read, typically due to permission problems that have occurred after a reference to a file was acquired.",
    )
}

/// Una promesa con lo que `make` saca de los bytes de un `Blob`, leidos antes si estan en disco.
fn bytes_promise(cx: &Cx, rt: &mut Runtime, b: Res<BlobData>, make: fn(&Cx, &mut Runtime, &[u8]) -> Res<Value>) -> HostResult {
    match b {
        Ok(b) => match b.bytes.mem() {
            Some(m) => {
                let r = make(cx, rt, m);
                resolved(cx, rt, r)
            }
            None => read_promise(cx, rt, b.bytes, make),
        },
        Err(e) => resolved(cx, rt, Err(e)),
    }
}

/// Una promesa con lo que `make` saca de `bytes` cuando se hayan leido.
#[doc(hidden)] // interno de rsm-webapi
pub fn read_promise(cx: &Cx, rt: &mut Runtime, bytes: BlobBytes, make: impl FnOnce(&Cx, &mut Runtime, &[u8]) -> Res<Value> + 'static) -> HostResult {
    let p = rt.create_promise();
    let promise = rt.root(p);
    crate::files::read(
        cx,
        rt,
        bytes,
        Box::new(move |cx, rt, bytes| {
            let r = match bytes {
                Some(b) => make(cx, rt, &b),
                None => Err(not_readable(cx, rt)),
            };
            let p = promise.get(rt);
            match r {
                Ok(v) => rt.fulfill_promise(p, v).map_err(|e| cx.jerr(e)),
                Err(e) if cx.is_term(e) => Err(e),
                Err(e) => rt.reject_promise_with(p, e).map_err(|e| cx.jerr(e)),
            }
        }),
    )?;
    Ok(p)
}

/// Pone `bytes` en el flujo `s` y lo cierra, cuando se hayan leido.
#[doc(hidden)] // interno de rsm-webapi
pub fn fill_stream(cx: &Cx, rt: &mut Runtime, s: Value, bytes: BlobBytes) -> Res<()> {
    let stream = rt.root(s);
    crate::files::read(
        cx,
        rt,
        bytes,
        Box::new(move |cx, rt, bytes| {
            let s = stream.get(rt);
            match bytes {
                Some(b) if !b.is_empty() => {
                    let chunk = uint8(cx, rt, &b)?;
                    stream_enqueue(cx, rt, s, chunk)?;
                }
                Some(_) => {}
                None => {
                    let e = not_readable(cx, rt);
                    return stream_error(cx, rt, s, e);
                }
            }
            stream_close(cx, rt, s)
        }),
    )
}

/// `Uint8Array` con una copia de los bytes.
#[doc(hidden)] // interno de rsm-webapi
pub fn uint8(cx: &Cx, rt: &mut Runtime, bytes: &[u8]) -> HostResult {
    let b = rt.array_buffer(bytes).map_err(|e| cx.jerr(e))?;
    let f = cx.misc(rt, "u8");
    call(cx, rt, f, Value::UNDEFINED, &[b])
}
/// Texto UTF-8 (con sustitucion y sin BOM inicial).
#[doc(hidden)] // interno de rsm-webapi
pub fn utf8_decode(b: &[u8]) -> String {
    let b = b.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(b);
    String::from_utf8_lossy(b).into_owned()
}

// ---- Flujos ----
// Los pone rsm-webapi-streams; aqui, los que alimenta el anfitrion (cuerpos).

/// Llama a un enganche del area, que se carga si aun no lo estaba. El cuerpo leido sin mirar
/// `body` (`fetch().text()`) no pasa por aqui.
#[doc(hidden)] // para los crates de las areas
pub fn stream_hook(cx: &Cx, rt: &mut Runtime, name: &str, args: &[Value]) -> HostResult {
    let mut f = cx.misc(rt, name);
    if f.is_undefined() {
        let load = cx.misc(rt, "loadStreams");
        call(cx, rt, load, Value::UNDEFINED, &[])?;
        f = cx.misc(rt, name);
    }
    call(cx, rt, f, Value::UNDEFINED, args)
}
/// Crea un `ReadableStream` de bytes alimentado desde Rust: devuelve el flujo.
#[doc(hidden)] // interno de rsm-webapi
pub fn host_stream(cx: &Cx, rt: &mut Runtime) -> HostResult {
    stream_hook(cx, rt, "hostStream", &[])
}
/// El cuerpo de ese flujo aun llega de la peticion `id`: lo que salga hacia quien lee y el que se
/// cancele se cuentan a la red (`net.rs` pone `netTaken` y `netCancelled`).
#[doc(hidden)] // interno de rsm-webapi
pub fn host_paced(cx: &Cx, rt: &mut Runtime, s: Value, id: Value) -> Res<()> {
    let (taken, cancelled) = (cx.misc(rt, "netTaken"), cx.misc(rt, "netCancelled"));
    stream_hook(cx, rt, "hostPaced", &[s, id, taken, cancelled]).map(|_| ())
}
/// Encola un trozo en el flujo; si la pagina ya lo cancelo, se pierde.
#[doc(hidden)] // interno de rsm-webapi
pub fn stream_enqueue(cx: &Cx, rt: &mut Runtime, s: Value, chunk: Value) -> Res<()> {
    stream_hook(cx, rt, "hostEnqueue", &[s, chunk]).map(|_| ())
}
#[doc(hidden)] // interno de rsm-webapi
pub fn stream_close(cx: &Cx, rt: &mut Runtime, s: Value) -> Res<()> {
    stream_hook(cx, rt, "hostClose", &[s]).map(|_| ())
}
#[doc(hidden)] // interno de rsm-webapi
pub fn stream_error(cx: &Cx, rt: &mut Runtime, s: Value, e: Value) -> Res<()> {
    stream_hook(cx, rt, "hostError", &[s, e]).map(|_| ())
}
/// Si el flujo tiene lector y si ya se leyo o cancelo.
#[doc(hidden)] // interno de rsm-webapi
pub fn stream_usage(cx: &Cx, rt: &mut Runtime, s: Value) -> Res<(bool, bool)> {
    let v = stream_hook(cx, rt, "streamState", &[s])?.as_number().unwrap_or(0.0) as u8;
    Ok((v & 1 != 0, v & 2 != 0))
}

// ---- URL y URLSearchParams ----

#[doc(hidden)] // interno de rsm-webapi
pub struct UrlData {
    pub url: Url,
}
#[doc(hidden)] // interno de rsm-webapi
pub struct ParamsData {
    pub list: UrlSearchParams,
    /// Dato del `URL` al que pertenece.
    pub owner: Option<u64>,
}

fn url_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<(u64, Url)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Url(u)) => Some((d, u.url.clone())),
        _ => None,
    }
}
fn this_url(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<(u64, Url)> {
    match url_of(cx, rt, call.this) {
        Some(x) => Ok(x),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn set_url(cx: &Cx, rt: &mut Runtime, v: Value, d: u64, u: Url) -> Res<()> {
    let q = u.query().map(UrlSearchParams::parse).unwrap_or_default();
    if let Some(ObjData::Url(x)) = cx.s.borrow_mut().objs.get_mut(d) {
        x.url = u;
    }
    let sp = cx.slot_get(rt, v, "sp")?;
    if let Some(pd) = cx.obj_data(rt, sp)
        && let Some(ObjData::Params(p)) = cx.s.borrow_mut().objs.get_mut(pd)
    {
        p.list = q;
    }
    Ok(())
}
fn params_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Params(_))).then_some(d)
}
fn with_params<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut ParamsData) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Params(p)) => Some(f(p)),
        _ => None,
    }
}
/// Tras cambiar los parametros, actualiza la consulta del `URL` propietario.
fn params_update(cx: &Cx, d: u64) {
    let Some((owner, ser)) = with_params(cx, d, |p| (p.owner, p.list.serialize())) else { return };
    let Some(o) = owner else { return };
    if let Some(ObjData::Url(u)) = cx.s.borrow_mut().objs.get_mut(o) {
        if ser.is_empty() {
            u.url.set_search("");
        } else {
            u.url.set_search(&ser);
        }
    }
}
fn this_params(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match params_of(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn params_init(cx: &Cx, rt: &mut Runtime, init: Value) -> Res<UrlSearchParams> {
    if init.is_undefined() || init.is_null() {
        return Ok(UrlSearchParams::new());
    }
    if let Some(d) = params_of(cx, rt, init) {
        return Ok(with_params(cx, d, |p| p.list.clone()).unwrap_or_default());
    }
    if init.is_object() {
        let iter = cx.misc(rt, "hasIterator");
        let has = call(cx, rt, iter, Value::UNDEFINED, &[init])?;
        let mut out = UrlSearchParams::new();
        if has == Value::TRUE {
            for pair in list_from(cx, rt, init, 1 << 20)? {
                let p = list_from(cx, rt, pair, 3)?;
                if p.len() != 2 {
                    return Err(cx.type_error(rt, "Failed to construct 'URLSearchParams': Sequence initializer must only contain pair elements"));
                }
                let k = to_str(cx, rt, p[0])?;
                let v = to_str(cx, rt, p[1])?;
                out.append(&k, &v);
            }
        } else {
            for k in rt.own_property_names(init).map_err(|e| cx.jerr(e))? {
                let v = get(cx, rt, init, &k)?;
                let v = to_str(cx, rt, v)?;
                out.append(&k, &v);
            }
        }
        return Ok(out);
    }
    let s = to_str(cx, rt, init)?;
    Ok(UrlSearchParams::parse(s.strip_prefix('?').unwrap_or(&s)))
}
fn new_params(cx: &Cx, rt: &mut Runtime, list: UrlSearchParams, owner: Option<u64>) -> HostResult {
    let c = cx.c().get("URLSearchParams");
    cx.new_obj(rt, c, ObjData::Params(Box::new(ParamsData { list, owner })))
}

/// El trozo `which` de `u`, como lo dan los accesores de `URL` y `Location`.
pub fn url_part_value(u: &Url, which: &str) -> String {
    match which {
        "href" => u.as_str().to_string(),
        "origin" => u.origin().serialize(),
        "protocol" => u.protocol().to_string(),
        "username" => u.username().to_string(),
        "password" => u.password().to_string(),
        "host" => u.host_port(),
        "hostname" => u.hostname().to_string(),
        "port" => u.port_str(),
        "pathname" => u.pathname().to_string(),
        "search" => u.search().to_string(),
        _ => u.hash().to_string(),
    }
}
fn url_part(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let (_, u) = this_url(cx, rt, call)?;
        sv(rt, &url_part_value(&u, which))
    }
}
fn url_set(which: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let (d, mut u) = this_url(cx, rt, call)?;
        let v = arg_str(cx, rt, call, 0)?;
        match which {
            "href" => match Url::parse(&v) {
                Ok(n) => u = n,
                Err(_) => return Err(cx.type_error(rt, &format!("Failed to set the 'href' property on 'URL': Invalid URL '{v}'"))),
            },
            "protocol" => u.set_protocol(&v),
            "username" => u.set_username(&v),
            "password" => u.set_password(&v),
            "host" => u.set_host(&v),
            "hostname" => u.set_hostname(&v),
            "port" => u.set_port_str(&v),
            "pathname" => u.set_pathname(&v),
            "search" => u.set_search(&v),
            _ => u.set_hash(&v),
        }
        set_url(cx, rt, call.this, d, u)?;
        UNDEF
    }
}

/// Registro de URL `blob:`.
#[doc(hidden)] // interno de rsm-webapi
pub fn resolve_blob_url(cx: &Cx, url: &str) -> Option<(String, Arc<[u8]>)> {
    let own = cx.page.borrow().blob_urls.get(url).cloned();
    // La pudo crear un documento en blanco de sus marcos, o quien los contiene.
    let (ty, bytes) = own.or_else(|| crate::blank::family(cx).iter().find_map(|w| w.page.borrow().blob_urls.get(url).cloned()))?;
    // Un archivo elegido se lee al usar su direccion.
    crate::files::read_now(cx, &bytes).map(|b| (ty, b))
}

// ---- FormData ----

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum FdValue {
    Str(String),
    File(BlobData),
}
#[doc(hidden)] // interno de rsm-webapi
pub struct FormDataData {
    pub entries: Vec<(String, FdValue)>,
}
fn fd_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::FormData(_))).then_some(d)
}
#[doc(hidden)] // interno de rsm-webapi
pub fn form_data_entries(cx: &Cx, rt: &Runtime, v: Value) -> Option<Vec<(String, FdValue)>> {
    let d = fd_of(cx, rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::FormData(f)) => Some(f.entries.clone()),
        _ => None,
    }
}
fn this_fd(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<u64> {
    match fd_of(cx, rt, call.this) {
        Some(d) => Ok(d),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn fd_value(cx: &Cx, rt: &mut Runtime, v: Value, filename: Value) -> Res<FdValue> {
    if let Some(mut b) = blob_of(cx, rt, v) {
        let name = if !filename.is_undefined() { to_str(cx, rt, filename)? } else { b.file.as_ref().map_or_else(|| "blob".to_string(), |f| f.0.clone()) };
        let lm = b.file.as_ref().map_or_else(|| (cx.page.borrow().time_origin + cx.now()).floor(), |f| f.1);
        b.file = Some((name, lm));
        return Ok(FdValue::File(b));
    }
    Ok(FdValue::Str(to_str(cx, rt, v)?))
}
/// `append` y `set`: con tres argumentos, el segundo ha de ser un `Blob`.
fn fd_argument(cx: &Cx, rt: &mut Runtime, call: &CallInfo, method: &str) -> Res<FdValue> {
    if call.args.len() > 2 && blob_of(cx, rt, call.arg(1)).is_none() {
        return Err(cx.type_error(rt, &format!("Failed to execute '{method}' on 'FormData': parameter 2 is not of type 'Blob'.")));
    }
    fd_value(cx, rt, call.arg(1), call.arg(2))
}
/// Un `FormData` con la lista de entradas de un formulario, para `formdata`.
pub(crate) fn new_form_data(cx: &Cx, rt: &mut Runtime, list: Vec<(String, crate::forms::Entry)>) -> HostResult {
    let c = cx.c().get("FormData");
    cx.new_obj(rt, c, ObjData::FormData(Box::new(FormDataData { entries: fd_entries(list) })))
}
fn fd_entries(list: Vec<(String, crate::forms::Entry)>) -> Vec<(String, FdValue)> {
    list.into_iter()
        .map(|(k, v)| match v {
            crate::forms::Entry::Str(s) => (k, FdValue::Str(s)),
            crate::forms::Entry::File(b) => (k, FdValue::File(b)),
        })
        .collect()
}
fn fd_to_js(cx: &Cx, rt: &mut Runtime, v: &FdValue) -> HostResult {
    match v {
        FdValue::Str(s) => sv(rt, s),
        FdValue::File(b) => new_blob(cx, rt, b.clone()),
    }
}
fn with_fd<R>(cx: &Cx, d: u64, f: impl FnOnce(&mut Vec<(String, FdValue)>) -> R) -> Option<R> {
    match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::FormData(x)) => Some(f(&mut x.entries)),
        _ => None,
    }
}

// ---- TextDecoder ----

#[doc(hidden)] // interno de rsm-webapi
pub struct CodecData {
    pub encoding: rsm_html::encoding::Encoding,
    pub fatal: bool,
    pub ignore_bom: bool,
    /// Decodificador entre llamadas con `stream`; sin el, la siguiente llamada empieza de cero.
    pub decoder: Option<rsm_html::encoding::Decoder>,
}

/// `TextDecoder.decode`: `None` si hay un error en modo `fatal` (el decodificador vuelve a empezar).
fn decode_text(c: &mut CodecData, input: &[u8], stream: bool) -> Option<String> {
    use rsm_html::encoding::{Bom, Decoder};
    let bom = if c.ignore_bom { Bom::Keep } else { Bom::Strip };
    let d = c.decoder.get_or_insert_with(|| Decoder::with_options(c.encoding, c.fatal, bom));
    let mut out = String::with_capacity(input.len());
    let r = d.try_decode(input, !stream, &mut out);
    if !stream || r.is_err() {
        c.decoder = None;
    }
    r.ok().map(|_| out)
}

// ---- Storage ----

/// Otro documento cambio un area que este comparte (`session`: `sessionStorage`): el evento `storage`,
/// como tarea.
#[doc(hidden)] // interno de rsm-webapi
pub fn storage_changed(cx: &Cx, session: bool, key: Option<String>, old: Option<String>, new: Option<String>, url: String) {
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            // Sin acceso al area no hay evento.
            let kind = if session { StorageKind::Session } else { StorageKind::Local };
            let Ok(area) = storage(cx, rt, kind) else { return Ok(()) };
            let (ev, d) = crate::events::new_trusted_event(cx, rt, "StorageEvent", "storage", false, false)?;
            crate::events::with_event(cx, d, |e| {
                for (name, value) in [("key", key), ("oldValue", old), ("newValue", new), ("url", Some(url))] {
                    e.set_str(name, value.map(Into::into));
                }
            });
            cx.slot_set(rt, ev, "storageArea", area)?;
            let g = rt.global_object();
            crate::events::dispatch(cx, rt, crate::events::Tgt::Window, g, ev, d)?;
            Ok(())
        }),
    );
}

pub(crate) fn storage(cx: &Cx, rt: &mut Runtime, kind: StorageKind) -> HostResult {
    let key = if kind == StorageKind::Local { "localStorage" } else { "sessionStorage" };
    let opaque = cx.page.borrow().origin().is_opaque();
    if opaque {
        return Err(dom_err(cx, rt, "SecurityError", &format!("Failed to read the '{key}' property from 'Window': Access is denied for this document.")));
    }
    let g = rt.global_object();
    let v = cx.slot_get(rt, g, key)?;
    if v.is_object() {
        return Ok(v);
    }
    // Se comprueba el permiso antes de crear el objeto.
    if let Err(StorageError::Denied) = cx.host().storage_keys(kind) {
        return Err(dom_err(cx, rt, "SecurityError", &format!("Failed to read the '{key}' property from 'Window': Access is denied for this document.")));
    }
    let c = cx.c().get("Storage");
    let s = cx.new_obj(rt, c, ObjData::Storage(kind))?;
    cx.slot_set(rt, g, key, s)?;
    Ok(s)
}
fn storage_kind(cx: &Cx, d: u64) -> Option<StorageKind> {
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Storage(k)) => Some(*k),
        _ => None,
    }
}
fn this_storage(cx: &Cx, rt: &mut Runtime, call: &CallInfo) -> Res<StorageKind> {
    match cx.obj_data(rt, call.this).and_then(|d| storage_kind(cx, d)) {
        Some(k) => Ok(k),
        None => Err(cx.type_error(rt, "Illegal invocation")),
    }
}
fn storage_err(cx: &Cx, rt: &mut Runtime, e: StorageError) -> Value {
    match e {
        StorageError::Quota => dom_err(cx, rt, "QuotaExceededError", "The quota has been exceeded."),
        StorageError::Denied => dom_err(cx, rt, "SecurityError", "Access is denied for this document."),
    }
}
fn storage_get(cx: &Cx, rt: &mut Runtime, k: StorageKind, key: &str) -> Res<Option<String>> {
    let r = cx.host().storage_get(k, key);
    r.map_err(|e| storage_err(cx, rt, e))
}
fn storage_set(cx: &Cx, rt: &mut Runtime, k: StorageKind, key: &str, v: &str) -> Res<()> {
    let r = cx.host().storage_set(k, key, v);
    r.map_err(|e| storage_err(cx, rt, e))
}

// ---- FileReader ----

#[doc(hidden)] // interno de rsm-webapi
pub struct ReaderData {
    pub state: u8,
    pub generation: u32,
}
fn reader_of(cx: &Cx, rt: &Runtime, v: Value) -> Option<u64> {
    let d = cx.obj_data(rt, v)?;
    matches!(cx.s.borrow().objs.get(d), Some(ObjData::Reader(_))).then_some(d)
}
fn read_as(cx: &Cx, rt: &mut Runtime, call: &CallInfo, how: u8) -> HostResult {
    let Some(d) = reader_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
    let Some(b) = blob_of(cx, rt, call.arg(0)) else {
        return Err(cx.type_error(rt, "Failed to execute 'readAs' on 'FileReader': parameter 1 is not of type 'Blob'."));
    };
    let enc = opt_str(cx, rt, call.arg(1))?;
    let generation = match cx.s.borrow_mut().objs.get_mut(d) {
        Some(ObjData::Reader(r)) => {
            if r.state == 1 {
                None
            } else {
                r.state = 1;
                r.generation += 1;
                Some(r.generation)
            }
        }
        _ => None,
    };
    let Some(generation) = generation else { return Err(dom_err(cx, rt, "InvalidStateError", "The object is already busy reading Blobs.")) };
    cx.slot_set(rt, call.this, "result", Value::NULL)?;
    cx.slot_set(rt, call.this, "error", Value::NULL)?;
    let me = rt.root(call.this);
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let v = me.get(rt);
            let cur = match cx.obj_data(rt, v).and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::Reader(r)) => Some((r.state, r.generation)),
                _ => None,
            }) {
                Some(x) => x,
                None => return Ok(()),
            };
            if cur != (1, generation) {
                return Ok(());
            }
            reader_event(cx, rt, v, "loadstart", &b, 0)?;
            let bytes = b.bytes.clone();
            let reader = rt.root(v);
            // Lo que este en disco llega despues; entretanto pudo abortarse.
            crate::files::read(
                cx,
                rt,
                bytes,
                Box::new(move |cx, rt, bytes| {
                    let v = reader.get(rt);
                    if reader_at(cx, rt, v) != Some((1, generation)) {
                        return Ok(());
                    }
                    reader_done(cx, rt, v, &b, bytes, how, enc.as_deref())
                }),
            )
        }),
    );
    UNDEF
}

/// Estado y lectura en curso de un `FileReader`.
fn reader_at(cx: &Cx, rt: &Runtime, v: Value) -> Option<(u8, u32)> {
    let d = cx.obj_data(rt, v)?;
    match cx.s.borrow().objs.get(d) {
        Some(ObjData::Reader(r)) => Some((r.state, r.generation)),
        _ => None,
    }
}

/// El final de una lectura de `FileReader`: su resultado, o el error, y los eventos.
fn reader_done(cx: &Cx, rt: &mut Runtime, v: Value, b: &BlobData, bytes: Option<Arc<[u8]>>, how: u8, enc: Option<&str>) -> Res<()> {
    let loaded = bytes.as_ref().map_or(0, |x| x.len());
    // Sin memoria para el resultado: estado final con el error, `error` y `loadend`.
    let result: Res<Value> = (|| -> Res<Value> {
        let Some(bytes) = bytes else { return Err(not_readable(cx, rt)) };
        read_result(cx, rt, &b.ty, &bytes, how, enc)
    })();
    let (ev, slot, val) = match result {
        Ok(r) => ("load", "result", r),
        Err(e) if cx.is_term(e) => return Err(e),
        Err(e) => ("error", "error", e),
    };
    if let Some(d) = cx.obj_data(rt, v)
        && let Some(ObjData::Reader(r)) = cx.s.borrow_mut().objs.get_mut(d)
    {
        r.state = 2;
    }
    cx.slot_set(rt, v, slot, val)?;
    if ev == "load" {
        reader_event(cx, rt, v, "progress", b, loaded)?;
    }
    reader_event(cx, rt, v, ev, b, loaded)?;
    reader_event(cx, rt, v, "loadend", b, loaded)?;
    Ok(())
}
/// Lo que da una lectura de `FileReader` o `FileReaderSync`: texto (0), `ArrayBuffer` (1), URL
/// `data:` (2) o cadena binaria.
pub fn read_result(cx: &Cx, rt: &mut Runtime, ty: &str, bytes: &[u8], how: u8, enc: Option<&str>) -> HostResult {
    Ok(match how {
        0 => {
            let label = enc.unwrap_or("utf-8");
            // "Decode": la BOM manda sobre la etiqueta.
            let e = rsm_html::encoding::Encoding::for_label(label.as_bytes()).unwrap_or(rsm_html::encoding::Encoding::Utf8);
            rt.string(&rsm_html::encoding::decode_bytes(bytes, e).0)?
        }
        1 => rt.array_buffer(bytes).map_err(|e| cx.jerr(e))?,
        2 => {
            let ty = if ty.is_empty() { "application/octet-stream" } else { ty };
            rt.string(&format!("data:{ty};base64,{}", crate::window_api::base64_encode(bytes)))?
        }
        _ => {
            let u: Vec<u16> = bytes.iter().map(|&x| x as u16).collect();
            rt.string_utf16(&u)?
        }
    })
}
fn reader_event(cx: &Cx, rt: &mut Runtime, v: Value, ty: &str, b: &BlobData, loaded: usize) -> Res<()> {
    let (ev, d) = crate::events::new_trusted_event(cx, rt, "ProgressEvent", ty, false, false)?;
    crate::events::with_event(cx, d, |e| {
        e.set_num("lengthComputable", 1.0);
        e.set_num("loaded", loaded as f64);
        e.set_num("total", b.bytes.len() as f64);
    });
    let t = crate::events::target_of(cx, rt, v)?;
    crate::events::dispatch(cx, rt, t, v, ev, d)?;
    Ok(())
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let blob = Cls::new(cx, "Blob")
        .ctor(|cx, rt, call| {
            let endings = dict_str(cx, rt, call.arg(1), "endings")?;
            let ty = dict_str(cx, rt, call.arg(1), "type")?.unwrap_or_default();
            let bytes = blob_parts(cx, rt, call.arg(0), endings.as_deref() == Some("native"))?;
            hold_blob(cx, rt, &bytes)?;
            let c = cx.c().get("Blob");
            cx.new_obj_for(rt, call, c, ObjData::Blob(Box::new(BlobData { bytes, ty: normalize_type(&ty), file: None, path: None })))
        })
        .getter("size", |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            num(b.bytes.len() as f64)
        })
        .getter("type", |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            sv(rt, &b.ty)
        })
        .method("slice", 0, |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            let len = i64::try_from(b.bytes.len()).unwrap_or(i64::MAX);
            let rel = |v: i64| if v < 0 { (len + v).max(0) } else { v.min(len) };
            let start = if call.arg(0).is_undefined() { 0 } else { rel(to_i64(cx, rt, call.arg(0))?) };
            let end = if call.arg(1).is_undefined() { len } else { rel(to_i64(cx, rt, call.arg(1))?) };
            let ty = opt_str(cx, rt, call.arg(2))?.map(|t| normalize_type(&t)).unwrap_or_default();
            let bytes = b.bytes.slice(start as u64, end.max(start) as u64);
            new_blob(cx, rt, BlobData { bytes, ty, file: None, path: None })
        })
        .method("text", 0, |cx, rt, call| {
            let b = this_blob(cx, rt, call);
            bytes_promise(cx, rt, b, |_, rt, b| rt.string(&utf8_decode(b)).map_err(Value::from))
        })
        .method("arrayBuffer", 0, |cx, rt, call| {
            let b = this_blob(cx, rt, call);
            bytes_promise(cx, rt, b, |cx, rt, b| rt.array_buffer(b).map_err(|e| cx.jerr(e)))
        })
        .method("bytes", 0, |cx, rt, call| {
            let b = this_blob(cx, rt, call);
            bytes_promise(cx, rt, b, uint8)
        })
        .method("stream", 0, |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            let s = host_stream(cx, rt)?;
            fill_stream(cx, rt, s, b.bytes)?;
            Ok(s)
        })
        .obj(rt, reg);
    Cls::new(cx, "File")
        .parent(blob)
        .ctor(|cx, rt, call| {
            need(cx, rt, call, 2, "File")?;
            let endings = dict_str(cx, rt, call.arg(2), "endings")?;
            let ty = dict_str(cx, rt, call.arg(2), "type")?.unwrap_or_default();
            let lm = dict_num(cx, rt, call.arg(2), "lastModified")?;
            let bytes = blob_parts(cx, rt, call.arg(0), endings.as_deref() == Some("native"))?;
            let name = arg_str(cx, rt, call, 1)?;
            let lm = lm.unwrap_or_else(|| (cx.page.borrow().time_origin + cx.now()).floor());
            hold_blob(cx, rt, &bytes)?;
            let c = cx.c().get("File");
            cx.new_obj_for(rt, call, c, ObjData::Blob(Box::new(BlobData { bytes, ty: normalize_type(&ty), file: Some((name, lm.trunc())), path: None })))
        })
        .getter("name", |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            sv(rt, &b.file.map(|f| f.0).unwrap_or_default())
        })
        .getter("lastModified", |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            num(b.file.map_or(0.0, |f| f.1))
        })
        .getter("webkitRelativePath", |cx, rt, call| {
            let b = this_blob(cx, rt, call)?;
            sv(rt, b.path.as_deref().unwrap_or_default())
        })
        .obj(rt, reg);
    let fr = Cls::new(cx, "FileReader")
        .parent(reg.get("EventTarget"))
        .ctor(|cx, rt, call| {
            let c = cx.c().get("FileReader");
            let v = cx.new_obj_for(rt, call, c, ObjData::Reader(Box::new(ReaderData { state: 0, generation: 0 })))?;
            cx.slot_set(rt, v, "result", Value::NULL)?;
            cx.slot_set(rt, v, "error", Value::NULL)?;
            Ok(v)
        })
        .method("readAsText", 1, |cx, rt, call| read_as(cx, rt, call, 0))
        .method("readAsArrayBuffer", 1, |cx, rt, call| read_as(cx, rt, call, 1))
        .method("readAsDataURL", 1, |cx, rt, call| read_as(cx, rt, call, 2))
        .method("readAsBinaryString", 1, |cx, rt, call| read_as(cx, rt, call, 3))
        .method("abort", 0, |cx, rt, call| {
            let Some(d) = reader_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let was = match cx.s.borrow_mut().objs.get_mut(d) {
                Some(ObjData::Reader(r)) if r.state == 1 => {
                    r.state = 2;
                    r.generation += 1;
                    true
                }
                _ => false,
            };
            if was {
                cx.slot_set(rt, call.this, "result", Value::NULL)?;
                crate::events::fire_at(cx, rt, call.this, "abort", false, false)?;
                crate::events::fire_at(cx, rt, call.this, "loadend", false, false)?;
            }
            UNDEF
        })
        .getter("readyState", |cx, rt, call| {
            let Some(d) = reader_of(cx, rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let s = match cx.s.borrow().objs.get(d) {
                Some(ObjData::Reader(r)) => r.state,
                _ => 0,
            };
            num(s as f64)
        })
        .getter("result", |cx, rt, call| cx.slot_get(rt, call.this, "result"))
        .getter("error", |cx, rt, call| cx.slot_get(rt, call.this, "error"));
    let fr = crate::events::handler_props(fr, &["loadstart", "progress", "load", "abort", "error", "loadend"]).obj(rt, reg);
    crate::classes::constants(rt, fr, &[("EMPTY", 0), ("LOADING", 1), ("DONE", 2)])?;
    let mut url = Cls::new(cx, "URL").ctor(|cx, rt, call| {
        need(cx, rt, call, 1, "URL")?;
        let s = arg_str(cx, rt, call, 0)?;
        let base = if call.arg(1).is_undefined() {
            None
        } else {
            let b = arg_str(cx, rt, call, 1)?;
            match Url::parse(&b) {
                Ok(u) => Some(u),
                Err(_) => return Err(cx.type_error(rt, &format!("Failed to construct 'URL': Invalid base URL '{b}'"))),
            }
        };
        let u = match Url::parse_with_base(&s, base.as_ref()) {
            Ok(u) => u,
            Err(_) => return Err(cx.type_error(rt, &format!("Failed to construct 'URL': Invalid URL '{s}'"))),
        };
        let q = u.query().map(UrlSearchParams::parse).unwrap_or_default();
        let c = cx.c().get("URL");
        let v = cx.new_obj_for(rt, call, c, ObjData::Url(Box::new(UrlData { url: u })))?;
        let d = cx.obj_data(rt, v).unwrap_or(0);
        let sp = new_params(cx, rt, q, Some(d))?;
        cx.slot_set(rt, v, "sp", sp)?;
        cx.slot_set(rt, sp, "url", v)?;
        Ok(v)
    });
    for p in ["href", "protocol", "username", "password", "host", "hostname", "port", "pathname", "search", "hash"] {
        url = url.accessor(p, url_part(p), url_set(p));
    }
    url.getter("origin", url_part("origin"))
        .getter("searchParams", |cx, rt, call| {
            this_url(cx, rt, call)?;
            cx.slot_get(rt, call.this, "sp")
        })
        .method("toString", 0, url_part("href"))
        .method("toJSON", 0, url_part("href"))
        .static_method("canParse", 1, |cx, rt, call| {
            let s = arg_str(cx, rt, call, 0)?;
            let base = if call.arg(1).is_undefined() { None } else { Some(arg_str(cx, rt, call, 1)?) };
            let b = match base {
                Some(b) => match Url::parse(&b) {
                    Ok(u) => Some(u),
                    Err(_) => return boolean(false),
                },
                None => None,
            };
            boolean(Url::parse_with_base(&s, b.as_ref()).is_ok())
        })
        .static_method("parse", 1, |cx, rt, call| {
            let ctor = rt.class_constructor(cx.c().get("URL"));
            let args: Vec<Value> = call.args.iter().take(2).copied().collect();
            match rt.construct_object(ctor, &args) {
                Ok(v) => Ok(v),
                Err(e) if e.kind == rsm_js::ErrorKind::Thrown => Ok(Value::NULL),
                Err(e) => Err(cx.jerr(e)),
            }
        })
        .static_method("createObjectURL", 1, |cx, rt, call| {
            let source = cx.obj_data(rt, call.arg(0)).is_some_and(|d| cx.s.borrow().objs.get(d).is_some_and(crate::areas::areas().is_media_source));
            let blob = blob_of(cx, rt, call.arg(0));
            if blob.is_none() && !source {
                return Err(cx.type_error(rt, "Failed to execute 'createObjectURL' on 'URL': Overload resolution failed."));
            }
            let mut r = [0u8; 16];
            cx.host().random_bytes(&mut r);
            r[6] = (r[6] & 0x0f) | 0x40;
            r[8] = (r[8] & 0x3f) | 0x80;
            let h: String = r.iter().map(|x| format!("{x:02x}")).collect();
            let origin = cx.page.borrow().origin().serialize();
            let url = format!("blob:{origin}/{}-{}-{}-{}-{}", &h[0..8], &h[8..12], &h[12..16], &h[16..20], &h[20..32]);
            let root = source.then(|| rt.root(call.arg(0)));
            let mut p = cx.page.borrow_mut();
            match (blob, root) {
                (Some(b), _) if p.blob_urls.len() < 1 << 16 => {
                    p.blob_urls.insert(url.clone(), (b.ty.clone(), b.bytes.clone()));
                }
                (None, Some(r)) if p.media_sources.len() < 1 << 10 => {
                    p.media_sources.insert(url.clone(), r);
                }
                _ => {}
            }
            drop(p);
            sv(rt, &url)
        })
        .static_method("revokeObjectURL", 1, |cx, rt, call| {
            let s = arg_str(cx, rt, call, 0)?;
            let gone = cx.page.borrow_mut().media_sources.remove(&s);
            for w in crate::blank::family(cx) {
                w.page.borrow_mut().blob_urls.remove(&s);
            }
            drop(gone);
            UNDEF
        })
        .obj(rt, reg);
    Cls::new(cx, "URLSearchParams")
        .ctor(|cx, rt, call| {
            let list = params_init(cx, rt, call.arg(0))?;
            let c = cx.c().get("URLSearchParams");
            cx.new_obj_for(rt, call, c, ObjData::Params(Box::new(ParamsData { list, owner: None })))
        })
        .getter("size", |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            num(with_params(cx, d, |p| p.list.len()).unwrap_or(0) as f64)
        })
        .method("append", 2, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            need(cx, rt, call, 2, "append")?;
            let (k, v) = (arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?);
            with_params(cx, d, |p| p.list.append(&k, &v));
            params_update(cx, d);
            UNDEF
        })
        .method("delete", 1, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            let v = opt_str(cx, rt, call.arg(1))?;
            with_params(cx, d, |p| p.list.delete(&k, v.as_deref()));
            params_update(cx, d);
            UNDEF
        })
        .method("get", 1, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            match with_params(cx, d, |p| p.list.get(&k).map(str::to_string)).flatten() {
                Some(v) => sv(rt, &v),
                None => Ok(Value::NULL),
            }
        })
        .method("getAll", 1, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            let all: Vec<String> = with_params(cx, d, |p| p.list.get_all(&k).into_iter().map(str::to_string).collect()).unwrap_or_default();
            let vals: Vec<Value> = all.iter().map(|s| rt.string(s)).collect::<Result<_, _>>()?;
            array(rt, &vals)
        })
        .method("has", 1, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            let v = opt_str(cx, rt, call.arg(1))?;
            boolean(with_params(cx, d, |p| p.list.has(&k, v.as_deref())).unwrap_or(false))
        })
        .method("set", 2, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            need(cx, rt, call, 2, "set")?;
            let (k, v) = (arg_str(cx, rt, call, 0)?, arg_str(cx, rt, call, 1)?);
            with_params(cx, d, |p| p.list.set(&k, &v));
            params_update(cx, d);
            UNDEF
        })
        .method("sort", 0, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            with_params(cx, d, |p| p.list.sort());
            params_update(cx, d);
            UNDEF
        })
        .method("toString", 0, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let s = with_params(cx, d, |p| p.list.serialize()).unwrap_or_default();
            sv(rt, &s)
        })
        .method("__pairs", 0, |cx, rt, call| {
            let d = this_params(cx, rt, call)?;
            let pairs: Vec<(String, String)> = with_params(cx, d, |p| p.list.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()).unwrap_or_default();
            let mut out = Vec::new();
            for (a, b) in pairs {
                let av = rt.string(&a)?;
                let bv = rt.string(&b)?;
                out.push(array(rt, &[av, bv])?);
            }
            array(rt, &out)
        })
        .obj(rt, reg);
    Cls::new(cx, "FormData")
        .ctor(|cx, rt, call| {
            let mut entries = Vec::new();
            if !call.arg(0).is_undefined() {
                let Some(f) = cx.node_of(rt, call.arg(0)).filter(|&n| cx.doc().element(n).is_some_and(|e| e.is_html("form"))) else {
                    return Err(cx.type_error(rt, "Failed to construct 'FormData': parameter 1 is not of type 'HTMLFormElement'."));
                };
                let sub = if call.arg(1).is_nullish() { None } else { cx.node_of(rt, call.arg(1)) };
                let Some(list) = crate::forms::construct_entries(cx, rt, f, sub, "UTF-8")? else {
                    return Err(dom_err(cx, rt, "InvalidStateError", "Failed to construct 'FormData': The form is constructing entry list."));
                };
                entries = fd_entries(list);
            }
            let c = cx.c().get("FormData");
            cx.new_obj_for(rt, call, c, ObjData::FormData(Box::new(FormDataData { entries })))
        })
        .method("append", 2, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            need(cx, rt, call, 2, "append")?;
            let k = arg_str(cx, rt, call, 0)?;
            let v = fd_argument(cx, rt, call, "append")?;
            with_fd(cx, d, |e| {
                if e.len() < 1 << 20 {
                    e.push((k, v))
                }
            });
            UNDEF
        })
        .method("set", 2, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            need(cx, rt, call, 2, "set")?;
            let k = arg_str(cx, rt, call, 0)?;
            let v = fd_argument(cx, rt, call, "set")?;
            with_fd(cx, d, |e| match e.iter().position(|x| x.0 == k) {
                Some(i) => {
                    e[i].1 = v;
                    let mut j = i + 1;
                    while j < e.len() {
                        if e[j].0 == k {
                            e.remove(j);
                        } else {
                            j += 1;
                        }
                    }
                }
                None => e.push((k, v)),
            });
            UNDEF
        })
        .method("delete", 1, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            with_fd(cx, d, |e| e.retain(|x| x.0 != k));
            UNDEF
        })
        .method("get", 1, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            let v = with_fd(cx, d, |e| e.iter().find(|x| x.0 == k).map(|x| x.1.clone())).flatten();
            match v {
                Some(v) => fd_to_js(cx, rt, &v),
                None => Ok(Value::NULL),
            }
        })
        .method("getAll", 1, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            let all: Vec<FdValue> = with_fd(cx, d, |e| e.iter().filter(|x| x.0 == k).map(|x| x.1.clone()).collect()).unwrap_or_default();
            let mut out = Vec::new();
            for v in &all {
                out.push(fd_to_js(cx, rt, v)?);
            }
            array(rt, &out)
        })
        .method("has", 1, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            let k = arg_str(cx, rt, call, 0)?;
            boolean(with_fd(cx, d, |e| e.iter().any(|x| x.0 == k)).unwrap_or(false))
        })
        .method("__pairs", 0, |cx, rt, call| {
            let d = this_fd(cx, rt, call)?;
            let all: Vec<(String, FdValue)> = with_fd(cx, d, |e| e.clone()).unwrap_or_default();
            let mut out = Vec::new();
            for (k, v) in &all {
                let kv = rt.string(k)?;
                let vv = fd_to_js(cx, rt, v)?;
                out.push(array(rt, &[kv, vv])?);
            }
            array(rt, &out)
        })
        .obj(rt, reg);
    Cls::new(cx, "TextEncoder")
        .ctor(|cx, rt, call| {
            let c = cx.c().get("TextEncoder");
            cx.new_obj_for(rt, call, c, ObjData::Plain)
        })
        .getter("encoding", |_, rt, _| sv(rt, "utf-8"))
        .method("encode", 0, |cx, rt, call| {
            let s = if call.arg(0).is_undefined() { String::new() } else { arg_str(cx, rt, call, 0)? };
            uint8(cx, rt, s.as_bytes())
        })
        .method("encodeInto", 2, |cx, rt, call| {
            let s = arg_str(cx, rt, call, 0)?;
            if rt.typed_array_type(call.arg(1)) != Some("Uint8Array") {
                return Err(cx.type_error(rt, "Failed to execute 'encodeInto' on 'TextEncoder': parameter 2 is not of type 'Uint8Array'."));
            }
            // Web IDL dice `[AllowShared]`, pero Chrome no admite aqui memoria compartida.
            reject_shared(cx, rt, call.arg(1), "Failed to execute 'encodeInto' on 'TextEncoder'")?;
            let cap = rt.buffer_bytes(call.arg(1)).map_or(0, <[u8]>::len);
            let mut n = 0;
            let mut read = 0;
            for c in s.chars() {
                if n + c.len_utf8() > cap {
                    break;
                }
                n += c.len_utf8();
                read += c.len_utf16();
            }
            let src = rt.array_buffer(&s.as_bytes()[..n]).map_err(|e| cx.jerr(e))?;
            let f = cx.misc(rt, "copyBytesPrefix");
            crate::bind::call(cx, rt, f, Value::UNDEFINED, &[call.arg(1), src])?;
            let o = rt.object();
            define(cx, rt, o, "read", Value::number(read as f64))?;
            define(cx, rt, o, "written", Value::number(n as f64))?;
            Ok(o)
        })
        .obj(rt, reg);
    Cls::new(cx, "TextDecoder")
        .ctor(|cx, rt, call| {
            let label = opt_str(cx, rt, call.arg(0))?.unwrap_or_else(|| "utf-8".into());
            // `for_label` ya quita los blancos ASCII del principio y del final, como manda Encoding;
            // `str::trim` quitaria tambien otros (U+000B, U+00A0...) y aceptaria etiquetas invalidas.
            let Some(enc) = rsm_html::encoding::Encoding::for_label(label.as_bytes()) else {
                return Err(cx.range_error(rt, &format!("Failed to construct 'TextDecoder': The encoding label provided ('{label}') is invalid.")));
            };
            if enc.name().eq_ignore_ascii_case("replacement") {
                return Err(cx.range_error(rt, "Failed to construct 'TextDecoder': The encoding label provided is invalid."));
            }
            let fatal = dict_bool(cx, rt, call.arg(1), "fatal", false)?;
            let ignore_bom = dict_bool(cx, rt, call.arg(1), "ignoreBOM", false)?;
            let c = cx.c().get("TextDecoder");
            cx.new_obj_for(rt, call, c, ObjData::TextCodec(Box::new(CodecData { encoding: enc, fatal, ignore_bom, decoder: None })))
        })
        .getter("encoding", |cx, rt, call| {
            let d = cx.obj_data(rt, call.this);
            let n = d.and_then(|d| match cx.s.borrow().objs.get(d) {
                Some(ObjData::TextCodec(c)) => Some(c.encoding.name().to_ascii_lowercase()),
                _ => None,
            });
            sv(rt, &n.unwrap_or_default())
        })
        .getter("fatal", |cx, rt, call| {
            let d = cx.obj_data(rt, call.this);
            boolean(d.is_some_and(|d| matches!(cx.s.borrow().objs.get(d), Some(ObjData::TextCodec(c)) if c.fatal)))
        })
        .getter("ignoreBOM", |cx, rt, call| {
            let d = cx.obj_data(rt, call.this);
            boolean(d.is_some_and(|d| matches!(cx.s.borrow().objs.get(d), Some(ObjData::TextCodec(c)) if c.ignore_bom)))
        })
        .method("decode", 0, |cx, rt, call| {
            let Some(d) = cx.obj_data(rt, call.this) else { return Err(cx.type_error(rt, "Illegal invocation")) };
            let input = if call.arg(0).is_undefined() {
                Vec::new()
            } else {
                // Web IDL dice `AllowSharedBufferSource`, pero Chrome no admite aqui memoria compartida.
                reject_shared(cx, rt, call.arg(0), "Failed to execute 'decode' on 'TextDecoder'")?;
                match rt.buffer_bytes(call.arg(0)) {
                    Some(b) => b.to_vec(),
                    // Uno separado (transferido) no tiene bytes, pero sigue siendo un `BufferSource`.
                    None if rt.is_buffer_source(call.arg(0)) => Vec::new(),
                    None => {
                        return Err(cx.type_error(
                            rt,
                            "Failed to execute 'decode' on 'TextDecoder': The provided value is not of type '(ArrayBuffer or ArrayBufferView)'.",
                        ));
                    }
                }
            };
            let stream = dict_bool(cx, rt, call.arg(1), "stream", false)?;
            let r = match cx.s.borrow_mut().objs.get_mut(d) {
                Some(ObjData::TextCodec(c)) => decode_text(c, &input, stream),
                _ => return Err(cx.type_error(rt, "Illegal invocation")),
            };
            match r {
                Some(s) => sv(rt, &s),
                None => Err(cx.type_error(rt, "Failed to execute 'decode' on 'TextDecoder': The encoded data was not valid.")),
            }
        })
        .obj(rt, reg);
    Cls::new(cx, "Storage")
        .getter("length", |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            let r = cx.host().storage_keys(k);
            num(r.map_err(|e| storage_err(cx, rt, e))?.len() as f64)
        })
        .method("key", 1, |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            let i = to_u32(cx, rt, call.arg(0))?;
            let r = cx.host().storage_keys(k);
            match r.map_err(|e| storage_err(cx, rt, e))?.get(i as usize) {
                Some(s) => sv(rt, s),
                None => Ok(Value::NULL),
            }
        })
        .method("getItem", 1, |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            need(cx, rt, call, 1, "getItem")?;
            let key = arg_str(cx, rt, call, 0)?;
            match storage_get(cx, rt, k, &key)? {
                Some(v) => sv(rt, &v),
                None => Ok(Value::NULL),
            }
        })
        .method("setItem", 2, |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            need(cx, rt, call, 2, "setItem")?;
            let key = arg_str(cx, rt, call, 0)?;
            let v = arg_str(cx, rt, call, 1)?;
            storage_set(cx, rt, k, &key, &v)?;
            UNDEF
        })
        .method("removeItem", 1, |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            let key = arg_str(cx, rt, call, 0)?;
            let r = cx.host().storage_remove(k, &key);
            r.map_err(|e| storage_err(cx, rt, e))?;
            UNDEF
        })
        .method("clear", 0, |cx, rt, call| {
            let k = this_storage(cx, rt, call)?;
            let r = cx.host().storage_clear(k);
            r.map_err(|e| storage_err(cx, rt, e))?;
            UNDEF
        })
        .named_getter(|cx, rt, d, name| {
            let Some(k) = storage_kind(cx, d) else { return Ok(None) };
            // Sin [LegacyOverrideBuiltIns]: una clave no tapa lo que hay en el prototipo
            // (`sessionStorage.getItem` sigue siendo el metodo aunque haya una clave "getItem").
            let proto = rt.class_prototype(cx.c().get("Storage"));
            if rt.has_property(proto, name).map_err(|e| cx.jerr(e))? {
                return Ok(None);
            }
            Ok(storage_get(cx, rt, k, name)?.map(|v| rt.string(&v)).transpose()?)
        })
        .named_setter(|cx, rt, d, name, v| {
            let Some(k) = storage_kind(cx, d) else { return Ok(false) };
            let s = to_str(cx, rt, v)?;
            storage_set(cx, rt, k, name, &s)?;
            Ok(true)
        })
        .named_deleter(|cx, rt, d, name| {
            let Some(k) = storage_kind(cx, d) else { return Ok(true) };
            let r = cx.host().storage_remove(k, name);
            r.map_err(|e| storage_err(cx, rt, e))?;
            Ok(true)
        })
        .named_enum(|cx, _, d| match storage_kind(cx, d) {
            Some(k) => cx.host().storage_keys(k).unwrap_or_default(),
            None => Vec::new(),
        })
        .obj(rt, reg);
    Ok(())
}

/// Iteradores de `URLSearchParams` y `FormData`, y ayudas de bytes.
pub(crate) fn install(cx: &Cx, rt: &mut Runtime) -> Res<()> {
    let f = rt
        .eval_internal(
            "(() => { 'use strict'; const d = (o, k, v) => Object.defineProperty(o, k, { value: v, writable: true, configurable: true, enumerable: typeof k === 'string' });\
             const apply = Reflect.apply, U8 = Uint8Array, gopd = Object.getOwnPropertyDescriptor, TA = Object.getPrototypeOf(Uint8Array).prototype;\
             const buf = gopd(TA, 'buffer').get, off = gopd(TA, 'byteOffset').get, len = gopd(TA, 'byteLength').get, set = TA.set;\
             for (const C of [URLSearchParams, FormData]) { const p = C.prototype, pairs = p.__pairs; delete p.__pairs;\
               const it = function* (k) { const a = apply(pairs, this, []); for (let i = 0; i < a.length; i++) yield k === 0 ? a[i][0] : k === 1 ? a[i][1] : a[i]; };\
               d(p, 'entries', function entries() { return apply(it, this, [2]); }); d(p, 'keys', function keys() { return apply(it, this, [0]); }); d(p, 'values', function values() { return apply(it, this, [1]); });\
               d(p, Symbol.iterator, p.entries); d(p, 'forEach', function forEach(cb, thisArg) { const a = apply(pairs, this, []); for (let i = 0; i < a.length; i++) apply(cb, thisArg, [a[i][1], a[i][0], this]); }); }\
             return { u8: b => new U8(b), copyBytesPrefix: (dst, src) => { const s = new U8(src); apply(set, new U8(apply(buf, dst, []), apply(off, dst, []), apply(len, dst, [])), [s]); },\
               hasIterator: o => typeof o[Symbol.iterator] === 'function', box: v => ({ __proto__: null, v }) }; })()",
            "rsm:data",
        )
        .map_err(|e| cx.jerr(e))?;
    for name in ["u8", "copyBytesPrefix", "hasIterator", "box"] {
        let v = rt.get_property(f, name).map_err(|e| cx.jerr(e))?;
        cx.set_misc(rt, name, v);
    }
    (crate::areas::areas().streams_install)(&cx.self_rc(), rt)?;
    if !crate::worker::is_worker(cx) {
        (crate::areas::areas().datatransfer_install)(&cx.self_rc(), rt)?;
    }
    Ok(())
}
