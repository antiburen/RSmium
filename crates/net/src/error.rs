//! Errores tipados de la red.

use rsm_sys::tls::{CertificateInfo, TlsError};
use std::fmt;

/// Motivo concreto de un certificado rechazado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CertErrorKind {
    Expired,
    NameMismatch,
    UntrustedRoot,
    Revoked,
    /// Otro fallo de validacion; el codigo es el de Windows (CERT_E_*, TRUST_E_*...).
    Invalid(u32),
}

/// Fase en la que vencio un plazo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutPhase {
    Dns,
    Connect,
    Tls,
    /// Esperando la cabecera de respuesta.
    Response,
    /// Sin recibir bytes del cuerpo durante el plazo de inactividad.
    Body,
    /// Plazo total de la peticion.
    Total,
}

/// Politica que bloqueo una peticion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BlockReason {
    /// Contenido mixto: recurso inseguro pedido desde un contexto seguro.
    MixedContent,
    /// Peticion a la red local o loopback desde un contexto mas publico, sin autorizacion.
    LocalNetwork,
    /// Puerto vetado por Fetch ("bad port").
    BadPort,
    /// CORS fallo; el texto explica que comprobacion.
    Cors(String),
    /// Cross-Origin-Resource-Policy.
    Corp,
    /// Cross-Origin-Embedder-Policy: el documento de un marco o el guion de un worker no trae la
    /// politica que exige quien lo contiene o lo crea.
    Coep,
    /// `X-Content-Type-Options: nosniff` con un tipo MIME incompatible con el destino.
    Nosniff,
    /// `file:` solo se sirve en navegaciones iniciadas por el usuario.
    FileNotAllowed,
    /// El esquema no se puede usar para este tipo de peticion.
    Scheme,
    /// Credenciales incrustadas en la URL donde Fetch no las admite.
    UrlCredentials,
    /// Una redireccion lleva a donde la CSP del documento (`connect-src`) no deja conectar.
    Csp,
}

/// Error de una peticion.
#[derive(Debug, Clone)]
pub enum NetError {
    InvalidUrl,
    UnsupportedScheme(String),
    /// No se pudo resolver el nombre.
    Dns(String),
    /// Fallo al conectar con todas las direcciones.
    Connect(std::io::ErrorKind),
    Timeout(TimeoutPhase),
    /// Certificado rechazado. La validacion no es opcional: no hay forma de saltarse este error.
    Certificate {
        kind: CertErrorKind,
        cert: Option<Box<CertificateInfo>>,
    },
    /// Error de TLS no relacionado con el certificado (codigo SECURITY_STATUS).
    Tls(u32),
    /// HTTPS fallo y el integrador no autorizo volver a HTTP para este host.
    HttpsUpgradeFailed(Box<NetError>),
    /// Respuesta HTTP que no respeta el protocolo.
    Protocol(String),
    /// La respuesta supera un limite (cabeceras, cuerpo, descompresion...).
    TooLarge(&'static str),
    /// Fallo al descomprimir el cuerpo.
    Decode(String),
    TooManyRedirects,
    /// `redirect: error` y la respuesta era una redireccion.
    RedirectNotAllowed,
    Blocked(BlockReason),
    /// `only-if-cached` sin entrada en cache.
    NotInCache,
    /// Error de E/S local (archivos) o del socket.
    Io(std::io::ErrorKind),
    /// Cancelada por el integrador.
    Cancelled,
    /// El conector se cerro antes de terminar la respuesta.
    ConnectionClosed,
    /// Error de configuracion o de perfil.
    Config(String),
}

/// Principio del mensaje de `NetError::Decode` para la ventana zstd demasiado grande.
pub(crate) const ZSTD_WINDOW_TOO_BIG: &str = "ZSTD_WINDOW_SIZE_TOO_BIG";

impl NetError {
    pub(crate) fn from_tls(e: TlsError) -> NetError {
        match e {
            TlsError::Expired(c) => NetError::Certificate { kind: CertErrorKind::Expired, cert: c },
            TlsError::NameMismatch(c) => NetError::Certificate { kind: CertErrorKind::NameMismatch, cert: c },
            TlsError::UntrustedRoot(c) => NetError::Certificate { kind: CertErrorKind::UntrustedRoot, cert: c },
            TlsError::Revoked(c) => NetError::Certificate { kind: CertErrorKind::Revoked, cert: c },
            TlsError::InvalidCertificate { code, cert } => NetError::Certificate { kind: CertErrorKind::Invalid(code), cert },
            TlsError::Handshake(code) => NetError::Tls(code),
            TlsError::Io(e) => NetError::from_io(&e, TimeoutPhase::Tls),
            TlsError::Protocol(m) => NetError::Protocol(format!("TLS: {m}")),
        }
    }

    pub(crate) fn from_io(e: &std::io::Error, phase: TimeoutPhase) -> NetError {
        use std::io::ErrorKind::*;
        // La dio por muerta el keepalive: como una cortada (en Chrome, `ERR_CONNECTION_RESET`).
        if rsm_sys::net::is_keepalive_failure(e) {
            return NetError::ConnectionClosed;
        }
        match e.kind() {
            TimedOut | WouldBlock => NetError::Timeout(phase),
            UnexpectedEof | ConnectionReset | ConnectionAborted | BrokenPipe => NetError::ConnectionClosed,
            k => NetError::Io(k),
        }
    }

    /// Errores tras los que tiene sentido reintentar en una conexion nueva (conexion reutilizada
    /// que el servidor ya habia cerrado): los de conexion que Chrome reintenta, no los de TLS.
    pub(crate) fn is_stale_connection(&self) -> bool {
        matches!(self, NetError::ConnectionClosed | NetError::Io(std::io::ErrorKind::NotConnected))
    }

    /// Error de un cuerpo zstd con ventana mayor de 8 MiB, que Chrome rechaza.
    pub fn zstd_window_too_big() -> NetError {
        NetError::Decode(format!("{ZSTD_WINDOW_TOO_BIG}: ventana zstd mayor de 8 MiB"))
    }

    /// Cuerpo zstd con ventana mayor de 8 MiB (Chrome: `ERR_ZSTD_WINDOW_SIZE_TOO_BIG`).
    pub fn is_zstd_window_too_big(&self) -> bool {
        matches!(self, NetError::Decode(m) if m.starts_with(ZSTD_WINDOW_TOO_BIG))
    }

    pub fn is_certificate_error(&self) -> bool {
        match self {
            NetError::Certificate { .. } => true,
            NetError::HttpsUpgradeFailed(inner) => inner.is_certificate_error(),
            _ => false,
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NetError::InvalidUrl => write!(f, "URL no valida"),
            NetError::UnsupportedScheme(s) => write!(f, "esquema no soportado: {s}"),
            NetError::Dns(h) => write!(f, "no se pudo resolver {h}"),
            NetError::Connect(k) => write!(f, "no se pudo conectar: {k:?}"),
            NetError::Timeout(p) => write!(f, "tiempo agotado ({p:?})"),
            NetError::Certificate { kind, .. } => write!(f, "certificado rechazado: {kind:?}"),
            NetError::Tls(c) => write!(f, "error TLS 0x{c:08x}"),
            NetError::HttpsUpgradeFailed(e) => write!(f, "HTTPS no disponible: {e}"),
            NetError::Protocol(m) => write!(f, "error de protocolo: {m}"),
            NetError::TooLarge(w) => write!(f, "limite superado: {w}"),
            NetError::Decode(m) => write!(f, "error al descomprimir: {m}"),
            NetError::TooManyRedirects => write!(f, "demasiadas redirecciones"),
            NetError::RedirectNotAllowed => write!(f, "redireccion no permitida"),
            NetError::Blocked(r) => write!(f, "bloqueada: {r:?}"),
            NetError::NotInCache => write!(f, "no esta en cache"),
            NetError::Io(k) => write!(f, "E/S: {k:?}"),
            NetError::Cancelled => write!(f, "cancelada"),
            NetError::ConnectionClosed => write!(f, "conexion cerrada"),
            NetError::Config(m) => write!(f, "configuracion: {m}"),
        }
    }
}

impl std::error::Error for NetError {}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lo que Windows devuelve en una conexion que el keepalive dio por muerta (`WSAENETRESET` en
    /// la llamada en curso, `WSAENOTCONN` en las siguientes) permite repetir en otra una peticion
    /// que iba en una conexion reutilizada, como Chrome.
    #[test]
    fn a_connection_dropped_by_keepalive_is_retried_like_a_closed_one() {
        for code in [10052, 10057] {
            let e = NetError::from_io(&std::io::Error::from_raw_os_error(code), TimeoutPhase::Response);
            assert!(e.is_stale_connection(), "{code}: {e:?}");
        }
    }
}
