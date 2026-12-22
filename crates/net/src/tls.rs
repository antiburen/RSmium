//! Negociacion TLS de las conexiones: Schannel (`rsm-sys`) o, con [`crate::Config::own_tls13`]
//! (apagado por defecto, experimental), el cliente TLS 1.3 propio de `rsm-tls`.
//!
//! Con el propio, la cadena del servidor se valida con la de Windows ([`WindowsVerifier`]: las mismas
//! reglas y la misma revocacion que con Schannel) y ademas con las comprobaciones de la hoja de Chrome
//! ([`rsm_tls::check_leaf`]). Si el servidor solo habla TLS 1.2 ([`rsm_tls::Error::Tls12Only`]: un
//! ServerHello de TLS 1.2 sin marca de rebaja, o [`rsm_tls::Error::VersionRefused`]: la alerta
//! `protocol_version` sin cifrar al primer ClientHello) se repite la conexion con Schannel; cualquier
//! otro fallo, incluida una rebaja marcada por el servidor o esa alerta mas tarde, es definitivo.

use crate::connect::Stream;
use crate::error::NetError;
use crate::error::TimeoutPhase;
use rsm_sys::tls::{CertificateInfo, ConnectionInfo, TlsError, TlsStream as SchannelStream, TlsVersion};
use rsm_tls::{CertError, CertVerifier, ClientConfig, VerifiedChain};
use std::net::TcpStream;
use std::sync::{Arc, Mutex};

/// Codigo de Windows para un certificado que no admite el uso pedido (`CERT_E_WRONG_USAGE`): el que se
/// da cuando la hoja pasa la cadena de Windows pero no las comprobaciones de Chrome.
const CERT_E_WRONG_USAGE: u32 = 0x800B_0110;

/// Resultado de la ultima validacion: lo que necesita `rsm-net` para la interfaz (datos de cada
/// certificado) y para el error (el de Windows tal cual).
type Outcome = Result<(Vec<CertificateInfo>, bool), TlsError>;

/// Verificador con la cadena de certificados de Windows. Uno por conexion: guarda el resultado para
/// la informacion de la conexion y para el error.
#[derive(Default)]
pub(crate) struct WindowsVerifier {
    outcome: Mutex<Option<Outcome>>,
}

impl WindowsVerifier {
    fn take(&self) -> Option<Outcome> {
        self.outcome.lock().ok().and_then(|mut g| g.take())
    }
}

fn cert_error(e: &TlsError) -> CertError {
    match e {
        TlsError::Expired(_) => CertError::Expired,
        TlsError::NameMismatch(_) => CertError::NameMismatch,
        TlsError::UntrustedRoot(_) => CertError::UntrustedRoot,
        TlsError::Revoked(_) => CertError::Revoked,
        TlsError::InvalidCertificate { code, .. } => CertError::System(*code),
        _ => CertError::Invalid("certificate validation failed"),
    }
}

fn now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// Validacion de la cadena por el sistema (en las pruebas, otra).
type SystemCheck = fn(&str, &[Vec<u8>]) -> Result<(Vec<CertificateInfo>, bool), TlsError>;

impl WindowsVerifier {
    /// La validacion de `system` y despues las comprobaciones de Chrome sobre la hoja.
    fn verify_with(&self, system: SystemCheck, server_name: &str, chain: &[Vec<u8>], now: i64) -> Result<VerifiedChain, CertError> {
        let Some(leaf_der) = chain.first() else { return Err(CertError::Invalid("empty certificate chain")) };
        let r = system(server_name, chain).and_then(|(infos, checked)| {
            // Las comprobaciones de Chrome sobre la hoja, ademas de las de Windows.
            match rsm_tls::check_leaf(server_name, leaf_der, now) {
                Ok(()) => Ok((infos, checked)),
                Err(e) => {
                    let leaf = infos.first().cloned().map(Box::new);
                    Err(match e {
                        CertError::NameMismatch => TlsError::NameMismatch(leaf),
                        CertError::Expired | CertError::NotYetValid => TlsError::Expired(leaf),
                        _ => TlsError::InvalidCertificate { code: CERT_E_WRONG_USAGE, cert: leaf },
                    })
                }
            }
        });
        let out = match &r {
            Ok((infos, checked)) => Ok(VerifiedChain { chain: infos.iter().map(|c| c.der.clone()).collect(), revocation_checked: *checked }),
            Err(e) => Err(cert_error(e)),
        };
        if let Ok(mut g) = self.outcome.lock() {
            *g = Some(r);
        }
        out
    }
}

impl CertVerifier for WindowsVerifier {
    fn verify(&self, server_name: &str, chain: &[Vec<u8>], now: i64) -> Result<VerifiedChain, CertError> {
        self.verify_with(rsm_sys::tls::verify_chain, server_name, chain, now)
    }
}

/// Flujo con el TLS propio y su informacion, en el formato de la de Schannel.
pub(crate) struct OwnStream {
    pub(crate) stream: rsm_tls::TlsStream<TcpStream>,
    pub(crate) info: ConnectionInfo,
}

/// Verificador de las pruebas de `rsm-net` (caracteristica `pruebas`), en lugar del de Windows.
#[cfg(any(test, feature = "pruebas"))]
static TEST_VERIFIER: Mutex<Option<Arc<dyn CertVerifier>>> = Mutex::new(None);

/// Solo pruebas (caracteristica `pruebas`): el TLS propio valida con `v` en lugar de con la cadena de
/// Windows (para un servidor de 127.0.0.1 con una CA de prueba). `None` lo deshace.
#[cfg(any(test, feature = "pruebas"))]
pub fn test_tls_verifier(v: Option<Arc<dyn CertVerifier>>) {
    if let Ok(mut g) = TEST_VERIFIER.lock() {
        *g = v;
    }
}

/// Resultado del TLS propio.
enum Own {
    Done(Box<OwnStream>),
    /// El servidor solo habla TLS 1.2: hay que repetir con Schannel.
    Fallback,
}

fn own(tcp: TcpStream, host: &str, alpn: &[&[u8]]) -> Result<Own, NetError> {
    let windows = Arc::new(WindowsVerifier::default());
    #[allow(unused_mut)]
    let mut verifier: Arc<dyn CertVerifier> = windows.clone();
    #[cfg(any(test, feature = "pruebas"))]
    if let Some(v) = TEST_VERIFIER.lock().ok().and_then(|g| g.clone()) {
        verifier = v;
    }
    let mut cfg = ClientConfig::new(verifier);
    cfg.alpn = alpn.iter().map(|a| a.to_vec()).collect();
    cfg.now = Some(now());
    match rsm_tls::TlsStream::connect(tcp, Arc::new(cfg), host) {
        Ok(s) => {
            let i = s.info().cloned().ok_or(NetError::Protocol("TLS: sin datos de la conexion".into()))?;
            let chain = match windows.take() {
                Some(Ok((infos, _))) => infos,
                // Con el verificador de pruebas no hay datos de Windows: los de la cadena recibida.
                _ => i.verified.chain.iter().map(|der| CertificateInfo { der: der.clone(), ..empty_info() }).collect(),
            };
            let info = ConnectionInfo {
                version: TlsVersion::Tls13,
                cipher_suite: i.cipher_suite.name().to_string(),
                alpn: i.alpn.clone(),
                chain,
                revocation_checked: i.verified.revocation_checked,
            };
            Ok(Own::Done(Box::new(OwnStream { stream: s, info })))
        }
        Err(rsm_tls::Error::Tls12Only) | Err(rsm_tls::Error::VersionRefused) => Ok(Own::Fallback),
        Err(rsm_tls::Error::Certificate(c)) => Err(match windows.take() {
            Some(Err(e)) => NetError::from_tls(e),
            _ => NetError::from_tls(match c {
                CertError::Expired | CertError::NotYetValid => TlsError::Expired(None),
                CertError::NameMismatch => TlsError::NameMismatch(None),
                CertError::UntrustedRoot => TlsError::UntrustedRoot(None),
                CertError::Revoked => TlsError::Revoked(None),
                CertError::System(code) => TlsError::InvalidCertificate { code, cert: None },
                CertError::Invalid(_) => TlsError::InvalidCertificate { code: CERT_E_WRONG_USAGE, cert: None },
            }),
        }),
        Err(rsm_tls::Error::Io(e)) => Err(NetError::from_io(&e, TimeoutPhase::Tls)),
        Err(rsm_tls::Error::UnexpectedEof) => Err(NetError::ConnectionClosed),
        Err(e) => Err(NetError::Protocol(e.to_string())),
    }
}

fn empty_info() -> CertificateInfo {
    CertificateInfo {
        subject: String::new(),
        issuer: String::new(),
        not_before: 0,
        not_after: 0,
        serial_hex: String::new(),
        sha256: [0; 32],
        dns_names: Vec::new(),
        der: Vec::new(),
    }
}

/// Negocia TLS sobre `tcp` con `host` (sin corchetes). Con `own_tls13`, primero el propio y, si el
/// servidor solo habla TLS 1.2, Schannel sobre una conexion nueva de `reconnect`.
pub(crate) fn handshake(
    tcp: TcpStream,
    host: &str,
    alpn: &[&[u8]],
    own_tls13: bool,
    reconnect: impl FnOnce() -> Result<TcpStream, NetError>,
) -> Result<Stream, NetError> {
    let tcp = if own_tls13 {
        match own(tcp, host, alpn)? {
            Own::Done(s) => return Ok(Stream::Own(s)),
            Own::Fallback => reconnect()?,
        }
    } else {
        tcp
    };
    let tls = SchannelStream::connect(tcp, host, alpn).map_err(NetError::from_tls)?;
    Ok(Stream::Tls(Box::new(tls)))
}

/// Resultado de [`test_tls_probe`].
#[cfg(feature = "pruebas")]
#[derive(Debug, Clone)]
pub struct TlsProbe {
    /// `true` si lo negocio el TLS propio; `false` si fue Schannel (directamente o tras volver).
    pub own: bool,
    pub version: TlsVersion,
    pub cipher_suite: String,
    pub alpn: Option<Vec<u8>>,
    pub revocation_checked: bool,
}

/// Solo pruebas y medidas (caracteristica `pruebas`): una conexion TCP a `host:443` y un handshake TLS
/// (sin HTTP), con el propio (`own`) o con Schannel, con el ALPN del navegador.
#[cfg(feature = "pruebas")]
pub fn test_tls_probe(host: &str, port: u16, own: bool, timeout: std::time::Duration) -> Result<TlsProbe, NetError> {
    let cancel = std::sync::atomic::AtomicBool::new(false);
    let open = || -> Result<TcpStream, NetError> {
        let addrs = crate::connect::resolve(host, port, timeout, &cancel)?;
        let tcp = crate::connect::connect(addrs, timeout, &cancel, &|_| true)?;
        let _ = tcp.set_read_timeout(Some(timeout));
        let _ = tcp.set_write_timeout(Some(timeout));
        Ok(tcp)
    };
    let mut s = handshake(open()?, host, crate::fetch::ALPN, own, open)?;
    let i = s.tls_info().cloned().ok_or(NetError::ConnectionClosed)?;
    let own = matches!(s, Stream::Own(_));
    s.shutdown();
    Ok(TlsProbe { own, version: i.version, cipher_suite: i.cipher_suite, alpn: i.alpn, revocation_checked: i.revocation_checked })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_sys::crypto::keys::{self as sys, Curve};
    use rsm_tls::server::Ca;

    /// Hora fija (2026-06-01).
    const NOW: i64 = 1_780_272_000;

    /// Un sistema que acepta cualquier cadena: lo que quede lo rechazan las comprobaciones de Chrome.
    fn accept_all(_: &str, chain: &[Vec<u8>]) -> Result<(Vec<CertificateInfo>, bool), TlsError> {
        Ok((chain.iter().map(|der| CertificateInfo { der: der.clone(), ..empty_info() }).collect(), true))
    }

    #[test]
    fn verificador_de_windows_aplica_check_leaf() {
        let ca = Ca::new();
        let key = sys::ec_generate(Curve::P256).unwrap();
        let v = WindowsVerifier::default();
        // Con subjectAltName para el nombre: vale.
        let good = ca.issue(&key, &["prueba.test"], NOW - 86_400, NOW + 86_400);
        assert!(v.verify_with(accept_all, "prueba.test", &[good], NOW).is_ok());
        // Solo con el nombre en el CN (sin subjectAltName): el sistema la aceptaria, Chrome no.
        let cn_only = ca.issue(&key, &[], NOW - 86_400, NOW + 86_400);
        assert_eq!(v.verify_with(accept_all, "x", &[cn_only], NOW), Err(CertError::NameMismatch));
        assert!(matches!(v.take(), Some(Err(TlsError::NameMismatch(_)))));
        // Caducada aunque el sistema diga que no.
        let old = ca.issue(&key, &["prueba.test"], NOW - 10 * 86_400, NOW - 86_400);
        assert_eq!(v.verify_with(accept_all, "prueba.test", &[old], NOW), Err(CertError::Expired));
        // Cadena vacia: error, no un panico.
        assert!(matches!(v.verify_with(accept_all, "prueba.test", &[], NOW), Err(CertError::Invalid(_))));
    }
}
