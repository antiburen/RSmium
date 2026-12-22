//! Un autenticador de mentira para las pruebas: nunca muestra nada ni guarda nada. Su
//! conducta la decide el primer byte del reto ([`CANCEL`], [`HANG`], [`WAIT`]).

use rsm_sys::webauthn::{Asserted, Attested, Authenticator, Cancel, Failure, GetRequest, MakeRequest, Owner, Requirement, TRANSPORT_INTERNAL};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Mutex, PoisonError};

/// Como si el usuario cerrase el dialogo.
pub const CANCEL: u8 = 0xCA;
/// No contesta hasta que se cancele.
pub const HANG: u8 = 0xCB;
/// No contesta hasta que alguien pregunte por el autenticador integrado (una prueba decide asi
/// cuando «responde el usuario»).
pub const WAIT: u8 = 0xCC;
/// Identificador de credencial que «ya esta» en el autenticador.
pub const REGISTERED: [u8; 4] = *b"ya!!";

/// Punto base de P-256: una clave publica valida cualquiera.
const X: [u8; 32] = [
    0x6B, 0x17, 0xD1, 0xF2, 0xE1, 0x2C, 0x42, 0x47, 0xF8, 0xBC, 0xE6, 0xE5, 0x63, 0xA4, 0x40, 0xF2, 0x77, 0x03, 0x7D, 0x81, 0x2D, 0xEB, 0x33, 0xA0, 0xF4, 0xA1,
    0x39, 0x45, 0xD8, 0x98, 0xC2, 0x96,
];
const Y: [u8; 32] = [
    0x4F, 0xE3, 0x42, 0xE2, 0xFE, 0x1A, 0x7F, 0x9B, 0x8E, 0xE7, 0xEB, 0x4A, 0x7C, 0x0F, 0x9E, 0x16, 0x2B, 0xCE, 0x33, 0x57, 0x6B, 0x31, 0x5E, 0xCE, 0xCB, 0xB6,
    0x40, 0x68, 0x37, 0xBF, 0x51, 0xF5,
];

#[derive(Debug, Default)]
pub struct Fake {
    /// Las operaciones con [`WAIT`] en marcha: cada navegador de prueba suelta solo las suyas.
    waiting: Mutex<Vec<Sender<()>>>,
}

/// Datos del autenticador: resumen (aqui fijo), marcas, contador y, al registrar, la
/// credencial con su clave COSE ES256.
fn authenticator_data(flags: u8, credential: Option<&[u8]>) -> Vec<u8> {
    let mut out = vec![0x11; 32];
    out.push(flags);
    out.extend_from_slice(&[0, 0, 0, 1]);
    if let Some(id) = credential {
        out.extend_from_slice(&[0x22; 16]);
        out.extend_from_slice(&(id.len() as u16).to_be_bytes());
        out.extend_from_slice(id);
        out.extend_from_slice(&[0xA5, 0x01, 0x02, 0x03, 0x26, 0x20, 0x01, 0x21, 0x58, 0x20]);
        out.extend_from_slice(&X);
        out.extend_from_slice(&[0x22, 0x58, 0x20]);
        out.extend_from_slice(&Y);
    }
    out
}

impl Fake {
    /// Obedece lo que dice el reto (lo lee del `clientDataJSON`, que lo lleva en base64url).
    fn obey(&self, client_data_json: &[u8], cancel: &Cancel) -> Result<(), Failure> {
        let text = String::from_utf8_lossy(client_data_json);
        let challenge = text.split("\"challenge\":\"").nth(1).and_then(|t| t.split('"').next()).unwrap_or("");
        let first = rsm_codec::base64::decode_url(challenge.as_bytes()).and_then(|c| c.first().copied());
        match first {
            Some(CANCEL) => Err(Failure::NotAllowed),
            Some(HANG) => {
                let (wake, woken) = channel::<()>();
                let armed = cancel.arm(move || {
                    let _ = wake.send(());
                });
                if armed.is_some() {
                    let _ = woken.recv();
                }
                Err(Failure::NotAllowed)
            }
            Some(WAIT) => {
                let (wake, woken) = channel::<()>();
                self.waiting.lock().unwrap_or_else(PoisonError::into_inner).push(wake);
                let _ = woken.recv();
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl Authenticator for Fake {
    fn platform_available(&self, _private_mode: bool) -> bool {
        for waiting in self.waiting.lock().unwrap_or_else(PoisonError::into_inner).drain(..) {
            let _ = waiting.send(());
        }
        true
    }

    fn make_credential(&self, _owner: Owner, req: &MakeRequest, cancel: &Cancel) -> Result<Attested, Failure> {
        self.obey(&req.client_data_json, cancel)?;
        if req.exclude.iter().any(|c| c.id == REGISTERED) {
            return Err(Failure::InvalidState);
        }
        let mut credential_id = b"cred-".to_vec();
        credential_id.extend_from_slice(&req.user_id);
        let authenticator_data = authenticator_data(0x45, Some(&credential_id));
        let mut attestation_object = b"\xA3\x63fmt\x66packed\x67attStmt\xA0\x68authData\x59".to_vec();
        attestation_object.extend_from_slice(&(authenticator_data.len() as u16).to_be_bytes());
        attestation_object.extend_from_slice(&authenticator_data);
        Ok(Attested {
            credential_id,
            authenticator_data,
            attestation_object,
            used_transport: TRANSPORT_INTERNAL,
            transports: None,
            resident_key: Some(req.resident_key != Requirement::Discouraged),
        })
    }

    fn get_assertion(&self, _owner: Owner, req: &GetRequest, cancel: &Cancel) -> Result<Asserted, Failure> {
        self.obey(&req.client_data_json, cancel)?;
        Ok(Asserted {
            credential_id: req.allow.first().map_or_else(|| b"cred-u1".to_vec(), |c| c.id.clone()),
            authenticator_data: authenticator_data(0x05, None),
            signature: vec![0x33; 64],
            user_handle: b"u1".to_vec(),
            used_transport: TRANSPORT_INTERNAL,
        })
    }
}
