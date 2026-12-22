//! Comprobaciones de la hoja de un servidor TLS, como Chrome: nombre del servidor solo contra
//! `subjectAltName` (nunca el `CN`), comodin solo como etiqueta izquierda completa y nunca sobre un
//! sufijo publico de la seccion ICANN (`*.co.uk`), IP literales contra `iPAddress`; claves RSA de al
//! menos 2048 bits; fechas de validez y validez maxima de los certificados publicos; uso
//! extendido `serverAuth`; `digitalSignature` si hay `KeyUsage`; y ninguna extension critica
//! desconocida. La cadena hasta una raiz de confianza la valida otra pieza (de momento, el sistema).

use super::{Certificate, KU_DIGITAL_SIGNATURE, OID_KP_SERVER_AUTH, days_from_civil};
use crate::prim::PublicKey;
use std::net::IpAddr;

/// Motivo por el que la hoja no sirve para el servidor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LeafError {
    NameMismatch,
    Expired,
    NotYetValid,
    /// Validez mas larga de lo que admite Chrome para certificados de CA publicas.
    ValidityTooLong,
    /// Hay uso extendido y no incluye `serverAuth`.
    NotForServerAuth,
    /// Hay `KeyUsage` y no incluye `digitalSignature` (la necesita la firma de TLS 1.3).
    KeyUsage,
    UnknownCriticalExtension,
    /// Clave RSA de menos de [`MIN_RSA_BITS`] bits (`ERR_CERT_WEAK_KEY`).
    WeakKey,
}

/// Menor modulo RSA que se acepta en la hoja.
pub const MIN_RSA_BITS: usize = 2048;

/// Mayor nombre de servidor (RFC 1035).
const MAX_HOST: usize = 253;

/// Nombre DNS de referencia normalizado: minusculas, sin el punto final. `None` si no es un nombre
/// ASCII valido.
fn normalize_host(host: &str) -> Option<String> {
    let h = host.strip_suffix('.').unwrap_or(host);
    if h.is_empty() || h.len() > MAX_HOST || h.starts_with('.') || h.contains("..") {
        return None;
    }
    if !h.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'.' || b == b'_') {
        return None;
    }
    Some(h.to_ascii_lowercase())
}

/// Un `dNSName` casa con el nombre ya normalizado. El comodin solo vale como etiqueta izquierda
/// entera (`*.ejemplo.com`), cubre exactamente una etiqueta y deja al menos dos detras, que no
/// pueden ser un sufijo publico de la seccion ICANN ni un TLD desconocido (como Chrome:
/// `*.co.uk` no vale; `*.github.io`, de la seccion PRIVATE, si).
fn dns_matches(pattern: &[u8], host: &str) -> bool {
    let Ok(p) = std::str::from_utf8(pattern) else { return false };
    let p = p.strip_suffix('.').unwrap_or(p);
    if p.is_empty() || !p.bytes().all(|b| b.is_ascii_graphic()) {
        return false;
    }
    if let Some(rest) = p.strip_prefix("*.") {
        let labels = rest.split('.').count();
        if rest.contains('*') || labels < 2 || rest.split('.').any(|l| l.is_empty()) {
            return false;
        }
        if rsm_url::psl::is_icann_suffix(&rest.to_ascii_lowercase()) {
            return false;
        }
        let Some((first, tail)) = host.split_once('.') else { return false };
        return !first.is_empty() && tail.eq_ignore_ascii_case(rest);
    }
    !p.contains('*') && p.eq_ignore_ascii_case(host)
}

/// El certificado vale para `host` (nombre ASCII, ya en forma A si es internacional, o IP literal
/// sin corchetes).
pub fn matches_host(cert: &Certificate<'_>, host: &str) -> bool {
    let ext = &cert.extensions;
    if let Ok(ip) = host.parse::<IpAddr>() {
        let want: Vec<u8> = match ip {
            IpAddr::V4(a) => a.octets().to_vec(),
            IpAddr::V6(a) => a.octets().to_vec(),
        };
        return ext.ip_addrs.iter().any(|a| *a == &want[..]);
    }
    let Some(h) = normalize_host(host) else { return false };
    ext.dns_names.iter().any(|p| dns_matches(p, &h))
}

/// Segundos Unix del dia civil a las 00:00 UTC.
fn at(y: i64, m: u32, d: u32) -> i64 {
    days_from_civil(y, m, d) * 86400
}

/// Validez mas larga de lo permitido para la fecha de emision (`notBefore`), con los cortes de Chrome
/// (`ERR_CERT_VALIDITY_TOO_LONG`): 398 dias desde el 2020-09-01, 825 dias desde el 2018-03-01, 39
/// meses desde el 2015-04-01 y 120 meses antes. Solo se aplica a cadenas que acaban en una raiz
/// publica, no a las que el usuario o su organizacion instalaron.
pub fn validity_too_long(cert: &Certificate<'_>) -> bool {
    let (start, end) = (cert.not_before, cert.not_after);
    if end < start {
        return true;
    }
    let days = (end - start) / 86400 + i64::from((end - start) % 86400 != 0);
    let months = months_between(start, end);
    if start >= at(2020, 9, 1) {
        days > 398
    } else if start >= at(2018, 3, 1) {
        days > 825
    } else if start >= at(2015, 4, 1) {
        months > 39
    } else {
        months > 120
    }
}

/// Meses entre dos instantes, contando el mes empezado.
fn months_between(start: i64, end: i64) -> i64 {
    let (y0, m0, d0) = civil(start.div_euclid(86400));
    let (y1, m1, d1) = civil(end.div_euclid(86400));
    let mut months = (y1 - y0) * 12 + (m1 as i64 - m0 as i64);
    if d1 > d0 {
        months += 1;
    }
    months
}

/// Dia civil de un numero de dias desde 1970-01-01 (inversa de `days_from_civil`).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Fechas de validez en `now` (segundos Unix): validos `notBefore <= now <= notAfter`.
pub fn check_dates(cert: &Certificate<'_>, now: i64) -> Result<(), LeafError> {
    if now < cert.not_before {
        Err(LeafError::NotYetValid)
    } else if now > cert.not_after {
        Err(LeafError::Expired)
    } else {
        Ok(())
    }
}

/// Todo lo que la hoja debe cumplir para `host` en `now`, salvo la validez maxima (que depende de
/// la raiz: ver [`validity_too_long`]). Orden: extensiones, usos, clave, nombre y fechas.
pub fn check_leaf(cert: &Certificate<'_>, host: &str, now: i64) -> Result<(), LeafError> {
    let ext = &cert.extensions;
    if ext.unknown_critical {
        return Err(LeafError::UnknownCriticalExtension);
    }
    if let Some(eku) = &ext.eku
        && !eku.contains(&OID_KP_SERVER_AUTH)
    {
        return Err(LeafError::NotForServerAuth);
    }
    if let Some(ku) = ext.key_usage
        && ku & KU_DIGITAL_SIGNATURE == 0
    {
        return Err(LeafError::KeyUsage);
    }
    if let Some(k @ PublicKey::Rsa { .. }) = cert.public_key()
        && k.bits() < MIN_RSA_BITS
    {
        return Err(LeafError::WeakKey);
    }
    if !matches_host(cert, host) {
        return Err(LeafError::NameMismatch);
    }
    check_dates(cert, now)
}
