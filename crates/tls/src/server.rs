//! Servidor TLS 1.3 minimo, solo para las pruebas (de este crate y, con la caracteristica `pruebas`,
//! de `rsm-net`) y solo en 127.0.0.1: un hilo por conexion, una
//! conexion por servidor. Usa las mismas piezas que el cliente (registros, programa de claves,
//! lectura del ClientHello) y puede portarse mal a proposito ([`Faults`]) para probar que el
//! cliente se defiende. Certificados ECDSA P-256 emitidos aqui mismo por una CA de prueba.

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::codec::{put_u16, put_vec};
use crate::error::CertError;
use crate::hello::{self, EXT_ALPN, EXT_KEY_SHARE, EXT_SUPPORTED_VERSIONS, Offer};
use crate::record::{self, Deframer, Protection, RawRecord};
pub use crate::schedule::CipherSuite;
use crate::schedule::{self, HandshakeSecrets, Transcript};
use crate::verify::{CertVerifier, VerifiedChain, check_leaf};
use rsm_crypto::der::{self, tlv, wrap};
use rsm_crypto::prim::{EcCurve, EcdhKey, PublicKey, Sha256, X25519Key};
use rsm_crypto::x509::Certificate;
use rsm_sys::crypto::keys::{self as sys, Curve, EcPrivate};

/// Plazo de seguridad de los sockets de prueba: solo evita que una prueba rota se cuelgue; ninguna
/// prueba depende de el.
pub const SAFETY_TIMEOUT: Duration = Duration::from_secs(60);

const OID_EC_KEY: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01];
const OID_P256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x03, 0x01, 0x07];
const OID_P384: &[u8] = &[0x2b, 0x81, 0x04, 0x00, 0x22];
const OID_ECDSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0xce, 0x3d, 0x04, 0x03, 0x02];
const OID_CN: &[u8] = &[0x55, 0x04, 0x03];
const OID_SAN: &[u8] = &[0x55, 0x1d, 0x11];
const OID_KEY_USAGE: &[u8] = &[0x55, 0x1d, 0x0f];
const OID_BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 0x13];
const OID_AIA: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 1, 1];
const OID_AD_OCSP: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1];
const OID_OCSP_BASIC: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1, 1];
const OID_SHA1: &[u8] = &[0x2b, 14, 3, 2, 26];
/// Numero de serie de las hojas de [`Ca::issue`].
pub const LEAF_SERIAL: u8 = 0x10;

/// Curva de una clave de prueba (P-256 o P-384, por su tamano).
fn curve_of(k: &EcPrivate) -> Curve {
    if k.x.len() == 48 { Curve::P384 } else { Curve::P256 }
}

fn spki(k: &EcPrivate) -> Vec<u8> {
    let mut alg = wrap(der::OID, OID_EC_KEY);
    alg.extend_from_slice(&wrap(der::OID, if curve_of(k) == Curve::P384 { OID_P384 } else { OID_P256 }));
    let mut point = vec![4];
    point.extend_from_slice(&k.x);
    point.extend_from_slice(&k.y);
    let mut b = wrap(der::SEQUENCE, &alg);
    der::bits(&point, &mut b);
    wrap(der::SEQUENCE, &b)
}

fn name(cn: &str) -> Vec<u8> {
    let mut atv = wrap(der::OID, OID_CN);
    tlv(0x0C, cn.as_bytes(), &mut atv);
    wrap(der::SEQUENCE, &wrap(0x31, &wrap(der::SEQUENCE, &atv)))
}

/// `GeneralizedTime` de unos segundos Unix.
fn time(t: i64) -> Vec<u8> {
    let days = t.div_euclid(86400);
    let secs = t.rem_euclid(86400);
    // Dia civil (algoritmo de los dias desde la era).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    let s = format!("{y:04}{m:02}{d:02}{:02}{:02}{:02}Z", secs / 3600, secs / 60 % 60, secs % 60);
    wrap(0x18, s.as_bytes())
}

/// Firma ECDSA con SHA-256 (con la curva de la clave).
fn ecdsa_der(key: &EcPrivate, msg: &[u8]) -> Vec<u8> {
    let raw = sys::ecdsa_sign(curve_of(key), key, &Sha256::digest(msg)).unwrap();
    let half = raw.len() / 2;
    let mut b = Vec::new();
    der::uint(&raw[..half], &mut b);
    der::uint(&raw[half..], &mut b);
    wrap(der::SEQUENCE, &b)
}

fn extension(oid: &[u8], critical: bool, value: &[u8]) -> Vec<u8> {
    let mut e = wrap(der::OID, oid);
    if critical {
        tlv(0x01, &[0xff], &mut e);
    }
    tlv(der::OCTET_STRING, value, &mut e);
    wrap(der::SEQUENCE, &e)
}

fn sha1(data: &[u8]) -> Vec<u8> {
    rsm_sys::crypto::hash(rsm_sys::crypto::HashAlg::Sha1, data).unwrap()
}

/// Estado de un certificado en una respuesta OCSP de prueba.
#[derive(Clone, Copy, Debug)]
pub enum OcspStatus {
    Good,
    Revoked,
    Unknown,
}

/// CA de prueba.
pub struct Ca {
    key: EcPrivate,
}

impl Ca {
    pub fn new() -> Ca {
        Ca { key: sys::ec_generate(Curve::P256).unwrap() }
    }

    pub fn public(&self) -> PublicKey {
        PublicKey::from_spki(&spki(&self.key)).unwrap()
    }

    /// Hoja para `dns` firmada por la CA, valida entre `from` y `to` (segundos Unix). Con `dns`
    /// vacio, sin `subjectAltName` y con el nombre solo en el CN (`x`).
    pub fn issue(&self, leaf: &EcPrivate, dns: &[&str], from: i64, to: i64) -> Vec<u8> {
        self.issue_with_ocsp(leaf, dns, from, to, None)
    }

    /// Como [`Ca::issue`], con la URL del servidor OCSP de la CA (`authorityInfoAccess`).
    pub fn issue_with_ocsp(&self, leaf: &EcPrivate, dns: &[&str], from: i64, to: i64, ocsp_url: Option<&str>) -> Vec<u8> {
        let mut names = Vec::new();
        for d in dns {
            // Una IP literal va como `iPAddress`; lo demas como `dNSName`.
            match d.parse::<std::net::IpAddr>() {
                Ok(std::net::IpAddr::V4(a)) => tlv(0x87, &a.octets(), &mut names),
                Ok(std::net::IpAddr::V6(a)) => tlv(0x87, &a.octets(), &mut names),
                Err(_) => tlv(0x82, d.as_bytes(), &mut names),
            }
        }
        let mut extensions = Vec::new();
        // Sin nombres, sin subjectAltName: solo el CN ("x").
        if !names.is_empty() {
            extensions.extend(extension(OID_SAN, false, &wrap(der::SEQUENCE, &names)));
        }
        if let Some(url) = ocsp_url {
            let mut access = wrap(der::OID, OID_AD_OCSP);
            tlv(0x86, url.as_bytes(), &mut access);
            extensions.extend(extension(OID_AIA, false, &wrap(der::SEQUENCE, &wrap(der::SEQUENCE, &access))));
        }
        self.certify(LEAF_SERIAL, &name(dns.first().copied().unwrap_or("x")), &spki(leaf), (from, to), &extensions)
    }

    /// El certificado de la propia CA, autofirmado.
    pub fn certificate(&self, from: i64, to: i64) -> Vec<u8> {
        let mut extensions = extension(OID_BASIC_CONSTRAINTS, true, &wrap(der::SEQUENCE, &[0x01, 0x01, 0xff]));
        // digitalSignature (firma sus respuestas OCSP), keyCertSign y cRLSign.
        extensions.extend(extension(OID_KEY_USAGE, true, &wrap(der::BIT_STRING, &[0x01, 0x86])));
        self.certify(1, &name("CA de prueba"), &spki(&self.key), (from, to), &extensions)
    }

    fn certify(&self, serial: u8, subject: &[u8], key: &[u8], valid: (i64, i64), extensions: &[u8]) -> Vec<u8> {
        let mut t = Vec::new();
        tlv(der::CTX0, &wrap(der::INTEGER, &[2]), &mut t);
        tlv(der::INTEGER, &[serial], &mut t);
        t.extend_from_slice(&wrap(der::SEQUENCE, &wrap(der::OID, OID_ECDSA_SHA256)));
        t.extend_from_slice(&name("CA de prueba"));
        let mut v = time(valid.0);
        v.extend_from_slice(&time(valid.1));
        tlv(der::SEQUENCE, &v, &mut t);
        t.extend_from_slice(subject);
        t.extend_from_slice(key);
        if !extensions.is_empty() {
            tlv(0xA3, &wrap(der::SEQUENCE, extensions), &mut t);
        }
        let tbs = wrap(der::SEQUENCE, &t);
        let mut c = tbs.clone();
        c.extend_from_slice(&wrap(der::SEQUENCE, &wrap(der::OID, OID_ECDSA_SHA256)));
        der::bits(&ecdsa_der(&self.key, &tbs), &mut c);
        wrap(der::SEQUENCE, &c)
    }

    /// Respuesta OCSP (RFC 6960) firmada por la CA sobre el certificado de numero `serial` que
    /// ella emitio, con sus fechas (segundos Unix).
    pub fn ocsp_response(&self, serial: u8, status: OcspStatus, this_update: i64, next_update: i64) -> Vec<u8> {
        let ca_name = name("CA de prueba");
        let mut point = vec![4];
        point.extend_from_slice(&self.key.x);
        point.extend_from_slice(&self.key.y);
        let mut id = wrap(der::SEQUENCE, &[wrap(der::OID, OID_SHA1), vec![0x05, 0x00]].concat());
        tlv(der::OCTET_STRING, &sha1(&ca_name), &mut id);
        tlv(der::OCTET_STRING, &sha1(&point), &mut id);
        tlv(der::INTEGER, &[serial], &mut id);
        let mut single = wrap(der::SEQUENCE, &id);
        match status {
            OcspStatus::Good => tlv(0x80, &[], &mut single),
            OcspStatus::Revoked => tlv(der::CTX1, &time(this_update), &mut single),
            OcspStatus::Unknown => tlv(0x82, &[], &mut single),
        }
        single.extend_from_slice(&time(this_update));
        tlv(der::CTX0, &time(next_update), &mut single);
        // Quien responde: el nombre de la CA (`byName`).
        let mut data = wrap(der::CTX1, &ca_name);
        data.extend_from_slice(&time(this_update));
        tlv(der::SEQUENCE, &wrap(der::SEQUENCE, &single), &mut data);
        let data = wrap(der::SEQUENCE, &data);
        let mut basic = data.clone();
        basic.extend_from_slice(&wrap(der::SEQUENCE, &wrap(der::OID, OID_ECDSA_SHA256)));
        der::bits(&ecdsa_der(&self.key, &data), &mut basic);
        let mut bytes = wrap(der::OID, OID_OCSP_BASIC);
        tlv(der::OCTET_STRING, &wrap(der::SEQUENCE, &basic), &mut bytes);
        // responseStatus successful (ENUMERATED 0).
        let mut r = vec![0x0A, 0x01, 0x00];
        tlv(der::CTX0, &wrap(der::SEQUENCE, &bytes), &mut r);
        wrap(der::SEQUENCE, &r)
    }
}

impl Default for Ca {
    fn default() -> Ca {
        Ca::new()
    }
}

/// Verificador de prueba: la hoja firmada por la CA de prueba y las comprobaciones de Chrome.
pub struct CaVerifier(pub PublicKey);

impl CertVerifier for CaVerifier {
    fn verify(&self, server_name: &str, chain: &[Vec<u8>], now: i64) -> Result<VerifiedChain, CertError> {
        let der = chain.first().ok_or(CertError::Invalid("empty certificate chain"))?;
        let leaf = Certificate::parse(der).map_err(|m| CertError::Invalid(m.0))?;
        if !leaf.signed_by(&self.0) {
            return Err(CertError::UntrustedRoot);
        }
        check_leaf(server_name, der, now)?;
        Ok(VerifiedChain { chain: chain.to_vec(), revocation_checked: true })
    }
}

/// Comportamientos incorrectos a proposito.
#[derive(Clone, Default)]
pub struct Faults {
    /// Pide otro grupo con un HelloRetryRequest.
    pub retry_group: Option<u16>,
    /// Un segundo HelloRetryRequest.
    pub second_retry: bool,
    pub request_cert: bool,
    pub bad_signature: bool,
    pub bad_finished: bool,
    /// Extension que el cliente no ofrecio en EncryptedExtensions.
    pub unoffered_extension: bool,
    /// No es un fallo: respuesta OCSP que acompana grapada al certificado de la hoja.
    pub staple: Option<Vec<u8>>,
    /// ALPN distinto de lo ofrecido.
    pub alpn_override: Option<Vec<u8>>,
    /// ServerHello sin `supported_versions` (TLS 1.2), con o sin marca de rebaja.
    pub tls12: Option<bool>,
    /// Escribe de byte en byte.
    pub byte_by_byte: bool,
    /// Tras el handshake: tickets y KeyUpdate (pidiendo respuesta) que se envian.
    pub tickets: u32,
    pub key_updates: u32,
    /// Tras el handshake, un registro con longitud mayor que la permitida.
    pub oversize_record: bool,
    /// Tras el handshake, un CCS.
    pub late_ccs: bool,
    /// Cierra el socket tras el ServerHello sin enviar nada mas.
    pub close_after_hello: bool,
    /// Contesta al ClientHello con esta alerta (sin cifrar) en lugar de un ServerHello.
    pub alert_instead_of_hello: Option<u8>,
    /// Suite que anuncia el ServerHello de TLS 1.3 (otra que la de `Setup::suite`, p. ej. una de TLS 1.2).
    pub hello_suite: Option<u16>,
    /// Tras el HelloRetryRequest de `retry_group`, un ServerHello de TLS 1.2 sin marca de rebaja.
    pub tls12_after_retry: bool,
    /// Tras el HelloRetryRequest de `retry_group`, esta alerta sin cifrar.
    pub alert_after_retry: Option<u8>,
    /// Tras EncryptedExtensions y Certificate, esta alerta cifrada.
    pub alert_after_certificate: Option<u8>,
    /// ServerHello con un `legacy_session_id` distinto del del cliente.
    pub bad_session_id: bool,
    /// Un segundo CCS justo despues del primero.
    pub double_ccs: bool,
    /// Bytes de handshake detras del ServerHello en el mismo registro (cruzan el cambio de claves).
    pub trailing_after_hello: bool,
    /// Un mensaje mas detras del Finished en el mismo registro.
    pub trailing_after_finished: bool,
    /// Extension mas en EncryptedExtensions.
    pub ee_extra: Option<(u16, Vec<u8>)>,
    /// Registro de handshake cifrado y vacio antes de EncryptedExtensions.
    pub empty_handshake_record: bool,
    /// Tras el handshake, tantos registros de datos vacios seguidos.
    pub empty_records: u32,
    /// Esquema que anuncia el CertificateVerify (la firma es siempre ECDSA con SHA-256).
    pub cv_scheme: Option<u16>,
    /// Certificate relleno con certificados de mentira hasta este tamano de cuerpo.
    pub certificate_len: Option<usize>,
    /// CertificateVerify de este tamano de cuerpo (basura: no se llega a leer).
    pub certificate_verify_len: Option<usize>,
    /// Con `http_reply`: tras la respuesta cierra el socket sin `close_notify`; con `true`, ademas
    /// deja un registro a medias.
    pub close_after_reply: Option<bool>,
    /// Tras recibir el primer registro de datos, el principio de un NewSessionTicket (que seguiria
    /// en otro registro) y el cierre del socket sin `close_notify`.
    pub split_ticket_then_close: bool,
}

pub struct Setup {
    pub chain: Vec<Vec<u8>>,
    pub key: EcPrivate,
    pub suite: CipherSuite,
    /// Protocolos ALPN que acepta, en su orden.
    pub alpn: Vec<Vec<u8>>,
    pub faults: Faults,
    /// Con `Some`, los datos de aplicacion se contestan con estos bytes (una respuesta HTTP) en
    /// lugar del eco, y el cierre del socket sin `close_notify` termina bien.
    pub http_reply: Option<Vec<u8>>,
}

/// Resultado del servidor: los datos de aplicacion que recibio (cada mensaje se devolvio con `eco:`
/// delante).
pub type Outcome = Result<Vec<u8>, String>;

/// Arranca un servidor en 127.0.0.1 en un puerto libre que atiende una conexion.
pub fn spawn(setup: Setup) -> (SocketAddr, JoinHandle<Outcome>) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let h = std::thread::spawn(move || {
        let (s, _) = l.accept().map_err(|e| e.to_string())?;
        serve(s, &setup)
    });
    (addr, h)
}

/// Atiende una conexion ya aceptada.
pub fn serve(s: TcpStream, setup: &Setup) -> Outcome {
    s.set_read_timeout(Some(SAFETY_TIMEOUT)).map_err(|e| e.to_string())?;
    Conn { s, d: Deframer::default(), read: None, write: None, byte_by_byte: setup.faults.byte_by_byte }.serve(setup)
}

pub fn connect(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(SAFETY_TIMEOUT)).unwrap();
    s
}

/// Una conexion ya negociada, para hablar por ella como por un `TcpStream` (un servidor de
/// pruebas que contesta varias peticiones). Sin los fallos de [`Faults`] posteriores al handshake.
pub struct Stream {
    conn: Conn,
    /// Descifrado y aun sin leer.
    pending: Vec<u8>,
    closed: bool,
}

/// Negocia TLS en una conexion ya aceptada.
pub fn accept(s: TcpStream, setup: &Setup) -> Result<Stream, String> {
    s.set_read_timeout(Some(SAFETY_TIMEOUT)).map_err(|e| e.to_string())?;
    let mut conn = Conn { s, d: Deframer::default(), read: None, write: None, byte_by_byte: false };
    conn.negotiate(setup)?.ok_or("handshake cortado")?;
    Ok(Stream { conn, pending: Vec::new(), closed: false })
}

impl Stream {
    /// El socket, para sus plazos.
    pub fn socket(&self) -> &TcpStream {
        &self.conn.s
    }
}

impl Read for Stream {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        while self.pending.is_empty() && !self.closed {
            // Un plazo vencido no pierde nada: lo leido a medias sigue en el `Deframer`.
            let (ty, body) = self.conn.record_io()?;
            match ty {
                record::APPLICATION_DATA => self.pending = body,
                record::ALERT => self.closed = true,
                _ => {}
            }
        }
        let n = out.len().min(self.pending.len());
        out[..n].copy_from_slice(&self.pending[..n]);
        self.pending.drain(..n);
        Ok(n)
    }
}

impl Write for Stream {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        if !data.is_empty() {
            self.conn.seal(record::APPLICATION_DATA, data).map_err(std::io::Error::other)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Secretos de aplicacion (cliente y servidor), con su hash y su cifrado.
type Keys = (schedule::Secret, schedule::Secret, rsm_crypto::prim::HashKind, rsm_crypto::prim::AeadAlg);

/// Grupos con los que sabe acordar claves: X25519 y P-256.
const GROUPS: [u16; 2] = [0x1d, 0x17];

struct Conn {
    s: TcpStream,
    d: Deframer,
    read: Option<Protection>,
    write: Option<Protection>,
    byte_by_byte: bool,
}

fn e<E: std::fmt::Debug>(x: E) -> String {
    format!("{x:?}")
}

impl Conn {
    fn send(&mut self, b: &[u8]) -> Result<(), String> {
        if self.byte_by_byte {
            for x in b {
                self.s.write_all(&[*x]).map_err(e)?;
            }
            Ok(())
        } else {
            self.s.write_all(b).map_err(e)
        }
    }

    /// El siguiente registro de lo ya leido, descifrado.
    fn deframed(&mut self) -> Result<Option<(u8, Vec<u8>)>, String> {
        let Some(mut r) = self.d.next().map_err(e)? else { return Ok(None) };
        let ty = match (&mut self.read, r.content_type()) {
            (_, record::CHANGE_CIPHER_SPEC) => record::CHANGE_CIPHER_SPEC,
            (Some(p), _) => p.open(&mut r).map_err(e)?,
            (None, t) => t,
        };
        let RawRecord { body, .. } = r;
        Ok(Some((ty, body)))
    }

    /// Como [`Self::record`], con los errores del socket tal cual (un plazo vencido se puede
    /// repetir); el cierre sin mas se ve como una alerta.
    fn record_io(&mut self) -> std::io::Result<(u8, Vec<u8>)> {
        loop {
            if let Some(r) = self.deframed().map_err(std::io::Error::other)? {
                return Ok(r);
            }
            let mut buf = [0u8; 4096];
            match self.s.read(&mut buf)? {
                0 => return Ok((record::ALERT, Vec::new())),
                n => self.d.push(&buf[..n]),
            }
        }
    }

    fn record(&mut self) -> Result<(u8, Vec<u8>), String> {
        loop {
            if let Some(r) = self.deframed()? {
                return Ok(r);
            }
            let mut buf = [0u8; 4096];
            let n = self.s.read(&mut buf).map_err(e)?;
            if n == 0 {
                return Err("eof".into());
            }
            self.d.push(&buf[..n]);
        }
    }

    /// Siguiente mensaje de handshake (el cliente pone cada uno en su registro), saltando el CCS.
    fn handshake(&mut self) -> Result<Vec<u8>, String> {
        loop {
            let (ty, body) = self.record()?;
            match ty {
                record::CHANGE_CIPHER_SPEC => continue,
                record::HANDSHAKE => return Ok(body),
                t => return Err(format!("record {t}: {body:?}")),
            }
        }
    }

    /// Cifra `msg` en registros de como mucho 2^14 (vacio: un registro vacio).
    fn seal(&mut self, ty: u8, msg: &[u8]) -> Result<(), String> {
        let mut out = Vec::new();
        let w = self.write.as_mut().unwrap();
        if msg.is_empty() {
            w.seal(ty, msg, &mut out).map_err(e)?;
        }
        for c in msg.chunks(record::MAX_PLAINTEXT) {
            w.seal(ty, c, &mut out).map_err(e)?;
        }
        self.send(&out)
    }

    /// ServerHello de TLS 1.2 (sin `supported_versions`), con o sin marca de rebaja.
    fn send_tls12_hello(&mut self, offer: &Offer, downgrade: bool) -> Result<(), String> {
        let mut random = [7u8; 32];
        if downgrade {
            random[24..].copy_from_slice(b"DOWNGRD\x01");
        }
        let mut b = vec![3, 3];
        b.extend_from_slice(&random);
        put_vec(&mut b, 1, |v| v.extend_from_slice(&offer.session_id));
        b.extend_from_slice(&[0xc0, 0x2f, 0]);
        let mut m = vec![hello::HANDSHAKE_SERVER_HELLO];
        put_vec(&mut m, 3, |x| x.extend_from_slice(&b));
        let mut out = Vec::new();
        record::plaintext(record::HANDSHAKE, 3, &m, &mut out);
        self.send(&out)
    }

    /// El handshake: los secretos de aplicacion de los dos sentidos, o `None` si un fallo pedido
    /// lo corta antes.
    fn negotiate(&mut self, st: &Setup) -> Result<Option<Keys>, String> {
        let f = &st.faults;
        let mut ch = self.handshake()?;
        let mut offer = Offer::parse(&ch).ok_or("ClientHello")?;
        let mut transcript = Transcript::new();
        let (aead, hash) = st.suite.params().unwrap();
        if let Some(a) = f.alert_instead_of_hello {
            let mut out = Vec::new();
            record::plaintext(record::ALERT, 3, &[2, a], &mut out);
            self.send(&out)?;
            return Ok(None);
        }
        if let Some(downgrade) = f.tls12 {
            self.send_tls12_hello(&offer, downgrade)?;
            return Ok(None);
        }
        // Sin ninguna clave de un grupo que entienda (las pone cada cliente a su gusto), pide otra.
        let retry = f.retry_group.or_else(|| offer.shares.iter().all(|s| !GROUPS.contains(&s.0)).then_some(GROUPS[1]));
        if let Some(g) = retry {
            for round in 0..1 + usize::from(f.second_retry) {
                let mut b = vec![3, 3];
                b.extend_from_slice(&hello::HRR_RANDOM);
                put_vec(&mut b, 1, |v| v.extend_from_slice(&offer.session_id));
                put_u16(&mut b, st.suite.0);
                b.push(0);
                put_vec(&mut b, 2, |x| {
                    put_u16(x, EXT_SUPPORTED_VERSIONS);
                    put_vec(x, 2, |v| put_u16(v, hello::TLS13));
                    put_u16(x, EXT_KEY_SHARE);
                    put_vec(x, 2, |v| put_u16(v, if round == 0 { g } else { 0x18 }));
                });
                let mut m = vec![hello::HANDSHAKE_SERVER_HELLO];
                put_vec(&mut m, 3, |x| x.extend_from_slice(&b));
                if round == 0 {
                    transcript.add(&ch);
                    transcript.restart_for_retry(hash);
                }
                transcript.add(&m);
                let mut out = Vec::new();
                record::plaintext(record::HANDSHAKE, 3, &m, &mut out);
                self.send(&out)?;
                ch = self.handshake()?;
                offer = Offer::parse(&ch).ok_or("ClientHello 2")?;
            }
            if let Some(a) = f.alert_after_retry {
                let mut out = Vec::new();
                record::plaintext(record::ALERT, 3, &[2, a], &mut out);
                self.send(&out)?;
                return Ok(None);
            }
            if f.tls12_after_retry {
                self.send_tls12_hello(&offer, false)?;
                return Ok(None);
            }
        }
        transcript.add(&ch);
        let (group, peer) = offer.shares.iter().find(|s| GROUPS.contains(&s.0)).cloned().ok_or_else(|| {
            let offered: Vec<u16> = offer.shares.iter().map(|s| s.0).collect();
            format!("no known key share: shares {offered:x?}, groups {:x?}, versions {:x?}", offer.groups, offer.versions)
        })?;
        let (public, shared) = match group {
            0x1d => {
                let k = X25519Key::generate().unwrap();
                (k.public().to_vec(), k.agree(&peer[..].try_into().map_err(e)?).ok_or("x25519")?.to_vec())
            }
            0x17 => {
                let k = EcdhKey::generate(EcCurve::P256).unwrap();
                (k.public(), k.agree(&peer).ok_or("p256")?)
            }
            g => return Err(format!("group {g}")),
        };
        let mut b = vec![3, 3];
        b.extend_from_slice(&[9u8; 32]);
        let mut session_id = offer.session_id.clone();
        if f.bad_session_id {
            session_id = vec![0x5a; 32];
        }
        put_vec(&mut b, 1, |v| v.extend_from_slice(&session_id));
        put_u16(&mut b, f.hello_suite.unwrap_or(st.suite.0));
        b.push(0);
        put_vec(&mut b, 2, |x| {
            put_u16(x, EXT_SUPPORTED_VERSIONS);
            put_vec(x, 2, |v| put_u16(v, hello::TLS13));
            put_u16(x, EXT_KEY_SHARE);
            put_vec(x, 2, |v| {
                put_u16(v, group);
                put_vec(v, 2, |k| k.extend_from_slice(&public));
            });
        });
        let mut sh = vec![hello::HANDSHAKE_SERVER_HELLO];
        put_vec(&mut sh, 3, |x| x.extend_from_slice(&b));
        transcript.start(hash);
        transcript.add(&sh);
        let secrets = HandshakeSecrets::new(hash, &shared, &transcript.current()).map_err(e)?;
        let mut out = Vec::new();
        let mut first = sh.clone();
        if f.trailing_after_hello {
            // El principio de EncryptedExtensions, aun sin cifrar.
            first.extend_from_slice(&[8, 0, 0, 2]);
        }
        record::plaintext(record::HANDSHAKE, 3, &first, &mut out);
        if !offer.session_id.is_empty() {
            record::plaintext(record::CHANGE_CIPHER_SPEC, 3, &[1], &mut out);
            if f.double_ccs {
                record::plaintext(record::CHANGE_CIPHER_SPEC, 3, &[1], &mut out);
            }
        }
        self.send(&out)?;
        if f.close_after_hello {
            return Ok(None);
        }
        self.write = Some(schedule::protection(aead, hash, &secrets.server.0).map_err(e)?);
        self.read = Some(schedule::protection(aead, hash, &secrets.client.0).map_err(e)?);
        if f.empty_handshake_record {
            let mut out = Vec::new();
            self.write.as_mut().unwrap().seal(record::HANDSHAKE, &[], &mut out).map_err(e)?;
            self.send(&out)?;
        }

        // EncryptedExtensions.
        let alpn = f.alpn_override.clone().or_else(|| st.alpn.iter().find(|a| offer.alpn.contains(a)).cloned());
        let mut ee = vec![8];
        put_vec(&mut ee, 3, |x| {
            put_vec(x, 2, |l| {
                if let Some(a) = &alpn {
                    put_u16(l, EXT_ALPN);
                    put_vec(l, 2, |v| put_vec(v, 2, |p| put_vec(p, 1, |n| n.extend_from_slice(a))));
                }
                if f.unoffered_extension {
                    put_u16(l, 0x1234);
                    put_vec(l, 2, |_| {});
                }
                if let Some((t, d)) = &f.ee_extra {
                    put_u16(l, *t);
                    put_vec(l, 2, |v| v.extend_from_slice(d));
                }
            })
        });
        let mut flight = vec![ee];
        if f.request_cert {
            let mut cr = vec![13];
            put_vec(&mut cr, 3, |x| {
                x.push(0);
                put_vec(x, 2, |l| {
                    put_u16(l, hello::EXT_SIGNATURE_ALGORITHMS);
                    put_vec(l, 2, |v| put_vec(v, 2, |s| put_u16(s, 0x0403)));
                })
            });
            flight.push(cr);
        }
        let mut chain = st.chain.clone();
        if let Some(len) = f.certificate_len {
            // Cuerpo: contexto (1) y lista (3); cada entrada, 3 + certificado + 2. Relleno con un
            // certificado de mentira (el verificador de prueba solo mira la hoja).
            let used: usize = 4 + chain.iter().map(|c| c.len() + 5).sum::<usize>();
            chain.push(vec![0x30; len - used - 5]);
        }
        let mut cert = vec![11];
        put_vec(&mut cert, 3, |x| {
            x.push(0);
            put_vec(x, 3, |l| {
                for (i, c) in chain.iter().enumerate() {
                    put_vec(l, 3, |d| d.extend_from_slice(c));
                    put_vec(l, 2, |x| {
                        if i == 0
                            && offer.ext_types.contains(&5)
                            && let Some(response) = &f.staple
                        {
                            // `status_request` con un CertificateStatus de tipo OCSP.
                            put_u16(x, 5);
                            put_vec(x, 2, |v| {
                                v.push(1);
                                put_vec(v, 3, |r| r.extend_from_slice(response));
                            });
                        }
                    });
                }
            })
        });
        flight.push(cert);
        if let Some(a) = f.alert_after_certificate {
            let all: Vec<u8> = flight.concat();
            self.seal(record::HANDSHAKE, &all)?;
            self.seal(record::ALERT, &[2, a])?;
            return Ok(None);
        }
        for m in &flight {
            transcript.add(m);
        }
        let mut content = vec![0x20u8; 64];
        content.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        content.extend_from_slice(&transcript.current());
        let mut sig = ecdsa_der(&st.key, &content);
        if f.bad_signature {
            let n = sig.len();
            sig[n - 1] ^= 1;
        }
        let mut cv = vec![15];
        put_vec(&mut cv, 3, |x| {
            put_u16(x, f.cv_scheme.unwrap_or(0x0403));
            put_vec(x, 2, |s| s.extend_from_slice(&sig));
        });
        if let Some(len) = f.certificate_verify_len {
            cv = vec![15];
            put_vec(&mut cv, 3, |x| x.extend(std::iter::repeat_n(0, len)));
        }
        transcript.add(&cv);
        flight.push(cv);
        let mut vd = schedule::finished(hash, &secrets.server.0, &transcript.current()).map_err(e)?.0.clone();
        if f.bad_finished {
            vd[0] ^= 1;
        }
        let mut fin = vec![20];
        put_vec(&mut fin, 3, |x| x.extend_from_slice(&vd));
        transcript.add(&fin);
        flight.push(fin);
        if f.trailing_after_finished {
            flight.push(vec![4, 0, 0, 0]);
        }
        let all: Vec<u8> = flight.concat();
        self.seal(record::HANDSHAKE, &all)?;
        let (c_ap, s_ap, _) = secrets.application(&transcript.current()).map_err(e)?;

        // Segundo vuelo del cliente.
        if f.request_cert {
            let c = self.handshake()?;
            if c != [11, 0, 0, 4, 0, 0, 0, 0] {
                return Err(format!("client Certificate {c:?}"));
            }
            transcript.add(&c);
        }
        let cf = self.handshake()?;
        let want = schedule::finished(hash, &secrets.client.0, &transcript.current()).map_err(e)?;
        if cf.len() != 4 + want.0.len() || cf[4..] != want.0[..] {
            return Err("client Finished".into());
        }
        self.read = Some(schedule::protection(aead, hash, &c_ap.0).map_err(e)?);
        self.write = Some(schedule::protection(aead, hash, &s_ap.0).map_err(e)?);
        Ok(Some((c_ap, s_ap, hash, aead)))
    }

    fn serve(mut self, st: &Setup) -> Outcome {
        let f = &st.faults;
        let Some((c_ap, s_ap, hash, aead)) = self.negotiate(st)? else { return Ok(Vec::new()) };
        let mut read_secret = c_ap;
        let mut write_secret = s_ap;

        for i in 0..f.tickets {
            let mut t = vec![4];
            put_vec(&mut t, 3, |x| {
                x.extend_from_slice(&3600u32.to_be_bytes());
                x.extend_from_slice(&i.to_be_bytes());
                put_vec(x, 1, |n| n.push(i as u8));
                put_vec(x, 2, |k| k.extend_from_slice(b"ticket"));
                put_vec(x, 2, |_| {});
            });
            self.seal(record::HANDSHAKE, &t)?;
        }
        for _ in 0..f.key_updates {
            self.seal(record::HANDSHAKE, &[24, 0, 0, 1, 1])?;
            write_secret = schedule::next_traffic(hash, &write_secret.0).map_err(e)?;
            self.write = Some(schedule::protection(aead, hash, &write_secret.0).map_err(e)?);
        }
        if f.late_ccs {
            let mut out = Vec::new();
            record::plaintext(record::CHANGE_CIPHER_SPEC, 3, &[1], &mut out);
            self.send(&out)?;
        }
        if f.split_ticket_then_close {
            self.record()?;
            self.seal(record::HANDSHAKE, &[4, 0, 0, 20, 0, 0])?;
            return Ok(Vec::new());
        }
        for _ in 0..f.empty_records {
            self.seal(record::APPLICATION_DATA, &[])?;
        }
        if f.oversize_record {
            let mut out = vec![23, 3, 3, 0x42, 0x00];
            out.resize(5 + 0x4200, 0);
            self.send(&out)?;
        }

        // Eco hasta el close_notify del cliente.
        let mut got = Vec::new();
        loop {
            let (ty, body) = match self.record() {
                Ok(r) => r,
                Err(m) if m == "eof" && st.http_reply.is_some() => return Ok(got),
                Err(m) => return Err(m),
            };
            match ty {
                record::APPLICATION_DATA => {
                    got.extend_from_slice(&body);
                    let reply = match &st.http_reply {
                        Some(r) => r.clone(),
                        None => [&b"eco:"[..], &body].concat(),
                    };
                    self.seal(record::APPLICATION_DATA, &reply)?;
                    if let Some(partial) = f.close_after_reply {
                        if partial {
                            let mut out = Vec::new();
                            self.write.as_mut().unwrap().seal(record::APPLICATION_DATA, b"cortado", &mut out).map_err(e)?;
                            out.truncate(out.len() - 3);
                            self.send(&out)?;
                        }
                        return Ok(got);
                    }
                }
                record::HANDSHAKE if body.first() == Some(&24) => {
                    read_secret = schedule::next_traffic(hash, &read_secret.0).map_err(e)?;
                    self.read = Some(schedule::protection(aead, hash, &read_secret.0).map_err(e)?);
                }
                record::ALERT if body == [1, 0] => {
                    self.seal(record::ALERT, &[1, 0])?;
                    return Ok(got);
                }
                t => return Err(format!("record {t}: {body:?}")),
            }
        }
    }
}

#[cfg(test)]
#[path = "server_tests.rs"]
mod tests;
