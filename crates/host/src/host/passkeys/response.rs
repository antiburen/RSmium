//! De lo que responde el autenticador a lo que ve la pagina, como Chrome.

use super::{Outcome, Pending};
use rsm_protocol::Bytes;
use rsm_protocol::credentials::{self as wire, CredentialsError, CredentialsEvent, TRANSPORTS};
use rsm_sys::webauthn::{Attested, Conveyance, Failure, TRANSPORT_HYBRID, TRANSPORT_INTERNAL};

/// Posicion del identificador del modelo (AAGUID) en los datos del autenticador.
const AAGUID: std::ops::Range<usize> = 37..53;
/// Marca de `authenticatorData`: trae la credencial (y con ella el AAGUID).
const HAS_CREDENTIAL: u8 = 0x40;

fn attachment(used: u32) -> Option<wire::Attachment> {
    match used {
        0 => None,
        TRANSPORT_INTERNAL => Some(wire::Attachment::Platform),
        _ => Some(wire::Attachment::CrossPlatform),
    }
}

/// Transportes que se cuentan al sitio: solo si se saben todos (lo dice el sistema, o por el
/// usado se deduce).
fn transports(a: &Attested) -> u32 {
    let all = match (a.transports, a.used_transport) {
        (Some(all), used) => all | used,
        (None, TRANSPORT_INTERNAL) => TRANSPORT_INTERNAL,
        (None, TRANSPORT_HYBRID) => TRANSPORT_HYBRID | TRANSPORT_INTERNAL,
        _ => 0,
    };
    all & TRANSPORTS
}

/// Cabecera CBOR de una cadena de `len` bytes.
fn byte_string_header(out: &mut Vec<u8>, len: usize) {
    match len {
        0..=23 => out.push(0x40 | len as u8),
        24..=0xFF => out.extend_from_slice(&[0x58, len as u8]),
        0x100..=0xFFFF => {
            out.push(0x59);
            out.extend_from_slice(&(len as u16).to_be_bytes());
        }
        _ => {
            out.push(0x5A);
            out.extend_from_slice(&(len as u32).to_be_bytes());
        }
    }
}

/// `{"fmt": "none", "attStmt": {}, "authData": ...}`.
fn unattested(auth_data: &[u8]) -> Vec<u8> {
    let mut out = b"\xA3\x63fmt\x64none\x67attStmt\xA0\x68authData".to_vec();
    byte_string_header(&mut out, auth_data.len());
    out.extend_from_slice(auth_data);
    out
}

/// Sin pedir atestacion el sitio no la recibe, aunque el autenticador la haya puesto; el
/// modelo solo se cuenta del autenticador integrado o del telefono.
fn withhold_attestation(a: &mut Attested) {
    let keeps_model = matches!(a.used_transport, TRANSPORT_INTERNAL | TRANSPORT_HYBRID);
    if !keeps_model && a.authenticator_data.len() >= AAGUID.end && a.authenticator_data[32] & HAS_CREDENTIAL != 0 {
        a.authenticator_data[AAGUID].fill(0);
    }
    a.attestation_object = unattested(&a.authenticator_data);
}

pub(super) fn event(p: &Pending, result: Result<Outcome, Failure>) -> CredentialsEvent {
    let id = p.id;
    let client_data_json = Bytes(p.client_data.clone());
    match result {
        Ok(Outcome::Made(mut a)) => {
            if p.attestation == Conveyance::None {
                withhold_attestation(&mut a);
            }
            let response = wire::Attestation {
                client_data_json,
                transports: transports(&a),
                attachment: attachment(a.used_transport),
                resident_key: a.resident_key,
                credential_id: Bytes(a.credential_id),
                authenticator_data: Bytes(a.authenticator_data),
                attestation_object: Bytes(a.attestation_object),
            };
            CredentialsEvent::Created { id, response }
        }
        Ok(Outcome::Got(a)) => {
            let response = wire::Assertion {
                client_data_json,
                attachment: attachment(a.used_transport),
                credential_id: Bytes(a.credential_id),
                authenticator_data: Bytes(a.authenticator_data),
                signature: Bytes(a.signature),
                user_handle: (!a.user_handle.is_empty()).then_some(Bytes(a.user_handle)),
            };
            CredentialsEvent::Asserted { id, response }
        }
        Err(failure) => {
            let error = match failure {
                Failure::InvalidState if p.creating => CredentialsError::Excluded,
                Failure::Unknown => CredentialsError::Unknown,
                _ => CredentialsError::NotAllowed,
            };
            CredentialsEvent::Failed { id, error }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::webauthn::{TRANSPORT_NFC, TRANSPORT_USB};

    fn attested(used: u32, transports: Option<u32>) -> Attested {
        let mut data = vec![9; 64];
        data[32] = HAS_CREDENTIAL;
        Attested { authenticator_data: data, attestation_object: b"lo que sea".to_vec(), used_transport: used, transports, ..Attested::default() }
    }

    #[test]
    fn unrequested_attestation_is_replaced_and_the_model_of_external_keys_is_erased() {
        let mut usb = attested(TRANSPORT_USB, None);
        withhold_attestation(&mut usb);
        assert!(usb.authenticator_data[AAGUID].iter().all(|&b| b == 0));
        assert_eq!(usb.authenticator_data[53], 9);
        let mut expected = b"\xA3\x63fmt\x64none\x67attStmt\xA0\x68authData\x58\x40".to_vec();
        expected.extend_from_slice(&usb.authenticator_data);
        assert_eq!(usb.attestation_object, expected);
        let mut internal = attested(TRANSPORT_INTERNAL, None);
        withhold_attestation(&mut internal);
        assert!(internal.authenticator_data[AAGUID].iter().all(|&b| b == 9));
        // Datos demasiado cortos o sin credencial: no se tocan (ni se falla).
        let mut short = attested(TRANSPORT_USB, None);
        short.authenticator_data.truncate(10);
        withhold_attestation(&mut short);
        assert_eq!(short.authenticator_data, vec![9; 10]);
    }

    #[test]
    fn transports_are_reported_only_when_they_are_all_known() {
        assert_eq!(transports(&attested(TRANSPORT_USB, None)), 0);
        assert_eq!(transports(&attested(TRANSPORT_INTERNAL, None)), TRANSPORT_INTERNAL);
        assert_eq!(transports(&attested(TRANSPORT_HYBRID, None)), TRANSPORT_HYBRID | TRANSPORT_INTERNAL);
        assert_eq!(transports(&attested(TRANSPORT_USB, Some(TRANSPORT_USB | TRANSPORT_NFC | 0x8000))), TRANSPORT_USB | TRANSPORT_NFC);
        assert_eq!(attachment(TRANSPORT_INTERNAL), Some(wire::Attachment::Platform));
        assert_eq!(attachment(TRANSPORT_HYBRID), Some(wire::Attachment::CrossPlatform));
        assert_eq!(attachment(0), None);
    }
}
