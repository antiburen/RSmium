//! Verificacion del certificado del servidor: una interfaz que puede cumplir el sistema operativo
//! (hoy, la cadena de Windows desde `rsm-net`) o un verificador propio, y las comprobaciones de la
//! hoja que hace Chrome, iguales para todos.

use crate::error::CertError;
use rsm_crypto::x509::Certificate;
use rsm_crypto::x509::policy::{self, LeafError};

/// Cadena aceptada.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct VerifiedChain {
    /// Cadena validada en DER, la hoja primero (puede diferir de la que envio el servidor).
    pub chain: Vec<Vec<u8>>,
    /// `false` si no se pudo confirmar la revocacion.
    pub revocation_checked: bool,
}

/// Quien decide si el servidor es quien dice ser. Nunca se puede desactivar: no hay un verificador
/// que acepte todo fuera de las pruebas.
pub trait CertVerifier: Send + Sync {
    /// `chain` es lo que envio el servidor (la hoja primero, al menos un certificado), `server_name`
    /// el nombre o la IP literal a la que se conecto y `now` los segundos Unix actuales.
    fn verify(&self, server_name: &str, chain: &[Vec<u8>], now: i64) -> Result<VerifiedChain, CertError>;
}

/// Comprobaciones de Chrome sobre la hoja (`rsm_crypto::x509::policy::check_leaf`): nombre, fechas,
/// usos y extensiones criticas. Un verificador las aplica ademas de validar la cadena.
pub fn check_leaf(server_name: &str, leaf: &[u8], now: i64) -> Result<(), CertError> {
    let cert = Certificate::parse(leaf).map_err(|m| CertError::Invalid(m.0))?;
    policy::check_leaf(&cert, server_name, now).map_err(|e| match e {
        LeafError::NameMismatch => CertError::NameMismatch,
        LeafError::Expired => CertError::Expired,
        LeafError::NotYetValid => CertError::NotYetValid,
        LeafError::ValidityTooLong => CertError::Invalid("validity too long"),
        LeafError::NotForServerAuth => CertError::Invalid("not valid for server authentication"),
        LeafError::KeyUsage => CertError::Invalid("key usage does not allow signatures"),
        LeafError::UnknownCriticalExtension => CertError::Invalid("unknown critical extension"),
        LeafError::WeakKey => CertError::Invalid("RSA key shorter than 2048 bits"),
    })
}
