//! Claves de acceso (`navigator.credentials`). El renderer solo manda el reto y las opciones:
//! aqui se decide quien puede pedir, el origen, el `rp.id` y el `clientDataJSON`, y se llama al
//! proveedor (el de Windows, con su dialogo) en un hilo. Una peticion a la vez.
//!
//! Cada peticion pasa por la interfaz ([`PageEvent::PasskeyRequest`]), que comprueba que la
//! pestana tiene el foco y dice sobre que ventana va el dialogo ([`Processes::passkey_reply`]).
//! Se cancela si la pagina la aborta, navega o se cierra.

mod response;

#[cfg(any(test, feature = "pruebas"))]
pub mod fake;

use super::{HostMsg, PageEvent, Processes};
use rsm_net::permissions_policy::Feature;
use rsm_protocol::credentials::{self as wire, CredentialsError, CredentialsEvent, CredentialsOp};
use rsm_protocol::{DocumentId, PageId, ToRenderer};
use rsm_sys::webauthn::{Asserted, Attachment, Attested, Cancel, Conveyance, Credential, Failure, GetRequest, MakeRequest, Owner, Requirement};
use rsm_url::{Host, Origin, psl};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

/// El plazo que pide el sitio se ajusta a este intervalo (Chrome no baja de tres minutos); sin
/// pedirlo, el maximo.
const MIN_TIMEOUT_MS: u32 = 180_000;
const MAX_TIMEOUT_MS: u32 = 600_000;
/// Consultas de disponibilidad esperando a la vez, de todas las paginas.
const MAX_QUERIES: usize = 256;

pub(crate) enum Request {
    Make(MakeRequest),
    Get(GetRequest),
}

pub(crate) enum Outcome {
    Made(Attested),
    Got(Asserted),
}

struct Pending {
    token: u64,
    host: u32,
    page: PageId,
    doc: DocumentId,
    id: u32,
    cancel: Cancel,
    /// Hasta que la interfaz contesta.
    request: Option<Request>,
    creating: bool,
    client_data: Vec<u8>,
    attestation: Conveyance,
}

/// Un `isUserVerifyingPlatformAuthenticatorAvailable()` sin contestar.
struct Query {
    host: u32,
    page: PageId,
    doc: DocumentId,
    id: u32,
    private: bool,
}

/// La peticion en curso, si la hay, y las consultas en espera.
#[derive(Default)]
pub(crate) struct Passkeys {
    pending: Option<Pending>,
    last_token: u64,
    queries: Vec<Query>,
    /// Ya hay un hilo preguntando al sistema.
    querying: bool,
}

fn requirement(r: wire::Requirement) -> Requirement {
    match r {
        wire::Requirement::Required => Requirement::Required,
        wire::Requirement::Preferred => Requirement::Preferred,
        wire::Requirement::Discouraged => Requirement::Discouraged,
    }
}

fn descriptors(list: &[wire::Descriptor]) -> Vec<Credential> {
    list.iter().map(|d| Credential { id: d.id.0.clone(), transports: d.transports }).collect()
}

fn timeout(asked: Option<u32>) -> u32 {
    asked.map_or(MAX_TIMEOUT_MS, |t| t.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS))
}

/// El dominio de `origin`, si desde el se pueden usar claves de acceso: `https`, o `http` en
/// `localhost`, y con nombre (no una direccion IP).
fn caller_domain(origin: &Origin) -> Result<String, CredentialsError> {
    if origin.is_opaque() {
        return Err(CredentialsError::OpaqueOrigin);
    }
    let domain = match origin.host() {
        Some(Host::Domain(d)) => d.clone(),
        _ => String::new(),
    };
    let local = domain == "localhost" || domain.ends_with(".localhost");
    match origin.scheme() {
        Some("https") => {}
        Some("http") if local => {}
        _ => return Err(CredentialsError::InsecureProtocol),
    }
    if domain.is_empty() { Err(CredentialsError::InvalidDomain) } else { Ok(domain) }
}

/// El `rp.id` es el dominio o un sufijo suyo que no llegue a ser un sufijo publico.
fn may_claim(domain: &str, rp_id: &str) -> bool {
    rp_id == domain
        || (domain.len() > rp_id.len()
            && domain.ends_with(rp_id)
            && domain.as_bytes()[domain.len() - rp_id.len() - 1] == b'.'
            && !rp_id.starts_with('.')
            && psl::registrable_domain(rp_id).is_some())
}

fn json_string(out: &mut String, s: &str) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if u32::from(c) < 0x20 => out.push_str(&format!("\\u{:04x}", u32::from(c))),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `CollectedClientData` en el orden y con el escapado que pide la especificacion; `top` es el
/// origen de la pestana cuando quien pide esta en un marco de otro origen.
fn client_data_json(kind: &str, challenge: &[u8], origin: &str, top: Option<&str>) -> Vec<u8> {
    let mut out = String::from("{\"type\":");
    json_string(&mut out, kind);
    out.push_str(",\"challenge\":");
    json_string(&mut out, &rsm_codec::base64::encode_url(challenge, false));
    out.push_str(",\"origin\":");
    json_string(&mut out, origin);
    match top {
        Some(top) => {
            out.push_str(",\"crossOrigin\":true,\"topOrigin\":");
            json_string(&mut out, top);
        }
        None => out.push_str(",\"crossOrigin\":false"),
    }
    out.push('}');
    out.into_bytes()
}

/// Ejecuta la llamada bloqueante y la aborta si pasa su plazo.
fn ask(provider: &dyn rsm_sys::webauthn::Authenticator, owner: Owner, request: &Request, cancel: &Cancel) -> Result<Outcome, Failure> {
    let limit = Duration::from_millis(u64::from(match request {
        Request::Make(m) => m.timeout_ms,
        Request::Get(g) => g.timeout_ms,
    }));
    let (done, finished) = channel::<()>();
    let watched = cancel.clone();
    // Si no se puede crear el hilo vigilante, queda el plazo que se le pasa al sistema.
    let _ = std::thread::Builder::new().name("rsm-passkey-plazo".into()).spawn(move || {
        if finished.recv_timeout(limit) == Err(RecvTimeoutError::Timeout) {
            watched.cancel();
        }
    });
    let result = match request {
        Request::Make(m) => provider.make_credential(owner, m, cancel).map(Outcome::Made),
        Request::Get(g) => provider.get_assertion(owner, g, cancel).map(Outcome::Got),
    };
    drop(done);
    result
}

impl Processes {
    fn passkey_answer(&self, host: u32, page: PageId, doc: DocumentId, event: CredentialsEvent) {
        let Some(h) = self.hosts.get(&host) else { return };
        let (CredentialsEvent::Created { id, .. }
        | CredentialsEvent::Asserted { id, .. }
        | CredentialsEvent::Failed { id, .. }
        | CredentialsEvent::Available { id, .. }) = event;
        let message = ToRenderer::Credentials { page, doc, event };
        let fits = crate::delivery::checked(&message);
        let bytes = message.encode();
        // Perder una respuesta dejaria la promesa sin resolver: las pequenas van por la reserva
        // de control, y si una grande no cabe se avisa del fallo por ella.
        if fits && (h.chan.send_control(bytes.clone()).is_ok() || h.chan.send(bytes).is_ok()) {
            return;
        }
        let lost = ToRenderer::Credentials { page, doc, event: CredentialsEvent::Failed { id, error: CredentialsError::Unknown } };
        let _ = h.chan.send_control(lost.encode());
    }

    pub(super) fn on_credentials(&mut self, host: u32, page: PageId, doc: DocumentId, op: CredentialsOp, out: &mut Vec<PageEvent>) {
        let id = match &op {
            CredentialsOp::Create { id, .. } | CredentialsOp::Get { id, .. } | CredentialsOp::Available { id } => *id,
            CredentialsOp::Abort { id } => {
                let id = *id;
                return self.passkeys_gone(|p| p.page == page && p.doc == doc && p.id == id);
            }
        };
        let private = self.pages.get(&page).is_some_and(|p| p.net.incognito);
        if matches!(op, CredentialsOp::Available { .. }) {
            if self.passkeys.queries.len() >= MAX_QUERIES {
                return self.passkey_answer(host, page, doc, CredentialsEvent::Available { id, available: false });
            }
            self.passkeys.queries.push(Query { host, page, doc, id, private });
            return self.passkey_query();
        }
        match self.prepare_passkey(page, op) {
            Ok((request, client_data, attestation)) => {
                self.passkeys.last_token += 1;
                let token = self.passkeys.last_token;
                let creating = matches!(request, Request::Make(_));
                let cancel = Cancel::default();
                self.passkeys.pending = Some(Pending { token, host, page, doc, id, cancel, request: Some(request), creating, client_data, attestation });
                out.push(PageEvent::PasskeyRequest { page: self.top_of(page), token });
            }
            Err(error) => self.passkey_answer(host, page, doc, CredentialsEvent::Failed { id, error }),
        }
    }

    /// Pregunta al sistema en un hilo (puede tardar), de uno en uno.
    fn passkey_query(&mut self) {
        let Some(private) = self.passkeys.queries.first().map(|q| q.private) else { return };
        if self.passkeys.querying {
            return;
        }
        self.passkeys.querying = self.cfg.passkeys.clone().is_some_and(|provider| {
            let inbox = self.inbox.clone();
            std::thread::Builder::new()
                .name("rsm-passkey-consulta".into())
                .spawn(move || {
                    let available = provider.platform_available(private);
                    inbox.push(HostMsg::PasskeyAvailable { private, available });
                })
                .is_ok()
        });
        if !self.passkeys.querying {
            self.on_passkey_available(private, false);
        }
    }

    /// Contesta las consultas de ese modo y sigue con las que queden.
    pub(super) fn on_passkey_available(&mut self, private: bool, available: bool) {
        self.passkeys.querying = false;
        let (ready, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut self.passkeys.queries).into_iter().partition(|q| q.private == private);
        self.passkeys.queries = waiting;
        for q in ready {
            self.passkey_answer(q.host, q.page, q.doc, CredentialsEvent::Available { id: q.id, available });
        }
        self.passkey_query();
    }

    /// Las comprobaciones del navegador, en el orden de Chrome, y lo que se pedira al proveedor.
    fn prepare_passkey(&mut self, page: PageId, op: CredentialsOp) -> Result<(Request, Vec<u8>, Conveyance), CredentialsError> {
        if self.cfg.passkeys.is_none() {
            return Err(CredentialsError::NotAllowed);
        }
        if self.passkeys.pending.is_some() {
            return Err(CredentialsError::Pending);
        }
        let ancestors = self.ancestor_origins(page);
        let p = self.pages.get_mut(&page).ok_or(CredentialsError::NotAllowed)?;
        let ctx = p.ctx.as_ref().ok_or(CredentialsError::NotAllowed)?;
        let creating = matches!(op, CredentialsOp::Create { .. });
        let feature = if creating { Feature::PublicKeyCredentialsCreate } else { Feature::PublicKeyCredentialsGet };
        if !ctx.policy.enabled(feature) {
            return Err(CredentialsError::PolicyBlocked);
        }
        let domain = caller_domain(&ctx.origin)?;
        // Contexto seguro: tambien todo lo que lo contiene.
        if ancestors.iter().any(|o| !o.is_potentially_trustworthy()) {
            return Err(CredentialsError::InsecureProtocol);
        }
        let origin = ctx.origin.serialize();
        let cross = ancestors.iter().any(|o| !o.same_origin(&ctx.origin));
        let top = cross.then(|| ancestors.last().map_or_else(|| "null".into(), Origin::serialize));
        let asked = match &op {
            CredentialsOp::Create { request, .. } => &request.rp_id,
            CredentialsOp::Get { request, .. } => &request.rp_id,
            _ => &None,
        };
        let rp_id = asked.clone().unwrap_or_else(|| domain.clone());
        if !may_claim(&domain, &rp_id) {
            return Err(CredentialsError::BadRelyingPartyId);
        }
        // Registrar desde un marco de otro origen gasta un gesto del usuario en el.
        if creating && cross {
            let gesture = p.last_input.filter(|t| t.elapsed() < self.cfg.user_activation && p.passkey_input.is_none_or(|used| *t > used));
            let Some(gesture) = gesture else { return Err(CredentialsError::ActivationRequired) };
            p.passkey_input = Some(gesture);
        }
        if !self.pages.get(&self.top_of(page)).is_some_and(|t| t.visible) {
            return Err(CredentialsError::NotFocused);
        }
        let private_mode = self.pages.get(&page).is_some_and(|p| p.net.incognito);
        Ok(match op {
            CredentialsOp::Create { request: c, .. } => {
                let attestation = match c.attestation {
                    wire::Conveyance::None => Conveyance::None,
                    wire::Conveyance::Indirect => Conveyance::Indirect,
                    wire::Conveyance::Direct => Conveyance::Direct,
                };
                let data = client_data_json("webauthn.create", &c.challenge.0, &origin, top.as_deref());
                let make = MakeRequest {
                    rp_id,
                    rp_name: c.rp_name,
                    user_id: c.user_id.0,
                    user_name: c.user_name,
                    user_display_name: c.user_display_name,
                    algorithms: c.algorithms,
                    client_data_json: data.clone(),
                    timeout_ms: timeout(c.timeout_ms),
                    attachment: match c.attachment {
                        wire::Attachment::Any => Attachment::Any,
                        wire::Attachment::Platform => Attachment::Platform,
                        wire::Attachment::CrossPlatform => Attachment::CrossPlatform,
                    },
                    resident_key: requirement(c.resident_key),
                    user_verification: requirement(c.user_verification),
                    attestation,
                    exclude: descriptors(&c.exclude),
                    private_mode,
                };
                (Request::Make(make), data, attestation)
            }
            CredentialsOp::Get { request: g, .. } => {
                let data = client_data_json("webauthn.get", &g.challenge.0, &origin, top.as_deref());
                let get = GetRequest {
                    rp_id,
                    client_data_json: data.clone(),
                    timeout_ms: timeout(g.timeout_ms),
                    allow: descriptors(&g.allow),
                    user_verification: requirement(g.user_verification),
                    private_mode,
                };
                (Request::Get(get), data, Conveyance::None)
            }
            CredentialsOp::Abort { .. } | CredentialsOp::Available { .. } => return Err(CredentialsError::NotAllowed),
        })
    }

    /// La interfaz contesta a [`PageEvent::PasskeyRequest`]: la ventana sobre la que va el
    /// dialogo, o `None` si la pestana no tiene el foco.
    pub fn passkey_reply(&mut self, token: u64, owner: Option<Owner>) {
        let Some(pending) = self.passkeys.pending.as_mut().filter(|p| p.token == token) else { return };
        let Some(request) = pending.request.take() else { return };
        let cancel = pending.cancel.clone();
        let started = owner.zip(self.cfg.passkeys.clone()).is_some_and(|(owner, provider)| {
            let inbox = self.inbox.clone();
            std::thread::Builder::new()
                .name("rsm-passkey".into())
                .spawn(move || {
                    let result = ask(provider.as_ref(), owner, &request, &cancel);
                    inbox.push(HostMsg::Passkey { token, result });
                })
                .is_ok()
        });
        if !started && let Some(p) = self.passkeys.pending.take() {
            let error = if owner.is_none() { CredentialsError::NotFocused } else { CredentialsError::Unknown };
            self.passkey_answer(p.host, p.page, p.doc, CredentialsEvent::Failed { id: p.id, error });
        }
    }

    pub(super) fn on_passkey_done(&mut self, token: u64, result: Result<Outcome, Failure>) {
        // Cancelada o de un documento que ya no esta: no hay a quien contestar.
        let Some(p) = self.passkeys.pending.take_if(|p| p.token == token) else { return };
        // Como Chrome: un alta que acaba con la pestana oculta no se entrega (aunque la clave
        // ya exista en el autenticador); una firma si. El dialogo no se cierra al cambiar.
        let hidden = p.creating && !self.pages.get(&self.top_of(p.page)).is_some_and(|t| t.visible);
        let event = match hidden {
            true => CredentialsEvent::Failed { id: p.id, error: CredentialsError::NotFocused },
            false => response::event(&p, result),
        };
        self.passkey_answer(p.host, p.page, p.doc, event);
    }

    /// Cancela la peticion en curso si cumple `gone`.
    fn passkeys_gone(&mut self, gone: impl Fn(&Pending) -> bool) {
        if let Some(p) = self.passkeys.pending.take_if(|p| gone(p)) {
            p.cancel.cancel();
        }
    }

    /// El documento de `page` cambia o desaparece (tambien si es la pestana de quien pidio).
    pub(crate) fn passkeys_page_gone(&mut self, page: PageId) {
        let Some(asking) = self.passkeys.pending.as_ref().map(|p| p.page) else { return };
        let top = self.top_of(asking);
        self.passkeys_gone(|p| p.page == page || top == page);
    }

    pub(crate) fn passkeys_host_gone(&mut self, host: u32) {
        self.passkeys.queries.retain(|q| q.host != host);
        self.passkeys_gone(|p| p.host == host);
    }

    /// Si hay una peticion esperando al usuario (pruebas y diagnostico).
    pub fn passkey_pending(&self) -> bool {
        self.passkeys.pending.is_some()
    }
}

#[cfg(test)]
mod tests;
