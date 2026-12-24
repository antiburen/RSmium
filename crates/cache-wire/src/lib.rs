//! Formato de los mensajes de Cache Storage entre el renderer (`rsm-webapi-cache`) y el navegador
//! (`rsm-cache`): listas de `rsm_idb::tlv` con un codigo de operacion.
//!
//! Este crate solo construye y lee mensajes. Leer valida la forma y los limites de todo (longitudes,
//! cuentas, tipos y bytes sobrantes): el que recibe nunca se fia de lo que llega. El navegador
//! decodifica las peticiones del renderer y lo trata como hostil (un mensaje que no se lee expulsa
//! al renderer); el renderer decodifica las respuestas.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

use rsm_idb::tlv::Item;

/// Mayor nombre de cache, en unidades UTF-16.
pub const MAX_NAME: usize = 1024;
/// Mayor URL, en bytes (como Fetch).
pub const MAX_URL: usize = 2 << 20;
/// Mayor metodo, en bytes.
pub const MAX_METHOD: usize = 64;
/// Cabeceras de una peticion o respuesta como mucho.
pub const MAX_HEADERS: usize = 256;
/// Bytes de todas las cabeceras de una peticion o respuesta como mucho.
pub const MAX_HEADER_BYTES: usize = 64 << 10;
/// Texto de estado como mucho, en bytes.
pub const MAX_STATUS_TEXT: usize = 1024;
/// URL de la lista de redirecciones como mucho (20 redirecciones y la primera).
pub const MAX_URL_LIST: usize = 21;
/// Mayor cuerpo de una entrada (cabe en un elemento de la corriente de `tlv`).
pub const MAX_BODY: usize = 128 << 20;
/// Operaciones de un lote (`put`, `delete`, `addAll`) como mucho.
pub const MAX_BATCH: usize = 1000;
/// Entradas de una respuesta de `matchAll` o `keys` como mucho (el resto se pide despues).
pub const MAX_RESULTS: usize = 1000;
/// Mayor llamada enmarcada en la corriente, en bytes: cabe el mayor `put` valido (un cuerpo de
/// [`MAX_BODY`] con su peticion y sus cabeceras). Un lote mayor no se manda: el renderer lo
/// rechaza antes (`QuotaExceededError`), y el navegador expulsa al que lo manda.
pub const MAX_CALL: usize = MAX_BODY + (16 << 20);
/// `Cache` abiertos (manejadores sin soltar) por documento o worker como mucho: el renderer no
/// abre mas (`QuotaExceededError`), y el navegador expulsa al que lo hace.
pub const MAX_HANDLES: usize = 10_000;
/// Bytes de llamadas sin respuesta de un renderer como mucho (sumando sus documentos y workers):
/// el renderer espera respuestas antes de mandar mas; pasarse expulsa.
pub const MAX_IN_FLIGHT: usize = 2 * MAX_CALL;

/// Codigos de operacion (renderer -> navegador).
mod op {
    pub const OPEN: u32 = 1;
    pub const HAS: u32 = 2;
    pub const DELETE: u32 = 3;
    pub const NAMES: u32 = 4;
    pub const MATCH: u32 = 5;
    pub const BATCH: u32 = 6;
    pub const RELEASE: u32 = 7;
    pub const GONE: u32 = 8;
    pub const ESTIMATE: u32 = 9;
}

/// Lo unico que lleva en sus cabeceras una respuesta opaca de un renderer: marcas que el navegador
/// pone al entregarla y el renderer devuelve con ella (la pagina no las ve). Dos se guardan con la
/// entrada, para decidir si un
/// documento con `Cross-Origin-Embedder-Policy` puede recuperarla. Aqui, la de que su
/// `Cross-Origin-Resource-Policy` deja incrustarla a quien la pidio: nombre y valor.
pub const MARK_EMBEDDABLE: (&str, &str) = ("cross-origin-resource-policy", "cross-origin");
/// La de que se pidio sin credenciales.
pub const MARK_NO_CREDENTIALS: (&str, &str) = ("rsm-no-credentials", "1");
/// Principio del nombre de la marca (con valor `1`) que lleva detras el numero con el que el
/// navegador tiene el contenido de una opaca.
pub const MARK_PARKED: &str = "rsm-parked-";

/// Tipo de una respuesta guardada.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResponseType {
    Basic,
    Cors,
    Default,
    Opaque,
    OpaqueRedirect,
    /// `Response.error()`: sin estado, cabeceras ni cuerpo.
    Error,
}

impl ResponseType {
    fn code(self) -> u32 {
        match self {
            ResponseType::Basic => 0,
            ResponseType::Cors => 1,
            ResponseType::Default => 2,
            ResponseType::Opaque => 3,
            ResponseType::OpaqueRedirect => 4,
            ResponseType::Error => 5,
        }
    }

    fn from_code(c: u32) -> Option<ResponseType> {
        Some(match c {
            0 => ResponseType::Basic,
            1 => ResponseType::Cors,
            2 => ResponseType::Default,
            3 => ResponseType::Opaque,
            4 => ResponseType::OpaqueRedirect,
            5 => ResponseType::Error,
            _ => return None,
        })
    }

    /// El cuerpo no se puede leer desde la pagina.
    pub fn is_opaque(self) -> bool {
        matches!(self, ResponseType::Opaque | ResponseType::OpaqueRedirect)
    }
}

/// Cabeceras: nombre (en minusculas) y valor.
pub type Headers = Vec<(String, String)>;

/// Peticion de una entrada o de una consulta.
#[derive(Clone, Debug, PartialEq)]
pub struct Request {
    pub url: String,
    pub method: String,
    pub headers: Headers,
}

/// Respuesta de una entrada.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub kind: ResponseType,
    pub status: u16,
    pub status_text: String,
    pub headers: Headers,
    pub url_list: Vec<String>,
    pub body: Vec<u8>,
}

/// `CacheQueryOptions`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Options {
    pub ignore_search: bool,
    pub ignore_method: bool,
    pub ignore_vary: bool,
}

/// Que devuelve una consulta.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// La primera respuesta (`match`).
    First,
    /// Todas las respuestas (`matchAll`).
    All,
    /// Todas las peticiones (`keys`).
    Keys,
}

/// Donde se consulta: una cache abierta o todas las de la particion (`caches.match`), quiza solo
/// la de un nombre.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    Handle(u32),
    Storage { cache_name: Option<Vec<u16>> },
}

/// Operacion de un lote.
#[derive(Clone, Debug, PartialEq)]
pub enum BatchOp {
    Put(Request, Response),
    Delete(Request, Options),
}

/// Peticion del renderer al navegador.
#[derive(Clone, Debug, PartialEq)]
pub enum Call {
    Open {
        name: Vec<u16>,
    },
    Has {
        name: Vec<u16>,
    },
    Delete {
        name: Vec<u16>,
    },
    Names,
    Match {
        target: Target,
        query: Option<Request>,
        options: Options,
        mode: Mode,
        skip: u32,
    },
    Batch {
        handle: u32,
        ops: Vec<BatchOp>,
    },
    /// La pagina ya no tiene ese `Cache` (sin respuesta).
    Release {
        handle: u32,
    },
    /// El contexto (un worker que termino) se va: el navegador suelta sus caches y su corriente
    /// (sin respuesta; nada puede llegar detras).
    Gone,
    /// `navigator.storage.estimate()`: uso de la particion.
    Estimate,
}

/// Error que la API convierte en una `DOMException` o un `TypeError`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Failure {
    Quota,
    InvalidState,
    Type,
    /// Fallo del almacenamiento del navegador (`UnknownError`).
    Unknown,
}

impl Failure {
    fn code(self) -> u32 {
        match self {
            Failure::Quota => 1,
            Failure::InvalidState => 2,
            Failure::Type => 3,
            Failure::Unknown => 4,
        }
    }

    fn from_code(c: u32) -> Option<Failure> {
        Some(match c {
            1 => Failure::Quota,
            2 => Failure::InvalidState,
            3 => Failure::Type,
            4 => Failure::Unknown,
            _ => return None,
        })
    }
}

/// Resultado de una peticion.
#[derive(Clone, Debug, PartialEq)]
pub enum Outcome {
    /// `open`: el manejador de la cache.
    Handle(u32),
    /// `has`, `delete` de una cache y de un lote con un solo `delete`.
    Bool(bool),
    /// `caches.keys()`.
    Names(Vec<Vec<u16>>),
    /// Consulta: las entradas (la respuesta falta en `keys`) y si quedan mas a partir de `skip`.
    Entries {
        entries: Vec<(Request, Option<Response>)>,
        more: bool,
    },
    /// Lote: si cada `delete` borro algo (los `put`, `true`).
    Batch(Vec<bool>),
    Failed(Failure),
    /// `estimate`: bytes de la particion en IndexedDB y en Cache Storage.
    Usage {
        idb: u64,
        cache: u64,
    },
}

/// Respuesta del navegador: el identificador de la peticion y su resultado.
#[derive(Clone, Debug, PartialEq)]
pub struct Reply {
    pub id: u32,
    pub outcome: Outcome,
}

// ---- escritura ----

fn num(n: u32) -> Item {
    Item::Num(n as f64)
}

fn s(v: &str) -> Item {
    Item::Bytes(v.as_bytes().to_vec())
}

fn headers_item(h: &Headers) -> Item {
    Item::List(h.iter().map(|(n, v)| Item::List(vec![s(n), s(v)])).collect())
}

impl Request {
    /// Como elemento de `tlv` (tambien para guardarla en disco).
    pub fn to_item(&self) -> Item {
        self.item()
    }

    /// Lee una peticion validandola (de un mensaje o del disco).
    pub fn from_item(i: &Item) -> Option<Request> {
        request(i)
    }

    fn item(&self) -> Item {
        Item::List(vec![s(&self.url), s(&self.method), headers_item(&self.headers)])
    }
}

impl Response {
    /// Como elemento de `tlv` (tambien para guardarla en disco).
    pub fn to_item(&self) -> Item {
        self.item()
    }

    /// Lee una respuesta validandola (de un mensaje o del disco).
    pub fn from_item(i: &Item) -> Option<Response> {
        response(i)
    }

    fn item(&self) -> Item {
        Item::List(vec![
            num(self.kind.code()),
            num(self.status as u32),
            s(&self.status_text),
            headers_item(&self.headers),
            Item::List(self.url_list.iter().map(|u| s(u)).collect()),
            Item::Bytes(self.body.clone()),
        ])
    }
}

impl Options {
    fn item(&self) -> Item {
        Item::List(vec![Item::Bool(self.ignore_search), Item::Bool(self.ignore_method), Item::Bool(self.ignore_vary)])
    }
}

impl Call {
    /// Mensaje de la peticion `id`.
    pub fn encode(&self, id: u32) -> Item {
        let mut v = vec![num(0), num(id)];
        match self {
            Call::Open { name } => {
                v[0] = num(op::OPEN);
                v.push(Item::Str(name.clone()));
            }
            Call::Has { name } => {
                v[0] = num(op::HAS);
                v.push(Item::Str(name.clone()));
            }
            Call::Delete { name } => {
                v[0] = num(op::DELETE);
                v.push(Item::Str(name.clone()));
            }
            Call::Names => v[0] = num(op::NAMES),
            Call::Match { target, query, options, mode, skip } => {
                v[0] = num(op::MATCH);
                v.push(match target {
                    Target::Handle(h) => num(*h),
                    Target::Storage { cache_name: Some(n) } => Item::Str(n.clone()),
                    Target::Storage { cache_name: None } => Item::Null,
                });
                v.push(query.as_ref().map_or(Item::Null, Request::item));
                v.push(options.item());
                v.push(num(match mode {
                    Mode::First => 0,
                    Mode::All => 1,
                    Mode::Keys => 2,
                }));
                v.push(num(*skip));
            }
            Call::Batch { handle, ops } => {
                v[0] = num(op::BATCH);
                v.push(num(*handle));
                v.push(Item::List(
                    ops.iter()
                        .map(|o| match o {
                            BatchOp::Put(r, p) => Item::List(vec![num(0), r.item(), p.item()]),
                            BatchOp::Delete(r, o) => Item::List(vec![num(1), r.item(), o.item()]),
                        })
                        .collect(),
                ));
            }
            Call::Release { handle } => {
                v[0] = num(op::RELEASE);
                v.push(num(*handle));
            }
            Call::Gone => v[0] = num(op::GONE),
            Call::Estimate => v[0] = num(op::ESTIMATE),
        }
        Item::List(v)
    }

    /// Lee una peticion. `None` si no tiene la forma o pasa algun limite.
    pub fn decode(item: &Item) -> Option<(u32, Call)> {
        let l = item.list()?;
        let code = l.first()?.u32()?;
        let id = l.get(1)?.u32()?;
        let args = &l[2..];
        let call = match (code, args) {
            (op::OPEN, [n]) => Call::Open { name: name(n)? },
            (op::HAS, [n]) => Call::Has { name: name(n)? },
            (op::DELETE, [n]) => Call::Delete { name: name(n)? },
            (op::NAMES, []) => Call::Names,
            (op::MATCH, [t, q, o, m, sk]) => Call::Match {
                target: match t {
                    Item::Null => Target::Storage { cache_name: None },
                    Item::Str(_) => Target::Storage { cache_name: Some(name(t)?) },
                    other => Target::Handle(other.u32()?),
                },
                query: if matches!(q, Item::Null) { None } else { Some(request(q)?) },
                options: options(o)?,
                mode: match m.u32()? {
                    0 => Mode::First,
                    1 => Mode::All,
                    2 => Mode::Keys,
                    _ => return None,
                },
                skip: sk.u32()?,
            },
            (op::BATCH, [h, ops]) => {
                let ops = ops.list()?;
                if ops.is_empty() || ops.len() > MAX_BATCH {
                    return None;
                }
                let mut out = Vec::with_capacity(ops.len());
                for o in ops {
                    out.push(match o.list()? {
                        [k, r, p] if k.u32()? == 0 => BatchOp::Put(request(r)?, response(p)?),
                        [k, r, p] if k.u32()? == 1 => BatchOp::Delete(request(r)?, options(p)?),
                        _ => return None,
                    });
                }
                Call::Batch { handle: h.u32()?, ops: out }
            }
            (op::RELEASE, [h]) => Call::Release { handle: h.u32()? },
            (op::GONE, []) => Call::Gone,
            (op::ESTIMATE, []) => Call::Estimate,
            _ => return None,
        };
        Some((id, call))
    }
}

impl Reply {
    pub fn encode(&self) -> Item {
        let mut v = vec![num(self.id)];
        match &self.outcome {
            Outcome::Handle(h) => v.extend([num(0), num(*h)]),
            Outcome::Bool(b) => v.extend([num(1), Item::Bool(*b)]),
            Outcome::Names(n) => v.extend([num(2), Item::List(n.iter().map(|x| Item::Str(x.clone())).collect())]),
            Outcome::Entries { entries, more } => v.extend([
                num(3),
                Item::List(entries.iter().map(|(q, r)| Item::List(vec![q.item(), r.as_ref().map_or(Item::Null, Response::item)])).collect()),
                Item::Bool(*more),
            ]),
            Outcome::Batch(b) => v.extend([num(4), Item::List(b.iter().map(|x| Item::Bool(*x)).collect())]),
            Outcome::Failed(f) => v.extend([num(5), num(f.code())]),
            Outcome::Usage { idb, cache } => v.extend([num(6), bytes_num(*idb), bytes_num(*cache)]),
        }
        Item::List(v)
    }

    /// Lee una respuesta del navegador (el renderer tampoco se fia).
    pub fn decode(item: &Item) -> Option<Reply> {
        let l = item.list()?;
        let id = l.first()?.u32()?;
        let outcome = match (l.get(1)?.u32()?, &l[2..]) {
            (0, [h]) => Outcome::Handle(h.u32()?),
            (1, [b]) => Outcome::Bool(b.bool()?),
            (2, [n]) => {
                let n = n.list()?;
                Outcome::Names(n.iter().map(name).collect::<Option<_>>()?)
            }
            (3, [e, more]) => {
                let e = e.list()?;
                if e.len() > MAX_RESULTS {
                    return None;
                }
                let mut entries = Vec::with_capacity(e.len());
                for x in e {
                    match x.list()? {
                        [q, Item::Null] => entries.push((request(q)?, None)),
                        [q, r] => entries.push((request(q)?, Some(response(r)?))),
                        _ => return None,
                    }
                }
                Outcome::Entries { entries, more: more.bool()? }
            }
            (4, [b]) => Outcome::Batch(b.list()?.iter().map(Item::bool).collect::<Option<_>>()?),
            (5, [f]) => Outcome::Failed(Failure::from_code(f.u32()?)?),
            (6, [i, c]) => Outcome::Usage { idb: bytes_of(i)?, cache: bytes_of(c)? },
            _ => return None,
        };
        Some(Reply { id, outcome })
    }
}

/// Un tamano en bytes como numero (exacto hasta 2^53).
fn bytes_num(n: u64) -> Item {
    Item::Num(n.min(1 << 53) as f64)
}

fn bytes_of(i: &Item) -> Option<u64> {
    let Item::Num(n) = *i else { return None };
    (n >= 0.0 && n <= (1u64 << 53) as f64 && n.fract() == 0.0).then_some(n as u64)
}

/// Identificador de una llamada enmarcada (el cuerpo de la trama, sin su longitud) sin
/// decodificarla entera: para quien solo la reenvia y lleva la cuenta de lo pendiente (la ventana,
/// con las de sus workers). `Some(0)` si no espera respuesta; `None` si no empieza como una llamada.
pub fn peek_call_id(body: &[u8]) -> Option<u32> {
    let id = peek_num(body, 1)?;
    let op = peek_num(body, 0)?;
    // Las que no tienen respuesta llevan 0.
    Some(if op == op::RELEASE || op == op::GONE { 0 } else { id })
}

/// Identificador de una respuesta enmarcada, sin decodificarla entera.
pub fn peek_reply_id(body: &[u8]) -> Option<u32> {
    peek_num(body, 0)
}

/// El numero entero `i` (0 o 1) del principio de una lista codificada.
fn peek_num(body: &[u8], i: usize) -> Option<u32> {
    let (mut list, mut n) = (Vec::new(), Vec::new());
    Item::List(Vec::new()).encode(&mut list);
    Item::Num(0.0).encode(&mut n);
    let (lt, nt) = (list[0], n[0]);
    let count = u32::from_le_bytes(body.get(1..5)?.try_into().ok()?) as usize;
    if body.first() != Some(&lt) || count <= i {
        return None;
    }
    let at = 5 + i * 9;
    if body.get(at) != Some(&nt) {
        return None;
    }
    let x = f64::from_bits(u64::from_le_bytes(body.get(at + 1..at + 9)?.try_into().ok()?));
    (x >= 0.0 && x <= f64::from(u32::MAX) && x.fract() == 0.0).then_some(x as u32)
}

// ---- lectura ----

fn name(i: &Item) -> Option<Vec<u16>> {
    let s = i.as_str()?;
    (s.len() <= MAX_NAME).then(|| s.to_vec())
}

/// Texto de como mucho `max` bytes.
fn text(i: &Item, max: usize) -> Option<String> {
    match i {
        Item::Bytes(b) if b.len() <= max => String::from_utf8(b.clone()).ok(),
        _ => None,
    }
}

fn headers(i: &Item) -> Option<Headers> {
    let l = i.list()?;
    if l.len() > MAX_HEADERS {
        return None;
    }
    let mut total = 0usize;
    let mut out = Vec::with_capacity(l.len());
    for h in l {
        let [n, v] = h.list()? else { return None };
        let n = text(n, MAX_HEADER_BYTES)?;
        let v = text(v, MAX_HEADER_BYTES)?;
        total += n.len() + v.len();
        // Nombres validos de HTTP, ya en minusculas; valores sin saltos de linea ni NUL.
        let token = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"!#$%&'*+-.^_`|~".contains(&c);
        if total > MAX_HEADER_BYTES || n.is_empty() || !n.bytes().all(token) || v.bytes().any(|c| c == 0 || c == b'\r' || c == b'\n') {
            return None;
        }
        out.push((n, v));
    }
    Some(out)
}

/// URL http(s) sin espacios ni caracteres de control (la serializa el renderer).
fn url(i: &Item) -> Option<String> {
    let u = text(i, MAX_URL)?;
    let lower = u.get(..8).map(str::to_ascii_lowercase).unwrap_or_default();
    let ok = (lower.starts_with("http://") || lower.starts_with("https://")) && u.bytes().all(|c| c > 0x20 && c != 0x7F);
    ok.then_some(u)
}

fn request(i: &Item) -> Option<Request> {
    let [u, m, h] = i.list()? else { return None };
    let method = text(m, MAX_METHOD)?;
    if method.is_empty() || !method.bytes().all(|c| c.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&c)) {
        return None;
    }
    Some(Request { url: url(u)?, method, headers: headers(h)? })
}

fn response(i: &Item) -> Option<Response> {
    let [k, st, txt, h, ul, b] = i.list()? else { return None };
    let kind = ResponseType::from_code(k.u32()?)?;
    let status = u16::try_from(st.u32()?).ok().filter(|s| *s <= 999)?;
    let urls = ul.list()?;
    if urls.len() > MAX_URL_LIST {
        return None;
    }
    let body = match b {
        Item::Bytes(b) if b.len() <= MAX_BODY => b.clone(),
        _ => return None,
    };
    Some(Response {
        kind,
        status,
        status_text: text(txt, MAX_STATUS_TEXT)?,
        headers: headers(h)?,
        url_list: urls.iter().map(url).collect::<Option<_>>()?,
        body,
    })
}

fn options(i: &Item) -> Option<Options> {
    let [a, b, c] = i.list()? else { return None };
    Some(Options { ignore_search: a.bool()?, ignore_method: b.bool()?, ignore_vary: c.bool()? })
}

#[cfg(test)]
mod tests;
