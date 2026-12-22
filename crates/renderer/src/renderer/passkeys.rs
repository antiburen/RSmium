//! Claves de acceso entre la API web y el protocolo. El navegador decide quien puede pedirlas;
//! aqui solo se traducen y no sale nada que el no vaya a admitir.

use rsm_protocol::credentials as p;
use rsm_protocol::wire::Bytes;
use rsm_webapi::credentials as w;

fn requirement(r: w::Requirement) -> p::Requirement {
    match r {
        w::Requirement::Required => p::Requirement::Required,
        w::Requirement::Preferred => p::Requirement::Preferred,
        w::Requirement::Discouraged => p::Requirement::Discouraged,
    }
}

fn descriptors(list: Vec<w::Descriptor>) -> Vec<p::Descriptor> {
    list.into_iter().map(|d| p::Descriptor { id: Bytes(d.id), transports: d.transports }).collect()
}

/// La peticion para el navegador, si cabe en el protocolo (la API web ya la acoto).
pub(super) fn to_browser(op: w::CredentialsOp) -> Option<p::CredentialsOp> {
    let op = match op {
        w::CredentialsOp::Create { id, request: r } => p::CredentialsOp::Create {
            id,
            request: Box::new(p::CreateRequest {
                rp_id: r.rp_id,
                rp_name: r.rp_name,
                user_id: Bytes(r.user_id),
                user_name: r.user_name,
                user_display_name: r.user_display_name,
                challenge: Bytes(r.challenge),
                algorithms: r.algorithms,
                timeout_ms: r.timeout_ms,
                attachment: match r.attachment {
                    w::Attachment::Any => p::Attachment::Any,
                    w::Attachment::Platform => p::Attachment::Platform,
                    w::Attachment::CrossPlatform => p::Attachment::CrossPlatform,
                },
                resident_key: requirement(r.resident_key),
                user_verification: requirement(r.user_verification),
                attestation: match r.attestation {
                    w::Conveyance::None => p::Conveyance::None,
                    w::Conveyance::Indirect => p::Conveyance::Indirect,
                    w::Conveyance::Direct => p::Conveyance::Direct,
                },
                exclude: descriptors(r.exclude),
            }),
        },
        w::CredentialsOp::Get { id, request: r } => p::CredentialsOp::Get {
            id,
            request: p::GetRequest {
                rp_id: r.rp_id,
                challenge: Bytes(r.challenge),
                timeout_ms: r.timeout_ms,
                user_verification: requirement(r.user_verification),
                allow: descriptors(r.allow),
            },
        },
        w::CredentialsOp::Abort { id } => p::CredentialsOp::Abort { id },
        w::CredentialsOp::Available { id } => p::CredentialsOp::Available { id },
    };
    op.is_valid().then_some(op)
}

fn attachment(a: Option<p::Attachment>) -> Option<w::Attachment> {
    a.map(|a| match a {
        p::Attachment::Any => w::Attachment::Any,
        p::Attachment::Platform => w::Attachment::Platform,
        p::Attachment::CrossPlatform => w::Attachment::CrossPlatform,
    })
}

pub(super) fn to_page(ev: p::CredentialsEvent) -> w::CredentialsEvent {
    use p::CredentialsError as E;
    match ev {
        p::CredentialsEvent::Created { id, response: r } => w::CredentialsEvent::Created {
            id,
            response: Box::new(w::Attestation {
                client_data_json: r.client_data_json.0,
                credential_id: r.credential_id.0,
                authenticator_data: r.authenticator_data.0,
                attestation_object: r.attestation_object.0,
                transports: r.transports,
                attachment: attachment(r.attachment),
                resident_key: r.resident_key,
            }),
        },
        p::CredentialsEvent::Asserted { id, response: r } => w::CredentialsEvent::Asserted {
            id,
            response: Box::new(w::Assertion {
                client_data_json: r.client_data_json.0,
                credential_id: r.credential_id.0,
                authenticator_data: r.authenticator_data.0,
                signature: r.signature.0,
                user_handle: r.user_handle.map(|h| h.0),
                attachment: attachment(r.attachment),
            }),
        },
        p::CredentialsEvent::Failed { id, error } => w::CredentialsEvent::Failed {
            id,
            error: match error {
                E::NotAllowed => w::CredentialsError::NotAllowed,
                E::Pending => w::CredentialsError::Pending,
                E::Excluded => w::CredentialsError::Excluded,
                E::InvalidDomain => w::CredentialsError::InvalidDomain,
                E::BadRelyingPartyId => w::CredentialsError::BadRelyingPartyId,
                E::InsecureProtocol => w::CredentialsError::InsecureProtocol,
                E::OpaqueOrigin => w::CredentialsError::OpaqueOrigin,
                E::NotFocused => w::CredentialsError::NotFocused,
                E::PolicyBlocked => w::CredentialsError::PolicyBlocked,
                E::ActivationRequired => w::CredentialsError::ActivationRequired,
                E::Unknown => w::CredentialsError::Unknown,
            },
        },
        p::CredentialsEvent::Available { id, available } => w::CredentialsEvent::Available { id, available },
    }
}
