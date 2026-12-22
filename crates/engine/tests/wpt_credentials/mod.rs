//! Claves de acceso en el arnes de WPT: hace de navegador, con lo justo de sus reglas para estas
//! pruebas (las de verdad se prueban en `rsm-host`), y tiene el autenticador virtual que maneja
//! `test_driver`. Solo existe en esta prueba: el navegador no incluye nada de esto.

mod authenticator;

use super::common::Test;
use authenticator::{Config, Protocol, Virtual};
use rsm_sys::webauthn::{self as sys, Authenticator, Cancel, Owner};
use rsm_url::{Host, Url, psl};
use rsm_webapi::credentials::{self as wire, CredentialsError, CredentialsEvent, CredentialsOp};

/// La parte de `testdriver-vendor.js` de los autenticadores virtuales: cada orden espera en una
/// cola a que el arnes la atienda.
pub const TESTDRIVER: &str = r#"
window.__driver = [];
if (window.test_driver_internal) {
  const ask = (name, args) => new Promise(resolve => __driver.push({
    line: [name, ...Object.entries(args).map(([k, v]) => k + '=' + v)].join(' '), resolve }));
  test_driver_internal.add_virtual_authenticator = config => ask('add', config);
  test_driver_internal.remove_virtual_authenticator = id => ask('remove', { id });
  test_driver_internal.add_credential = (id, credential) => ask('credential', Object.assign({ id }, credential));
}
"#;

/// Vueltas del arnes que espera una peticion que el usuario del autenticador no consiente
/// (tiempo simulado, no real) antes de darla por vencida.
const UNANSWERED_TURNS: u32 = 200;
/// Plazo que se pide al autenticador si el sitio no dice otro (el virtual no lo usa).
const TIMEOUT_MS: u32 = 600_000;

#[derive(Default)]
pub struct Browser {
    authenticators: Vec<(u32, Virtual)>,
    last_id: u32,
    /// Peticiones de marco ya miradas.
    frames: usize,
    /// Peticion sin consentimiento y las vueltas que le quedan.
    unanswered: Option<(u32, u32)>,
}

fn requirement(r: wire::Requirement) -> sys::Requirement {
    match r {
        wire::Requirement::Required => sys::Requirement::Required,
        wire::Requirement::Preferred => sys::Requirement::Preferred,
        wire::Requirement::Discouraged => sys::Requirement::Discouraged,
    }
}

fn credentials(list: &[wire::Descriptor]) -> Vec<sys::Credential> {
    list.iter().map(|d| sys::Credential { id: d.id.clone(), transports: d.transports }).collect()
}

/// El origen que pide y su `rp.id`: `https` (o `http` en `localhost`) con nombre, y un `rp.id`
/// que sea su dominio o un sufijo que no llegue a sufijo publico.
fn relying_party(t: &Test, asked: &Option<String>) -> Result<(String, String), CredentialsError> {
    let url = Url::parse(&t.host.doc_url).map_err(|_| CredentialsError::OpaqueOrigin)?;
    let origin = url.origin();
    if origin.is_opaque() {
        return Err(CredentialsError::OpaqueOrigin);
    }
    let domain = match origin.host() {
        Some(Host::Domain(d)) => d.clone(),
        _ => String::new(),
    };
    let local = domain == "localhost" || domain.ends_with(".localhost");
    if !(origin.scheme() == Some("https") || origin.scheme() == Some("http") && local) {
        return Err(CredentialsError::InsecureProtocol);
    }
    if domain.is_empty() {
        return Err(CredentialsError::InvalidDomain);
    }
    let rp_id = asked.clone().unwrap_or_else(|| domain.clone());
    if rp_id != domain && !(domain.ends_with(&format!(".{rp_id}")) && psl::registrable_domain(&rp_id).is_some()) {
        return Err(CredentialsError::BadRelyingPartyId);
    }
    Ok((origin.serialize(), rp_id))
}

/// Ni el origen ni el reto en base64url tienen nada que escapar.
fn client_data_json(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
    let challenge = rsm_codec::base64::encode_url(challenge, false);
    format!(r#"{{"type":"{kind}","challenge":"{challenge}","origin":"{origin}","crossOrigin":false}}"#).into_bytes()
}

fn attachment_of(used: u32) -> Option<wire::Attachment> {
    Some(if used == sys::TRANSPORT_INTERNAL { wire::Attachment::Platform } else { wire::Attachment::CrossPlatform })
}

fn rejection(failure: sys::Failure, creating: bool) -> CredentialsError {
    match failure {
        sys::Failure::InvalidState if creating => CredentialsError::Excluded,
        sys::Failure::Unknown => CredentialsError::Unknown,
        _ => CredentialsError::NotAllowed,
    }
}

impl Browser {
    /// Atiende una orden de `test_driver`; devuelve lo que resuelve su promesa.
    fn drive(&mut self, line: &str) -> String {
        let mut words = line.split(' ');
        let name = words.next().unwrap_or("");
        let args: std::collections::HashMap<&str, &str> = words.filter_map(|w| w.split_once('=')).collect();
        let text = |k: &str| args.get(k).copied().unwrap_or("");
        let flag = |k: &str, default: bool| args.get(k).map_or(default, |v| *v == "true");
        let bytes = |k: &str| rsm_codec::base64::decode_url(text(k).as_bytes()).unwrap_or_default();
        let id = text("id").parse().unwrap_or(0);
        match name {
            "add" => {
                let config = Config {
                    protocol: match text("protocol") {
                        "ctap2" => Protocol::Ctap20,
                        "ctap2_1" => Protocol::Ctap21,
                        _ => Protocol::U2f,
                    },
                    transport: match text("transport") {
                        "nfc" => sys::TRANSPORT_NFC,
                        "ble" => sys::TRANSPORT_BLE,
                        "internal" => sys::TRANSPORT_INTERNAL,
                        _ => sys::TRANSPORT_USB,
                    },
                    resident_key: flag("hasResidentKey", false),
                    user_verification: flag("hasUserVerification", false),
                    consenting: flag("isUserConsenting", true),
                    verified: flag("isUserVerified", false),
                };
                self.last_id += 1;
                self.authenticators.push((self.last_id, Virtual::new(config)));
                return self.last_id.to_string();
            }
            "remove" => self.authenticators.retain(|a| a.0 != id),
            "credential" => {
                if let Some((_, a)) = self.authenticators.iter().find(|a| a.0 == id) {
                    let counter = text("signCount").parse().unwrap_or(0);
                    let _ = a.add(
                        bytes("credentialId"),
                        text("rpId").into(),
                        bytes("userHandle"),
                        &bytes("privateKey"),
                        flag("isResidentCredential", false),
                        counter,
                    );
                }
            }
            _ => {}
        }
        String::new()
    }

    /// `None` si la peticion se queda sin contestar.
    fn answer(&mut self, t: &Test, op: CredentialsOp) -> Option<CredentialsEvent> {
        let (id, event) = match op {
            CredentialsOp::Available { id } => {
                let available = self.authenticators.iter().any(|a| a.1.platform_available(false));
                return Some(CredentialsEvent::Available { id, available });
            }
            CredentialsOp::Abort { id } => {
                self.unanswered = self.unanswered.filter(|u| u.0 != id);
                return None;
            }
            CredentialsOp::Create { id, request } => (id, self.create(t, id, *request)),
            CredentialsOp::Get { id, request } => (id, self.get(t, id, *request)),
        };
        match event {
            Ok(event) => event,
            Err(error) => Some(CredentialsEvent::Failed { id, error }),
        }
    }

    fn create(&mut self, t: &Test, id: u32, c: wire::CreateRequest) -> Result<Option<CredentialsEvent>, CredentialsError> {
        if self.unanswered.is_some() {
            return Err(CredentialsError::Pending);
        }
        let (origin, rp_id) = relying_party(t, &c.rp_id)?;
        let client_data_json = client_data_json("webauthn.create", &c.challenge, &origin);
        let attachment = match c.attachment {
            wire::Attachment::Any => sys::Attachment::Any,
            wire::Attachment::Platform => sys::Attachment::Platform,
            wire::Attachment::CrossPlatform => sys::Attachment::CrossPlatform,
        };
        let request = sys::MakeRequest {
            rp_id,
            rp_name: c.rp_name,
            user_id: c.user_id,
            user_name: c.user_name,
            user_display_name: c.user_display_name,
            algorithms: c.algorithms,
            client_data_json: client_data_json.clone(),
            timeout_ms: c.timeout_ms.unwrap_or(TIMEOUT_MS),
            attachment,
            resident_key: requirement(c.resident_key),
            user_verification: requirement(c.user_verification),
            attestation: match c.attestation {
                wire::Conveyance::None => sys::Conveyance::None,
                wire::Conveyance::Indirect => sys::Conveyance::Indirect,
                wire::Conveyance::Direct => sys::Conveyance::Direct,
            },
            exclude: credentials(&c.exclude),
            private_mode: false,
        };
        let Some((_, authenticator)) = self.authenticators.iter().find(|a| a.1.accepts(attachment)) else {
            return Err(CredentialsError::NotAllowed);
        };
        if !authenticator.config.consenting {
            self.unanswered = Some((id, UNANSWERED_TURNS));
            return Ok(None);
        }
        let made = authenticator.make_credential(Owner::NONE, &request, &Cancel::default()).map_err(|f| rejection(f, true))?;
        let response = wire::Attestation {
            client_data_json,
            transports: made.transports.unwrap_or(0),
            attachment: attachment_of(made.used_transport),
            resident_key: made.resident_key,
            credential_id: made.credential_id,
            authenticator_data: made.authenticator_data,
            attestation_object: made.attestation_object,
        };
        Ok(Some(CredentialsEvent::Created { id, response: Box::new(response) }))
    }

    fn get(&mut self, t: &Test, id: u32, g: wire::GetRequest) -> Result<Option<CredentialsEvent>, CredentialsError> {
        if self.unanswered.is_some() {
            return Err(CredentialsError::Pending);
        }
        let (origin, rp_id) = relying_party(t, &g.rp_id)?;
        let client_data_json = client_data_json("webauthn.get", &g.challenge, &origin);
        let request = sys::GetRequest {
            rp_id,
            client_data_json: client_data_json.clone(),
            timeout_ms: g.timeout_ms.unwrap_or(TIMEOUT_MS),
            allow: credentials(&g.allow),
            user_verification: requirement(g.user_verification),
            private_mode: false,
        };
        if self.authenticators.iter().any(|a| !a.1.config.consenting) {
            self.unanswered = Some((id, UNANSWERED_TURNS));
            return Ok(None);
        }
        // El primer autenticador que tiene la clave.
        let mut refused = sys::Failure::NotAllowed;
        for (_, a) in &self.authenticators {
            match a.get_assertion(Owner::NONE, &request, &Cancel::default()) {
                Ok(got) => {
                    let response = wire::Assertion {
                        client_data_json,
                        attachment: attachment_of(got.used_transport),
                        credential_id: got.credential_id,
                        authenticator_data: got.authenticator_data,
                        signature: got.signature,
                        user_handle: (!got.user_handle.is_empty()).then_some(got.user_handle),
                    };
                    return Ok(Some(CredentialsEvent::Asserted { id, response: Box::new(response) }));
                }
                Err(failure) => refused = failure,
            }
        }
        Err(rejection(refused, false))
    }

    /// Una vuelta del arnes: las ordenes de `test_driver`, las peticiones de la pagina y la carga
    /// de sus marcos en blanco (el motor solo tiene ese documento; los demas no se cargan).
    pub fn serve(&mut self, t: &mut Test) {
        if !t.services.borrow().passkeys {
            return;
        }
        let blank: Vec<u32> = t.host.frame_loads.iter().skip(self.frames).filter(|f| f.1.url == "about:blank").map(|f| f.0).collect();
        self.frames = t.host.frame_loads.len();
        for key in blank {
            t.page.frame_loaded(&mut t.host, key);
        }
        let line = t.page.eval(&mut t.host, "self.__driver && __driver.length ? __driver[0].line : ''");
        if let Some(line) = line.and_then(Result::ok).map(|l| l.trim_matches('"').to_string())
            && !line.is_empty()
        {
            let reply = self.drive(&line);
            let _ = t.page.eval(&mut t.host, &format!("__driver.shift().resolve('{reply}')"));
        }
        for op in std::mem::take(&mut t.host.credentials) {
            if let Some(event) = self.answer(t, op) {
                t.page.credentials_event(&mut t.host, event);
            }
        }
        if let Some((id, turns)) = self.unanswered {
            self.unanswered = turns.checked_sub(1).map(|left| (id, left));
            if turns == 0 {
                t.page.credentials_event(&mut t.host, CredentialsEvent::Failed { id, error: CredentialsError::NotAllowed });
            }
        }
    }
}
