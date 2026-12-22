//! Un autenticador virtual como el de Chrome (`WebAuthn.addVirtualAuthenticator`), con claves
//! ES256 y firmas de verdad. Vive en memoria y solo en las pruebas.

use rsm_sys::crypto::keys::{Curve, EcPrivate, ec_generate, ec_public_from_private, ecdsa_sign};
use rsm_sys::crypto::{HashAlg, hash, random_bytes};
use rsm_sys::webauthn::{Asserted, Attachment, Attested, Authenticator, Cancel, Failure, GetRequest, MakeRequest, Owner, Requirement, TRANSPORT_INTERNAL};
use std::sync::{Mutex, MutexGuard, PoisonError};

const ES256: i32 = -7;
const USER_PRESENT: u8 = 0x01;
const USER_VERIFIED: u8 = 0x04;
const HAS_CREDENTIAL: u8 = 0x40;
/// El AAGUID del autenticador virtual CTAP2 de Chrome; una llave U2F no tiene.
const AAGUID: [u8; 16] = [1, 2, 3, 4, 5, 6, 7, 8, 1, 2, 3, 4, 5, 6, 7, 8];

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Protocol {
    #[default]
    U2f,
    Ctap20,
    Ctap21,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Config {
    pub protocol: Protocol,
    pub transport: u32,
    pub resident_key: bool,
    pub user_verification: bool,
    pub consenting: bool,
    pub verified: bool,
}

struct Stored {
    id: Vec<u8>,
    rp_id: String,
    user_handle: Vec<u8>,
    key: EcPrivate,
    resident: bool,
    counter: u32,
}

pub struct Virtual {
    pub config: Config,
    stored: Mutex<Vec<Stored>>,
}

impl std::fmt::Debug for Virtual {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.config.fmt(f)
    }
}

fn sha256(data: &[u8]) -> Result<Vec<u8>, Failure> {
    hash(HashAlg::Sha256, data).map_err(|_| Failure::Unknown)
}

fn authenticator_data(rp_id: &str, flags: u8, counter: u32) -> Result<Vec<u8>, Failure> {
    let mut out = sha256(rp_id.as_bytes())?;
    out.push(flags);
    out.extend_from_slice(&counter.to_be_bytes());
    Ok(out)
}

/// Un entero de DER a partir de sus bytes sin signo.
fn der_integer(out: &mut Vec<u8>, mut v: &[u8]) {
    while v.len() > 1 && v[0] == 0 {
        v = &v[1..];
    }
    let pad = v[0] & 0x80 != 0;
    out.extend_from_slice(&[2, v.len() as u8 + u8::from(pad)]);
    if pad {
        out.push(0);
    }
    out.extend_from_slice(v);
}

/// `r || s` como `SEQUENCE { r, s }`, que es como firma WebAuthn.
fn der_signature(raw: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    der_integer(&mut body, &raw[..32]);
    der_integer(&mut body, &raw[32..]);
    let mut out = vec![0x30, body.len() as u8];
    out.extend(body);
    out
}

impl Virtual {
    pub fn new(config: Config) -> Virtual {
        Virtual { config, stored: Mutex::default() }
    }

    fn stored(&self) -> MutexGuard<'_, Vec<Stored>> {
        self.stored.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `test_driver.add_credential`: la clave llega como PKCS #8, donde el escalar privado es la
    /// primera cadena de 32 bytes.
    pub fn add(&self, id: Vec<u8>, rp_id: String, user_handle: Vec<u8>, pkcs8: &[u8], resident: bool, counter: u32) -> Result<(), Failure> {
        let at = pkcs8.windows(2).position(|w| w == [4, 32]).ok_or(Failure::Unknown)?;
        let d = pkcs8.get(at + 2..at + 34).ok_or(Failure::Unknown)?;
        let key = ec_public_from_private(Curve::P256, d).map_err(|_| Failure::Unknown)?;
        self.stored().push(Stored { id, rp_id, user_handle, key, resident, counter });
        Ok(())
    }

    fn verifies(&self, asked: Requirement) -> Result<bool, Failure> {
        let can = self.config.user_verification && self.config.verified;
        match asked {
            Requirement::Required if !can => Err(Failure::NotAllowed),
            Requirement::Discouraged => Ok(false),
            _ => Ok(can),
        }
    }

    pub fn accepts(&self, attachment: Attachment) -> bool {
        let internal = self.config.transport == TRANSPORT_INTERNAL;
        match attachment {
            Attachment::Any => true,
            Attachment::Platform => internal,
            Attachment::CrossPlatform => !internal,
        }
    }
}

impl Authenticator for Virtual {
    fn platform_available(&self, _private_mode: bool) -> bool {
        self.config.transport == TRANSPORT_INTERNAL && self.config.user_verification
    }

    fn make_credential(&self, _owner: Owner, req: &MakeRequest, _cancel: &Cancel) -> Result<Attested, Failure> {
        let mut stored = self.stored();
        if req.exclude.iter().any(|c| stored.iter().any(|s| s.id == c.id && s.rp_id == req.rp_id)) {
            return Err(Failure::InvalidState);
        }
        let verified = self.verifies(req.user_verification)?;
        if req.resident_key == Requirement::Required && !self.config.resident_key {
            return Err(Failure::NotAllowed);
        }
        if !req.algorithms.contains(&ES256) {
            return Err(Failure::NotSupported);
        }
        let resident = self.config.resident_key && req.resident_key != Requirement::Discouraged;
        // CTAP 2.0 puede hacer descubrible cualquier clave: Chrome entonces no lo afirma.
        let unsure = self.config.protocol == Protocol::Ctap20 && self.config.resident_key && !resident;
        let key = ec_generate(Curve::P256).map_err(|_| Failure::Unknown)?;
        let mut id = vec![0; 32];
        random_bytes(&mut id).map_err(|_| Failure::Unknown)?;
        let uv = if verified { USER_VERIFIED } else { 0 };
        let mut data = authenticator_data(&req.rp_id, USER_PRESENT | HAS_CREDENTIAL | uv, 1)?;
        data.extend_from_slice(if self.config.protocol == Protocol::U2f { &[0; 16] } else { &AAGUID });
        data.extend_from_slice(&[0, id.len() as u8]);
        data.extend_from_slice(&id);
        data.extend_from_slice(&[0xA5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        data.extend_from_slice(&key.x);
        data.extend_from_slice(&[0x22, 0x58, 0x20]);
        data.extend_from_slice(&key.y);
        let mut object = b"\xA3\x63fmt\x64none\x67attStmt\xA0\x68authData\x58".to_vec();
        object.push(data.len() as u8);
        object.extend_from_slice(&data);
        stored.push(Stored { id: id.clone(), rp_id: req.rp_id.clone(), user_handle: req.user_id.clone(), key, resident, counter: 1 });
        Ok(Attested {
            credential_id: id,
            authenticator_data: data,
            attestation_object: object,
            used_transport: self.config.transport,
            transports: Some(self.config.transport),
            resident_key: (!unsure).then_some(resident),
        })
    }

    fn get_assertion(&self, _owner: Owner, req: &GetRequest, _cancel: &Cancel) -> Result<Asserted, Failure> {
        let verified = self.verifies(req.user_verification)?;
        let mut stored = self.stored();
        let mine = |s: &Stored| s.rp_id == req.rp_id && if req.allow.is_empty() { s.resident } else { req.allow.iter().any(|c| c.id == s.id) };
        let found = stored.iter_mut().find(|s| mine(s)).ok_or(Failure::NotAllowed)?;
        found.counter += 1;
        let uv = if verified { USER_VERIFIED } else { 0 };
        let data = authenticator_data(&req.rp_id, USER_PRESENT | uv, found.counter)?;
        let mut signed = data.clone();
        signed.extend(sha256(&req.client_data_json)?);
        let signature = ecdsa_sign(Curve::P256, &found.key, &sha256(&signed)?).map_err(|_| Failure::Unknown)?;
        Ok(Asserted {
            credential_id: found.id.clone(),
            authenticator_data: data,
            signature: der_signature(&signature),
            user_handle: if found.resident { found.user_handle.clone() } else { Vec::new() },
            used_transport: self.config.transport,
        })
    }
}
