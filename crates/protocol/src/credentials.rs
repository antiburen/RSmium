//! Claves de acceso (WebAuthn). El renderer manda el reto y las opciones; el origen, el
//! `rp.id`, el `clientDataJSON` y quien puede pedir los decide el navegador.

use crate::wire::Bytes;
use crate::{wire_enum, wire_struct, wire_unit_enum};

/// Longitud maxima de un reto o de un identificador de usuario tal como llegan.
pub const MAX_CHALLENGE: usize = 64 << 10;
/// Un identificador de usuario mas largo no se admite (WebAuthn).
pub const MAX_USER_ID: usize = 64;
/// Credenciales en una lista de exclusion o de permitidas (como Chrome).
pub const MAX_DESCRIPTORS: usize = 64;
pub const MAX_CREDENTIAL_ID: usize = 4096;
/// Nombres (del sitio y del usuario): el autenticador puede recortarlos.
pub const MAX_NAME: usize = 1024;
/// Un nombre de dominio.
pub const MAX_RP_ID: usize = 253;
pub const MAX_ALGORITHMS: usize = 64;
/// Cada campo de una respuesta: el `clientDataJSON` lleva el reto en base64, mayor que el.
pub const MAX_RESPONSE_FIELD: usize = 128 << 10;
/// Bits de transporte admitidos (usb, nfc, ble, internal, hybrid, smart-card).
pub const TRANSPORTS: u32 = 0x77;

wire_unit_enum! {
    pub enum Requirement { Required = 0, Preferred = 1, Discouraged = 2 }
}

wire_unit_enum! {
    pub enum Attachment { Any = 0, Platform = 1, CrossPlatform = 2 }
}

wire_unit_enum! {
    pub enum Conveyance { None = 0, Indirect = 1, Direct = 2 }
}

wire_unit_enum! {
    /// Por que se rechaza una peticion. El renderer pone la excepcion y el texto.
    pub enum CredentialsError {
        /// Cancelada, fuera de plazo o rechazada por el sistema sin mas detalle.
        NotAllowed = 0,
        /// Ya hay otra peticion en marcha.
        Pending = 1,
        /// El autenticador ya tiene una de las credenciales excluidas.
        Excluded = 2,
        InvalidDomain = 3,
        BadRelyingPartyId = 4,
        InsecureProtocol = 5,
        OpaqueOrigin = 6,
        NotFocused = 7,
        PolicyBlocked = 8,
        /// Alta desde un marco de otro origen sin un gesto del usuario.
        ActivationRequired = 9,
        /// El gestor de credenciales fallo.
        Unknown = 10,
    }
}

wire_struct! {
    /// Credencial de una lista.
    pub struct Descriptor {
        pub id: Bytes,
        /// Bits de [`TRANSPORTS`].
        pub transports: u32,
    }
}

wire_struct! {
    /// Alta de una credencial. `id` lo elige el renderer, unico en su documento.
    pub struct CreateRequest {
        pub rp_id: Option<String>,
        pub rp_name: String,
        pub user_id: Bytes,
        pub user_name: String,
        pub user_display_name: String,
        pub challenge: Bytes,
        pub algorithms: Vec<i32>,
        pub timeout_ms: Option<u32>,
        pub attachment: Attachment,
        pub resident_key: Requirement,
        pub user_verification: Requirement,
        pub attestation: Conveyance,
        pub exclude: Vec<Descriptor>,
    }
}

wire_struct! {
    /// Firma con una credencial existente.
    pub struct GetRequest {
        pub rp_id: Option<String>,
        pub challenge: Bytes,
        pub timeout_ms: Option<u32>,
        pub user_verification: Requirement,
        pub allow: Vec<Descriptor>,
    }
}

wire_struct! {
    pub struct Attestation {
        pub client_data_json: Bytes,
        pub credential_id: Bytes,
        pub authenticator_data: Bytes,
        pub attestation_object: Bytes,
        /// Bits de [`TRANSPORTS`] (0: no se sabe).
        pub transports: u32,
        pub attachment: Option<Attachment>,
        /// La credencial se puede descubrir, si el autenticador lo dice.
        pub resident_key: Option<bool>,
    }
}

wire_struct! {
    pub struct Assertion {
        pub client_data_json: Bytes,
        pub credential_id: Bytes,
        pub authenticator_data: Bytes,
        pub signature: Bytes,
        pub user_handle: Option<Bytes>,
        pub attachment: Option<Attachment>,
    }
}

wire_enum! {
    /// Del renderer al navegador.
    pub enum CredentialsOp {
        Create = 1 { id: u32, request: Box<CreateRequest> },
        Get = 2 { id: u32, request: GetRequest },
        /// La pagina aborto la peticion `id` (ya no espera respuesta).
        Abort = 3 { id: u32 },
        /// `isUserVerifyingPlatformAuthenticatorAvailable()`.
        Available = 4 { id: u32 },
    }
}

wire_enum! {
    /// Del navegador al renderer.
    pub enum CredentialsEvent {
        Created = 1 { id: u32, response: Attestation },
        Asserted = 2 { id: u32, response: Assertion },
        Failed = 3 { id: u32, error: CredentialsError },
        Available = 4 { id: u32, available: bool },
    }
}

fn descriptors(list: &[Descriptor]) -> bool {
    list.len() <= MAX_DESCRIPTORS && list.iter().all(|d| d.id.0.len() <= MAX_CREDENTIAL_ID && d.transports & !TRANSPORTS == 0)
}

fn name(s: &str) -> bool {
    s.len() <= MAX_NAME && !s.contains('\0')
}

fn rp(id: &Option<String>) -> bool {
    id.as_ref().is_none_or(|s| s.len() <= MAX_RP_ID && !s.chars().any(char::is_control))
}

impl CredentialsOp {
    pub fn is_valid(&self) -> bool {
        match self {
            CredentialsOp::Create { request: c, .. } => {
                rp(&c.rp_id)
                    && name(&c.rp_name)
                    && name(&c.user_name)
                    && name(&c.user_display_name)
                    && c.user_id.0.len() <= MAX_USER_ID
                    && c.challenge.0.len() <= MAX_CHALLENGE
                    && !c.algorithms.is_empty()
                    && c.algorithms.len() <= MAX_ALGORITHMS
                    && descriptors(&c.exclude)
            }
            CredentialsOp::Get { request: g, .. } => rp(&g.rp_id) && g.challenge.0.len() <= MAX_CHALLENGE && descriptors(&g.allow),
            CredentialsOp::Abort { .. } | CredentialsOp::Available { .. } => true,
        }
    }
}

impl CredentialsEvent {
    pub fn is_valid(&self) -> bool {
        let ok = |fields: &[&Bytes]| fields.iter().all(|b| b.0.len() <= MAX_RESPONSE_FIELD);
        match self {
            CredentialsEvent::Created { response: a, .. } => {
                ok(&[&a.client_data_json, &a.credential_id, &a.authenticator_data, &a.attestation_object]) && a.transports & !TRANSPORTS == 0
            }
            CredentialsEvent::Asserted { response: a, .. } => {
                ok(&[&a.client_data_json, &a.credential_id, &a.authenticator_data, &a.signature]) && a.user_handle.as_ref().is_none_or(|h| ok(&[h]))
            }
            CredentialsEvent::Failed { .. } | CredentialsEvent::Available { .. } => true,
        }
    }
}
