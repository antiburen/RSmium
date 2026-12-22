//! Alertas (RFC 8446, 6) y errores del cliente.

use std::fmt;

/// Descripcion de una alerta. En TLS 1.3 todas son fatales salvo `close_notify` y `user_canceled`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Alert(pub u8);

impl Alert {
    pub const CLOSE_NOTIFY: Alert = Alert(0);
    pub const UNEXPECTED_MESSAGE: Alert = Alert(10);
    pub const BAD_RECORD_MAC: Alert = Alert(20);
    pub const RECORD_OVERFLOW: Alert = Alert(22);
    pub const HANDSHAKE_FAILURE: Alert = Alert(40);
    pub const BAD_CERTIFICATE: Alert = Alert(42);
    pub const UNSUPPORTED_CERTIFICATE: Alert = Alert(43);
    pub const CERTIFICATE_REVOKED: Alert = Alert(44);
    pub const CERTIFICATE_EXPIRED: Alert = Alert(45);
    pub const CERTIFICATE_UNKNOWN: Alert = Alert(46);
    pub const ILLEGAL_PARAMETER: Alert = Alert(47);
    pub const UNKNOWN_CA: Alert = Alert(48);
    pub const DECODE_ERROR: Alert = Alert(50);
    pub const DECRYPT_ERROR: Alert = Alert(51);
    pub const PROTOCOL_VERSION: Alert = Alert(70);
    pub const INSUFFICIENT_SECURITY: Alert = Alert(71);
    pub const INTERNAL_ERROR: Alert = Alert(80);
    pub const USER_CANCELED: Alert = Alert(90);
    pub const MISSING_EXTENSION: Alert = Alert(109);
    pub const UNSUPPORTED_EXTENSION: Alert = Alert(110);
    pub const UNRECOGNIZED_NAME: Alert = Alert(112);
    pub const NO_APPLICATION_PROTOCOL: Alert = Alert(120);

    pub fn name(self) -> &'static str {
        match self.0 {
            0 => "close_notify",
            10 => "unexpected_message",
            20 => "bad_record_mac",
            22 => "record_overflow",
            40 => "handshake_failure",
            42 => "bad_certificate",
            43 => "unsupported_certificate",
            44 => "certificate_revoked",
            45 => "certificate_expired",
            46 => "certificate_unknown",
            47 => "illegal_parameter",
            48 => "unknown_ca",
            49 => "access_denied",
            50 => "decode_error",
            51 => "decrypt_error",
            70 => "protocol_version",
            71 => "insufficient_security",
            80 => "internal_error",
            86 => "inappropriate_fallback",
            90 => "user_canceled",
            109 => "missing_extension",
            110 => "unsupported_extension",
            112 => "unrecognized_name",
            113 => "bad_certificate_status_response",
            115 => "unknown_psk_identity",
            116 => "certificate_required",
            120 => "no_application_protocol",
            _ => "unknown_alert",
        }
    }
}

/// Motivo por el que el verificador rechaza el certificado del servidor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CertError {
    Expired,
    NotYetValid,
    NameMismatch,
    UntrustedRoot,
    Revoked,
    /// Mal formado, firma que no vale, uso o extensiones que no sirven para un servidor...
    Invalid(&'static str),
    /// El verificador del sistema devolvio este codigo sin traducir.
    System(u32),
}

impl CertError {
    /// Alerta que se envia al servidor.
    pub fn alert(self) -> Alert {
        match self {
            CertError::Expired | CertError::NotYetValid => Alert::CERTIFICATE_EXPIRED,
            CertError::UntrustedRoot => Alert::UNKNOWN_CA,
            CertError::Revoked => Alert::CERTIFICATE_REVOKED,
            CertError::NameMismatch | CertError::Invalid(_) | CertError::System(_) => Alert::BAD_CERTIFICATE,
        }
    }
}

/// Error de una conexion TLS. Despues de cualquiera la conexion no sirve.
#[derive(Debug)]
pub enum Error {
    /// El servidor no cumple el protocolo; se le envio esta alerta.
    Protocol { alert: Alert, why: &'static str },
    /// El servidor envio una alerta fatal.
    PeerAlert(Alert),
    /// El servidor solo habla TLS 1.2 o anterior (sin senal de rebaja): se puede reintentar con
    /// otra implementacion que lo admita.
    Tls12Only,
    /// El servidor contesto al primer ClientHello con la alerta `protocol_version` sin cifrar: no
    /// habla TLS 1.3 y, como con [`Error::Tls12Only`], se puede reintentar con otra implementacion.
    /// La misma alerta en cualquier otro momento es un [`Error::PeerAlert`].
    VersionRefused,
    /// El servidor eligio TLS 1.2 marcando en su `random` que admite TLS 1.3: alguien en medio
    /// rebajo la version. Nunca se reintenta.
    Downgrade,
    /// El verificador rechazo el certificado.
    Certificate(CertError),
    /// Fallo de una primitiva criptografica del sistema.
    Crypto,
    /// La conexion se cerro sin `close_notify` a mitad de algo.
    UnexpectedEof,
    /// Error del transporte (solo en [`crate::TlsStream`]).
    Io(std::io::Error),
}

impl Error {
    pub(crate) fn proto(alert: Alert, why: &'static str) -> Error {
        Error::Protocol { alert, why }
    }

    pub(crate) fn decode(why: &'static str) -> Error {
        Error::Protocol { alert: Alert::DECODE_ERROR, why }
    }

    pub(crate) fn illegal(why: &'static str) -> Error {
        Error::Protocol { alert: Alert::ILLEGAL_PARAMETER, why }
    }

    pub(crate) fn unexpected(why: &'static str) -> Error {
        Error::Protocol { alert: Alert::UNEXPECTED_MESSAGE, why }
    }

    /// Alerta que hay que enviar al servidor por este error, si alguna.
    pub fn alert_to_send(&self) -> Option<Alert> {
        match self {
            Error::Protocol { alert, .. } => Some(*alert),
            Error::Certificate(c) => Some(c.alert()),
            Error::Crypto => Some(Alert::INTERNAL_ERROR),
            Error::Downgrade => Some(Alert::ILLEGAL_PARAMETER),
            Error::Tls12Only => Some(Alert::PROTOCOL_VERSION),
            Error::PeerAlert(_) | Error::VersionRefused | Error::UnexpectedEof | Error::Io(_) => None,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Protocol { alert, why } => write!(f, "TLS: {why} ({})", alert.name()),
            Error::PeerAlert(a) => write!(f, "TLS: el servidor envio la alerta {}", a.name()),
            Error::Tls12Only => f.write_str("TLS: el servidor no admite TLS 1.3"),
            Error::VersionRefused => f.write_str("TLS: el servidor rechazo la version (protocol_version)"),
            Error::Downgrade => f.write_str("TLS: intento de rebajar la version"),
            Error::Certificate(c) => write!(f, "TLS: certificado rechazado ({c:?})"),
            Error::Crypto => f.write_str("TLS: fallo criptografico"),
            Error::UnexpectedEof => f.write_str("TLS: conexion cortada"),
            Error::Io(e) => write!(f, "TLS: {e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<Error> for std::io::Error {
    fn from(e: Error) -> std::io::Error {
        match e {
            Error::Io(e) => e,
            Error::UnexpectedEof => std::io::Error::new(std::io::ErrorKind::UnexpectedEof, e),
            e => std::io::Error::new(std::io::ErrorKind::InvalidData, e),
        }
    }
}
