//! Respuestas opacas: su contenido lo tiene el navegador, no el renderer. Al guardar una, el motor
//! lo pide con el numero que lleva la respuesta; al devolverla, se lo deja al navegador y el
//! renderer solo recibe las marcas y otro numero. Lo que el renderer diga de una opaca (estado,
//! cabeceras o cuerpo) no se guarda nunca.
//!
//! En la cuota cuenta su contenido mas un relleno que pone el navegador al recibirla, a partir de
//! la particion, la URL de la respuesta y el numero que la red le puso, no de lo que dice: dos
//! respuestas iguales dan usos distintos y no se puede saber si lo son. El navegador reparte con
//! esa misma cuenta lo que guarda. Una que se guarda sin contenido cuenta [`MAX_OPAQUE`] mas su
//! relleno.

use rsm_cache_wire::{Failure, Headers, MARK_EMBEDDABLE, MARK_NO_CREDENTIALS, MARK_PARKED, MAX_BODY, MAX_URL_LIST, Response, ResponseType};
use rsm_idb::engine::{Client, OriginKey};

/// Lo mas que ocupa el contenido de una opaca; una mayor se guarda sin el.
pub const MAX_OPAQUE: usize = 16 << 20;

/// La cabecera de una guardada con el numero de su respuesta. No sale de aqui.
const ID: &str = "rsm-response-id";

/// Una respuesta opaca entera, como la trajo la red.
#[derive(Clone, Debug, PartialEq)]
pub struct Opaque {
    pub status: u16,
    pub status_text: String,
    pub headers: Headers,
    pub url_list: Vec<String>,
    /// Lo que decide quien con `Cross-Origin-Embedder-Policy` la puede recibir.
    pub embeddable: bool,
    pub credentials: bool,
    /// Numero de la respuesta de la red.
    pub identity: u64,
    /// Su relleno: cuenta en la cuota y en lo que guarda el navegador.
    pub padding: u64,
    pub body: Vec<u8>,
}

/// Lo que el navegador tiene con un numero.
pub enum Held {
    Yes(Box<Opaque>),
    /// No cabe entera en lo que guarda: de ella, lo que hace falta para anotarla.
    TooLarge {
        padding: u64,
        embeddable: bool,
        credentials: bool,
    },
    /// Su descarga fallo.
    Broken,
    /// No la tiene (o el numero no es de quien pregunta).
    Gone,
}

/// Donde el navegador guarda las opacas.
pub trait Bodies: Send + Sync {
    /// La que `client` tiene con el numero `token`, sin soltarla.
    fn held(&self, client: Client, token: u64) -> Held;
    /// Guarda una sacada de la cache de `part` para que `client` la pueda dar de respuesta; su
    /// numero.
    fn hold(&self, client: Client, part: &OriginKey, opaque: Opaque) -> Option<u64>;
}

fn has(h: &Headers, mark: (&str, &str)) -> bool {
    h.iter().any(|(n, v)| n == mark.0 && v == mark.1)
}

/// De unas cabeceras, las marcas conocidas (cada una, una vez).
fn marks(h: &Headers) -> Headers {
    let known = [MARK_EMBEDDABLE, MARK_NO_CREDENTIALS].into_iter();
    known.filter(|m| has(h, *m)).map(|(n, v)| (n.to_string(), v.to_string())).collect()
}

/// Sin nada de lo que la pagina no puede ver: solo sus marcas.
pub(crate) fn hidden(r: &Response) -> Response {
    Response { kind: r.kind, status: 0, status_text: String::new(), headers: marks(&r.headers), url_list: Vec::new(), body: Vec::new() }
}

/// Lo que se guarda y lo que hace falta para contarlo.
pub(crate) struct Kept {
    pub resp: Response,
    /// El relleno que le puso el navegador; `None` si ya no la tiene.
    pub padding: Option<u64>,
    /// Sin contenido: cuenta [`MAX_OPAQUE`].
    pub bare: bool,
}

fn marked(embeddable: bool, credentials: bool) -> Headers {
    let found = [(embeddable, MARK_EMBEDDABLE), (!credentials, MARK_NO_CREDENTIALS)];
    found.iter().filter(|m| m.0).map(|(_, (n, v))| (n.to_string(), v.to_string())).collect()
}

/// Lo que se guarda de una opaca que se pudo sacar: sus marcas salen de la red, no de lo que diga
/// el renderer, y no lleva cookies. Con los mismos limites que lo que se lee del disco.
fn entry(o: Opaque) -> Option<Kept> {
    let ours = |n: &str| n == MARK_EMBEDDABLE.0 || n == MARK_NO_CREDENTIALS.0 || n == ID || n.starts_with(MARK_PARKED);
    let mut headers: Headers = o.headers.into_iter().map(|(n, v)| (n.to_ascii_lowercase(), v)).collect();
    headers.retain(|(n, _)| !ours(n) && n != "set-cookie" && n != "set-cookie2");
    headers.extend(marked(o.embeddable, o.credentials));
    headers.push((ID.to_string(), o.identity.to_string()));
    // De la lista de URL solo cuentan la ultima y si hubo mas de una.
    let mut url_list = o.url_list;
    if url_list.len() > MAX_URL_LIST {
        url_list.drain(1..url_list.len() - 1);
    }
    let bare = Response { kind: ResponseType::Opaque, status: o.status, status_text: o.status_text, headers, url_list, body: Vec::new() };
    let mut resp = Response::from_item(&bare.to_item())?;
    (o.body.len() <= MAX_BODY).then(|| {
        resp.body = o.body;
        Kept { resp, padding: Some(o.padding), bare: false }
    })
}

/// La opaca que se va a guardar, a partir de la que manda el renderer.
pub(crate) fn resolve(bodies: Option<&dyn Bodies>, client: Client, sent: &Response) -> Result<Kept, Failure> {
    let token = sent.headers.iter().find_map(|(n, _)| n.strip_prefix(MARK_PARKED)?.parse().ok());
    let without = |resp, padding| Kept { resp, padding, bare: true };
    match token.zip(bodies).map(|(t, b)| b.held(client, t)) {
        Some(Held::Yes(o)) => entry(*o).ok_or(Failure::Quota),
        // No cabe: se guarda sin contenido, con las marcas de la red.
        Some(Held::TooLarge { padding, embeddable, credentials }) => {
            let mut resp = hidden(sent);
            resp.headers = marked(embeddable, credentials);
            Ok(without(resp, Some(padding)))
        }
        Some(Held::Broken) => Err(Failure::Type),
        // Sin numero, o ya no la tiene: queda solo con sus marcas.
        _ => Ok(without(hidden(sent), None)),
    }
}

/// Una guardada, como la recibe el renderer: de una opaca, las marcas y el numero con el que el
/// navegador tiene lo demas.
pub(crate) fn hand(bodies: Option<&dyn Bodies>, client: Client, part: &OriginKey, r: Response, padding: u64) -> Response {
    if r.kind != ResponseType::Opaque {
        return r;
    }
    let mut out = hidden(&r);
    // Sin contenido no hay nada que dejar al navegador.
    if r.status == 0 {
        return out;
    }
    let mut headers = r.headers;
    let (embeddable, credentials) = (has(&headers, MARK_EMBEDDABLE), !has(&headers, MARK_NO_CREDENTIALS));
    let identity = headers.iter().find(|(n, _)| n == ID).and_then(|(_, v)| v.parse().ok()).unwrap_or(0);
    headers.retain(|(n, _)| n != MARK_NO_CREDENTIALS.0 && n != MARK_EMBEDDABLE.0 && n != ID);
    let (status, status_text, url_list, body) = (r.status, r.status_text, r.url_list, r.body);
    let o = Opaque { status, status_text, headers, url_list, embeddable, credentials, identity, padding, body };
    if let Some(t) = bodies.and_then(|b| b.hold(client, part, o)) {
        out.headers.push((format!("{MARK_PARKED}{t}"), "1".into()));
    }
    out
}
