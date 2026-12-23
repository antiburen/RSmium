//! Claves de acceso (WebAuthn): lo que la API web pide al integrador y lo que este contesta
//! ([`crate::host::Host::credentials_send`]). La pagina solo dice el reto y las opciones: el
//! origen, el `clientDataJSON` y quien puede pedirlas los decide el navegador.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Requirement {
    Required,
    Preferred,
    Discouraged,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Attachment {
    Any,
    Platform,
    CrossPlatform,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conveyance {
    None,
    Indirect,
    Direct,
}

/// Transportes: usb 1, nfc 2, ble 4, internal 0x10, hybrid 0x20, smart-card 0x40.
pub const TRANSPORTS: u32 = 0x77;

#[derive(Clone, Debug, PartialEq)]
pub struct Descriptor {
    pub id: Vec<u8>,
    pub transports: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct CreateRequest {
    pub rp_id: Option<String>,
    pub rp_name: String,
    pub user_id: Vec<u8>,
    pub user_name: String,
    pub user_display_name: String,
    pub challenge: Vec<u8>,
    pub algorithms: Vec<i32>,
    pub timeout_ms: Option<u32>,
    pub attachment: Attachment,
    pub resident_key: Requirement,
    pub user_verification: Requirement,
    pub attestation: Conveyance,
    pub exclude: Vec<Descriptor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct GetRequest {
    pub rp_id: Option<String>,
    pub challenge: Vec<u8>,
    pub timeout_ms: Option<u32>,
    pub user_verification: Requirement,
    pub allow: Vec<Descriptor>,
}

/// Peticion de un documento. `id` lo elige la pagina, unico en su documento.
#[derive(Clone, Debug, PartialEq)]
pub enum CredentialsOp {
    Create {
        id: u32,
        request: Box<CreateRequest>,
    },
    Get {
        id: u32,
        request: Box<GetRequest>,
    },
    /// La pagina la aborto: ya no espera respuesta.
    Abort {
        id: u32,
    },
    /// `isUserVerifyingPlatformAuthenticatorAvailable()`.
    Available {
        id: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Attestation {
    pub client_data_json: Vec<u8>,
    pub credential_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub attestation_object: Vec<u8>,
    /// Bits de [`TRANSPORTS`].
    pub transports: u32,
    pub attachment: Option<Attachment>,
    pub resident_key: Option<bool>,
}

#[derive(Clone, Debug, PartialEq, Default)]
pub struct Assertion {
    pub client_data_json: Vec<u8>,
    pub credential_id: Vec<u8>,
    pub authenticator_data: Vec<u8>,
    pub signature: Vec<u8>,
    pub user_handle: Option<Vec<u8>>,
    pub attachment: Option<Attachment>,
}

/// Por que se rechaza.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialsError {
    NotAllowed,
    Pending,
    Excluded,
    InvalidDomain,
    BadRelyingPartyId,
    InsecureProtocol,
    OpaqueOrigin,
    NotFocused,
    PolicyBlocked,
    ActivationRequired,
    Unknown,
}

/// Respuesta del integrador ([`crate::host::Host`], `Window::credentials_event`).
#[derive(Clone, Debug, PartialEq)]
pub enum CredentialsEvent {
    Created { id: u32, response: Box<Attestation> },
    Asserted { id: u32, response: Box<Assertion> },
    Failed { id: u32, error: CredentialsError },
    Available { id: u32, available: bool },
}
